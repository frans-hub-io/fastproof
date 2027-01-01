"""The FastProof HTTP API over ``urllib`` (no third-party dependencies)."""

from __future__ import annotations

import email.utils
import http.client
import json
import os
import random
import socket
import threading
import time
import urllib.error
import urllib.request
from typing import Any, Dict, List, Optional, Sequence
from urllib.parse import quote

from .safe import printable

VERSION = "0.1.0"
USER_AGENT = f"pytest-fastproof/{VERSION}"
#: Largest answer read from the server; its answers are small JSON documents.
MAX_ANSWER_BYTES = 4 * 1024 * 1024


class ApiError(Exception):
    """A failed call; ``fatal`` means retrying the same request cannot help (4xx other than 408/429)."""

    def __init__(self, message: str, status: int, fatal: bool) -> None:
        super().__init__(message)
        self.status = status
        self.fatal = fatal


class _Response:
    def __init__(self, status: int, body: Any, retry_after: Optional[float] = None, error: str = "") -> None:
        self.status = status
        self.body = body
        self.retry_after = retry_after
        self.error = error

    @property
    def ok(self) -> bool:
        return 200 <= self.status < 300

    @property
    def retryable(self) -> bool:
        return self.status == 0 or self.status in (408, 429) or self.status >= 500

    def describe(self) -> str:
        if self.status == 0:
            return f"server unreachable ({self.error or 'network error'})"
        if self.status < 0:
            return self.error or "local error"
        msg = self.body.get("message") if isinstance(self.body, dict) else None
        return printable(f"HTTP {self.status}" + (f": {msg}" if isinstance(msg, str) and msg else ""), 500)


def _retry_after(v: Optional[str]) -> Optional[float]:
    if not v:
        return None
    try:
        return min(max(float(v), 0.0), 60.0)
    except ValueError:
        pass
    try:
        d = email.utils.parsedate_to_datetime(v)
        return min(max(d.timestamp() - time.time(), 0.0), 60.0)
    except (TypeError, ValueError):
        return None


def backoff(attempt: int, base: float = 0.25, cap: float = 8.0) -> float:
    exp = min(cap, base * (2 ** min(attempt, 16)))
    return exp / 2 + random.random() * exp / 2


def encode_header(v: str) -> str:
    s = v.replace("\r", " ").replace("\n", " ")[:255]
    return s if all(0x20 <= ord(c) <= 0x7E for c in s) else quote(s, safe="")


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


class _Watch:
    """Ends one exchange at its time limit or at the deadline of the run. Socket timeouts cover one read only, so
    a thread closes the connection when the whole exchange takes too long."""

    def __init__(self, api: "Api", timeout: float) -> None:
        self._api = api
        self._end = time.time() + timeout
        self._done = threading.Event()
        self._sock: Optional[socket.socket] = None
        self.expired = False

    def remaining(self) -> float:
        return min(self._end, self._api.deadline) - time.time()

    def __enter__(self) -> "_Watch":
        try:
            threading.Thread(target=self._run, name="fastproof-timeout", daemon=True).start()
        except RuntimeError:
            pass  # the interpreter is going down; the socket timeout is left
        return self

    def __exit__(self, *exc: Any) -> None:
        self._done.set()
        if self._sock is not None:
            self._sock.close()

    def connect(self, address: Any, timeout: Any = None, source_address: Any = None) -> socket.socket:
        """``socket.create_connection`` with one time limit for all addresses of the host."""
        error: Optional[OSError] = None
        for family, kind, proto, _, target in socket.getaddrinfo(address[0], address[1], 0, socket.SOCK_STREAM):
            left = self.remaining()
            if left <= 0:
                break
            sock = None
            try:
                sock = socket.socket(family, kind, proto)
                sock.settimeout(left)
                sock.connect(target)
                self._sock = sock.dup()  # TLS takes the first handle over; shutting this one down ends both
                return sock
            except OSError as e:
                error = e
                if sock is not None:
                    sock.close()
        raise error or OSError("timed out")

    def _run(self) -> None:
        while not self._done.wait(min(0.2, max(0.01, self.remaining()))):
            if self.remaining() > 0:
                continue
            self.expired = True
            if self._sock is not None:
                try:
                    self._sock.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass


def _connector(base: Any, req: Any) -> Any:
    """Makes connections that the request's watch opens and can end."""

    def make(*args: Any, **kwargs: Any) -> Any:
        conn = base(*args, **kwargs)
        watch: Optional[_Watch] = getattr(req, "fastproof_watch", None)
        if watch is not None:
            conn._create_connection = watch.connect
        return conn

    return make


class _Http(urllib.request.HTTPHandler):
    def do_open(self, http_class: Any, req: Any, **kw: Any) -> Any:
        return super().do_open(_connector(http_class, req), req, **kw)


class _Https(urllib.request.HTTPSHandler):
    def do_open(self, http_class: Any, req: Any, **kw: Any) -> Any:
        return super().do_open(_connector(http_class, req), req, **kw)


def _opener() -> urllib.request.OpenerDirector:
    """An opener that speaks only HTTP and HTTPS (through the proxies of the environment) and follows nothing."""
    o = urllib.request.OpenerDirector()
    for h in (
        urllib.request.ProxyHandler, urllib.request.UnknownHandler, _Http, _Https,
        urllib.request.HTTPDefaultErrorHandler, _NoRedirect, urllib.request.HTTPErrorProcessor,
    ):
        o.add_handler(h())
    return o


def _read_limited(res: Any, watch: _Watch) -> bytes:
    chunks, size = [], 0
    while True:
        if watch.expired:
            raise OSError("timed out")
        chunk = res.read1(65536)
        if not chunk:
            break
        size += len(chunk)
        if size > MAX_ANSWER_BYTES:
            raise OSError("the answer is too large")
        chunks.append(chunk)
    if watch.expired:
        raise OSError("timed out")
    return b"".join(chunks)


def _count(v: Any) -> int:
    return v if isinstance(v, int) and not isinstance(v, bool) and v >= 0 else 0


def attachment_timeout(size: int) -> float:
    """Seconds for sending ``size`` bytes: two minutes, and one second more for each 512 KiB."""
    return 120.0 + size / (512 * 1024)


class Api:
    """Typed calls with bounded retries. Methods raise :class:`ApiError`; callers decide what to do. No request and
    no pause between retries goes past ``deadline`` (seconds since the epoch)."""

    def __init__(self, url: str, token: str, project: str, timeout: float = 15.0, retries: int = 4) -> None:
        self.base = url.rstrip("/")
        self.token = token
        self.project = project
        self.timeout = timeout
        self.retries = retries
        self.deadline = float("inf")
        self._opener = _opener()

    def _path(self, launch_id: Optional[str] = None) -> str:
        p = f"/api/v1/projects/{quote(self.project, safe='')}"
        return f"{p}/launches/{quote(launch_id, safe='')}" if launch_id else p

    def request(
        self,
        method: str,
        path: str,
        data: Any = None,
        content_type: Optional[str] = None,
        headers: Optional[Dict[str, str]] = None,
        timeout: Optional[float] = None,
        file: Optional[str] = None,
        fileobj: Any = None,
    ) -> _Response:
        h = {"Accept": "application/json", "User-Agent": USER_AGENT}
        if self.token:
            h["Authorization"] = f"Bearer {self.token}"
        h.update(headers or {})
        body: Any = data
        fh = None
        if fileobj is not None:
            try:
                size = os.fstat(fileobj.fileno()).st_size
                fileobj.seek(0)
            except OSError as e:
                return _Response(-1, None, error=f"cannot read the attachment: {e}")
            body = fileobj
            h["Content-Length"] = str(size)
        elif file is not None:
            try:
                size = os.path.getsize(file)
                fh = open(file, "rb")
            except OSError as e:
                return _Response(-1, None, error=f"cannot read {file}: {e}")
            body = fh
            h["Content-Length"] = str(size)
        if content_type:
            h["Content-Type"] = content_type
        try:
            req = urllib.request.Request(self.base + path, data=body, headers=h, method=method)
            return self._exchange(req, timeout or self.timeout)
        except ValueError as e:
            return _Response(0, None, error=type(e).__name__)
        finally:
            if fh is not None:
                fh.close()

    def _exchange(self, req: urllib.request.Request, timeout: float, read: bool = True) -> _Response:
        """One request and its answer within ``timeout`` and the deadline; never raises."""
        with _Watch(self, timeout) as watch:
            req.fastproof_watch = watch  # type: ignore[attr-defined]
            left = watch.remaining()
            if left <= 0:
                return _Response(0, None, error="the time for reporting is over")
            try:
                try:
                    res = self._opener.open(req, timeout=left)
                except urllib.error.HTTPError as e:
                    res = e
                with res:
                    headers = res.headers
                    raw = _read_limited(res, watch) if read else b""
                    status = res.getcode()
                retry = _retry_after(headers.get("Retry-After")) if headers is not None and status >= 300 else None
                return _Response(status, _parse(raw), retry)
            except http.client.HTTPException as e:
                return _Response(0, None, error=f"not an HTTP answer ({type(e).__name__})")
            except (urllib.error.URLError, OSError, ValueError) as e:
                reason = "timed out" if watch.expired else getattr(e, "reason", None) or e
                return _Response(0, None, error=str(reason))

    def pause(self, seconds: float) -> bool:
        """Waits before a retry; ``False`` when the deadline comes first."""
        end = time.time() + seconds
        while time.time() < end:
            if end >= self.deadline:
                return False
            time.sleep(max(0.0, min(0.1, end - time.time())))
        return True

    def call(self, fn, retries: Optional[int] = None) -> _Response:
        retries = self.retries if retries is None else retries
        last = _Response(0, None)
        for i in range(retries + 1):
            last = fn()
            if last.ok:
                return last
            if not last.retryable:
                raise ApiError(last.describe(), last.status, True)
            if i < retries and not self.pause(last.retry_after if last.retry_after is not None else backoff(i)):
                break
        raise ApiError(last.describe(), last.status, False)

    def start_launch(self, start: Dict[str, Any], retries: Optional[int] = None) -> Dict[str, Any]:
        body = json.dumps(start).encode()
        r = self.call(lambda: self.request("POST", f"{self._path()}/launches", body, "application/json"), retries)
        if not isinstance(r.body, dict) or not isinstance(r.body.get("id"), str):
            raise ApiError("unexpected launch response", r.status, True)
        number = r.body.get("number")
        return {"id": r.body["id"], "number": number if isinstance(number, int) else None}

    def post_results(self, launch_id: str, results: Sequence[Dict[str, Any]], retries: Optional[int] = None) -> Dict[str, Any]:
        body = _ndjson(results)
        r = self.call(
            lambda: self.request("POST", f"{self._path(launch_id)}/results", body, "application/x-ndjson"), retries
        )
        b = r.body if isinstance(r.body, dict) else {}
        rejected = []
        for x in b["rejected"] if isinstance(b.get("rejected"), list) else []:
            x = x if isinstance(x, dict) else {}
            index, message = x.get("index"), x.get("message")
            rejected.append({
                "index": index if isinstance(index, int) else -1,
                "message": printable(message if isinstance(message, str) else "no reason given", 500),
            })
        return {"accepted": _count(b.get("accepted")), "duplicates": _count(b.get("duplicates")), "rejected": rejected}

    def post_logs(self, launch_id: str, lines: Sequence[Dict[str, Any]], retries: Optional[int] = None) -> str:
        """``"ok"``, or ``"unsupported"`` when the server has no logs endpoint (404/405/501)."""
        body = _ndjson(lines)
        try:
            self.call(lambda: self.request("POST", f"{self._path(launch_id)}/logs", body, "application/x-ndjson"), retries)
            return "ok"
        except ApiError as e:
            if e.status in (404, 405, 501):
                return "unsupported"
            raise

    def upload_attachment(
        self, launch_id: str, name: str, content_type: str, path: Optional[str] = None, body: Optional[bytes] = None,
        retries: Optional[int] = None, fileobj: Any = None,
    ) -> Dict[str, Any]:
        headers = {"X-FastProof-Attachment-Name": encode_header(name)}
        try:
            size = os.fstat(fileobj.fileno()).st_size if fileobj is not None else os.path.getsize(path) if path else len(body or b"")
        except OSError:
            size = 0
        if not all(0x20 <= ord(c) <= 0x7E for c in content_type):
            content_type = "application/octet-stream"
        r = self.call(
            lambda: self.request(
                "POST", f"{self._path(launch_id)}/attachments", body if path is None and fileobj is None else None, content_type,
                headers, timeout=attachment_timeout(size), file=path, fileobj=fileobj,
            ),
            retries,
        )
        if not isinstance(r.body, dict) or not isinstance(r.body.get("id"), str):
            raise ApiError("unexpected attachment response", r.status, True)
        return r.body

    def direct_upload(
        self, launch_id: str, sha256: str, size: int, name: str, content_type: str, retries: Optional[int] = None
    ) -> Dict[str, Any]:
        """Asks for a pre-signed URL for one attachment; raises ``ApiError`` 404/405/501 when the server has none."""
        body = json.dumps(
            {"items": [{"sha256": sha256, "size": size, "name": name, "contentType": content_type}]}
        ).encode()
        r = self.call(
            lambda: self.request("POST", f"{self._path(launch_id)}/attachments/direct", body, "application/json"),
            retries,
        )
        items = r.body.get("items") if isinstance(r.body, dict) else None
        if not isinstance(items, list) or not items or not isinstance(items[0], dict) or not isinstance(items[0].get("status"), str):
            raise ApiError("unexpected direct upload response", r.status, True)
        return items[0]

    def complete_direct(self, launch_id: str, upload_id: str, retries: Optional[int] = None) -> str:
        """The attachment id; retries ``409`` (not visible yet, being verified) a few times."""
        path = f"{self._path(launch_id)}/attachments/direct/{quote(upload_id, safe='')}/complete"
        last: Optional[ApiError] = None
        for i in range(4):
            try:
                r = self.call(lambda: self.request("POST", path, timeout=120.0), retries)
            except ApiError as e:
                if e.status != 409:
                    raise
                last = e
                if not self.pause(backoff(i, 0.5)):
                    break
                continue
            if not isinstance(r.body, dict) or not isinstance(r.body.get("id"), str):
                raise ApiError("unexpected completion response", r.status, True)
            return r.body["id"]
        raise last  # type: ignore[misc]

    def finish_launch(self, launch_id: str, status: str, retries: Optional[int] = None) -> None:
        body = json.dumps({"status": status}).encode()
        self.call(lambda: self.request("POST", f"{self._path(launch_id)}/finish", body, "application/json"), retries)

    def put_presigned(
        self, url: str, headers: Dict[str, str], size: int, path: Optional[str] = None, body: Optional[bytes] = None,
        timeout: float = 120.0,
    ) -> int:
        """PUTs a file or bytes to a pre-signed URL (see ``safe.upload_target``) with exactly ``headers`` and no
        FastProof token. The body of the answer is not read. Returns the HTTP status, or 0 when the store did not
        answer (not reachable from here)."""
        h = dict(headers)
        h["Content-Length"] = str(size)
        fh = None
        try:
            data: Any = body
            if path is not None:
                fh = open(path, "rb")
                data = fh
            return self._exchange(urllib.request.Request(url, data=data, headers=h, method="PUT"), timeout, read=False).status
        except (OSError, ValueError):
            return 0
        finally:
            if fh is not None:
                fh.close()


def _ndjson(items: Sequence[Dict[str, Any]]) -> bytes:
    return ("\n".join(json.dumps(i, ensure_ascii=False) for i in items) + "\n").encode("utf-8")


def _parse(raw: bytes) -> Any:
    if not raw:
        return None
    try:
        return json.loads(raw)
    except (ValueError, RecursionError):
        return raw.decode("utf-8", "replace")


__all__: List[str] = ["Api", "ApiError", "VERSION", "USER_AGENT", "backoff", "encode_header"]
