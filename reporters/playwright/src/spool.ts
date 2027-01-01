import {
  closeSync,
  constants,
  existsSync,
  fsyncSync,
  lstatSync,
  openSync,
  readSync,
  readdirSync,
  renameSync,
  rmSync,
  writeFileSync,
  writeSync,
} from 'node:fs';
import { createHash, randomBytes } from 'node:crypto';
import { hostname } from 'node:os';
import { join } from 'node:path';

import { Api, ApiError } from './api';
import { isPrivate, newPrivateDir, openRegular, ownDir, privateDir, readRegular } from './files';
import { printable } from './safe';
import type { LaunchStart, ReportResult } from './types';

/**
 * The offline spool (format in reporters/PROTOCOL.md):
 * `<root>/<session>/meta.json`, `results.ndjson`, `progress.json`, `blobs/<sha256>`.
 */
export const SPOOL_VERSION = 1;
export const BLOB_PREFIX = 'blob:';
const MAX_META_BYTES = 1024 * 1024;
const MAX_RESULTS_BYTES = 500 * 1024 * 1024;

/** A blob file name: exactly the lowercase hex SHA-256 of its content. */
export const BLOB_NAME = /^[0-9a-f]{64}$/;
/** The project key a session may name; anything else is never put into a request path. */
export const PROJECT_KEY = /^[a-z0-9][a-z0-9-]{1,62}$/;

export interface SpoolMeta {
  v: number;
  reporter: string;
  /** Hash of the server address the run was configured with; absent when there was none. */
  server?: string;
  project: string;
  launch: LaunchStart;
  createdAt: string;
  pid: number;
  host: string;
  /** Set when the run ended; `finish` tells whether the launch should be finished after the flush. */
  ended?: boolean;
  finish?: 'finished' | 'interrupted';
}

export interface SpoolBlob {
  sha256: string;
  name: string;
  contentType: string;
  size: number;
}

export interface SpoolEntry {
  v: number;
  result: ReportResult;
  blobs: SpoolBlob[];
}

/** Bytes below `p`; links are not followed. */
function dirSize(p: string): number {
  let total = 0;
  let entries: string[];
  try {
    entries = readdirSync(p);
  } catch {
    return 0;
  }
  for (const e of entries) {
    const f = join(p, e);
    try {
      const s = lstatSync(f);
      total += s.isDirectory() ? dirSize(f) : s.size;
    } catch {
      continue;
    }
  }
  return total;
}

/**
 * Writes `path` through a new temp file: an unpredictable name, created exclusively and never
 * through a link, so a link planted in a session (a restored cache, a shared spool) cannot make the
 * flush overwrite another file.
 */
function writeThroughTemp(path: string, write: (fd: number) => void): void {
  const tmp = `${path}.${process.pid}.${randomBytes(8).toString('hex')}.tmp`;
  const fd = openSync(tmp, constants.O_WRONLY | constants.O_CREAT | constants.O_EXCL | (constants.O_NOFOLLOW ?? 0), 0o600);
  try {
    try {
      write(fd);
    } finally {
      closeSync(fd);
    }
    renameSync(tmp, path);
  } catch (e) {
    rmSync(tmp, { force: true });
    throw e;
  }
}

export function writeAtomic(path: string, data: string): void {
  writeThroughTemp(path, (fd) => writeFileSync(fd, data));
}

function copyTo(fd: number, from: string): void {
  const src = openSync(from, constants.O_RDONLY | (constants.O_NONBLOCK ?? 0));
  try {
    const buf = Buffer.allocUnsafe(1 << 20);
    for (let n = readSync(src, buf, 0, buf.length, null); n > 0; n = readSync(src, buf, 0, buf.length, null))
      for (let w = 0; w < n; ) w += writeSync(fd, buf, w, n - w);
  } finally {
    closeSync(src);
  }
}

function ignoreInGit(root: string): void {
  try {
    writeFileSync(join(root, '.gitignore'), '*\n', { flag: 'wx', mode: 0o600 });
  } catch {
    /* another process was first */
  }
}

/** One reporter process's spool session; all writes respect a byte budget shared by the spool root. */
export class SpoolSession {
  readonly dir: string;
  private used: number;
  private opened = false;
  /** Why nothing could be written, for the log. */
  error: string | undefined;
  dropped = { results: 0, blobs: 0 };
  written = { results: 0, blobs: 0 };

  constructor(
    readonly root: string,
    readonly id: string,
    private readonly meta: SpoolMeta,
    private readonly maxBytes: number,
  ) {
    this.dir = join(root, id);
    this.used = dirSize(root);
  }

  private open(): boolean {
    if (this.opened) return true;
    try {
      const isNew = !existsSync(this.root);
      privateDir(this.root);
      if (isNew) ignoreInGit(this.root);
      newPrivateDir(this.dir);
      newPrivateDir(join(this.dir, 'blobs'));
      writeAtomic(join(this.dir, 'meta.json'), JSON.stringify(this.meta));
      this.opened = true;
    } catch (e) {
      this.error = (e as Error).message;
      return false;
    }
    return true;
  }

  /** The session directory is still the one this process made, not a link put in its place. */
  private intact(): boolean {
    return ownDir(this.dir) !== undefined && ownDir(join(this.dir, 'blobs')) !== undefined;
  }

  get exists(): boolean {
    return this.opened;
  }

  /**
   * Copies an attachment into the spool. `low` priority (attachments of passed tests) may use only half
   * of the budget, so failures keep room for their screenshots and traces.
   */
  addBlob(sha256: string, src: { path?: string; body?: Buffer }, size: number, low: boolean): boolean {
    if (!this.open()) return false;
    const target = join(this.dir, 'blobs', sha256);
    if (existsSync(target)) return true;
    const limit = low ? this.maxBytes / 2 : this.maxBytes;
    if (this.used + size > limit) {
      this.dropped.blobs++;
      return false;
    }
    try {
      if (!this.intact()) throw new Error('the session directory was replaced');
      const { path, body } = src;
      writeThroughTemp(target, (fd) => (path ? copyTo(fd, path) : writeFileSync(fd, body ?? Buffer.alloc(0))));
      this.used += size;
      this.written.blobs++;
      return true;
    } catch {
      this.dropped.blobs++;
      return false;
    }
  }

  append(entry: SpoolEntry): boolean {
    if (!this.open()) {
      this.dropped.results++;
      return false;
    }
    const line = JSON.stringify(entry) + '\n';
    const size = Buffer.byteLength(line);
    if (this.used + size > this.maxBytes) {
      this.dropped.results++;
      return false;
    }
    try {
      if (!this.intact()) throw new Error('the session directory was replaced');
      const fd = openSync(
        join(this.dir, 'results.ndjson'),
        constants.O_WRONLY | constants.O_APPEND | constants.O_CREAT | (constants.O_NOFOLLOW ?? 0) | (constants.O_NONBLOCK ?? 0),
        0o600,
      );
      try {
        writeFileSync(fd, line);
        fsyncSync(fd);
      } finally {
        closeSync(fd);
      }
      this.used += size;
      this.written.results++;
      return true;
    } catch {
      this.dropped.results++;
      return false;
    }
  }

  end(finish: 'finished' | 'interrupted' | undefined): void {
    if (!this.opened) return;
    this.meta.ended = true;
    if (finish) this.meta.finish = finish;
    try {
      if (this.intact()) writeAtomic(join(this.dir, 'meta.json'), JSON.stringify(this.meta));
    } catch {
      return;
    }
  }
}

function pidAlive(pid: number): boolean {
  if (!Number.isSafeInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return (e as NodeJS.ErrnoException).code === 'EPERM';
  }
}

export interface SessionInfo {
  id: string;
  dir: string;
  meta: SpoolMeta;
  /** The session belongs to this user and nobody else could write to it. */
  private: boolean;
}

function readMeta(dir: string): { meta: SpoolMeta; private: boolean } | undefined {
  const st = ownDir(dir);
  if (!st) return undefined;
  const file = readRegular(join(dir, 'meta.json'), MAX_META_BYTES);
  const meta = JSON.parse(file.text) as SpoolMeta;
  if (!meta || meta.v !== SPOOL_VERSION || typeof meta.project !== 'string') return undefined;
  if (!meta.launch || typeof meta.launch !== 'object' || typeof meta.launch.externalId !== 'string') return undefined;
  return { meta, private: isPrivate(st) && isPrivate(file.st) };
}

/**
 * Sessions that can be sent now: ended, or left by a process that is gone. Links, special files and the files of
 * other users are never read.
 */
export function listSessions(root: string, exclude?: string): SessionInfo[] {
  let names: string[];
  try {
    if (!lstatSync(root).isDirectory()) return [];
    names = readdirSync(root);
  } catch {
    return [];
  }
  const out: SessionInfo[] = [];
  for (const id of names.sort()) {
    if (id === exclude || id.startsWith('.')) continue;
    const dir = join(root, id);
    try {
      const found = readMeta(dir);
      if (!found) continue;
      const { meta } = found;
      const running = !meta.ended && meta.host === hostname() && meta.pid !== process.pid && pidAlive(meta.pid);
      if (!running) out.push({ id, dir, meta, private: found.private });
    } catch {
      continue;
    }
  }
  return out;
}

export interface FlushOutcome {
  sessions: number;
  results: number;
  failed: number;
  remaining: number;
  errors: string[];
  /** Sessions of the project left alone because this user did not record them for this server. */
  skipped: number;
}

/** How many of `total` lines were sent before. */
function readProgress(dir: string, total: number): number {
  try {
    const n = Number((JSON.parse(readRegular(join(dir, 'progress.json'), 4096).text) as { lines?: unknown }).lines);
    return Number.isSafeInteger(n) ? Math.min(Math.max(n, 0), total) : 0;
  } catch {
    return 0;
  }
}

function replaceBlobIds(r: ReportResult, ids: Map<string, string>): boolean {
  let complete = true;
  const fix = (list: { id: string }[] | undefined) => {
    if (!list) return list;
    return list.filter((a) => {
      if (!a.id.startsWith(BLOB_PREFIX)) return true;
      const id = ids.get(a.id.slice(BLOB_PREFIX.length));
      if (id) a.id = id;
      else complete = false;
      return Boolean(id);
    });
  };
  const walk = (s: { attachments?: { id: string }[]; steps?: unknown[] }) => {
    s.attachments = fix(s.attachments);
    for (const c of (s.steps ?? []) as { attachments?: { id: string }[]; steps?: unknown[] }[]) walk(c);
  };
  walk(r as unknown as { attachments?: { id: string }[]; steps?: unknown[] });
  return complete;
}

/**
 * Opens `blobs/<name>` for sending: the name must be 64 lowercase hex characters, the entry must be a regular
 * file that is not a link, and the content of the opened descriptor must hash to the name. The caller sends that
 * same descriptor and closes it. Returns undefined (nothing left open) for anything else.
 */
export function openVerifiedBlob(dir: string, name: string): number | undefined {
  if (typeof name !== 'string' || !BLOB_NAME.test(name)) return undefined;
  let fd: number | undefined;
  try {
    if (!ownDir(join(dir, 'blobs'))) return undefined;
    fd = openRegular(join(dir, 'blobs', name)).fd;
    const h = createHash('sha256');
    const buf = Buffer.allocUnsafe(1 << 20);
    for (let pos = 0; ; ) {
      const n = readSync(fd, buf, 0, buf.length, pos);
      if (n === 0) break;
      h.update(buf.subarray(0, n));
      pos += n;
    }
    if (h.digest('hex') !== name) throw new Error('hash mismatch');
    return fd;
  } catch {
    if (fd !== undefined) {
      try {
        closeSync(fd);
      } catch {
        /* already closed */
      }
    }
    return undefined;
  }
}

/**
 * Sends spooled sessions: resolves each launch by its external id, uploads blobs once per hash, posts
 * results in batches (idempotent by client id), finishes the launch when the run asked for it, and
 * deletes the session. Stops at `deadline` and resumes from `progress.json` next time. With `server` (see
 * `serverId`) only sessions that this user recorded for that server are sent, the rule for sending without being
 * asked; `own` is the session of this process.
 */
export async function flushSpool(
  api: Api,
  root: string,
  o: { exclude?: string; deadline?: number; project?: string; batch?: number; server?: string; own?: string } = {},
): Promise<FlushOutcome> {
  const out: FlushOutcome = { sessions: 0, results: 0, failed: 0, remaining: 0, errors: [], skipped: 0 };
  const batchSize = o.batch ?? 200;
  const late = () => o.deadline !== undefined && Date.now() > o.deadline;
  for (const s of listSessions(root, o.exclude)) {
    if (o.project && s.meta.project !== o.project) continue;
    if (typeof s.meta.project !== 'string' || !PROJECT_KEY.test(s.meta.project)) {
      out.errors.push(`session ${s.id} skipped: invalid project key`);
      continue;
    }
    const strict = o.server !== undefined && s.id !== o.own;
    if (strict && !(s.private && s.meta.server === o.server)) {
      out.skipped++;
      continue;
    }
    let lines: string[] = [];
    try {
      const file = readRegular(join(s.dir, 'results.ndjson'), MAX_RESULTS_BYTES);
      if (strict && !isPrivate(file.st)) {
        out.skipped++;
        continue;
      }
      lines = file.text.split('\n').filter(Boolean);
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== 'ENOENT') {
        out.errors.push(`session ${s.id} skipped: results.ndjson: ${(e as Error).message}`);
        continue;
      }
    }
    let done = readProgress(s.dir, lines.length);
    if (late()) {
      out.remaining += lines.length - done;
      continue;
    }
    try {
      const launch = await api.startLaunch(s.meta.launch, 2);
      const blobIds = new Map<string, string>();
      const bad = new Set<string>();
      while (done < lines.length && !late()) {
        const chunk = lines.slice(done, done + batchSize);
        const results: ReportResult[] = [];
        for (const l of chunk) {
          let e: SpoolEntry;
          try {
            e = JSON.parse(l) as SpoolEntry;
          } catch {
            out.failed++;
            continue;
          }
          for (const b of Array.isArray(e.blobs) ? e.blobs : []) {
            if (blobIds.has(b.sha256) || bad.has(String(b.sha256))) continue;
            const fd = openVerifiedBlob(s.dir, b.sha256);
            if (fd === undefined) {
              if (typeof b.sha256 === 'string' && BLOB_NAME.test(b.sha256) && !bad.has(b.sha256)) {
                bad.add(b.sha256);
                out.errors.push(`attachment ${b.sha256.slice(0, 12)} in ${s.id} skipped: missing, not a regular file or content differs`);
              } else if (!bad.has(String(b.sha256))) {
                bad.add(String(b.sha256));
                out.errors.push(`attachment in ${s.id} skipped: invalid name`);
              }
              continue;
            }
            try {
              const r = await api.uploadAttachment(launch.id, { fd, name: b.name, contentType: b.contentType }, 2);
              blobIds.set(b.sha256, r.id);
            } finally {
              closeSync(fd);
            }
          }
          replaceBlobIds(e.result, blobIds);
          results.push(e.result);
        }
        if (results.length) {
          const sum = await api.postResults(launch.id, results, 2);
          out.results += sum.accepted + sum.duplicates;
          out.failed += sum.rejected.length;
          for (const r of sum.rejected.slice(0, 3)) out.errors.push(r.message);
        }
        done += chunk.length;
        writeAtomic(join(s.dir, 'progress.json'), JSON.stringify({ lines: done }));
      }
      if (done >= lines.length) {
        if (s.meta.ended && (s.meta.finish === 'finished' || s.meta.finish === 'interrupted'))
          await api.finishLaunch(launch.id, s.meta.finish, 2);
        if (s.meta.ended || s.meta.pid !== process.pid) rmSync(s.dir, { recursive: true, force: true });
        out.sessions++;
      } else {
        out.remaining += lines.length - done;
      }
    } catch (e) {
      out.remaining += lines.length - done;
      out.errors.push(e instanceof ApiError || e instanceof Error ? e.message : String(e));
      if (e instanceof ApiError && !e.fatal) break;
    }
  }
  return out;
}
