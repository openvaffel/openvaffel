// Hearts and reports from the Gallery's web pages: no account, one per
// browser and app, only the site's pages let in, nothing raw kept.

import { describe, expect, it } from 'vitest';
import { DAY, sweep } from '../src/limits';
import { world, type World } from './helpers';

const SITE = 'https://site.test'; // PUBLIC_BASE in helpers.ts
const ADA = 'a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6';
const BOB = 'f0e1d2c3-b4a5-4697-8879-6a5b4c3d2e1f';
const body = async (r: Response) => (await r.json()) as any;

async function list(w: World, ...ids: string[]) {
  for (const [i, id] of ids.entries())
    await w.env.DB.prepare('INSERT INTO catalog (id, position, entry) VALUES (?, ?, ?)').bind(id, i + 1, '{}').run();
}

const heart = (w: World, id: string, voter: unknown, on: unknown, o: { ip?: string; origin?: string | null } = {}) =>
  w.call('POST', `/v1/gallery/${id}/heart`, {
    body: { voter, on },
    ip: o.ip,
    headers: o.origin === null ? {} : { origin: o.origin ?? SITE },
  });

const report = (w: World, id: string, b: Record<string, unknown>, o: { ip?: string; origin?: string } = {}) =>
  w.call('POST', `/v1/gallery/${id}/report`, { body: b, ip: o.ip, headers: { origin: o.origin ?? SITE } });

describe('hearts', () => {
  it('counts every listed app, without an account, and may be cached', async () => {
    const w = world();
    await list(w, 'tide', 'moon');
    expect((await heart(w, 'tide', ADA, true)).status).toBe(200);
    const r = await w.call('GET', '/v1/gallery/hearts', { headers: { origin: SITE } });
    expect(r.status).toBe(200);
    expect(await body(r)).toEqual({ counts: { tide: 1, moon: 0 } });
    expect(r.headers.get('cache-control')).toBe('public, max-age=30');
    expect(r.headers.get('access-control-allow-origin')).toBe(SITE);
    expect(r.headers.get('vary')).toContain('Origin');
  });

  it('is one heart per browser and app, and can be taken back', async () => {
    const w = world();
    await list(w, 'tide', 'moon');
    expect(await body(await heart(w, 'tide', ADA, true))).toEqual({ count: 1, on: true });
    expect(await body(await heart(w, 'tide', ADA, true))).toEqual({ count: 1, on: true });
    expect(await body(await heart(w, 'tide', BOB, true))).toEqual({ count: 2, on: true });
    expect(await body(await heart(w, 'moon', ADA, true))).toEqual({ count: 1, on: true });
    expect(await body(await heart(w, 'tide', ADA, false))).toEqual({ count: 1, on: false });
    expect(await body(await heart(w, 'tide', ADA, false))).toEqual({ count: 1, on: false });
    expect((await body(await w.call('GET', '/v1/gallery/hearts'))).counts).toEqual({ tide: 1, moon: 1 });
  });

  it('only for listed apps, from a browser id, on or off', async () => {
    const w = world();
    await list(w, 'tide');
    expect((await heart(w, 'nope', ADA, true)).status).toBe(404);
    expect((await heart(w, 'Tide', ADA, true)).status).toBe(404);
    expect((await w.call('POST', '/v1/gallery/a/b/heart', { body: { voter: ADA, on: true } })).status).toBe(404);
    expect((await w.call('GET', '/v1/gallery/tide/heart')).status).toBe(404);
    for (const voter of [undefined, '', 'short', 'x'.repeat(65), 'has spaces in it here', 'a1b2c3d4e5f6a7b8/../..', 42])
      expect((await heart(w, 'tide', voter, true)).status, String(voter)).toBe(400);
    for (const on of [undefined, 'true', 1, null]) expect((await heart(w, 'tide', ADA, on)).status, String(on)).toBe(400);
    const bad = await w.call('POST', '/v1/gallery/tide/heart', { raw: 'not json', headers: { origin: SITE } });
    expect(bad.status).toBe(400);
    // An error the page can read.
    expect(bad.headers.get('access-control-allow-origin')).toBe(SITE);
  });

  it('is limited per network', async () => {
    const w = world({ HEARTS_PER_HOUR: '2' });
    await list(w, 'tide');
    expect((await heart(w, 'tide', ADA, true)).status).toBe(200);
    expect((await heart(w, 'tide', ADA, false)).status).toBe(200);
    const over = await heart(w, 'tide', BOB, true);
    expect(over.status).toBe(429);
    expect(over.headers.get('access-control-allow-origin')).toBe(SITE);
    // Another network, or the next hour, is fine.
    expect((await heart(w, 'tide', BOB, true, { ip: '198.51.100.7' })).status).toBe(200);
    w.t.now += 3600_000;
    expect((await heart(w, 'tide', ADA, true)).status).toBe(200);
  });

  it('limits hearts a day per network, and one app\'s per network, also across a /48', async () => {
    const w = world({ HEARTS_PER_DAY: '2', HEARTS_PER_APP_DAY: '1' });
    await list(w, 'tide', 'moon', 'sun');
    const v = (n: number) => `voter-${String(n).padStart(12, '0')}`;
    // A day's hearts from one network; taking one back is still fine.
    expect((await heart(w, 'tide', v(1), true, { ip: '192.0.2.9' })).status).toBe(200);
    expect((await heart(w, 'moon', v(1), true, { ip: '192.0.2.9' })).status).toBe(200);
    expect((await heart(w, 'sun', v(1), true, { ip: '192.0.2.9' })).status).toBe(429);
    expect((await heart(w, 'moon', v(1), false, { ip: '192.0.2.9' })).status).toBe(200);
    // One app's hearts from one network, however many browser ids.
    expect((await heart(w, 'tide', v(2), true, { ip: '198.51.100.1' })).status).toBe(200);
    expect((await heart(w, 'tide', v(3), true, { ip: '198.51.100.1' })).status).toBe(429);
    // New /64s from one /48 count together, at three networks' worth for one app.
    for (let n = 1; n <= 3; n++) expect((await heart(w, 'sun', v(10 + n), true, { ip: `2001:db8:7:${n}::1` })).status, `/64 ${n}`).toBe(200);
    expect((await heart(w, 'sun', v(14), true, { ip: '2001:db8:7:4::1' })).status).toBe(429);
    expect((await heart(w, 'sun', v(15), true, { ip: '2001:db8:8:1::1' })).status).toBe(200);
    expect((await body(await w.call('GET', '/v1/gallery/hearts'))).counts).toEqual({ tide: 2, moon: 0, sun: 4 });
    // The next day, again.
    w.t.now += 24 * 3600_000;
    expect((await heart(w, 'sun', v(1), true, { ip: '192.0.2.9' })).status).toBe(200);
  });

  it('limits a /48 a day across its /64s', async () => {
    const w = world({ HEARTS_PER_DAY: '1', HEARTS_PER_APP_DAY: '100' });
    await list(w, 'tide');
    for (let n = 1; n <= 5; n++) expect((await heart(w, 'tide', `voter-48-${n}-aaaaaaaa`, true, { ip: `2001:db8:9:${n}::5` })).status, `/64 ${n}`).toBe(200);
    expect((await heart(w, 'tide', 'voter-48-6-aaaaaaaa', true, { ip: '2001:db8:9:6::5' })).status).toBe(429);
  });

  it('can be taken off by a reviewer for a time', async () => {
    const w = world();
    await list(w, 'tide', 'moon');
    const t0 = w.t.now;
    await heart(w, 'tide', ADA, true);
    await heart(w, 'tide', BOB, true, { ip: '198.51.100.2' });
    await heart(w, 'moon', ADA, true);
    w.t.now += 60_000;
    await heart(w, 'tide', 'c'.repeat(20), true, { ip: '198.51.100.3' });
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const drop = (q: string, token = boss) => w.call('DELETE', `/v1/admin/gallery/tide/hearts${q}`, { token });
    expect((await drop(`?from=${t0}&to=${t0 + 1000}`, ada)).status).toBe(403);
    for (const q of ['', `?from=${t0}`, `?from=x&to=1`, `?from=${t0 + 5}&to=${t0}`]) expect((await drop(q)).status, q).toBe(400);
    expect(await body(await drop(`?from=${t0}&to=${t0 + 1000}`))).toEqual({ deleted: 2 });
    expect((await body(await w.call('GET', '/v1/gallery/hearts'))).counts).toEqual({ tide: 1, moon: 1 });
    expect((await w.call('DELETE', '/v1/admin/gallery/tide/hearts?from=0&to=1')).status).toBe(401);
  });

  it('keeps neither the browser id nor the network address', async () => {
    const w = world();
    await list(w, 'tide');
    await heart(w, 'tide', ADA, true, { ip: '203.0.113.9' });
    await report(w, 'tide', { voter: BOB, reason: 'broken' }, { ip: '203.0.113.9' });
    const { results: tables } = await w.env.DB.prepare(
      "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '_cf_%' AND name != 'd1_migrations'",
    ).all<{ name: string }>();
    let rows = 0;
    for (const { name } of tables) {
      const { results } = await w.env.DB.prepare(`SELECT * FROM "${name}"`).all();
      rows += results.length;
      const text = JSON.stringify(results);
      for (const raw of [ADA, BOB, '203.0.113.9']) expect(text, `${name} holds ${raw}`).not.toContain(raw);
    }
    expect(rows).toBeGreaterThan(3); // the catalog, the heart, the report and rate counters were looked at
  });
});

describe('who may call', () => {
  it('lets in only the site, also before a POST', async () => {
    const w = world();
    await list(w, 'tide');
    const pre = await w.call('OPTIONS', '/v1/gallery/tide/heart', {
      headers: { origin: SITE, 'access-control-request-method': 'POST', 'access-control-request-headers': 'content-type' },
    });
    expect(pre.status).toBe(204);
    expect(pre.headers.get('access-control-allow-origin')).toBe(SITE);
    expect(pre.headers.get('access-control-allow-methods')).toContain('POST');
    expect(pre.headers.get('access-control-allow-headers')).toContain('content-type');
    // Another site, or a sandboxed app (origin "null"), is not let in.
    for (const origin of ['https://evil.test', 'null', 'https://site.test.evil.test', 'http://site.test']) {
      const p = await w.call('OPTIONS', '/v1/gallery/tide/heart', { headers: { origin, 'access-control-request-method': 'POST' } });
      expect(p.headers.get('access-control-allow-origin'), origin).toBeNull();
      const h = await heart(w, 'tide', ADA, true, { origin });
      expect(h.status, origin).toBe(403);
      expect(h.headers.get('access-control-allow-origin'), origin).toBeNull();
      const r = await report(w, 'tide', { voter: ADA, reason: 'broken' }, { origin });
      expect(r.status, origin).toBe(403);
      const g = await w.call('GET', '/v1/gallery/hearts', { headers: { origin } });
      expect(g.headers.get('access-control-allow-origin'), origin).toBeNull();
    }
    expect((await body(await w.call('GET', '/v1/gallery/hearts'))).counts).toEqual({ tide: 0 });
    // Without a page (no Origin) it works, as anyone could send that anyway.
    expect((await heart(w, 'tide', ADA, true, { origin: null })).status).toBe(200);
  });
});

describe('reports from the web', () => {
  it('takes one per browser and app, the newest standing, and shows them to reviewers', async () => {
    const w = world();
    await list(w, 'tide', 'moon');
    expect((await report(w, 'tide', { voter: ADA, reason: 'broken', note: 'Blank\u0000 window\u001b[2J.\n' })).status).toBe(200);
    w.t.now += 1000;
    expect((await report(w, 'tide', { voter: ADA, reason: 'unsafe', note: '  Asks for a password.  ' })).status).toBe(200);
    expect((await report(w, 'tide', { voter: BOB, reason: 'copy' })).status).toBe(200);
    expect((await report(w, 'moon', { voter: BOB, reason: 'other', note: 'Blank\u0000 window\u001b.' })).status).toBe(200);
    const { results } = await w.env.DB.prepare('SELECT app_id, reason, note FROM web_reports ORDER BY app_id, reason').all();
    expect(results).toEqual([
      { app_id: 'moon', reason: 'other', note: 'Blank  window .' },
      { app_id: 'tide', reason: 'copy', note: '' },
      { app_id: 'tide', reason: 'unsafe', note: 'Asks for a password.' },
    ]);
    expect((await report(w, 'tide', { voter: 'third-browser-0000', reason: 'broken' }, { ip: '198.51.100.4' })).status).toBe(200);
    // An account's report counts with the web ones of its app.
    const bob = await w.maker('bob');
    expect((await w.call('POST', '/v1/apps/moon/report', { token: bob, body: { reason: 'Steals.' } })).status).toBe(200);
    const boss = await w.maker('boss');
    const r = await body(await w.call('GET', '/v1/admin/reports', { token: boss }));
    expect(r.reports).toHaveLength(5);
    // Account reports first (browsers can send many), then web ones, the most reported apps first.
    expect(r.reports.map((x: any) => [x.source, x.app, x.count])).toEqual([
      ['account', 'moon', 2], ['web', 'tide', 3], ['web', 'tide', 3], ['web', 'tide', 3], ['web', 'moon', 2],
    ]);
    expect(r.reports).toContainEqual(expect.objectContaining({ app: 'tide', reason: 'unsafe', note: 'Asks for a password.', source: 'web', count: 3 }));
    expect(r.reports[0]).toEqual(expect.objectContaining({ app: 'moon', reason: 'Steals.', note: null, source: 'account', count: 2 }));
    expect(r.reports[4]).toEqual(expect.objectContaining({ app: 'moon', reason: 'other', source: 'web', count: 2 }));
  });

  it('refuses what it can not take', async () => {
    const w = world();
    await list(w, 'tide');
    for (const b of [
      { voter: ADA },
      { voter: ADA, reason: 'Broken' },
      { voter: ADA, reason: 'spam' },
      { voter: ADA, reason: ['broken'] },
      { voter: ADA, reason: 'other', note: 'x'.repeat(501) },
      { voter: ADA, reason: 'other', note: 5 },
      { voter: 'short', reason: 'other' },
      { reason: 'other' },
    ])
      expect((await report(w, 'tide', b)).status, JSON.stringify(b).slice(0, 60)).toBe(400);
    expect((await report(w, 'tide', { voter: ADA, reason: 'other', note: 'x'.repeat(500) })).status).toBe(200);
    expect((await report(w, 'nope', { voter: ADA, reason: 'other' })).status).toBe(404);
  });

  it('is limited per network, and per /48', async () => {
    const w = world({ WEB_REPORTS_PER_DAY: '2' });
    await list(w, 'tide');
    expect((await report(w, 'tide', { voter: ADA, reason: 'broken' })).status).toBe(200);
    expect((await report(w, 'tide', { voter: BOB, reason: 'broken' })).status).toBe(200);
    expect((await report(w, 'tide', { voter: BOB, reason: 'copy' })).status).toBe(429);
    expect((await report(w, 'tide', { voter: BOB, reason: 'copy' }, { ip: '198.51.100.7' })).status).toBe(200);
    // Six from one /48 (three networks' worth), then no more from any /64 in it.
    for (let n = 1; n <= 6; n++)
      expect((await report(w, 'tide', { voter: `rep48-voter-${n}-aaaa`, reason: 'other' }, { ip: `2001:db8:5:${(n + 1) >> 1}::1` })).status, `${n}`).toBe(200);
    expect((await report(w, 'tide', { voter: 'rep48-voter-7-aaaa', reason: 'other' }, { ip: '2001:db8:5:99::1' })).status).toBe(429);
  });

  it('are kept a year; hearts are kept', async () => {
    const w = world();
    await list(w, 'tide');
    await heart(w, 'tide', ADA, true);
    await report(w, 'tide', { voter: ADA, reason: 'broken' });
    w.t.now += 100 * DAY;
    await report(w, 'tide', { voter: BOB, reason: 'copy' });
    await sweep(w.env, w.t.now + 300 * DAY, 365 * DAY);
    expect((await w.env.DB.prepare('SELECT COUNT(*) AS n FROM web_reports').first<{ n: number }>())!.n).toBe(1);
    await sweep(w.env, w.t.now + 366 * DAY, 365 * DAY);
    expect((await w.env.DB.prepare('SELECT COUNT(*) AS n FROM web_reports').first<{ n: number }>())!.n).toBe(0);
    expect((await body(await w.call('GET', '/v1/gallery/hearts'))).counts).toEqual({ tide: 1 });
  });
});
