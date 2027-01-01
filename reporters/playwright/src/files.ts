import {
  closeSync, constants, existsSync, fchmodSync, fstatSync, lstatSync, mkdirSync, openSync, readSync, readdirSync, writeFileSync, type Stats,
} from 'node:fs';
import { dirname, join } from 'node:path';

const NOFOLLOW = constants.O_NOFOLLOW ?? 0;
const NONBLOCK = constants.O_NONBLOCK ?? 0;

/** The owner the file system gives to what this process creates; a network share may map it to another id. */
let mappedUid: number | undefined;

function mine(st: Stats): boolean {
  const uid = process.geteuid?.();
  return uid === undefined || st.uid === uid || st.uid === mappedUid;
}

/** Who may own what is read from the spool: this user or root. Systems without user ids are not checked. */
function trustedOwner(st: Stats): boolean {
  return mine(st) || st.uid === 0;
}

/** Owned by this user and not writable by others. */
export function isPrivate(st: Stats): boolean {
  return mine(st) && (process.geteuid === undefined || (st.mode & 0o022) === 0);
}

/** The user id of the owner when `path` belongs to somebody else. */
export function otherOwner(path: string): number | undefined {
  try {
    const st = lstatSync(path);
    return mine(st) ? undefined : st.uid;
  } catch {
    return undefined;
  }
}

/** The state of a real directory (not a link) of this user or root; `undefined` for anything else. */
export function ownDir(path: string): Stats | undefined {
  try {
    const st = lstatSync(path);
    return st.isDirectory() && trustedOwner(st) ? st : undefined;
  } catch {
    return undefined;
  }
}

/** Creates a directory (and missing parents) that only this user can enter; an existing link is refused. */
export function privateDir(path: string): void {
  mkdirSync(path, { recursive: true, mode: 0o700 });
  if (!lstatSync(path).isDirectory()) throw new Error(`${path} is a link, not a directory`);
}

/** Creates one new directory that only this user can enter; fails when the name exists. */
export function newPrivateDir(path: string): void {
  privateDir(dirname(path));
  mkdirSync(path, { mode: 0o700 });
  mappedUid = lstatSync(path).uid;
}

/** What a session directory is called. */
const SESSION_NAME = /^\d{8}T\d{6}\d*-\d+-[0-9a-f]+$/;

export function ignoreInGit(root: string): void {
  try {
    writeFileSync(join(root, '.gitignore'), '*\n', { flag: 'wx', mode: 0o600 });
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code !== 'EEXIST') throw e;
  }
}

/**
 * Gives an existing spool directory of this user the private mode and its `.gitignore`. Returns what the user
 * should know when that is not possible. A directory with other content is left as it is.
 */
export function tightenRoot(path: string): string | undefined {
  try {
    const st = lstatSync(path);
    if (!st.isDirectory() || !process.geteuid || !mine(st)) return undefined;
    const open = (st.mode & 0o077) !== 0;
    const only = readdirSync(path).every(
      (n) => n === '.gitignore' || n === '.staging' || SESSION_NAME.test(n) || existsSync(join(path, n, 'meta.json')),
    );
    if (!only)
      return open
        ? `${path} also holds other files and keeps its access rights; give the spool a directory of its own (FASTPROOF_SPOOL_DIR)`
        : undefined;
    if (open) {
      const fd = openSync(path, constants.O_RDONLY | NOFOLLOW | (constants.O_DIRECTORY ?? 0));
      try {
        fchmodSync(fd, 0o700);
        if (fstatSync(fd).mode & 0o077) throw new Error('the file system keeps the access rights');
      } finally {
        closeSync(fd);
      }
    }
    ignoreInGit(path);
    return undefined;
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code === 'ENOENT') return undefined;
    return `cannot make ${path} private: ${(e as Error).message}; other users may be able to read saved results`;
  }
}

/** Opens a regular file of this user or root without following a link and without waiting on special files. */
export function openRegular(path: string): { fd: number; st: Stats } {
  const before = lstatSync(path);
  if (!before.isFile()) throw new Error('not a regular file');
  const fd = openSync(path, constants.O_RDONLY | NOFOLLOW | NONBLOCK);
  try {
    const st = fstatSync(fd);
    if (!st.isFile() || st.ino !== before.ino || st.dev !== before.dev) throw new Error('not the checked file');
    if (!trustedOwner(st)) throw new Error('the file belongs to another user');
    return { fd, st };
  } catch (e) {
    closeSync(fd);
    throw e;
  }
}

/** The text of a small regular file; throws for anything `openRegular` refuses and above `max` bytes. */
export function readRegular(path: string, max: number): { text: string; st: Stats } {
  const { fd, st } = openRegular(path);
  try {
    if (st.size > max) throw new Error(`larger than ${max} bytes`);
    const buf = Buffer.allocUnsafe(st.size);
    let n = 0;
    while (n < buf.length) {
      const r = readSync(fd, buf, n, buf.length - n, n);
      if (r === 0) break;
      n += r;
    }
    return { text: buf.toString('utf8', 0, n), st };
  } finally {
    closeSync(fd);
  }
}
