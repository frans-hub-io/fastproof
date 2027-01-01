import { normalizeKind } from '../api/client';
import type { Attachment, AttachmentRef } from '../api/types';

export interface PlaywrightDiff {
  kind: 'playwrightDiff';
  name: string;
  expected?: Attachment;
  actual?: Attachment;
  diff?: Attachment;
}

export type AttachmentEntry = { kind: 'single'; attachment: Attachment } | PlaywrightDiff;

const SUFFIX = /^(.*)-(expected|actual|diff)(\.png)?$/i;

const ACTIVE_TYPES = ['text/html', 'application/xhtml+xml', 'image/svg+xml', 'application/xml', 'text/xml'];

export function isActiveContent(a: Pick<Attachment, 'contentType' | 'name'>): boolean {
  const ct = a.contentType.split(';')[0]?.trim().toLowerCase() ?? '';
  if (ACTIVE_TYPES.includes(ct)) return true;
  return /\.(html?|svg|xhtml|xml)$/i.test(a.name);
}

/** The fetchable form of a reference; `null` when the file is not stored (no id). */
export function toAttachment(a: AttachmentRef): Attachment | null {
  if (!a.id) return null;
  return { id: a.id, name: a.name, contentType: a.contentType ?? 'application/octet-stream', kind: normalizeKind(a.kind), size: a.size ?? 0 };
}

export function attachmentKind(a: Attachment): Attachment['kind'] {
  return normalizeKind(a.kind);
}

export function groupAttachments(list: readonly Attachment[]): AttachmentEntry[] {
  const groups = new Map<string, PlaywrightDiff>();
  const out: AttachmentEntry[] = [];
  for (const a of list) {
    const m = SUFFIX.exec(a.name);
    const isPng = a.contentType.toLowerCase().startsWith('image/png');
    if (m && isPng && attachmentKind(a) === 'image') {
      const base = m[1] ?? a.name;
      const role = (m[2] ?? '').toLowerCase() as 'expected' | 'actual' | 'diff';
      let g = groups.get(base);
      if (!g) {
        g = { kind: 'playwrightDiff', name: base };
        groups.set(base, g);
        out.push(g);
      }
      g[role] = a;
    } else {
      out.push({ kind: 'single', attachment: a });
    }
  }
  return out.flatMap((e): AttachmentEntry[] => {
    if (e.kind !== 'playwrightDiff') return [e];
    const parts = [e.expected, e.actual, e.diff].filter((x): x is Attachment => !!x);
    if (e.expected && e.actual) return [e];
    return parts.map((attachment) => ({ kind: 'single', attachment }));
  });
}

/** The command that shows a downloaded trace; the file name only when it is a zip name a shell reads as one word. */
export function showTraceCommand(name: string): string {
  return `npx playwright show-trace ${/^[A-Za-z0-9_][A-Za-z0-9_.-]*\.zip$/i.test(name) ? name : 'trace.zip'}`;
}
