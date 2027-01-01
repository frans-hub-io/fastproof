import { fstatSync, statSync } from 'node:fs';

import { Http, type HttpResult, backoffMs, ok, retryable } from './http';
import { printable } from './safe';
import type { IngestSummary, Launch, LaunchStart, LogLine, ReportResult } from './types';

/** One answer of `POST .../attachments/direct`. */
export interface DirectTarget {
  sha256: string;
  status: 'exists' | 'upload' | 'refused';
  id?: string;
  uploadId?: string;
  url?: string;
  headers?: Record<string, string>;
  code?: string;
}

export const VERSION = '0.1.0';
export const USER_AGENT = `fastproof-playwright/${VERSION}`;

/** A failed call; `fatal` means retrying the same request cannot help (4xx other than 408/429). */
export class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly fatal: boolean,
  ) {
    super(message);
  }
}

function describe(r: HttpResult): string {
  if (r.status === 0) return `server unreachable (${r.error ?? 'network error'})`;
  if (r.status < 0) return r.error ?? 'local error';
  const message = (r.body as { message?: unknown } | null | undefined)?.message;
  return printable(`HTTP ${r.status}${typeof message === 'string' && message ? `: ${message}` : ''}`, 500);
}

function count(v: unknown): number {
  return typeof v === 'number' && Number.isSafeInteger(v) && v >= 0 ? v : 0;
}

/** The ingest summary with only the expected types, whatever the server answered. */
function summary(body: unknown): IngestSummary {
  const s = (body ?? {}) as { accepted?: unknown; duplicates?: unknown; rejected?: unknown };
  const rejected = (Array.isArray(s.rejected) ? s.rejected : []).map((r: { index?: unknown; message?: unknown } | null) => ({
    index: typeof r?.index === 'number' ? r.index : -1,
    message: printable(typeof r?.message === 'string' ? r.message : 'no reason given', 500),
  }));
  return { accepted: count(s.accepted), duplicates: count(s.duplicates), rejected };
}

/** Time for sending `size` bytes: two minutes, and one second more for each 512 KiB. */
export function attachmentTimeoutMs(size: number): number {
  return 120_000 + Math.floor(size / 524.288);
}

/** Typed calls of the FastProof API with bounded retries. */
export class Api {
  readonly http: Http;

  constructor(
    url: string,
    token: string,
    readonly project: string,
    timeoutMs = 15_000,
    readonly retries = 4,
    userAgent = USER_AGENT,
  ) {
    this.http = new Http({ url, token, timeoutMs, userAgent });
  }

  private base(launchId?: string): string {
    const p = `/api/v1/projects/${encodeURIComponent(this.project)}`;
    return launchId ? `${p}/launches/${encodeURIComponent(launchId)}` : p;
  }

  /** Retries network errors, 408, 429 and 5xx with backoff; other failures throw at once. */
  async call(fn: () => Promise<HttpResult>, retries = this.retries): Promise<HttpResult> {
    let last: HttpResult = { status: 0, body: undefined };
    for (let i = 0; i <= retries; i++) {
      last = await fn();
      if (ok(last)) return last;
      if (!retryable(last)) throw new ApiError(describe(last), last.status, true);
      if (i < retries && !(await this.http.pause(last.retryAfterMs ?? backoffMs(i)))) break;
    }
    throw new ApiError(describe(last), last.status, false);
  }

  async startLaunch(start: LaunchStart, retries?: number): Promise<Launch> {
    const r = await this.call(() => this.http.request('POST', `${this.base()}/launches`, { json: start }), retries);
    const l = r.body as Launch;
    if (!l || typeof l.id !== 'string') throw new ApiError('unexpected launch response', r.status, true);
    if (typeof l.number !== 'number') delete (l as { number?: unknown }).number;
    return l;
  }

  async postResults(launchId: string, results: ReportResult[], retries?: number): Promise<IngestSummary> {
    const r = await this.call(
      () => this.http.request('POST', `${this.base(launchId)}/results`, { ndjson: results }),
      retries,
    );
    return summary(r.body);
  }

  /** `undefined` when the server has no logs endpoint (404/405). */
  async postLogs(launchId: string, lines: LogLine[], retries?: number): Promise<'ok' | 'unsupported'> {
    try {
      await this.call(() => this.http.request('POST', `${this.base(launchId)}/logs`, { ndjson: lines }), retries);
      return 'ok';
    } catch (e) {
      if (e instanceof ApiError && (e.status === 404 || e.status === 405 || e.status === 501)) return 'unsupported';
      throw e;
    }
  }

  async uploadAttachment(
    launchId: string,
    a: { path?: string; fd?: number; body?: Buffer; name: string; contentType: string },
    retries?: number,
  ): Promise<{ id: string; sha256: string; size: number }> {
    const headers = { 'x-fastproof-attachment-name': encodeHeader(a.name) };
    const contentType = /^[\x20-\x7e]+$/.test(a.contentType) ? a.contentType : 'application/octet-stream';
    let size = a.body?.length ?? 0;
    try {
      if (a.fd !== undefined) size = fstatSync(a.fd).size;
      else if (a.path) size = statSync(a.path).size;
    } catch {
      /* the request reports it */
    }
    const r = await this.call(
      () =>
        this.http.request(
          'POST',
          `${this.base(launchId)}/attachments`,
          a.fd !== undefined
            ? { fd: a.fd, contentType }
            : a.path
              ? { file: a.path, contentType }
              : { raw: a.body ?? Buffer.alloc(0), contentType },
          headers,
          attachmentTimeoutMs(size),
        ),
      retries,
    );
    const b = r.body as { id?: string; sha256?: string; size?: number };
    if (!b || typeof b.id !== 'string') throw new ApiError('unexpected attachment response', r.status, true);
    return { id: b.id, sha256: b.sha256 ?? '', size: b.size ?? 0 };
  }

  /**
   * Asks for a pre-signed URL for one attachment (`POST .../attachments/direct`). Throws `ApiError` with status
   * 404, 405 or 501 when the server has no direct uploads.
   */
  async directUpload(
    launchId: string,
    a: { sha256: string; size: number; name: string; contentType: string },
    retries?: number,
  ): Promise<DirectTarget> {
    const r = await this.call(
      () =>
        this.http.request('POST', `${this.base(launchId)}/attachments/direct`, {
          json: { items: [{ sha256: a.sha256, size: a.size, name: a.name, contentType: a.contentType }] },
        }),
      retries,
    );
    const t = (r.body as { items?: DirectTarget[] } | undefined)?.items?.[0];
    if (!t || typeof t.status !== 'string') throw new ApiError('unexpected direct upload response', r.status, true);
    return t;
  }

  /** Completes a direct upload; retries `409 verification_in_progress` and `not_uploaded` a few times. */
  async completeDirect(launchId: string, uploadId: string, retries?: number): Promise<string> {
    let last: ApiError | undefined;
    for (let i = 0; i < 4; i++) {
      try {
        const r = await this.call(
          () =>
            this.http.request(
              'POST',
              `${this.base(launchId)}/attachments/direct/${encodeURIComponent(uploadId)}/complete`,
              undefined,
              {},
              120_000,
            ),
          retries,
        );
        const b = r.body as { id?: string };
        if (!b || typeof b.id !== 'string') throw new ApiError('unexpected completion response', r.status, true);
        return b.id;
      } catch (e) {
        if (!(e instanceof ApiError) || e.status !== 409) throw e;
        last = e;
        if (!(await this.http.pause(backoffMs(i, 500)))) break;
      }
    }
    throw last!;
  }

  async finishLaunch(launchId: string, status: 'finished' | 'interrupted', retries?: number): Promise<void> {
    await this.call(
      () => this.http.request('POST', `${this.base(launchId)}/finish`, { json: { status } }),
      retries,
    );
  }
}

/** Header values must be visible ASCII; other characters are percent-encoded. */
export function encodeHeader(v: string): string {
  const s = v.replace(/[\r\n]/g, ' ').slice(0, 255);
  return /^[\x20-\x7e]*$/.test(s) ? s : encodeURIComponent(s);
}
