import { screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { Launch } from '../api/types';
import { rpSettling } from '../lib/counts';
import { renderWith } from '../test/render';
import { LaunchProgress } from './Launches';

function launch(status: Launch['status'], settling?: number): Launch {
  return {
    id: '00000000-0000-4000-8000-000000000001',
    number: 7,
    name: 'nightly',
    status,
    debug: false,
    startedAt: '2026-12-01T10:00:00Z',
    finishedAt: status === 'running' ? null : '2026-12-01T10:10:00Z',
    attributes: [],
    counts: { total: 12, passed: 11, failed: 1, broken: 0, skipped: 0, unknown: 0, flaky: 0, muted: 0 },
    uploads: { queued: 0, processing: 0, failed: 0 },
    important: false,
    ...(settling === undefined ? {} : { rpSettling: settling }),
  };
}

describe('ReportPortal agents settling after the finish', () => {
  it('counts only finished launches with agents still writing', () => {
    expect(rpSettling(launch('finished', 2))).toBe(true);
    expect(rpSettling(launch('finished', 0))).toBe(false);
    expect(rpSettling(launch('finished'))).toBe(false);
    expect(rpSettling(launch('running', 1))).toBe(false);
  });

  it('says that results are still arriving', () => {
    renderWith(<LaunchProgress launch={launch('finished', 1)} />);
    expect(screen.getByTestId('launch-progress')).toHaveTextContent('Finished · 12 results so far · results from ReportPortal agents still arriving');
  });

  it('keeps the running text for a running launch', () => {
    renderWith(<LaunchProgress launch={launch('running', 1)} />);
    const t = screen.getByTestId('launch-progress');
    expect(t).toHaveTextContent('Running · 12 results so far');
    expect(t).not.toHaveTextContent('ReportPortal');
  });
});
