"""The offline spool (format in reporters/PROTOCOL.md), shared with the Playwright reporter:
``<root>/<session>/meta.json``, ``results.ndjson``, ``progress.json``, ``blobs/<sha256>``."""

from __future__ import annotations

import hashlib
import json
import os
import re
import secrets
import shutil
import socket
import time
from typing import Any, BinaryIO, Dict, List, Optional

from .api import Api, ApiError
from .files import is_private, new_private_dir, open_regular, own_dir, read_regular, spool_root

SPOOL_VERSION = 1
BLOB_PREFIX = "blob:"
MAX_META_BYTES = 1024 * 1024
MAX_RESULTS_BYTES = 500 * 1024 * 1024


def dir_size(path: str) -> int:
    total = 0
    for root, _dirs, files in os.walk(path):
        for f in files:
            try:
                total += os.lstat(os.path.join(root, f)).st_size
            except OSError:
                continue
    return total


def _new_temp(path: str) -> "tuple[str, int]":
    """A new temp file next to ``path``: an unpredictable name, created exclusively and never
    through a link, so a link planted in a session cannot redirect the write to another file."""
    tmp = f"{path}.{os.getpid()}.{secrets.token_hex(8)}.tmp"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_BINARY", 0)
    return tmp, os.open(tmp, flags, 0o600)


def _write_atomic(path: str, data: str) -> None:
    tmp, fd = _new_temp(path)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write(data)
        os.replace(tmp, path)
    except BaseException:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise


class SpoolSession:
    """One reporter process's session; all writes respect a byte budget shared by the spool root."""

    def __init__(self, root: str, session_id: str, meta: Dict[str, Any], max_bytes: int) -> None:
        self.root = root
        self.id = session_id
        self.dir = os.path.join(root, session_id)
        self.meta = meta
        self.max_bytes = max_bytes
        self.used = dir_size(root) if os.path.isdir(root) else 0
        self.opened = False
        #: Why nothing could be written, for the log.
        self.error = ""
        self.dropped = {"results": 0, "blobs": 0}
        self.written = {"results": 0, "blobs": 0}

    def _open(self) -> bool:
        if self.opened:
            return True
        try:
            spool_root(self.root)
            new_private_dir(self.dir)
            new_private_dir(os.path.join(self.dir, "blobs"))
            _write_atomic(os.path.join(self.dir, "meta.json"), json.dumps(self.meta))
            self.opened = True
        except OSError as e:
            self.error = str(e)
            return False
        return True

    def _intact(self) -> bool:
        """The session directory is still the one this process made, not a link put in its place."""
        return own_dir(self.dir) is not None and own_dir(os.path.join(self.dir, "blobs")) is not None

    def add_blob(self, sha256: str, size: int, low: bool, path: Optional[str] = None, body: Optional[bytes] = None) -> bool:
        """Copies an attachment in. ``low`` priority (passed tests) may use only half of the budget."""
        if not self._open():
            return False
        target = os.path.join(self.dir, "blobs", sha256)
        if os.path.exists(target):
            return True
        limit = self.max_bytes / 2 if low else self.max_bytes
        if self.used + size > limit:
            self.dropped["blobs"] += 1
            return False
        tmp = None
        try:
            if not self._intact():
                raise OSError("the session directory was replaced")
            tmp, fd = _new_temp(target)
            with os.fdopen(fd, "wb") as f:
                if path is not None:
                    with open(path, "rb") as src:
                        shutil.copyfileobj(src, f)
                else:
                    f.write(body or b"")
            os.replace(tmp, target)
        except OSError:
            if tmp is not None:
                try:
                    os.unlink(tmp)
                except OSError:
                    pass
            self.dropped["blobs"] += 1
            return False
        self.used += size
        self.written["blobs"] += 1
        return True

    def append(self, entry: Dict[str, Any]) -> bool:
        if not self._open():
            self.dropped["results"] += 1
            return False
        line = (json.dumps(entry, ensure_ascii=False) + "\n").encode("utf-8")
        if self.used + len(line) > self.max_bytes:
            self.dropped["results"] += 1
            return False
        try:
            if not self._intact():
                raise OSError("the session directory was replaced")
            flags = os.O_WRONLY | os.O_APPEND | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
            fd = os.open(os.path.join(self.dir, "results.ndjson"), flags, 0o600)
            try:
                rest = memoryview(line)
                while rest:
                    rest = rest[os.write(fd, rest) :]
                os.fsync(fd)
            finally:
                os.close(fd)
        except OSError:
            self.dropped["results"] += 1
            return False
        self.used += len(line)
        self.written["results"] += 1
        return True

    def end(self, finish: Optional[str]) -> None:
        if not self.opened:
            return
        self.meta["ended"] = True
        if finish:
            self.meta["finish"] = finish
        try:
            if self._intact():
                _write_atomic(os.path.join(self.dir, "meta.json"), json.dumps(self.meta))
        except OSError:
            pass


def _pid_alive(pid: Any) -> bool:
    if not isinstance(pid, int) or not 0 < pid < 2**31:
        return False
    try:
        os.kill(pid, 0)
        return True
    except PermissionError:
        return True
    except OSError:
        return False


def _read_meta(d: str) -> Optional[Dict[str, Any]]:
    """``meta`` of a well-formed session and ``private``: it is this user's and nobody else could write to it."""
    st = own_dir(d)
    if st is None:
        return None
    try:
        text, file_st = read_regular(os.path.join(d, "meta.json"), MAX_META_BYTES)
        meta = json.loads(text)
    except (OSError, ValueError, RecursionError):
        return None
    if not isinstance(meta, dict) or meta.get("v") != SPOOL_VERSION or not isinstance(meta.get("project"), str):
        return None
    launch = meta.get("launch")
    if not isinstance(launch, dict) or not isinstance(launch.get("externalId"), str):
        return None
    return {"meta": meta, "private": is_private(st) and is_private(file_st)}


def list_sessions(root: str, exclude: Optional[str] = None) -> List[Dict[str, Any]]:
    """Sessions that can be sent now: ended, or left by a process that is gone. Links, special files and the files
    of other users are never read."""
    if os.path.islink(root):
        return []
    try:
        names = sorted(os.listdir(root))
    except OSError:
        return []
    out = []
    for name in names:
        if name == exclude or name.startswith("."):
            continue
        d = os.path.join(root, name)
        found = _read_meta(d)
        if found is None:
            continue
        meta = found["meta"]
        running = (
            not meta.get("ended")
            and meta.get("host") == socket.gethostname()
            and meta.get("pid") != os.getpid()
            and _pid_alive(meta.get("pid"))
        )
        if not running:
            out.append({"id": name, "dir": d, "meta": meta, "private": found["private"]})
    return out


def _replace_blob_ids(node: Dict[str, Any], ids: Dict[str, str]) -> None:
    atts = node.get("attachments")
    if atts:
        kept = []
        for a in atts:
            aid = a.get("id", "")
            if aid.startswith(BLOB_PREFIX):
                real = ids.get(aid[len(BLOB_PREFIX) :])
                if not real:
                    continue
                a["id"] = real
            kept.append(a)
        node["attachments"] = kept
    for s in node.get("steps") or []:
        _replace_blob_ids(s, ids)


BLOB_NAME = re.compile(r"[0-9a-f]{64}")
PROJECT_KEY = re.compile(r"[a-z0-9][a-z0-9-]{1,62}")


def open_verified_blob(session_dir: str, name: Any) -> Optional[BinaryIO]:
    """Opens ``blobs/<name>`` for sending, or returns None. The name must be 64 lowercase hex characters, the
    entry a regular file that is not a link, and the content of the opened descriptor must hash to the name. The
    caller sends that same open file and closes it."""
    if not isinstance(name, str) or not BLOB_NAME.fullmatch(name):
        return None
    blobs = os.path.join(session_dir, "blobs")
    try:
        if own_dir(blobs) is None:
            return None
        fh = open_regular(os.path.join(blobs, name))
    except OSError:
        return None
    h = hashlib.sha256()
    try:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    except OSError:
        fh.close()
        return None
    if h.hexdigest() != name:
        fh.close()
        return None
    fh.seek(0)
    return fh


def _progress(d: str, total: int) -> int:
    """How many of ``total`` lines were sent before."""
    try:
        n = json.loads(read_regular(os.path.join(d, "progress.json"), 4096)[0])["lines"]
    except (OSError, ValueError, RecursionError, KeyError, TypeError):
        return 0
    return min(max(n, 0), total) if isinstance(n, int) else 0


def flush_spool(
    api: Api, root: str, exclude: Optional[str] = None, deadline: Optional[float] = None,
    project: Optional[str] = None, batch: int = 200, server: Optional[str] = None, own: Optional[str] = None,
) -> Dict[str, Any]:
    """Sends spooled sessions: resolves each launch by external id, uploads blobs once per hash, posts results
    (idempotent by client id), finishes the launch when asked, deletes the session. Resumable. With ``server`` (see
    ``safe.server_id``) only sessions that this user recorded for that server are sent, the rule for sending without
    being asked; the others are counted in ``skipped``. ``own`` is the session of this process."""
    out: Dict[str, Any] = {"sessions": 0, "results": 0, "failed": 0, "remaining": 0, "errors": [], "skipped": 0}

    def late() -> bool:
        return deadline is not None and time.time() > deadline

    for s in list_sessions(root, exclude):
        meta = s["meta"]
        if project and meta.get("project") != project:
            continue
        if not isinstance(meta.get("project"), str) or not PROJECT_KEY.fullmatch(meta["project"]):
            out["errors"].append(f"session {s['id']} skipped: invalid project key")
            continue
        strict = server is not None and s["id"] != own
        if strict and not (s["private"] and meta.get("server") == server):
            out["skipped"] += 1
            continue
        lines: List[str] = []
        try:
            text, st = read_regular(os.path.join(s["dir"], "results.ndjson"), MAX_RESULTS_BYTES)
            if strict and not is_private(st):
                out["skipped"] += 1
                continue
            lines = [ln for ln in text.split("\n") if ln.strip()]
        except FileNotFoundError:
            pass
        except OSError as e:
            out["errors"].append(f"session {s['id']} skipped: results.ndjson: {e}")
            continue
        done = _progress(s["dir"], len(lines))
        if late():
            out["remaining"] += len(lines) - done
            continue
        try:
            launch = api.start_launch(meta["launch"], retries=2)
            blob_ids: Dict[str, str] = {}
            bad: set = set()
            while done < len(lines) and not late():
                chunk = lines[done : done + batch]
                results = []
                for ln in chunk:
                    try:
                        e = json.loads(ln)
                    except (ValueError, RecursionError):
                        e = None
                    if not isinstance(e, dict) or not isinstance(e.get("result"), dict):
                        out["failed"] += 1
                        continue
                    for b in e.get("blobs") or []:
                        sha = b["sha256"]
                        if sha in blob_ids or str(sha) in bad:
                            continue
                        fh = open_verified_blob(s["dir"], sha)
                        if fh is None:
                            bad.add(str(sha))
                            out["errors"].append(
                                f"attachment in {s['id']} skipped: invalid name, missing, not a regular file or content differs"
                            )
                            continue
                        try:
                            r = api.upload_attachment(launch["id"], b["name"], b["contentType"], fileobj=fh, retries=2)
                        finally:
                            fh.close()
                        blob_ids[sha] = r["id"]
                    _replace_blob_ids(e["result"], blob_ids)
                    results.append(e["result"])
                if results:
                    summary = api.post_results(launch["id"], results, retries=2)
                    out["results"] += summary["accepted"] + summary["duplicates"]
                    out["failed"] += len(summary["rejected"])
                    out["errors"].extend(r.get("message", "") for r in summary["rejected"][:3])
                done += len(chunk)
                _write_atomic(os.path.join(s["dir"], "progress.json"), json.dumps({"lines": done}))
            if done >= len(lines):
                if meta.get("ended") and meta.get("finish") in ("finished", "interrupted"):
                    api.finish_launch(launch["id"], meta["finish"], retries=2)
                if meta.get("ended") or meta.get("pid") != os.getpid():
                    shutil.rmtree(s["dir"], ignore_errors=True)
                out["sessions"] += 1
            else:
                out["remaining"] += len(lines) - done
        except ApiError as e:
            out["remaining"] += len(lines) - done
            out["errors"].append(str(e))
            if not e.fatal:
                break
        except Exception as e:  # a session of another shape must not stop the others
            out["remaining"] += len(lines) - done
            out["errors"].append(str(e))
    return out
