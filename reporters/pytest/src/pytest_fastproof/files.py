"""Files of the spool: private to this user, never through a link, never waiting on a special file."""

from __future__ import annotations

import os
import stat
from typing import BinaryIO, Optional, Tuple

_NOFOLLOW = getattr(os, "O_NOFOLLOW", 0)
_NONBLOCK = getattr(os, "O_NONBLOCK", 0)
_BINARY = getattr(os, "O_BINARY", 0)

#: The owner the file system gives to what this process creates; a network share may map it to another id.
_mapped_uid: Optional[int] = None


def _mine(st: os.stat_result) -> bool:
    return not hasattr(os, "geteuid") or st.st_uid in (os.geteuid(), _mapped_uid)


def is_private(st: os.stat_result) -> bool:
    """Owned by this user and not writable by others."""
    return _mine(st) and (not hasattr(os, "geteuid") or st.st_mode & 0o022 == 0)


def own_dir(path: str) -> Optional[os.stat_result]:
    """The state of a real directory (not a link) of this user or root; ``None`` for anything else."""
    try:
        st = os.lstat(path)
    except (OSError, ValueError):
        return None
    return st if stat.S_ISDIR(st.st_mode) and (_mine(st) or st.st_uid == 0) else None


def private_dir(path: str) -> None:
    """Creates a directory (and missing parents) that only this user can enter; an existing link is refused."""
    if not os.path.lexists(path):
        parent = os.path.dirname(path)
        if parent and parent != path and not os.path.isdir(parent):
            private_dir(parent)
        try:
            os.mkdir(path, 0o700)
        except FileExistsError:
            pass
    if not stat.S_ISDIR(os.lstat(path).st_mode):
        raise NotADirectoryError(f"{path} is a link, not a directory")


def new_private_dir(path: str) -> None:
    """Creates one new directory that only this user can enter; fails when the name exists."""
    global _mapped_uid
    private_dir(os.path.dirname(path))
    os.mkdir(path, 0o700)
    _mapped_uid = os.lstat(path).st_uid


def spool_root(path: str) -> None:
    """Creates the spool directory; a new one is ignored by git."""
    is_new = not os.path.lexists(path)
    private_dir(path)
    if is_new:
        try:
            fd = os.open(os.path.join(path, ".gitignore"), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "w") as f:
                f.write("*\n")
        except OSError:
            pass  # another process was first


def open_regular(path: str) -> BinaryIO:
    """Opens a regular file of this user or root for reading; ``OSError`` for anything else."""
    before = os.lstat(path)
    if not stat.S_ISREG(before.st_mode):
        raise OSError("not a regular file")
    fd = os.open(path, os.O_RDONLY | _NOFOLLOW | _NONBLOCK | _BINARY)
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode) or (st.st_ino, st.st_dev) != (before.st_ino, before.st_dev):
            raise OSError("not the checked file")
        if not (_mine(st) or st.st_uid == 0):
            raise OSError("the file belongs to another user")
        return os.fdopen(fd, "rb")
    except BaseException:
        os.close(fd)
        raise


def read_regular(path: str, limit: int) -> Tuple[str, os.stat_result]:
    """The text of a small regular file and its state; ``OSError`` above ``limit`` bytes."""
    with open_regular(path) as f:
        st = os.fstat(f.fileno())
        raw = f.read(limit + 1)
    if len(raw) > limit:
        raise OSError(f"larger than {limit} bytes")
    return raw.decode("utf-8", "replace"), st


def write_staged(root: str, directory: str, name: str, body: bytes) -> str:
    """Writes ``body`` to ``directory/name`` below the spool ``root`` once, private to this user; returns the path."""
    spool_root(root)
    private_dir(directory)
    if own_dir(directory) is None:
        raise OSError(f"{directory} belongs to another user")
    target = os.path.join(directory, name)
    if os.path.lexists(target):
        if not stat.S_ISREG(os.lstat(target).st_mode):
            raise OSError(f"{target} is not a regular file")
        return target
    tmp = f"{target}.{os.getpid()}.{os.urandom(8).hex()}.tmp"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | _NOFOLLOW | _BINARY, 0o600)
    with os.fdopen(fd, "wb") as f:
        f.write(body)
    os.replace(tmp, target)
    return target
