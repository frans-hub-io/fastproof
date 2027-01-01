import { createHash, createHmac } from 'node:crypto';

/** Longest line printed to the CI log. */
const MAX_LINE = 2000;
// eslint-disable-next-line no-control-regex
const CONTROL = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]+/g;
const WORKFLOW_COMMAND =
  /::(?=(?:error|warning|notice|debug|group|endgroup|echo|add-mask|add-matcher|remove-matcher|add-path|set-env|set-output|save-state|stop-commands)\b)/gi;

/**
 * Text for one line of the CI log: no control or direction characters, and nothing that GitHub, GitLab, Azure
 * Pipelines or TeamCity read as a command.
 */
export function printable(v: unknown, max = MAX_LINE): string {
  const s = String(v).slice(0, max * 4)
    .replace(CONTROL, ' ')
    .replace(/##(?=\[|vso|teamcity)/gi, '# #')
    .replace(WORKFLOW_COMMAND, ': :')
    .replace(/^\s*::/, ': :')
    .replace(/section_(start|end):/gi, 'section_$1 :');
  return s.length > max ? `${s.slice(0, max)}…` : s;
}

/** Wraps a line printer so that every line is {@link printable}; a printer that fails does not reach the tests. */
export function safeOut(out: (line: string) => void): (line: string) => void {
  return (line) => {
    try {
      out(printable(line));
    } catch {
      /* a closed output */
    }
  };
}

/** An address without user info, query and fragment; other text (`git@host:path`) stays as it is. */
export function cleanUrl(v: string | undefined): string | undefined {
  if (v === undefined) return undefined;
  const m = /^\s*([A-Za-z][A-Za-z0-9+.-]*:\/\/)([^/?#]*)([^?#]*)/.exec(v);
  if (m) return m[1]! + m[2]!.slice(m[2]!.lastIndexOf('@') + 1) + m[3]!;
  return v.replace(/^\s*[^/@\s]*:[^/@]*@/, '');
}

/** The server a spool session was recorded for: a hash, because the spool holds no address. */
export function serverId(url: string): string {
  const m = /^([A-Za-z][A-Za-z0-9+.-]*):\/\/([^/?#]*)(.*)$/.exec(url.trim().replace(/\/+$/, ''));
  let id = url.trim();
  if (m) {
    const scheme = m[1]!.toLowerCase();
    let host = m[2]!.slice(m[2]!.lastIndexOf('@') + 1).toLowerCase();
    const port = scheme === 'https' ? ':443' : scheme === 'http' ? ':80' : '';
    if (port && host.endsWith(port)) host = host.slice(0, -port.length);
    id = `${scheme}://${host}${m[3]!}`;
  }
  return createHash('sha256').update(id).digest('hex');
}

/** Ties a spool session to the token of the run that recorded it; `undefined` without a token. */
export function sessionMac(
  token: string, server: string, project: string, sessionId: string, externalId: string,
): string | undefined {
  if (!token) return undefined;
  return createHmac('sha256', token).update(['fastproof-spool-1', server, project, sessionId, externalId].join('\n')).digest('hex');
}

/** A warning for a token that would travel over plain `http://` to another machine. */
export function plainHttpWarning(url: string, token: string): string | undefined {
  if (!token) return undefined;
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return undefined;
  }
  if (u.protocol !== 'http:') return undefined;
  const h = u.hostname.toLowerCase();
  if (h === 'localhost' || h.endsWith('.localhost') || h === '[::1]' || /^127\.\d+\.\d+\.\d+$/.test(h)) return undefined;
  return 'FASTPROOF_URL starts with http://: the API token and the results are sent unencrypted; use https://';
}

export interface UploadTarget {
  url: string;
  headers: Record<string, string>;
}

const TARGET_HEADER = /^(?:content-type|content-md5|x-amz-[a-z0-9-]{1,100})$/;

/**
 * The address and headers of a direct upload when they are usable: `https://` (or `http://` when the server itself
 * is configured with it), no user info, and only the headers a signed S3 request needs.
 */
export function uploadTarget(server: string, url: unknown, headers: unknown): UploadTarget | undefined {
  if (typeof url !== 'string' || url.length > 16_384) return undefined;
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return undefined;
  }
  if (u.protocol !== 'https:' && !(u.protocol === 'http:' && /^\s*http:/i.test(server))) return undefined;
  if (u.username || u.password) return undefined;
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries((headers ?? {}) as Record<string, unknown>)) {
    const name = k.toLowerCase();
    if (!TARGET_HEADER.test(name) || typeof v !== 'string' || !/^[\x20-\x7e]{0,2048}$/.test(v)) return undefined;
    out[name] = v;
  }
  return { url: u.href, headers: out };
}
