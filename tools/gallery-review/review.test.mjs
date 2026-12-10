// The review tool against a stand-in account server on this computer:
//   node --test tools/gallery-review/review.test.mjs
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { readdir, readFile, rm } from 'node:fs/promises';
import { join } from 'node:path';
import { after, before, beforeEach, describe, it } from 'node:test';

import { checkBase, checkId, checkToken, main, Said } from './review.mjs';

const TOKEN = 'ab'.repeat(32);
const SID = '0123456789abcdef01234567';
const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]);
const QUEUE = [
  {
    id: SID, app: 'tea-timer-ada', maker: '@ada',
    listing: { name: 'Tea Timer', tagline: 'Steeps tea', description: '', category: 'Life', licence: 'MIT', powers: ['notifications'] },
    detected_powers: ['notifications'], sha256: 'f'.repeat(64), size: 2048, created_at: Date.UTC(2026, 11, 10, 9, 30),
  },
];

/** What the stand-in server was asked, and how it answers. */
let seen = [];
let answer = null;
let server, base, elsewhere, elsewhereHits = 0;

before(async () => {
  server = createServer((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      seen.push({ method: req.method, url: req.url, auth: req.headers.authorization, body });
      const custom = answer?.(req, body);
      if (custom) return custom(res);
      const json = (status, v) => res.writeHead(status, { 'content-type': 'application/json' }).end(JSON.stringify(v));
      const sub = /^\/v1\/admin\/submissions\/([0-9a-f]{24})\/(\w+)$/.exec(req.url);
      if (req.url === '/v1/admin/submissions') return json(200, { submissions: QUEUE });
      // The server names the file; the tool never uses that name.
      const attach = (name, bytes) =>
        res.writeHead(200, { 'content-type': 'application/octet-stream', 'content-disposition': `attachment; filename="${name}"` }).end(bytes);
      if (sub?.[2] === 'file') return attach('../../evil.sh', Buffer.from('PK\x03\x04zip'));
      if (sub?.[2] === 'icon') return attach('/etc/passwd', '<svg xmlns="http://www.w3.org/2000/svg"/>');
      if (sub?.[2] === 'screenshot') return attach('shot.png', PNG);
      if (sub?.[2] === 'approve') return json(200, { app: { id: 'tea-timer-ada', name: 'Tea Timer', version: 3 } });
      if (sub?.[2] === 'reject') return json(200, { ok: true });
      json(404, { error: { code: 'not_found', message: 'No such route.' } });
    });
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  base = `http://127.0.0.1:${server.address().port}`;
  elsewhere = createServer((req, res) => {
    elsewhereHits++;
    res.end('{}');
  });
  await new Promise((r) => elsewhere.listen(0, '127.0.0.1', r));
});

after(() => {
  server.close();
  elsewhere.close();
});

beforeEach(() => {
  seen = [];
  answer = null;
});

const env = (o = {}) => ({ OPENVAFFEL_API: base, OPENVAFFEL_ADMIN_TOKEN: TOKEN, ...o });
async function run(args, e = env()) {
  const lines = [];
  const out = await main(args, e, (l) => lines.push(l));
  return { text: lines.join('\n'), out };
}
const refused = async (args, e, words) => {
  await assert.rejects(main(args, e, () => {}), (err) => err instanceof Said && err.message.includes(words));
};

describe('the token and the server', () => {
  it('reads the token from the environment only', async () => {
    await refused(['list'], env({ OPENVAFFEL_ADMIN_TOKEN: '' }), 'Set OPENVAFFEL_ADMIN_TOKEN');
    // A token in the arguments is never taken.
    await refused(['list', TOKEN], env({ OPENVAFFEL_ADMIN_TOKEN: undefined }), 'Set OPENVAFFEL_ADMIN_TOKEN');
    assert.equal(seen.length, 0);
    assert.throws(() => checkToken('abc'), Said);
    assert.throws(() => checkToken(TOKEN + '\r\nx: 1'), Said);
    assert.equal(checkToken(` ${TOKEN}\n`), TOKEN);
  });

  it('talks only to https, or http on this computer', () => {
    assert.equal(checkBase('https://api.openvaffel.com/'), 'https://api.openvaffel.com');
    assert.equal(checkBase('http://localhost:8787'), 'http://localhost:8787');
    assert.equal(checkBase('http://127.0.0.1:1'), 'http://127.0.0.1:1');
    for (const bad of ['http://api.openvaffel.com', 'ftp://x', 'api.openvaffel.com', 'https://u:p@x.com', 'https://x.com/v1', 'https://x.com?a=1'])
      assert.throws(() => checkBase(bad), Said, bad);
  });

  it('never follows a redirect with the token', async () => {
    answer = () => (res) => res.writeHead(302, { location: `http://127.0.0.1:${elsewhere.address().port}/v1/admin/submissions` }).end();
    await refused(['list'], env(), 'answered with a redirect (302)');
    assert.equal(elsewhereHits, 0);
  });

  it('says what the server said when it refuses', async () => {
    answer = () => (res) =>
      res.writeHead(403, { 'content-type': 'application/json' }).end(JSON.stringify({ error: { code: 'not_admin', message: 'Only reviewers can do this.' } }));
    await refused(['list'], env(), 'The server refused (403): Only reviewers can do this.');
    answer = () => (res) => res.writeHead(500).end('<html>');
    await refused(['approve', SID], env(), 'The server refused (500).');
  });

  it("says so when the server can't be reached", async () => {
    await refused(['list'], env({ OPENVAFFEL_API: 'http://127.0.0.1:1' }), "Couldn't reach http://127.0.0.1:1");
  });
});

describe('the queue', () => {
  it('lists what waits, with the token', async () => {
    const { text } = await run(['list']);
    assert.deepEqual(seen.map((s) => [s.method, s.url, s.auth]), [['GET', '/v1/admin/submissions', `Bearer ${TOKEN}`]]);
    assert.match(text, /1 waiting for review/);
    assert.match(text, new RegExp(`${SID}  Tea Timer  \\(tea-timer-ada\\) by @ada`));
    assert.match(text, /Life · MIT · 2 KB · sent 2026-12-10 09:30 UTC/);
    assert.match(text, /permissions: notifications\n/);
  });

  it('says when nothing waits', async () => {
    answer = () => (res) => res.writeHead(200, { 'content-type': 'application/json' }).end('{"submissions":[]}');
    assert.equal((await run(['list'])).text, 'Nothing waits for review.');
  });

  it('downloads a sending to a new temporary folder, under names of its own', async () => {
    const { text, out } = await run(['get', SID]);
    try {
      assert.deepEqual((await readdir(out)).sort(), ['app.vaffel', 'icon.svg', 'listing.json', 'screenshot.png']);
      assert.equal(await readFile(join(out, 'app.vaffel'), 'latin1'), 'PK\x03\x04zip');
      assert.deepEqual(await readFile(join(out, 'screenshot.png')), PNG);
      assert.equal(JSON.parse(await readFile(join(out, 'listing.json'), 'utf8')).app, 'tea-timer-ada');
      assert.match(out, /openvaffel-review-0123456789abcdef01234567-/);
      assert.match(text, /Open the \.vaffel with OpenVaffel/);
      assert.deepEqual(seen.map((s) => s.url), [
        '/v1/admin/submissions',
        `/v1/admin/submissions/${SID}/file`,
        `/v1/admin/submissions/${SID}/icon`,
        `/v1/admin/submissions/${SID}/screenshot`,
      ]);
    } finally {
      await rm(out, { recursive: true, force: true });
    }
  });

  it("refuses a sending that isn't waiting, and a malformed id before asking", async () => {
    await refused(['get', 'f'.repeat(24)], env(), "isn't waiting for review");
    seen = [];
    for (const bad of ['../x', SID.toUpperCase(), SID + '0', '']) {
      await refused(['approve', bad], env(), 'A submission id is 24 lowercase hex characters');
      assert.throws(() => checkId(bad), Said);
    }
    assert.equal(seen.length, 0);
  });
});

describe('deciding', () => {
  it('approves, then says the site must be regenerated and deployed', async () => {
    const { text } = await run(['approve', SID]);
    assert.deepEqual(seen.map((s) => [s.method, s.url]), [['POST', `/v1/admin/submissions/${SID}/approve`]]);
    assert.match(text, /Approved: Tea Timer \(tea-timer-ada\) is in the server's catalog as version 3\./);
    assert.match(text, /Regenerate the site's Gallery from the server's catalog \(http:\/\/127\.0\.0\.1:\d+\/explore\/index\.json\)/);
    assert.match(text, /and deploy the site/);
  });

  it('rejects with a reason the maker sees', async () => {
    const { text } = await run(['reject', SID, 'It', 'opens', 'blank.']);
    assert.equal(seen.length, 1);
    assert.equal(seen[0].url, `/v1/admin/submissions/${SID}/reject`);
    assert.deepEqual(JSON.parse(seen[0].body), { reason: 'It opens blank.' });
    assert.match(text, /The maker sees: It opens blank\./);
  });

  it('never rejects without a reason, or with one too long', async () => {
    await refused(['reject', SID], env(), 'Say why it was rejected');
    await refused(['reject', SID, '  '], env(), 'Say why it was rejected');
    await refused(['reject', SID, 'x'.repeat(501)], env(), '500 characters');
    assert.equal(seen.length, 0);
  });

  it('shows how to use it for anything else', async () => {
    for (const args of [[], ['delete', SID], ['list', 'extra'], ['approve', SID, 'extra']]) await refused(args, env(), 'Usage');
  });
});
