import { createReadStream, fstatSync } from 'node:fs';
import { stat } from 'node:fs/promises';
import { Readable } from 'node:stream';

import type { UploadTarget } from './safe';

/** Largest answer read from the server; its answers are small JSON documents. */
export const MAX_ANSWER_BYTES = 4 * 1024 * 1024;
const MAX_TIMER = 2 ** 31 - 1;

/** Outcome of one HTTP call; `status` is 0 when no response arrived. */
export interface HttpResult {
  status: number;
  body: unknown;
  retryAfterMs?: number;
  error?: string;
}

export function retryable(r: HttpResult): boolean {
  return r.status === 0 || r.status === 408 || r.status === 429 || r.status >= 500;
}

export function ok(r: HttpResult): boolean {
  return r.status >= 200 && r.status < 300;
}

function retryAfter(v: string | null): number | undefined {
  if (!v) return undefined;
  const n = Number(v);
  if (Number.isFinite(n)) return Math.min(Math.max(n, 0), 60) * 1000;
  const d = Date.parse(v);
  return Number.isFinite(d) ? Math.min(Math.max(d - Date.now(), 0), 60_000) : undefined;
}

export interface HttpOptions {
  url: string;
  token: string;
  timeoutMs: number;
  userAgent: string;
}

function why(e: unknown): string {
  const err = e as { name?: string; message?: string; cause?: { code?: string; message?: string } };
  return String(err.cause?.code ?? err.cause?.message ?? err.name ?? err.message ?? 'network error');
}

async function readLimited(res: Response): Promise<string> {
  if (!res.body) return '';
  const reader = res.body.getReader();
  const chunks: Uint8Array[] = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > MAX_ANSWER_BYTES) {
      await reader.cancel().catch(() => undefined);
      throw new Error('', { cause: { message: 'the answer is too large' } });
    }
    chunks.push(value);
  }
  return Buffer.concat(chunks).toString('utf8');
}

/**
 * A small fetch wrapper: bearer token, timeout, size limit, JSON or raw bodies, never throws. After `setDeadline`
 * no request and no pause between retries lasts longer than that moment.
 */
export class Http {
  private readonly base: string;
  private deadline = Infinity;
  private deadlineTimer: NodeJS.Timeout | undefined;
  private readonly pending = new Set<() => void>();

  constructor(private readonly o: HttpOptions) {
    this.base = o.url.replace(/\/+$/, '');
  }

  get server(): string {
    return this.base;
  }

  /** Ends every request and pause at `at` (milliseconds since the epoch); returns the earlier value. */
  setDeadline(at: number): number {
    const before = this.deadline;
    this.deadline = at;
    clearTimeout(this.deadlineTimer);
    this.deadlineTimer = undefined;
    if (at !== Infinity) {
      this.deadlineTimer = setTimeout(
        () => {
          for (const stop of [...this.pending]) stop();
        },
        Math.min(MAX_TIMER, Math.max(0, at - Date.now())),
      );
      this.deadlineTimer.unref();
    }
    return before;
  }

  /** Waits before a retry; `false` at once when the wait would pass the deadline. */
  async pause(ms: number): Promise<boolean> {
    if (Date.now() + ms >= this.deadline) return false;
    await new Promise<void>((resolve) => {
      const end = () => {
        clearTimeout(t);
        this.pending.delete(end);
        resolve();
      };
      const t = setTimeout(end, ms);
      this.pending.add(end);
    });
    return Date.now() < this.deadline;
  }

  /** Runs one exchange within `timeoutMs` and the deadline, the reading of the answer included. */
  private async limited(timeoutMs: number, fn: (signal: AbortSignal) => Promise<HttpResult>): Promise<HttpResult> {
    const left = Math.min(timeoutMs, this.deadline - Date.now(), MAX_TIMER);
    if (left <= 0) return { status: 0, body: undefined, error: 'the time for reporting is over' };
    const ctl = new AbortController();
    const stop = () => ctl.abort(new DOMException('timeout', 'TimeoutError'));
    const t = setTimeout(stop, left);
    this.pending.add(stop);
    try {
      return await fn(ctl.signal);
    } catch (e) {
      return { status: 0, body: undefined, error: why(e) };
    } finally {
      clearTimeout(t);
      this.pending.delete(stop);
    }
  }

  async request(
    method: string,
    path: string,
    body?: { json?: unknown; ndjson?: unknown[]; raw?: Buffer; file?: string; fd?: number; contentType?: string },
    headers: Record<string, string> = {},
    timeoutMs = this.o.timeoutMs,
  ): Promise<HttpResult> {
    const h: Record<string, string> = {
      accept: 'application/json',
      'user-agent': this.o.userAgent,
      ...headers,
    };
    if (this.o.token) h.authorization = `Bearer ${this.o.token}`;
    let payload: RequestInit['body'] | undefined;
    let duplex = false;
    if (body?.json !== undefined) {
      h['content-type'] = 'application/json';
      payload = JSON.stringify(body.json);
    } else if (body?.ndjson) {
      h['content-type'] = 'application/x-ndjson';
      payload = body.ndjson.map((l) => JSON.stringify(l)).join('\n') + '\n';
    } else if (body?.raw) {
      h['content-type'] = body.contentType ?? 'application/octet-stream';
      payload = new Uint8Array(body.raw.buffer, body.raw.byteOffset, body.raw.byteLength);
    } else if (body?.fd !== undefined) {
      h['content-type'] = body.contentType ?? 'application/octet-stream';
      try {
        h['content-length'] = String(fstatSync(body.fd).size);
      } catch (e) {
        return { status: -1, body: undefined, error: `cannot read the attachment: ${String(e)}` };
      }
      payload = Readable.toWeb(createReadStream('', { fd: body.fd, start: 0, autoClose: false })) as unknown as RequestInit['body'];
      duplex = true;
    } else if (body?.file) {
      h['content-type'] = body.contentType ?? 'application/octet-stream';
      try {
        h['content-length'] = String((await stat(body.file)).size);
      } catch (e) {
        return { status: -1, body: undefined, error: `cannot read ${body.file}: ${String(e)}` };
      }
      payload = Readable.toWeb(createReadStream(body.file)) as unknown as RequestInit['body'];
      duplex = true;
    }
    return this.limited(timeoutMs, async (signal) => {
      const init: RequestInit & { duplex?: 'half' } = {
        method,
        headers: h,
        body: payload,
        signal,
        // The token never follows a redirect (PROTOCOL): a 3xx is an answer, not a hop.
        redirect: 'manual',
      };
      if (duplex) init.duplex = 'half';
      const res = await fetch(this.base + path, init);
      const text = await readLimited(res);
      let parsed: unknown = undefined;
      if (text) {
        try {
          parsed = JSON.parse(text);
        } catch {
          parsed = text;
        }
      }
      const ra = retryAfter(res.headers.get('retry-after'));
      return ra === undefined ? { status: res.status, body: parsed } : { status: res.status, body: parsed, retryAfterMs: ra };
    });
  }

  /**
   * A PUT of a file or buffer to a pre-signed URL: no FastProof token, exactly the given headers, redirects not
   * followed (a 3xx is a failed PUT), the answer's body not read. Never throws; `status` 0 means the store did not
   * answer (not reachable from here).
   */
  async putPresigned(target: UploadTarget, body: { file?: string; raw?: Buffer }, size: number, timeoutMs: number): Promise<HttpResult> {
    return this.limited(timeoutMs, async (signal) => {
      const init: RequestInit & { duplex?: 'half' } = {
        method: 'PUT',
        headers: { ...target.headers, 'content-length': String(size) },
        redirect: 'manual',
        signal,
      };
      if (body.raw) init.body = new Uint8Array(body.raw.buffer, body.raw.byteOffset, body.raw.byteLength) as RequestInit['body'];
      else {
        init.body = Readable.toWeb(createReadStream(body.file!)) as unknown as RequestInit['body'];
        init.duplex = 'half';
      }
      const res = await fetch(target.url, init);
      await res.body?.cancel().catch(() => undefined);
      return { status: res.status, body: undefined };
    });
  }
}

/** Exponential backoff with full jitter, capped. */
export function backoffMs(attempt: number, baseMs = 250, capMs = 8000): number {
  const exp = Math.min(capMs, baseMs * 2 ** Math.min(attempt, 16));
  return Math.floor(exp / 2 + Math.random() * (exp / 2));
}
