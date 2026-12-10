import { describe, expect, it } from 'vitest';
import { readVaffel } from '../src/vaffel';
import { app, concat, ICON, PNG, publishForm, sha, world, zip, type World } from './helpers';

const body = async (r: Response) => (await r.json()) as any;
const publish = (w: World, token: string, form: FormData) => w.call('POST', '/v1/apps', { token, raw: form });

/** Ada sends `id` and the boss approves it: the listing. */
async function listed(w: World, ada: string, boss: string, id: string, file?: Uint8Array) {
  const sent = await publish(w, ada, await publishForm(id, file ?? (await app())));
  expect(sent.status).toBe(201);
  const { submission } = await body(sent);
  const ok = await w.call('POST', `/v1/admin/submissions/${submission}/approve`, { token: boss });
  expect(ok.status).toBe(200);
  return (await body(ok)).app;
}

const index = async (w: World) => body(await w.call('GET', '/explore/index.json'));

describe('app files', () => {
  it('reads a good file and refuses a bad one', async () => {
    const good = await readVaffel(await app());
    expect(good.icon).toBe(ICON);
    expect(good.code.join('\n')).toContain('permissions.request');
    for (const [why, files, o] of [
      ['no page', { 'app/main.js': 'x' }, {}],
      ['outside its folder', { 'app/index.html': 'x', '../evil': 'x' }, {}],
      ['absolute', { 'app/index.html': 'x', '/etc/x': 'x' }, {}],
      ['backslash', { 'app/index.html': 'x', 'app\\x': 'x' }, {}],
      ['unexpected', { 'app/index.html': 'x', 'run.sh': 'x' }, {}],
      ['a file named app', { app: 'x', 'app/index.html': 'x' }, {}],
      ['a link', { 'app/index.html': 'x' }, { mode: 0o120777 }],
      ['says it is smaller than it unpacks', { 'app/index.html': 'x'.repeat(1000) }, { sizeLie: -10 }],
      ['says it is bigger than it unpacks', { 'app/index.html': 'x'.repeat(1000) }, { sizeLie: 10 }],
    ] as const) {
      await expect(readVaffel(await zip(files as Record<string, string>, o)), why).rejects.toThrow();
    }
    await expect(readVaffel(new TextEncoder().encode('not a zip'))).rejects.toThrow();
    // A file listed twice.
    const one = await zip({ 'app/index.html': 'x' }, { stored: true });
    await expect(readVaffel(await zip({ 'app/index.html': 'a', 'app/./index.html': 'b' }))).rejects.toThrow();
    expect(one.length).toBeGreaterThan(0);
  });

  it('caps what a file unpacks to', async () => {
    // 61 MiB of zeros deflates to a few hundred KiB: refused before it is all unpacked.
    const big = new Uint8Array(61 * 1024 * 1024);
    await expect(readVaffel(await zip({ 'app/index.html': 'x', 'app/big.bin': big }))).rejects.toThrow(/too big/);
  });
});

describe('publishing', () => {
  it('needs a session and a profile', async () => {
    const w = world();
    expect((await publish(w, '', await publishForm('tide', await app()))).status).toBe(401);
    const ada = await w.signIn('ada@example.com');
    expect((await body(await publish(w, ada, await publishForm('tide', await app())))).error.code).toBe('profile_needed');
  });

  it('checks the file, hash, icon, screenshot, permissions and listing like the app does', async () => {
    const w = world({ SUBMITS_PER_DAY: '100' });
    const ada = await w.maker('ada');
    const file = await app();
    const refused = async (over: Record<string, string | Blob | null>, f = file) => (await body(await publish(w, ada, await publishForm('tide', f, over)))).error.code;
    expect(await refused({ sha256: 'a'.repeat(64) })).toBe('bad_hash');
    expect(await refused({ sha256: null })).toBe('bad_hash');
    expect(await refused({ id: 'Tide Clock' })).toBe('bad_listing');
    expect(await refused({ name: 'x'.repeat(61) })).toBe('bad_listing');
    expect(await refused({ tagline: 'two\nlines' })).toBe('bad_listing');
    expect(await refused({ description: 'x'.repeat(1001) })).toBe('bad_listing');
    expect(await refused({ remixed_from: 'tide' })).toBe('bad_listing');
    expect(await refused({ remixed_from: 'Not An Id' })).toBe('bad_listing');
    expect(await refused({ screenshot: new File([new TextEncoder().encode('GIF89a')], 'x.gif') })).toBe('bad_screenshot');
    expect(await refused({ screenshot: new File([concat([PNG, new Uint8Array(4 * 1024 * 1024)])], 'x.png') })).toBe('bad_screenshot');
    expect(await refused({ screenshot: null })).toBe('bad_screenshot');
    expect(await refused({ icon: new File(['<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>'], 'i.svg') })).toBe('bad_icon');
    expect(await refused({ icon: new File([`<svg xmlns="http://www.w3.org/2000/svg"><desc>${'x'.repeat(256 * 1024)}</desc></svg>`], 'i.svg') })).toBe('bad_icon');
    // The file's own icon is checked too.
    const badIcon = await app({ 'icon.svg': '<svg xmlns="http://www.w3.org/2000/svg" onload="x"/>' });
    expect(await refused({ sha256: await sha(badIcon) }, badIcon)).toBe('bad_icon');
    // Permissions: never fewer than the code asks for, never full, never unknown.
    expect(await refused({ powers: '["notifications"]' })).toBe('powers_missing');
    expect(await refused({ powers: '["internet","full"]' })).toBe('bad_listing');
    expect(await refused({ powers: 'internet' })).toBe('bad_listing');
    const unreadable = await app({ 'app/index.html': '<script>app.permissions.request(wanted)</script>' });
    expect(await refused({ sha256: await sha(unreadable) }, unreadable)).toBe('powers_unreadable');
    const broken = await zip({ 'app/main.js': 'x' });
    expect(await refused({ sha256: await sha(broken) }, broken)).toBe('bad_file');
    expect(await w.env.DB.prepare('SELECT * FROM submissions').first()).toBeNull();
    expect((await w.env.FILES.list()).objects).toHaveLength(0);
  });

  it('limits sendings per account a day, counting refused ones', async () => {
    const w = world({ SUBMITS_PER_DAY: '2' });
    const ada = await w.maker('ada');
    const form = async () => publishForm('tide', await app(), { sha256: 'a'.repeat(64) });
    expect((await body(await publish(w, ada, await form()))).error.code).toBe('bad_hash');
    expect((await body(await publish(w, ada, await form()))).error.code).toBe('bad_hash');
    expect((await body(await publish(w, ada, await form()))).error.code).toBe('too_many');
  });

  it('refuses a file over 25 MiB', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const big = new Uint8Array(25 * 1024 * 1024 + 1);
    const res = await publish(w, ada, await publishForm('tide', big));
    expect(res.status).toBe(413);
  });

  it('queues a good app for review, where only admins see it', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const res = await publish(w, ada, await publishForm('tide', await app(), { powers: '["internet","notifications"]' }));
    expect(res.status).toBe(201);
    const { submission } = await body(res);
    // Ada is no reviewer.
    expect((await w.call('GET', '/v1/admin/submissions', { token: ada })).status).toBe(403);
    expect((await w.call('POST', `/v1/admin/submissions/${submission}/approve`, { token: ada })).status).toBe(403);
    const queue = await body(await w.call('GET', '/v1/admin/submissions', { token: boss }));
    expect(queue.submissions).toHaveLength(1);
    expect(queue.submissions[0]).toMatchObject({ app: 'tide', maker: '@ada', detected_powers: ['internet'], listing: { powers: ['internet', 'notifications'] } });
    const file = await w.call('GET', `/v1/admin/submissions/${submission}/icon`, { token: boss });
    expect(file.headers.get('content-disposition')).toContain('attachment');
    expect(await file.text()).toBe(ICON);
    // Not in the public catalog, and its files can't be reached from there.
    expect((await w.call('GET', `/explore/pending/${submission}/icon.svg`)).status).toBe(404);
    expect((await w.call('GET', '/explore/index.json')).status).toBe(404);
  });

  it('approves into index.json, format 1, the order kept and new apps last', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const first = await listed(w, ada, boss, 'tide');
    expect(first).toMatchObject({
      id: 'tide', name: 'Tide Clock', maker: 'ADA (@ada)', version: 1, published: '2026-12-10', powers: ['internet'],
      file: 'apps/tide/1.vaffel', icon: 'apps/tide/icon.svg', screenshot: 'apps/tide/1.png', size: (await app()).length,
    });
    await listed(w, ada, boss, 'moon', await app({ 'app/x.js': 'moon' }));
    // A new version keeps its place.
    w.t.now += 86_400_000;
    const v2 = await app({ 'app/index.html': '<p>v2</p>' });
    const second = await listed(w, ada, boss, 'tide', v2);
    expect(second).toMatchObject({ version: 2, file: 'apps/tide/2.vaffel', sha256: await sha(v2), powers: [], published: '2026-12-11' });
    const idx = await index(w);
    expect(idx.format).toBe(1);
    expect(idx.updated).toBe('2026-12-11');
    expect(idx.apps.map((a: any) => [a.id, a.version])).toEqual([['tide', 2], ['moon', 1]]);
    // The files are served beside it, and match the listing.
    const got = new Uint8Array(await (await w.call('GET', '/explore/apps/tide/2.vaffel')).arrayBuffer());
    expect(await sha(got)).toBe(second.sha256);
    const icon = await w.call('GET', '/explore/apps/tide/icon.svg');
    expect(icon.headers.get('content-type')).toBe('image/svg+xml; charset=utf-8');
    expect(icon.headers.get('content-security-policy')).toContain("default-src 'none'");
    expect(await icon.text()).toBe(ICON); // read to the end: an unread R2 body upsets the test runner
    expect((await w.call('GET', '/explore/apps/tide%2F..%2F..%2Fpending%2Fx')).status).toBe(404);
  });

  it('never lists an app its maker removed while it was being approved', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const { submission } = await body(await publish(w, ada, await publishForm('tide', await app())));
    // The reviewer's approval has claimed it when the maker removes the app.
    await w.env.DB.prepare("UPDATE submissions SET status = 'approving' WHERE id = ?").bind(submission).run();
    expect((await w.call('DELETE', '/v1/apps/tide', { token: ada })).status).toBe(200);
    const s = await w.env.DB.prepare('SELECT status FROM submissions WHERE id = ?').bind(submission).first<{ status: string }>();
    expect(s!.status).toBe('withdrawn');
    // Listing is guarded on the submission still being approved.
    const { listStatement } = await import('../src/catalog');
    await listStatement(w.env, { id: 'tide' } as any, submission).run();
    expect(await w.env.DB.prepare('SELECT COUNT(*) AS n FROM catalog').first('n')).toBe(0);
  });

  it('withdraws, through the real approval, when the maker removes the app half-way, leaving nothing public', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const { submission } = await body(await publish(w, ada, await publishForm('tide', await app())));
    const { approve, remove } = await import('../src/publish');
    const maker = (await w.env.DB.prepare("SELECT * FROM accounts WHERE handle = 'ada'").first<any>())!;
    // The maker removes the app while the files are being copied.
    let removed = false;
    const files = new Proxy(w.env.FILES, {
      get(target, k) {
        if (k === 'put')
          return async (...args: Parameters<R2Bucket['put']>) => {
            const out = await target.put(...args);
            if (!removed) {
              removed = true;
              await remove(w.env, maker, 'tide', false, w.t.now);
            }
            return out;
          };
        const v = Reflect.get(target, k);
        return typeof v === 'function' ? v.bind(target) : v;
      },
    });
    const res = await approve({ ...w.env, FILES: files }, submission, w.t.now);
    expect(res.status).toBe(409);
    expect((await w.env.DB.prepare('SELECT status FROM submissions WHERE id = ?').bind(submission).first<{ status: string }>())!.status).toBe('withdrawn');
    expect(await w.env.DB.prepare('SELECT COUNT(*) AS n FROM catalog').first('n')).toBe(0);
    expect((await w.env.FILES.list({ prefix: 'explore/' })).objects).toHaveLength(0);
  });

  it('puts a sending back in the queue when approving it fails', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const { submission } = await body(await publish(w, ada, await publishForm('tide', await app())));
    await w.env.FILES.delete(`pending/${submission}/icon.svg`);
    // The handler throws; the Worker's entry point turns that into a 500.
    await expect(w.call('POST', `/v1/admin/submissions/${submission}/approve`, { token: boss })).rejects.toThrow('pending file missing');
    expect((await w.env.DB.prepare('SELECT status FROM submissions WHERE id = ?').bind(submission).first<{ status: string }>())!.status).toBe('pending');
    expect(await w.env.DB.prepare('SELECT COUNT(*) AS n FROM catalog').first('n')).toBe(0);
  });

  it('records a remix as remixed_from', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const res = await publish(w, ada, await publishForm('tide-mine', await app(), { remixed_from: 'tide' }));
    await w.call('POST', `/v1/admin/submissions/${(await body(res)).submission}/approve`, { token: boss });
    expect((await index(w)).apps[0].remixed_from).toBe('tide');
  });

  it('rejects with a reason the maker sees', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const { submission } = await body(await publish(w, ada, await publishForm('tide', await app())));
    expect((await w.call('POST', `/v1/admin/submissions/${submission}/reject`, { token: boss, body: { reason: 'Blank screen.' } })).status).toBe(200);
    expect((await w.call('POST', `/v1/admin/submissions/${submission}/approve`, { token: boss })).status).toBe(409);
    const mine = await body(await w.call('GET', '/v1/apps/mine', { token: ada }));
    expect(mine.submissions[0]).toMatchObject({ status: 'rejected', reason: 'Blank screen.' });
    expect((await w.env.FILES.list({ prefix: 'pending/' })).objects).toHaveLength(0);
  });

  it("keeps an id its maker's: others can't send it, update it or remove it", async () => {
    const w = world();
    const ada = await w.maker('ada');
    const eve = await w.maker('eve');
    const boss = await w.maker('boss');
    await listed(w, ada, boss, 'tide');
    expect((await body(await publish(w, eve, await publishForm('tide', await app())))).error.code).toBe('id_taken');
    expect((await body(await w.call('DELETE', '/v1/apps/tide', { token: eve }))).error.code).toBe('not_yours');
    expect((await index(w)).apps).toHaveLength(1);
    // Ada removes it: gone from the catalog and the site; the id stays hers.
    expect(await body(await w.call('DELETE', '/v1/apps/tide', { token: ada }))).toMatchObject({ removed: true });
    expect((await index(w)).apps).toHaveLength(0);
    expect((await w.call('GET', '/explore/apps/tide/1.vaffel')).status).toBe(404);
    expect((await body(await publish(w, eve, await publishForm('tide', await app())))).error.code).toBe('id_taken');
    // Sent again, it is version 2: a number is never used twice.
    expect((await listed(w, ada, boss, 'tide')).version).toBe(2);
  });

  it('lets a newer sending replace one still waiting', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const one = (await body(await publish(w, ada, await publishForm('tide', await app())))).submission;
    await publish(w, ada, await publishForm('tide', await app(), { tagline: 'Better.' }));
    const queue = await body(await w.call('GET', '/v1/admin/submissions', { token: boss }));
    expect(queue.submissions.map((s: any) => s.listing.tagline)).toEqual(['Better.']);
    expect((await w.call('POST', `/v1/admin/submissions/${one}/approve`, { token: boss })).status).toBe(409);
  });

  it('brings in the catalog from before, keeping its order, ids owned by no maker', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const old = (id: string) => ({
      id, name: id, tagline: 't', category: 'c', maker: 'OpenVaffel', licence: 'MIT', version: 3, published: '2026-12-09', powers: [],
      file: `apps/${id}/3.vaffel`, sha256: 'b'.repeat(64), size: 10, icon: `apps/${id}/icon.svg`, screenshot: `apps/${id}/3.png`, extra: 'dropped',
    });
    expect((await w.call('POST', '/v1/admin/catalog/import', { token: ada, body: {} })).status).toBe(403);
    const res = await w.call('POST', '/v1/admin/catalog/import', { token: boss, body: { format: 1, apps: [old('habit-grid'), { id: 'Bad' }, old('tally')] } });
    expect(await body(res)).toEqual({ imported: ['habit-grid', 'tally'], skipped: ['Bad'] });
    await listed(w, ada, boss, 'tide');
    const idx = await index(w);
    expect(idx.apps.map((a: any) => a.id)).toEqual(['habit-grid', 'tally', 'tide']);
    expect(idx.apps[0].extra).toBeUndefined();
    expect((await body(await publish(w, ada, await publishForm('tally', await app())))).error.code).toBe('id_taken');
  });
});

describe('getting apps from Explore', () => {
  it('needs an account, records the get once a day, and answers with the listing', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const entry = await listed(w, ada, boss, 'tide');
    const bob = await w.signIn('bob@example.com');
    expect((await w.call('POST', '/v1/explore/get', { body: { id: 'tide' } })).status).toBe(401);
    expect((await w.call('POST', '/v1/explore/get', { token: bob, body: { id: 'nope' } })).status).toBe(404);
    expect((await w.call('POST', '/v1/explore/get', { token: bob, body: { id: '../x' } })).status).toBe(400);
    const got = await body(await w.call('POST', '/v1/explore/get', { token: bob, body: { id: 'tide' } }));
    expect(got).toEqual({
      app: entry,
      file_url: 'https://site.test/explore/apps/tide/1.vaffel',
      icon_url: 'https://site.test/explore/apps/tide/icon.svg',
      screenshot_url: 'https://site.test/explore/apps/tide/1.png',
    });
    await w.call('POST', '/v1/explore/get', { token: bob, body: { id: 'tide' } });
    w.t.now += 86_400_000;
    await w.call('POST', '/v1/explore/get', { token: bob, body: { id: 'tide' } });
    expect((await w.env.DB.prepare('SELECT COUNT(*) AS n FROM gets').first<{ n: number }>())!.n).toBe(2);
    expect(await body(await w.call('GET', '/v1/explore/gets', { token: bob }))).toEqual({ gets: [{ id: 'tide', last: '2026-12-11', listed: true }] });
    // The maker sees how many accounts got it.
    expect((await body(await w.call('GET', '/v1/apps/mine', { token: ada }))).apps).toEqual([{ id: 'tide', version: 1, listed: true, gets: 1 }]);
    const s = await body(await w.call('GET', '/v1/admin/stats?days=2', { token: boss }));
    expect(s.days.map((d: any) => d.explore_gets)).toEqual([1, 1]);
  });

  it('limits gets per account', async () => {
    const w = world({ GETS_PER_HOUR: '2' });
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    await listed(w, ada, boss, 'tide');
    for (let i = 0; i < 2; i++) expect((await w.call('POST', '/v1/explore/get', { token: ada, body: { id: 'tide' } })).status).toBe(200);
    expect((await w.call('POST', '/v1/explore/get', { token: ada, body: { id: 'tide' } })).status).toBe(429);
  });

  it('takes reports, one per account and app, within a limit', async () => {
    const w = world({ REPORTS_PER_DAY: '2' });
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    await listed(w, ada, boss, 'tide');
    const bob = await w.signIn('bob@example.com');
    const rep = (reason: unknown) => w.call('POST', '/v1/apps/tide/report', { token: bob, body: { reason } });
    expect((await rep('')).status).toBe(400);
    expect((await rep('Asks for my password.')).status).toBe(200);
    expect((await rep('Still asks for my password.')).status).toBe(200);
    expect((await rep('Again.')).status).toBe(429);
    expect((await w.call('POST', '/v1/apps/nope/report', { token: ada, body: { reason: 'x' } })).status).toBe(404);
    expect((await w.call('GET', '/v1/admin/reports', { token: ada })).status).toBe(403);
    const r = await body(await w.call('GET', '/v1/admin/reports', { token: boss }));
    expect(r.reports).toEqual([expect.objectContaining({ app: 'tide', reason: 'Still asks for my password.', count: 1 })]);
  });
});

describe('deleting an account', () => {
  it('takes away what was kept, and its apps leave Explore with their ids still taken', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    await listed(w, ada, boss, 'tide');
    await publish(w, ada, await publishForm('moon', await app()));
    await w.call('POST', '/v1/explore/get', { token: ada, body: { id: 'tide' } });
    expect((await w.call('DELETE', '/v1/account', { token: ada })).status).toBe(200);
    expect((await w.call('GET', '/v1/account', { token: ada })).status).toBe(401);
    expect((await index(w)).apps).toHaveLength(0);
    for (const t of ['accounts', 'sessions', 'gets', 'submissions']) {
      const n = (await w.env.DB.prepare(`SELECT COUNT(*) AS n FROM ${t} WHERE ${t === 'accounts' ? "email = 'ada@example.com'" : "1"}`).first<{ n: number }>())!.n;
      expect(n, t).toBe(t === 'sessions' ? 1 : 0); // the boss's session stays
    }
    expect((await w.env.FILES.list({ prefix: 'pending/' })).objects).toHaveLength(0);
    // The id is no one's to take.
    const eve = await w.maker('eve');
    expect((await body(await publish(w, eve, await publishForm('tide', await app())))).error.code).toBe('id_taken');
  });
});
