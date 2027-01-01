"""Files of the spool: private to this user, never through a link, never waiting on a special file."""

from __future__ import annotations

import os
import re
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


def other_owner(path: str) -> Optional[int]:
    """The user id of the owner when ``path`` belongs to somebody else."""
    try:
        st = os.lstat(path)
    except (OSError, ValueError):
        return None
    return None if _mine(st) else st.st_uid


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
            _ignore_in_git(path)
        except OSError:
            pass


#: What a session directory is called.
SESSION_NAME = re.compile(r"\d{8}T\d{6}\d*-\d+-[0-9a-f]+")


def _only_spool(path: str) -> bool:
    return all(
        n in (".gitignore", ".staging") or SESSION_NAME.fullmatch(n) or os.path.lexists(os.path.join(path, n, "meta.json"))
        for n in os.listdir(path)
    )


def tighten_root(path: str) -> Optional[str]:
    """Gives an existing spool directory of this user the private mode and its ``.gitignore``. Returns what the user
    should know when that is not possible. A directory with other content is left as it is."""
    try:
        st = os.lstat(path)
        if not stat.S_ISDIR(st.st_mode) or not hasattr(os, "geteuid") or not _mine(st):
            return None
        if not _only_spool(path):
            if st.st_mode & 0o077 == 0:
                return None
            return f"{path} also holds other files and keeps its access rights; give the spool a directory of its own (FASTPROOF_SPOOL_DIR)"
        if st.st_mode & 0o077:
            fd = os.open(path, os.O_RDONLY | _NOFOLLOW | getattr(os, "O_DIRECTORY", 0))
            try:
                os.fchmod(fd, 0o700)
                st = os.fstat(fd)
            finally:
                os.close(fd)
            if st.st_mode & 0o077:
                raise OSError("the file system keeps the access rights")
        _ignore_in_git(path)
    except FileNotFoundError:
        return None
    except OSError as e:
        return f"cannot make {path} private: {e}; other users may be able to read saved results"
    return None


def _ignore_in_git(path: str) -> None:
    try:
        fd = os.open(os.path.join(path, ".gitignore"), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    except FileExistsError:
        return
    with os.fdopen(fd, "w") as f:
        f.write("*\n")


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
        raw = f.read(limit + 1) if st.st_size <= limit else b""
    if st.st_size > limit or len(raw) > limit:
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
