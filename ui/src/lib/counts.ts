import type { Counts, Launch } from '../api/types';
import { STATUS_ORDER } from './status';

export function countsLabel(c: Counts): string {
  return STATUS_ORDER.filter((s) => c[s] > 0)
    .map((s) => `${String(c[s])} ${s}`)
    .join(', ');
}

export function passRate(c: Counts): number {
  const executed = c.total - c.skipped;
  return executed > 0 ? c.passed / executed : 0;
}

/** A finished launch whose ReportPortal agents are still writing results (`rpSettling`). */
export function rpSettling(launch: Launch): boolean {
  return launch.status !== 'running' && (launch.rpSettling ?? 0) > 0;
}
