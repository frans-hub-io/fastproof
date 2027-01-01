import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { type IncomingMessage, type Server, type ServerResponse, createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, describe, it } from 'node:test';

import { Api, attachmentTimeoutMs } from '../src/api';
import { detectCi } from '../src/ci';
import { Client } from '../src/client';
import { resolveConfig } from '../src/config';
import { cleanUrl, plainHttpWarning, printable, serverId, sessionMac, uploadTarget } from '../src/safe';
import { tightenRoot } from '../src/files';
import { flushSpool, listSessions, skipLines } from '../src/spool';
import type { ReportResult } from '../src/types';

const TOKEN = 'test-token-abcdef';
const servers: Server[] = [];
after(() => {
  for (const s of servers) {
    s.closeAllConnections();
    s.close();
  }
});

interface Seen {
  method: string;
  url: string;
  headers: IncomingMessage['headers'];
  body: string;
}

async function serve(handler: (q: Seen, res: ServerResponse) => void): Promise<{ url: string; seen: Seen[] }> {
  const seen: Seen[] = [];
  const srv = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on('data', (c: Buffer) => chunks.push(c));
    req.on('end', () => {
      const q = { method: req.method ?? '', url: req.url ?? '', headers: req.headers, body: Buffer.concat(chunks).toString() };
      seen.push(q);
      handler(q, res);
    });
  });
  servers.push(srv);
  await new Promise<void>((r) => srv.listen(0, '127.0.0.1', r));
  return { url: `http://127.0.0.1:${(srv.address() as AddressInfo).port}`, seen };
}

function json(res: ServerResponse, status: number, body: unknown, headers: Record<string, string> = {}): void {
  res.writeHead(status, { 'content-type': 'application/json', ...headers });
  res.end(JSON.stringify(body));
}

/** Answers like a server for every call that `special` does not take. */
function normal(special: (q: Seen, res: ServerResponse) => boolean = () => false) {
  return (q: Seen, res: ServerResponse): void => {
    if (special(q, res)) return;
    if (q.url.endsWith('/launches')) return json(res, 201, { id: 'L1', number: 7 });
    if (q.url.endsWith('/attachments')) return json(res, 201, { id: 'A1' });
    if (q.url.endsWith('/complete')) return json(res, 201, { id: 'A2' });
    if (q.url.endsWith('/results'))
      return json(res, 202, { accepted: q.body.split('\n').filter(Boolean).length, duplicates: 0, rejected: [] });
    json(res, 200, {});
  };
}

function config(url: string, extra: Record<string, unknown> = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'fp-hostile-'));
  return resolveConfig(
    { url, token: TOKEN, project: 'demo', spoolDir: join(dir, 'spool'), flushTimeoutMs: 1500, batchIntervalMs: 20, ...extra },
    {},
    dir,
  );
}

function result(id: string): ReportResult {
  return { id, name: id, fullName: `suite › ${id}`, status: 'failed', start: 1, stop: 2, retry: 0 };
}

const file = { name: 'shot', contentType: 'application/octet-stream', body: Buffer.from('attachment bytes') };

function plant(root: string, id: string, meta: Record<string, unknown>, o: { mode?: number; lines?: string } = {}): string {
  const dir = join(root, id);
  mkdirSync(join(dir, 'blobs'), { recursive: true, mode: 0o700 });
  writeFileSync(
    join(dir, 'meta.json'),
    JSON.stringify({
      v: 1, reporter: 'playwright/0.1.0', project: 'demo', launch: { externalId: `ext-${id}`, name: id },
      createdAt: '2026-01-01T00:00:00Z', pid: 1, host: 'elsewhere', ended: true, ...meta,
    }),
    { mode: 0o600 },
  );
  writeFileSync(join(dir, 'results.ndjson'), o.lines ?? JSON.stringify({ v: 1, result: result(id), blobs: [] }) + '\n', { mode: 0o600 });
  if (o.mode !== undefined) chmodSync(dir, o.mode);
  return dir;
}

describe('a server that misbehaves', () => {
  it('cannot hold the end of the run with slow or endless answers', async () => {
    for (const kind of ['silent', 'drip', 'endless', 'wait'] as const) {
      const { url } = await serve((_q, res) => {
        if (kind === 'silent') return;
        if (kind === 'wait') return json(res, 503, {}, { 'retry-after': '60' });
        res.writeHead(200, { 'content-type': 'application/json' });
        const t = setInterval(() => res.write(kind === 'drip' ? ' ' : Buffer.alloc(1 << 20, 32)), kind === 'drip' ? 50 : 1);
        res.on('close', () => clearInterval(t));
      });
      const out: string[] = [];
      const started = Date.now();
      const c = new Client(config(url, { requestTimeoutMs: 60_000 }), 'test', (m) => void out.push(m));
      c.start();
      c.finish(result('r1'), [file], false);
      const s = await c.close('finished');
      assert.ok(Date.now() - started < 4000, `${kind}: ${Date.now() - started} ms`);
      assert.equal(s.spooled, 1, `${kind}: the result is kept once`);
      assert.equal(s.lost, 0, kind);
    }
  });

  it('leaves the results it did not answer in the spool', async () => {
    const { url } = await serve(normal((q) => q.url.endsWith('/results')));
    const c = new Client(config(url, { requestTimeoutMs: 60_000 }), 'test', () => undefined);
    c.start();
    c.finish(result('r1'), [], true);
    await new Promise((r) => setTimeout(r, 700));
    const s = await c.close('finished');
    assert.deepEqual([s.sent, s.spooled, s.lost], [0, 1, 0]);
  });

  it('cannot fill the memory with one answer', async () => {
    const { url } = await serve((_q, res) => {
      res.writeHead(200);
      const t = setInterval(() => res.write(Buffer.alloc(1 << 20, 32)), 1);
      res.on('close', () => clearInterval(t));
    });
    const r = await new Api(url, TOKEN, 'demo').http.request('POST', '/x', { json: {} });
    assert.equal(r.status, 0);
    assert.match(r.error ?? '', /too large/);
  });

  it('cannot break the run with answers of other types', async () => {
    const { url } = await serve(
      normal((q, res) => {
        if (q.url.endsWith('/launches')) json(res, 201, { id: 'L1', number: '7\n::error::x' });
        else if (q.url.endsWith('/results')) json(res, 202, { accepted: 'many', duplicates: null, rejected: [null, 5, { index: 'x', message: 7 }] });
        else return false;
        return true;
      }),
    );
    const out: string[] = [];
    const c = new Client(config(url, { finishLaunch: 'always' }), 'test', (m) => void out.push(m));
    c.start();
    c.finish(result('r1'), [], true);
    const s = await c.close('finished');
    assert.equal(s.launchNumber, undefined);
    assert.ok(!out.some((m) => m.includes('::error')));
  });

  it('cannot write commands or control characters into the CI log', async () => {
    const message = 'bad\n::error file=a.js::x\r\n##vso[task.setvariable]y \u001b[31m##teamcity[x] section_start:1:a';
    const { url } = await serve((_q, res) => json(res, 400, { message }));
    const out: string[] = [];
    const c = new Client(config(url), 'test', (m) => void out.push(m));
    c.start();
    c.finish(result('r1'), [], true);
    await c.close('finished');
    assert.ok(out.length > 0);
    for (const line of out) {
      // eslint-disable-next-line no-control-regex
      assert.doesNotMatch(line, /[\u0000-\u001f\u007f-\u009f]/);
      assert.doesNotMatch(line, /::error|##vso|##teamcity|section_start:/);
    }
  });
});

describe('direct uploads to an address the server names', () => {
  const ask = (target: Record<string, unknown>) =>
    normal((q, res) => {
      if (!q.url.endsWith('/attachments/direct')) return false;
      json(res, 200, { items: [{ sha256: 'x', status: 'upload', uploadId: 'u1', ...target }] });
      return true;
    });

  it('sends the bytes with the signed headers and without the token', async () => {
    const store = await serve((_q, res) => json(res, 200, {}));
    const { url } = await serve(
      ask({ url: `${store.url}/b/k?sig=1`, headers: { 'Content-Type': 'application/octet-stream', 'x-amz-checksum-sha256': 'YWJj' } }),
    );
    const c = new Client(config(url, { directUploadMinBytes: 1 }), 'test', () => undefined);
    c.start();
    c.finish(result('r1'), [file], false);
    assert.equal((await c.close('finished')).sent, 1);
    assert.equal(store.seen.length, 1);
    assert.equal(store.seen[0]!.body, 'attachment bytes');
    assert.equal(store.seen[0]!.headers.authorization, undefined);
    assert.equal(store.seen[0]!.headers['x-amz-checksum-sha256'], 'YWJj');
  });

  it('uses the server path when the target is not usable or redirects', async () => {
    const other = await serve((_q, res) => json(res, 200, {}));
    const redirect = await serve((_q, res) => json(res, 307, {}, { location: `${other.url}/after` }));
    const targets = [
      { url: 'file:///etc/hostname', headers: {} },
      { url: `${other.url}/x`, headers: { authorization: 'Basic eDp5' } },
      { url: `${other.url}/x`, headers: { 'x-other': '1' } },
      { url: `${other.url}/x`, headers: { 'content-type': 'a\r\nx-b: c' } },
      { url: `${redirect.url}/x`, headers: {} },
    ];
    for (const t of targets) {
      const { url, seen } = await serve(ask(t));
      const c = new Client(config(url, { directUploadMinBytes: 1 }), 'test', () => undefined);
      c.start();
      c.finish(result('r1'), [file], false);
      const s = await c.close('finished');
      assert.equal(s.sent, 1, JSON.stringify(t));
      assert.ok(seen.some((q) => q.url.endsWith('/attachments')), 'sent through the server');
    }
    assert.equal(other.seen.length, 0);
  });

  it('takes http:// only from a server that is configured with http://', () => {
    assert.ok(uploadTarget('https://fp.example.com', 'https://s3.example.com/k', {}));
    assert.ok(uploadTarget('http://fp.example.com', 'http://s3.example.com/k', {}));
    assert.ok(uploadTarget('http://fp.example.com', 'https://s3.example.com/k', {}));
    assert.equal(uploadTarget('https://fp.example.com', 'http://s3.example.com/k', {}), undefined);
    assert.equal(uploadTarget('https://fp.example.com', 'https://u:p@s3.example.com/k', {}), undefined);
    assert.equal(uploadTarget('http://fp.example.com', 'ftp://s3.example.com/k', {}), undefined);
  });
});

describe('the spool directory', () => {
  it('is readable by this user only and ignored by git', async () => {
    const cfg = config('', { offline: true });
    const c = new Client(cfg, 'test', () => undefined);
    c.finish(result('r1'), [file], false);
    const s = await c.close('finished');
    assert.equal(s.spooled, 1);
    const walk = (p: string): string[] => [p, ...(statSync(p).isDirectory() ? readdirSync(p).flatMap((e) => walk(join(p, e))) : [])];
    const all = walk(cfg.spoolDir);
    assert.ok(all.length >= 6);
    for (const p of all) assert.equal(statSync(p).mode & 0o077, 0, p);
    assert.equal(readFileSync(join(cfg.spoolDir, '.gitignore'), 'utf8'), '*\n');
  });

  it('is not written or read through a link', async () => {
    const cfg = config('', { offline: true });
    const elsewhere = mkdtempSync(join(tmpdir(), 'fp-else-'));
    symlinkSync(elsewhere, cfg.spoolDir);
    const out: string[] = [];
    const c = new Client(cfg, 'test', (m) => void out.push(m));
    c.finish(result('r1'), [], false);
    const s = await c.close('finished');
    assert.ok(s.lost >= 1);
    assert.match(out.join('\n'), /is a link/);
    assert.deepEqual(readdirSync(elsewhere), []);
    plant(elsewhere, 'a', {});
    assert.deepEqual(listSessions(cfg.spoolDir), []);
  });

  const signed = (id: string, server: string, project = 'demo', token = TOKEN) => ({
    server,
    mac: sessionMac(token, server, project, id, `ext-${id}`),
  });

  it('sends by itself only what this user recorded for this server, token and project', async () => {
    const { url, seen } = await serve(normal());
    const cfg = config(url);
    mkdirSync(cfg.spoolDir, { recursive: true });
    const server = serverId(url);
    plant(cfg.spoolDir, 'good', signed('good', server));
    plant(cfg.spoolDir, 'noserver', {});
    plant(cfg.spoolDir, 'otherserver', signed('otherserver', serverId('https://other.example.com')));
    plant(cfg.spoolDir, 'nomac', { server });
    plant(cfg.spoolDir, 'othertoken', signed('othertoken', server, 'demo', 'other'));
    plant(cfg.spoolDir, 'copied', signed('good', server));
    plant(cfg.spoolDir, 'otherproject', { ...signed('otherproject', server, 'shop'), project: 'shop' });
    plant(cfg.spoolDir, 'writable', signed('writable', server), { mode: 0o777 });
    const out: string[] = [];
    const c = new Client(cfg, 'test', (m) => void out.push(m));
    c.start();
    await c.close('finished');
    const sent = seen.filter((q) => q.url.endsWith('/launches')).map((q) => (JSON.parse(q.body) as { externalId: string }).externalId);
    assert.deepEqual(sent.filter((e) => e.startsWith('ext-')), ['ext-good']);
    const text = out.join('\n');
    assert.match(text, /2 saved sessions .*another FASTPROOF_URL/);
    assert.match(text, /3 saved sessions .*another token/);
    assert.match(text, /another project/);
    assert.match(text, /other users can change them/);
    const r = await flushSpool(new Api(url, TOKEN, 'demo'), cfg.spoolDir, { project: 'demo', token: TOKEN });
    assert.deepEqual([r.sessions, r.foreign, [...r.skipped]], [6, 4, [['otherproject', 'project']]], 'an explicit flush sends them');
  });

  it('reports what a flush leaves behind and ends with 1', async () => {
    const { url } = await serve(normal());
    const root = mkdtempSync(join(tmpdir(), 'fp-cli-'));
    const run = (cmd: string, spool = root) =>
      new Promise<{ code: number | null; out: string; err: string }>((resolve) => {
        const env = { PATH: process.env.PATH, FASTPROOF_URL: url, FASTPROOF_TOKEN: TOKEN };
        const p = spawn(process.execPath, [join(__dirname, '..', 'src', 'cli.js'), cmd, '--spool', spool], { env });
        let out = '';
        let err = '';
        p.stdout.on('data', (d: Buffer) => (out += d));
        p.stderr.on('data', (d: Buffer) => (err += d));
        p.on('close', (code) => resolve({ code, out, err }));
      });
    plant(root, 'a', {});
    let r = await run('flush');
    assert.equal(r.code, 0, r.err);
    assert.match(r.err, /1 of the sent sessions were recorded without this token/);
    mkdirSync(join(root, '20270101T000000-1-aa'));
    writeFileSync(join(root, 'note.txt'), 'x');
    plant(root, 'a', {});
    symlinkSync(plant(mkdtempSync(join(tmpdir(), 'fp-far-')), 'far', {}), join(root, 'link'));
    execFileSync('rm', [join(plant(root, 'nometa', {}), 'meta.json')]);
    r = await run('flush');
    assert.equal(r.code, 1);
    assert.match(r.out, /sent 1 results/);
    assert.match(r.err, /2 saved sessions .*\(link, nometa\)/);
    r = await run('list');
    assert.equal(r.code, 0);
    assert.match(r.err, /2 saved sessions/);
    const linked = `${root}-link`;
    symlinkSync(root, linked);
    r = await run('flush', linked);
    assert.equal(r.code, 1);
    assert.match(r.err, /is a link/);
    assert.equal((await run('flush', `${root}-missing`)).code, 0);
  });

  it('says what to do about the sessions of another user', () => {
    const lines = skipLines('/w/spool', new Map([['a', 'owner:1000'], ['b', 'owner:1000']]));
    assert.equal(lines.length, 1);
    assert.match(lines[0]!, /^2 saved sessions .*owned by user 1000.*as user 1000.*chown -R \d+ \/w\/spool/);
    assert.match(skipLines('/w/spool', new Map([['', 'unreadable:0:/w']]))[0]!, /cannot be read: owned by user 0.*chown -R \d+ \/w\)/);
  });

  it('becomes private when it exists, and a directory with other files is left alone', async () => {
    const root = mkdtempSync(join(tmpdir(), 'fp-old-'));
    chmodSync(root, 0o755);
    plant(root, '20270101T000000-1-aa', {});
    assert.equal(tightenRoot(root), undefined);
    assert.equal(statSync(root).mode & 0o777, 0o700);
    assert.equal(readFileSync(join(root, '.gitignore'), 'utf8'), '*\n');
    const shared = mkdtempSync(join(tmpdir(), 'fp-shared-'));
    chmodSync(shared, 0o755);
    writeFileSync(join(shared, 'code.ts'), '');
    const out: string[] = [];
    const c = new Client({ ...config(''), offline: true, spoolDir: shared }, 'test', (m) => void out.push(m));
    c.start();
    await c.close('finished');
    assert.equal(statSync(shared).mode & 0o777, 0o755);
    assert.ok(!existsSync(join(shared, '.gitignore')));
    assert.match(out.join('\n'), /also holds other files/);
    assert.equal(tightenRoot(join(root, 'missing')), undefined);
  });

  it('sends an attachment with an odd content type', async () => {
    const { url, seen } = await serve(normal());
    const c = new Client(config(url), 'test', () => undefined);
    c.start();
    c.finish(result('r1'), [{ ...file, contentType: 'a\r\nb: c' }], true);
    assert.equal((await c.close('finished')).sent, 1);
    assert.equal(seen.find((q) => q.url.endsWith('/attachments'))?.headers['content-type'], 'application/octet-stream');
  });

  it('gives an attachment time for its size', () => {
    assert.equal(attachmentTimeoutMs(0), 120_000);
    assert.equal(attachmentTimeoutMs(512 * 1024 * 1024), 120_000 + 1_024_000);
  });

  it('never waits on special files and never reads links or broken sessions', async () => {
    const { url, seen } = await serve(normal());
    const root = mkdtempSync(join(tmpdir(), 'fp-special-'));
    const secret = join(root, '..', `fp-secret-${process.pid}`);
    writeFileSync(secret, JSON.stringify({ v: 1, result: result('leak'), blobs: [] }) + '\n');
    const fifo = (p: string) => execFileSync('mkfifo', [p]);
    const replace = (dir: string, name: string, make: (p: string) => void) => {
      execFileSync('rm', ['-rf', join(dir, name)]);
      make(join(dir, name));
    };
    replace(plant(root, 'fifo-meta', {}), 'meta.json', fifo);
    replace(plant(root, 'fifo-results', {}), 'results.ndjson', fifo);
    replace(plant(root, 'link-results', {}), 'results.ndjson', (p) => symlinkSync(secret, p));
    replace(plant(root, 'fifo-progress', {}), 'progress.json', fifo);
    symlinkSync(plant(mkdtempSync(join(tmpdir(), 'fp-far-')), 'far', {}), join(root, 'link-session'));
    for (const [id, text] of [['null', 'null'], ['list', '[]'], ['deep', '['.repeat(200_000)], ['nolaunch', '{"v":1,"project":"demo"}']])
      writeFileSync(join(plant(root, `bad-${id}`, {}), 'meta.json'), text!);
    writeFileSync(join(plant(root, 'negative', {}), 'progress.json'), '{"lines": -5}');
    plant(root, 'odd-lines', {}, { lines: '5\nnull\n{"blobs": 3}\n{"result": {"attachments": 4}}\n' });
    const sha = createHash('sha256').update('x').digest('hex');
    const linked = plant(root, 'link-blobs', {}, {
      lines: JSON.stringify({ v: 1, result: { ...result('lb'), attachments: [{ id: `blob:${sha}` }] }, blobs: [{ sha256: sha, name: 'x', contentType: 'a/b', size: 1 }] }) + '\n',
    });
    replace(linked, 'blobs', (p) => symlinkSync(mkdtempSync(join(tmpdir(), 'fp-blobs-')), p));
    const r = await flushSpool(new Api(url, TOKEN, 'demo', 2000, 0), root, {});
    const bodies = seen.map((q) => q.body).join('\n');
    assert.ok(!bodies.includes('leak') && !bodies.includes('ext-far'));
    assert.ok(bodies.includes('"id":"negative"') && bodies.includes('"id":"fifo-progress"') && bodies.includes('"id":"lb"'));
    assert.ok(existsSync(join(root, 'fifo-results')) && existsSync(join(root, 'link-results')));
    assert.ok(r.errors.length > 0);
  });
});

describe('text and addresses', () => {
  it('prints one harmless line', () => {
    assert.equal(printable('a\r\n::error::b'), 'a : :error::b');
    assert.equal(printable('::set-output name=x::1'), ': :set-output name=x::1');
    assert.equal(printable('tests/a.py::TestX::test_y [1]'), 'tests/a.py::TestX::test_y [1]');
    assert.equal(printable('##[error]x ##vso[y] ##teamcity[z]'), '# #[error]x # #vso[y] # #teamcity[z]');
    assert.equal(printable('a\u202eb\u009bc\u2028d'), 'a b c d');
    assert.equal(printable('x'.repeat(5000)).length, 2001);
  });

  it('removes user info and query from repository and job addresses', () => {
    assert.equal(cleanUrl('https://ci:s3cret@git.example.com/a/b.git?token=x#y'), 'https://git.example.com/a/b.git');
    assert.equal(cleanUrl('https://a@b:c@git.example.com/a'), 'https://git.example.com/a');
    assert.equal(cleanUrl('git@git.example.com:a/b.git'), 'git@git.example.com:a/b.git');
    assert.equal(cleanUrl('ci:s3cret@git.example.com:a/b.git'), 'git.example.com:a/b.git');
    const ci = detectCi({ JENKINS_URL: 'x', JOB_NAME: 'j', BUILD_NUMBER: '1', BUILD_URL: 'https://u:p@ci.example.com/job/1/', GIT_URL: 'https://u:p@git.example.com/a/b' })!;
    assert.equal(ci.ci.url, 'https://ci.example.com/job/1/');
    assert.equal(ci.vcs.repository, 'https://git.example.com/a/b');
  });

  it('warns about http:// with a token, except for this machine', () => {
    assert.ok(plainHttpWarning('http://fp.example.com', TOKEN));
    for (const u of ['https://fp.example.com', 'http://localhost:8080', 'http://127.0.0.1:1', 'http://[::1]:1']) assert.equal(plainHttpWarning(u, TOKEN), undefined);
    assert.equal(plainHttpWarning('http://fp.example.com', ''), undefined);
  });

  it('ties a session to the token the same way in every reporter', () => {
    const server = serverId('https://fastproof.example.com/base');
    assert.equal(
      sessionMac('fp_example-token', server, 'shop', '20270101T010114-5530-7b0ce8fd', 'ci-é-1'),
      'fc47033ff89fa57cae50125acad23f53cb0d20bd9cb96612d7d4e13baea14cd2',
    );
    assert.equal(sessionMac('', server, 'shop', 's', 'e'), undefined);
  });

  it('names a server the same way in every reporter', () => {
    const want = createHash('sha256').update('https://fastproof.example.com/base').digest('hex');
    assert.equal(serverId('HTTPS://user:pw@FastProof.Example.com:443/base/'), want);
    assert.equal(want, '5e741467c65872ff6c2ed31aabfc78553b5b94e955a1cb2078fb7e34147a7978');
  });
});
