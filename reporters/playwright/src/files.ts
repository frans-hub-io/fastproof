import { closeSync, constants, fstatSync, lstatSync, mkdirSync, openSync, readSync, type Stats } from 'node:fs';
import { dirname } from 'node:path';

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
