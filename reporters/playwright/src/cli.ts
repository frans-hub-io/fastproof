#!/usr/bin/env node
import { Api } from './api';
import { resolveConfig } from './config';
import { plainHttpWarning, printable } from './safe';
import { flushSpool, scanSessions, skipLines, type Skipped } from './spool';

const USAGE = `usage: fastproof-playwright flush [--spool DIR] [--timeout SECONDS]
       fastproof-playwright list [--spool DIR]

Sends results that earlier runs left in the spool (server down, flush timeout).
Reads FASTPROOF_URL and FASTPROOF_TOKEN (or FASTPROOF_TOKEN_FILE). FASTPROOF_PROJECT limits the flush to one
project; without it each session goes to the project it was recorded for.`;

async function main(argv: string[]): Promise<number> {
  const [cmd, ...rest] = argv;
  const opts: Record<string, string> = {};
  for (let i = 0; i < rest.length; i++) {
    const a = rest[i]!;
    if (a.startsWith('--')) opts[a.slice(2)] = rest[++i] ?? '';
  }
  if (cmd !== 'flush' && cmd !== 'list') {
    process.stdout.write(USAGE + '\n');
    return cmd === undefined || cmd === '--help' || cmd === '-h' ? 0 : 2;
  }
  const cfg = resolveConfig(opts.spool ? { spoolDir: opts.spool } : {});
  const report = (skipped: Skipped) => {
    for (const line of skipLines(cfg.spoolDir, skipped)) process.stderr.write(`${printable(line)}\n`);
  };
  if (cmd === 'list') {
    const { sessions, skipped } = scanSessions(cfg.spoolDir);
    for (const s of sessions)
      process.stdout.write(
        `${[s.id, s.meta.project, s.meta.launch.externalId].map((f) => printable(f, 300)).join('\t')}\t${s.meta.ended ? 'ended' : 'interrupted'}\n`,
      );
    report(skipped);
    return 0;
  }
  if (!cfg.url) {
    process.stderr.write('FASTPROOF_URL is required\n');
    return 2;
  }
  const warning = plainHttpWarning(cfg.url, cfg.token);
  if (warning) process.stderr.write(`${warning}\n`);
  const { sessions, skipped } = scanSessions(cfg.spoolDir);
  const projects = cfg.project ? [cfg.project] : [...new Set(sessions.map((s) => s.meta.project))].sort();
  const timeout = Number(opts.timeout ?? '600');
  const deadline = Date.now() + (Number.isFinite(timeout) ? timeout : 600) * 1000;
  const r = { sessions: 0, results: 0, failed: 0, remaining: 0, foreign: 0, errors: [] as string[] };
  for (const project of projects) {
    const api = new Api(cfg.url, cfg.token, project, cfg.requestTimeoutMs);
    api.http.setDeadline(deadline);
    const one = await flushSpool(api, cfg.spoolDir, { deadline, project, token: cfg.token });
    r.sessions += one.sessions;
    r.results += one.results;
    r.failed += one.failed;
    r.remaining += one.remaining;
    r.foreign += one.foreign;
    r.errors.push(...one.errors);
    for (const [id, reason] of one.skipped) if (cfg.project || reason !== 'project') skipped.set(id, reason);
  }
  process.stdout.write(`sent ${r.results} results from ${r.sessions} sessions; ${r.remaining} left, ${r.failed} rejected\n`);
  for (const e of r.errors.slice(0, 5)) process.stderr.write(`  ${printable(e, 500)}\n`);
  if (r.foreign) process.stderr.write(`${r.foreign} of the sent sessions were recorded without this token\n`);
  report(skipped);
  return r.remaining || skipped.size ? 1 : 0;
}

main(process.argv.slice(2)).then(
  (code) => process.exit(code),
  (e) => {
    process.stderr.write(`${printable(e)}\n`);
    process.exit(1);
  },
);
