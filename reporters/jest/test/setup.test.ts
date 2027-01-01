import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { it } from 'node:test';

it('a call from a test never throws, whatever it gets and wherever it writes', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'fp-jest-setup-'));
  writeFileSync(join(dir, 'blobs'), 'not a directory');
  process.env.FASTPROOF_JEST_STAGE = dir;
  const before: (() => void)[] = [];
  const g = globalThis as any;
  const old = { expect: g.expect, beforeEach: g.beforeEach, afterEach: g.afterEach, console: { ...console } };
  const lines: string[] = [];
  const write = process.stderr.write;
  g.expect = { getState: () => ({ testPath: '/w/a.test.js', currentTestName: 'a' }) };
  g.beforeEach = (f: () => void) => before.push(f);
  g.afterEach = () => undefined;
  try {
    const mod = require('../src/setup') as typeof import('../src/setup');
    before[0]!();
    process.stderr.write = ((s: string) => lines.push(s) > 0) as typeof write;
    const odd = Object.create(null) as any;
    mod.attach('bytes', Buffer.from('x'));
    mod.attach(odd, odd, odd);
    mod.attachFile(odd);
    mod.attachFile('/missing');
    assert.equal(await mod.step(odd, () => 7), 7);
    await assert.rejects(mod.step('fails', () => Promise.reject(odd)), (e) => e === odd);
    assert.equal(mod.fastproofTrace().headers().traceparent!.length, 55);
  } finally {
    process.stderr.write = write;
    Object.assign(console, old.console);
    Object.assign(g, { expect: old.expect, beforeEach: old.beforeEach, afterEach: old.afterEach });
    delete process.env.FASTPROOF_JEST_STAGE;
  }
  assert.equal(lines.filter((l) => l.startsWith('[fastproof] reporting error (ignored)')).length, 1);
});
