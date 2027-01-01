"""Checks for what comes from the server or the environment: log lines, addresses, direct upload targets."""

from __future__ import annotations

import hashlib
import hmac
import ipaddress
import re
from typing import Any, Dict, Optional, Tuple
from urllib.parse import urlsplit

#: Longest line printed to the CI log.
MAX_LINE = 2000

_CONTROL = re.compile("[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]+")
_AZURE_TEAMCITY = re.compile(r"##(?=\[|vso|teamcity)", re.I)
_GITHUB = re.compile(
    r"::(?=(?:error|warning|notice|debug|group|endgroup|echo|add-mask|add-matcher|remove-matcher|add-path|set-env"
    r"|set-output|save-state|stop-commands)\b)",
    re.I,
)
_LEADING = re.compile(r"^\s*::")
_SECTION = re.compile(r"section_(start|end):", re.I)


def printable(v: Any, limit: int = MAX_LINE) -> str:
    """Text for one line of the CI log: no control or direction characters, and nothing that GitHub, GitLab,
    Azure Pipelines or TeamCity read as a command."""
    s = _CONTROL.sub(" ", str(v)[: limit * 4])
    s = _GITHUB.sub(": :", _AZURE_TEAMCITY.sub("# #", s))
    s = _SECTION.sub(r"section_\1 :", _LEADING.sub(": :", s))
    return s if len(s) <= limit else s[:limit] + "…"


_ADDRESS = re.compile(r"\s*([A-Za-z][A-Za-z0-9+.-]*://)([^/?#]*)([^?#]*)")


def clean_url(v: Optional[str]) -> Optional[str]:
    """An address without user info, query and fragment; other text (``git@host:path``) stays as it is."""
    if v is None:
        return None
    m = _ADDRESS.match(v)
    if m:
        return m.group(1) + m.group(2).rpartition("@")[2] + m.group(3)
    return re.sub(r"^\s*[^/@\s]*:[^/@]*@", "", v)


def server_id(url: str) -> str:
    """The server a spool session was recorded for: a hash, because the spool holds no address."""
    text = url.strip()
    m = re.match(r"([A-Za-z][A-Za-z0-9+.-]*)://([^/?#]*)(.*)$", text.rstrip("/"), re.S)
    if m:
        scheme, host = m.group(1).lower(), m.group(2).rpartition("@")[2].lower()
        port = {"https": ":443", "http": ":80"}.get(scheme)
        if port and host.endswith(port):
            host = host[: -len(port)]
        text = f"{scheme}://{host}{m.group(3)}"
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def session_mac(token: str, server: str, project: Any, session_id: str, external_id: Any) -> str:
    """Ties a spool session to the token of the run that recorded it; empty without a token."""
    if not token:
        return ""
    text = "\n".join(["fastproof-spool-1", server, str(project), session_id, str(external_id)])
    return hmac.new(token.encode("utf-8"), text.encode("utf-8", "replace"), hashlib.sha256).hexdigest()


def plain_http_warning(url: str, token: str) -> Optional[str]:
    """A warning for a token that would travel over plain ``http://`` to another machine."""
    try:
        u = urlsplit(url)
        host = (u.hostname or "").lower()
    except ValueError:
        return None
    if not token or u.scheme.lower() != "http" or host == "localhost" or host.endswith(".localhost"):
        return None
    try:
        if ipaddress.ip_address(host).is_loopback:
            return None
    except ValueError:
        pass
    return "FASTPROOF_URL starts with http://: the API token and the results are sent unencrypted; use https://"


_TARGET_HEADER = re.compile(r"(?:content-type|content-md5|x-amz-[a-z0-9-]{1,100})")
_TARGET_VALUE = re.compile(r"[\x20-\x7e]{0,2048}")


def upload_target(server: str, url: Any, headers: Any) -> Optional[Tuple[str, Dict[str, str]]]:
    """The address and headers of a direct upload when they are usable: ``https://`` (or ``http://`` when the
    server itself is configured with it), no user info, and only the headers a signed S3 request needs."""
    if not isinstance(url, str) or not re.fullmatch(r"[\x21-\x7e]{1,16384}", url):
        return None
    try:
        u = urlsplit(url)
        u.port  # a port that is not a number raises ValueError
    except ValueError:
        return None
    plain = u.scheme == "http" and server.strip().lower().startswith("http:")
    if not (u.scheme == "https" or plain) or not u.hostname or "@" in u.netloc:
        return None
    if headers is None:
        headers = {}
    if not isinstance(headers, dict):
        return None
    out: Dict[str, str] = {}
    for k, v in headers.items():
        name = str(k).lower()
        if not _TARGET_HEADER.fullmatch(name) or not isinstance(v, str) or not _TARGET_VALUE.fullmatch(v):
            return None
        out[name] = v
    return url, out
