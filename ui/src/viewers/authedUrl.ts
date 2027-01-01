import { apiFetch } from '@franshub/ui-shell';
import { useEffect, useState } from 'react';
import { usesToken } from '../lib/authToken';

/** Largest attachment fetched into memory for display while signed in with a token. */
export const MAX_INLINE_BYTES = 200 * 1024 * 1024;

/** Types the server itself shows inline (`inline_safe` in `api/attachments.rs`). */
const INLINE_SAFE = new Set([
  'image/png',
  'image/jpeg',
  'image/gif',
  'image/webp',
  'image/bmp',
  'image/avif',
  'video/mp4',
  'video/webm',
  'video/ogg',
  'text/plain',
  'text/csv',
  'text/x-log',
  'application/json',
]);

/**
 * The type a `blob:` URL of this app may carry. Such a URL has the app's origin, so active content
 * (SVG, any `+xml`, HTML) opened from it in a new tab would run there: everything the server would
 * not show inline becomes `application/octet-stream`.
 */
export function blobType(contentType: string | null): string {
  const ct = (contentType ?? '').split(';', 1).join('').trim().toLowerCase();
  return INLINE_SAFE.has(ct) ? ct : 'application/octet-stream';
}

async function fetchBlob(url: string): Promise<Blob> {
  const res = await apiFetch(url);
  if (!res.ok) throw new Error(`HTTP ${String(res.status)}`);
  const size = Number(res.headers.get('Content-Length') ?? '0');
  if (size > MAX_INLINE_BYTES) throw new Error('too large to show; download it instead');
  return new Blob([await res.arrayBuffer()], { type: blobType(res.headers.get('Content-Type')) });
}

/**
 * A URL that `<img>` and `<video>` can load. With a cookie session it is `url` itself; signed in
 * with an API token (which elements cannot send) the content is fetched with the token and shown
 * from a `blob:` URL, revoked when the component unmounts.
 */
export function useAuthedUrl(url: string | undefined): { src: string | undefined; error: string | null } {
  const token = usesToken();
  const [state, setState] = useState<{ src: string | undefined; error: string | null }>({ src: token ? undefined : url, error: null });
  useEffect(() => {
    if (!url || !token) {
      setState({ src: url, error: null });
      return;
    }
    let objectUrl: string | null = null;
    let alive = true;
    setState({ src: undefined, error: null });
    fetchBlob(url)
      .then((b) => {
        if (!alive) return;
        objectUrl = URL.createObjectURL(b);
        setState({ src: objectUrl, error: null });
      })
      .catch((e: unknown) => {
        if (alive) setState({ src: undefined, error: e instanceof Error ? e.message : String(e) });
      });
    return () => {
      alive = false;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [url, token]);
  return state;
}

/** Saves an attachment: a plain link with a cookie session, a fetch with the token otherwise. */
export async function downloadWithToken(url: string, name: string): Promise<void> {
  const res = await apiFetch(url);
  if (!res.ok) throw new Error(`HTTP ${String(res.status)}`);
  const body = await res.blob();
  const objectUrl = URL.createObjectURL(body.slice(0, body.size, 'application/octet-stream'));
  const a = document.createElement('a');
  a.href = objectUrl;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(objectUrl), 10_000);
}
