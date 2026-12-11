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

/** A zip whose second entry's data lies inside the first's: the first is
 *  stored, and its bytes are the second's whole local entry. */
async function overlapping(): Promise<Uint8Array> {
  const inner = await zip({ 'app/b.js': 'b' }, { stored: true });
  const innerLocal = inner.subarray(0, 30 + 'app/b.js'.length + 1);
  const z = await zip([['app/index.html', innerLocal], ['app/b.js', 'b']], { stored: true });
  const v = new DataView(z.buffer, z.byteOffset, z.byteLength);
  const cd = v.getUint32(z.length - 22 + 16, true);
  // The second central entry points into the first's data.
  v.setUint32(cd + 46 + 'app/index.html'.length + 42, 30 + 'app/index.html'.length, true);
  return z;
}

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
    // A path through `.`.
    await expect(readVaffel(await zip({ 'app/index.html': 'a', 'app/./x.js': 'b' }))).rejects.toThrow(/leaves its folder/);
  });

  it("refuses zips it can't read safely", async () => {
    const page = { 'app/index.html': 'x'.repeat(100) };
    expect((await readVaffel(await zip(page))).code).toHaveLength(1);
    const both = (f: (v: DataView, at: number) => void) => (c: DataView, l: DataView) => {
      // The same field is at a different place in the central and the local header.
      f(c, 0);
      f(l, -2);
    };
    const flags = (bit: number) => both((v, d) => v.setUint16(8 + d, v.getUint16(8 + d, true) | bit, true));
    const cases: [string, Uint8Array, RegExp][] = [
      ['encrypted', await zip(page, { patch: flags(1) }), /encrypted/],
      ['zip64', await zip(page, { patch: (c) => c.setUint32(24, 0xffffffff, true) }), /zip64/],
      ['another method', await zip(page, { patch: both((v, d) => v.setUint16(10 + d, 12, true)) }), /unknown way/],
      ['a CRC that is wrong', await zip(page, { patch: both((v, d) => v.setUint32(16 + d, v.getUint32(16 + d, true) ^ 1, true)) }), /damaged/],
      ['a file listed twice', await zip([['app/index.html', 'a'], ['app/index.html', 'b']]), /twice/],
      ['a file listed twice, but for case', await zip({ 'app/index.html': 'a', 'app/INDEX.html': 'b' }), /twice/],
      ['a file listed twice, but for Unicode form', await zip({ 'app/index.html': 'a', 'app/caf\u00e9.js': 'b', 'app/cafe\u0301.js': 'c' }, { flags: 0x800 }), /twice/],
      ['a name both a file and a folder', await zip({ 'app/index.html': 'a', 'app/x': 'b', 'app/x/y.js': 'c' }), /both a file and a folder/],
      ['a non-ASCII name not marked UTF-8', await zip({ 'app/index.html': 'a', 'app/\u00e9.js': 'b' }), /UTF-8/],
      ['entries that overlap', await overlapping(), /overlap/],
    ];
    for (const [why, z, err] of cases) await expect(readVaffel(z), why).rejects.toThrow(err);
    // Marked UTF-8, the same name is fine.
    expect((await readVaffel(await zip({ 'app/index.html': 'a', 'app/\u00e9.js': 'b' }, { flags: 0x800 }))).code).toHaveLength(2);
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
    expect((await publish(w, '', await publishForm('tide--ada', await app()))).status).toBe(401);
    const ada = await w.signIn('ada@example.com');
    expect((await body(await publish(w, ada, await publishForm('tide--ada', await app())))).error.code).toBe('profile_needed');
  });

  it('checks the file, hash, icon, screenshot, permissions and listing like the app does', async () => {
    const w = world({ SUBMITS_PER_DAY: '100' });
    const ada = await w.maker('ada');
    const file = await app();
    const refused = async (over: Record<string, string | Blob | null>, f = file) => (await body(await publish(w, ada, await publishForm('tide--ada', f, over)))).error.code;
    expect(await refused({ sha256: 'a'.repeat(64) })).toBe('bad_hash');
    expect(await refused({ sha256: null })).toBe('bad_hash');
    expect(await refused({ id: 'Tide Clock' })).toBe('bad_listing');
    expect(await refused({ name: 'x'.repeat(61) })).toBe('bad_listing');
    expect(await refused({ tagline: 'two\nlines' })).toBe('bad_listing');
    expect(await refused({ description: 'x'.repeat(1001) })).toBe('bad_listing');
    expect(await refused({ remixed_from: 'tide--ada' })).toBe('bad_listing');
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
    const form = async () => publishForm('tide--ada', await app(), { sha256: 'a'.repeat(64) });
    expect((await body(await publish(w, ada, await form()))).error.code).toBe('bad_hash');
    expect((await body(await publish(w, ada, await form()))).error.code).toBe('bad_hash');
    expect((await body(await publish(w, ada, await form()))).error.code).toBe('too_many');
  });

  it('refuses a body over the limit as it arrives, with no Content-Length', async () => {
    const w = world();
    const ada = await w.maker('ada');
    let sent = 0;
    const chunk = new Uint8Array(1 << 20);
    const endless = new ReadableStream<Uint8Array>({
      pull(c) {
        sent += chunk.length;
        c.enqueue(chunk);
      },
    });
    const res = await w.call('POST', '/v1/apps', { token: ada, raw: endless, headers: { 'content-type': 'multipart/form-data; boundary=x' } });
    expect(res.status).toBe(413);
    // Given up just past the limit, not read to the end.
    expect(sent).toBeLessThan(40 << 20);
  });

  it('refuses a file over 25 MiB', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const big = new Uint8Array(25 * 1024 * 1024 + 1);
    const res = await publish(w, ada, await publishForm('tide--ada', big));
    expect(res.status).toBe(413);
  });

  it('queues a good app for review, where only admins see it', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const res = await publish(w, ada, await publishForm('tide--ada', await app(), { powers: '["internet","notifications"]' }));
    expect(res.status).toBe(201);
    const { submission } = await body(res);
    // Ada is no reviewer.
    expect((await w.call('GET', '/v1/admin/submissions', { token: ada })).status).toBe(403);
    expect((await w.call('POST', `/v1/admin/submissions/${submission}/approve`, { token: ada })).status).toBe(403);
    const queue = await body(await w.call('GET', '/v1/admin/submissions', { token: boss }));
    expect(queue.submissions).toHaveLength(1);
    expect(queue.submissions[0]).toMatchObject({ app: 'tide--ada', maker: '@ada', detected_powers: ['internet'], listing: { powers: ['internet', 'notifications'] } });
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
    const first = await listed(w, ada, boss, 'tide--ada');
    expect(first).toMatchObject({
      id: 'tide--ada', name: 'Tide Clock', maker: 'ADA (@ada)', version: 1, published: '2026-12-10', powers: ['internet'],
      file: 'apps/tide--ada/1.vaffel', icon: 'apps/tide--ada/icon.svg', screenshot: 'apps/tide--ada/1.png', size: (await app()).length,
    });
    await listed(w, ada, boss, 'moon--ada', await app({ 'app/x.js': 'moon--ada' }));
    // A new version keeps its place.
    w.t.now += 86_400_000;
    const v2 = await app({ 'app/index.html': '<p>v2</p>' });
    const second = await listed(w, ada, boss, 'tide--ada', v2);
    expect(second).toMatchObject({ version: 2, file: 'apps/tide--ada/2.vaffel', sha256: await sha(v2), powers: [], published: '2026-12-11' });
    const idx = await index(w);
    expect(idx.format).toBe(1);
    expect(idx.updated).toBe('2026-12-11');
    expect(idx.apps.map((a: any) => [a.id, a.version])).toEqual([['tide--ada', 2], ['moon--ada', 1]]);
    // The files are served beside it, and match the listing.
    const got = new Uint8Array(await (await w.call('GET', '/explore/apps/tide--ada/2.vaffel')).arrayBuffer());
    expect(await sha(got)).toBe(second.sha256);
    const icon = await w.call('GET', '/explore/apps/tide--ada/icon.svg');
    expect(icon.headers.get('content-type')).toBe('image/svg+xml; charset=utf-8');
    expect(icon.headers.get('content-security-policy')).toContain("default-src 'none'");
    expect(await icon.text()).toBe(ICON); // read to the end: an unread R2 body upsets the test runner
    expect((await w.call('GET', '/explore/apps/tide--ada%2F..%2F..%2Fpending%2Fx')).status).toBe(404);
  });

  it('withdraws a sending being approved when its maker removes the app, and the catalog then refuses to list it', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const { submission } = await body(await publish(w, ada, await publishForm('tide--ada', await app())));
    // The reviewer's approval has claimed it when the maker removes the app.
    await w.env.DB.prepare("UPDATE submissions SET status = 'approving' WHERE id = ?").bind(submission).run();
    expect((await w.call('DELETE', '/v1/apps/tide--ada', { token: ada })).status).toBe(200);
    const s = await w.env.DB.prepare('SELECT status FROM submissions WHERE id = ?').bind(submission).first<{ status: string }>();
    expect(s!.status).toBe('withdrawn');
    // Listing is guarded on the submission still being approved.
    const { listStatement } = await import('../src/catalog');
    await listStatement(w.env, { id: 'tide--ada' } as any, submission).run();
    expect(await w.env.DB.prepare('SELECT COUNT(*) AS n FROM catalog').first('n')).toBe(0);
  });

  it('withdraws, through the real approval, when the maker removes the app half-way, leaving nothing public', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const { submission } = await body(await publish(w, ada, await publishForm('tide--ada', await app())));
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
              await remove(w.env, maker, 'tide--ada', false, w.t.now);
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
    const { submission } = await body(await publish(w, ada, await publishForm('tide--ada', await app())));
    await w.env.FILES.delete(`pending/${submission}/icon.svg`);
    // The handler throws; the Worker's entry point turns that into a 500.
    await expect(w.call('POST', `/v1/admin/submissions/${submission}/approve`, { token: boss })).rejects.toThrow('pending file missing');
    expect((await w.env.DB.prepare('SELECT status FROM submissions WHERE id = ?').bind(submission).first<{ status: string }>())!.status).toBe('pending');
    expect(await w.env.DB.prepare('SELECT COUNT(*) AS n FROM catalog').first('n')).toBe(0);
    // Nothing of it was left public, and the version listed before stays.
    expect((await w.env.FILES.list({ prefix: 'explore/apps/' })).objects).toHaveLength(0);
    const v1 = await listed(w, ada, boss, 'moon--ada');
    const { submission: again } = await body(await publish(w, ada, await publishForm('moon--ada', await app({ 'app/x.js': 'v2' }))));
    await w.env.FILES.delete(`pending/${again}/icon.svg`);
    await expect(w.call('POST', `/v1/admin/submissions/${again}/approve`, { token: boss })).rejects.toThrow('pending file missing');
    expect((await index(w)).apps).toEqual([v1]);
    expect((await w.env.FILES.list({ prefix: 'explore/apps/moon--ada/' })).objects.map((o) => o.key).sort()).toEqual(
      ['explore/apps/moon--ada/1.png', 'explore/apps/moon--ada/1.vaffel', 'explore/apps/moon--ada/icon.svg'],
    );
  });

  it('approves one version of an app at a time', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const { submission: first } = await body(await publish(w, ada, await publishForm('tide--ada', await app())));
    await w.env.DB.prepare("UPDATE submissions SET status = 'approving', decided_at = ? WHERE id = ?").bind(w.t.now, first).run();
    const { submission: second } = await body(await publish(w, ada, await publishForm('tide--ada', await app({ 'app/x.js': 'v2' }))));
    const res = await w.call('POST', `/v1/admin/submissions/${second}/approve`, { token: boss });
    expect((await body(res)).error.code).toBe('app_busy');
    expect((await w.env.DB.prepare('SELECT status FROM submissions WHERE id = ?').bind(second).first<{ status: string }>())!.status).toBe('pending');
    // An approval that died half-way holds nothing up for long, and its sending can be approved later.
    w.t.now += 11 * 60_000;
    expect((await w.call('POST', `/v1/admin/submissions/${second}/approve`, { token: boss })).status).toBe(200);
    expect((await w.call('POST', `/v1/admin/submissions/${first}/approve`, { token: boss })).status).toBe(200);
    expect((await index(w)).apps.map((a: any) => a.version)).toEqual([2]);
  });

  it("takes a new id only when it ends in the maker's handle, the admins any", async () => {
    const w = world();
    const ada = await w.maker('ada');
    const kari = await w.maker('kari_n');
    const boss = await w.maker('boss');
    const code = async (who: string, id: string) => {
      const r = await publish(w, who, await publishForm(id, await app()));
      return r.ok ? 'ok' : (await body(r)).error.code;
    };
    for (const id of ['tide', 'tide-ada', 'tide--adam', 'tide--kari-n', 'tide--ada-x', 'x--ada--eve']) expect(await code(ada, id)).toBe('bad_listing');
    const refused = await body(await publish(w, ada, await publishForm('tide', await app())));
    expect(refused.error.message).toBe("A new app's id ends in --ada.");
    expect(await code(ada, 'tide--ada')).toBe('ok');
    expect(await code(ada, 'a--b--ada')).toBe('ok');
    // A handle's _ is - in the id.
    expect(await code(kari, 'tide--kari_n')).toBe('bad_listing');
    expect(await code(kari, 'tide--kari-n')).toBe('ok');
    expect(await code(boss, 'clock')).toBe('ok');
    // Nothing was kept for a refused id.
    expect(await w.env.DB.prepare("SELECT 1 FROM apps WHERE id = 'tide'").first()).toBeNull();
  });

  it('keeps every app in index.json when several are approved at once', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const ids = ['tide--ada', 'moon--ada', 'sun--ada', 'star--ada'];
    const subs: string[] = [];
    for (const id of ids) subs.push((await body(await publish(w, ada, await publishForm(id, await app({ [`app/${id}.js`]: id }))))).submission);
    const rs = await Promise.all(subs.map((s) => w.call('POST', `/v1/admin/submissions/${s}/approve`, { token: boss })));
    for (const r of rs) expect(r.status).toBe(200);
    expect((await index(w)).apps.map((a: any) => a.id).sort()).toEqual([...ids].sort());
  });

  it('writes index.json again when the catalog changed while it was being written', async () => {
    const w = world();
    const { writeIndex, listStatement } = await import('../src/catalog');
    const entry = (id: string) => ({ id, name: id }) as any;
    await listStatement(w.env, entry('tide--ada')).run();
    // While the first write is on its way, another change lists 'moon--ada' and writes the index first.
    let raced = false;
    const files = new Proxy(w.env.FILES, {
      get(target, k) {
        if (k === 'put')
          return async (...args: Parameters<R2Bucket['put']>) => {
            if (!raced) {
              raced = true;
              await listStatement(w.env, entry('moon--ada')).run();
              await writeIndex(w.env, w.t.now);
            }
            return target.put(...args);
          };
        const v = Reflect.get(target, k);
        return typeof v === 'function' ? v.bind(target) : v;
      },
    });
    await writeIndex({ ...w.env, FILES: files }, w.t.now);
    expect((await index(w)).apps.map((a: any) => a.id)).toEqual(['tide--ada', 'moon--ada']);
  });

  it("never lists a sending whose app no longer belongs to its maker", async () => {
    const w = world();
    const ada = await w.maker('ada');
    const { submission } = await body(await publish(w, ada, await publishForm('tide--ada', await app())));
    const { listStatement } = await import('../src/catalog');
    await w.env.DB.prepare("UPDATE submissions SET status = 'approved' WHERE id = ?").bind(submission).run();
    await w.env.DB.prepare("UPDATE apps SET account_id = NULL WHERE id = 'tide--ada'").run();
    await listStatement(w.env, { id: 'tide--ada' } as any, submission).run();
    expect(await w.env.DB.prepare('SELECT COUNT(*) AS n FROM catalog').first('n')).toBe(0);
  });

  it("lists nothing of an account deleted while one of its apps is being approved", async () => {
    const w = world();
    const ada = await w.maker('ada');
    const { submission } = await body(await publish(w, ada, await publishForm('tide--ada', await app())));
    const { approve } = await import('../src/publish');
    const { deleteAccount } = await import('../src/account');
    const maker = (await w.env.DB.prepare("SELECT * FROM accounts WHERE handle = 'ada'").first<any>())!;
    // The account is deleted while the files are being copied.
    let deleted = false;
    const files = new Proxy(w.env.FILES, {
      get(target, k) {
        if (k === 'put')
          return async (...args: Parameters<R2Bucket['put']>) => {
            const out = await target.put(...args);
            if (!deleted) {
              deleted = true;
              await deleteAccount(w.env, maker, w.t.now);
            }
            return out;
          };
        const v = Reflect.get(target, k);
        return typeof v === 'function' ? v.bind(target) : v;
      },
    });
    const res = await approve({ ...w.env, FILES: files }, submission, w.t.now);
    expect(res.status).toBe(409);
    expect(await w.env.DB.prepare('SELECT COUNT(*) AS n FROM catalog').first('n')).toBe(0);
    expect((await w.env.FILES.list({ prefix: 'explore/apps/' })).objects).toHaveLength(0);
  });

  it('records a remix as remixed_from', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const res = await publish(w, ada, await publishForm('tide-mine--ada', await app(), { remixed_from: 'tide--ada' }));
    await w.call('POST', `/v1/admin/submissions/${(await body(res)).submission}/approve`, { token: boss });
    expect((await index(w)).apps[0].remixed_from).toBe('tide--ada');
  });

  it('rejects with a reason the maker sees', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const { submission } = await body(await publish(w, ada, await publishForm('tide--ada', await app())));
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
    await listed(w, ada, boss, 'tide--ada');
    expect((await body(await publish(w, eve, await publishForm('tide--ada', await app())))).error.code).toBe('id_taken');
    expect((await body(await w.call('DELETE', '/v1/apps/tide--ada', { token: eve }))).error.code).toBe('not_yours');
    expect((await index(w)).apps).toHaveLength(1);
    // Ada removes it: gone from the catalog and the site; the id stays hers.
    expect(await body(await w.call('DELETE', '/v1/apps/tide--ada', { token: ada }))).toMatchObject({ removed: true });
    expect((await index(w)).apps).toHaveLength(0);
    expect((await w.call('GET', '/explore/apps/tide--ada/1.vaffel')).status).toBe(404);
    expect((await body(await publish(w, eve, await publishForm('tide--ada', await app())))).error.code).toBe('id_taken');
    // Sent again, it is version 2: a number is never used twice.
    expect((await listed(w, ada, boss, 'tide--ada')).version).toBe(2);
  });

  it('lets a newer sending replace one still waiting', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const one = (await body(await publish(w, ada, await publishForm('tide--ada', await app())))).submission;
    await publish(w, ada, await publishForm('tide--ada', await app(), { tagline: 'Better.' }));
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
    await listed(w, ada, boss, 'tide--ada');
    const idx = await index(w);
    expect(idx.apps.map((a: any) => a.id)).toEqual(['habit-grid', 'tally', 'tide--ada']);
    expect(idx.apps[0].extra).toBeUndefined();
    expect((await body(await publish(w, ada, await publishForm('tally', await app())))).error.code).toBe('id_taken');
  });
});

describe('getting apps from Explore', () => {
  it('needs an account, records the get once a day, and answers with the listing', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    const entry = await listed(w, ada, boss, 'tide--ada');
    const bob = await w.signIn('bob@example.com');
    expect((await w.call('POST', '/v1/explore/get', { body: { id: 'tide--ada' } })).status).toBe(401);
    expect((await w.call('POST', '/v1/explore/get', { token: bob, body: { id: 'nope' } })).status).toBe(404);
    expect((await w.call('POST', '/v1/explore/get', { token: bob, body: { id: '../x' } })).status).toBe(400);
    const got = await body(await w.call('POST', '/v1/explore/get', { token: bob, body: { id: 'tide--ada' } }));
    expect(got).toEqual({
      app: entry,
      file_url: 'https://site.test/explore/apps/tide--ada/1.vaffel',
      icon_url: 'https://site.test/explore/apps/tide--ada/icon.svg',
      screenshot_url: 'https://site.test/explore/apps/tide--ada/1.png',
    });
    await w.call('POST', '/v1/explore/get', { token: bob, body: { id: 'tide--ada' } });
    w.t.now += 86_400_000;
    await w.call('POST', '/v1/explore/get', { token: bob, body: { id: 'tide--ada' } });
    expect((await w.env.DB.prepare('SELECT COUNT(*) AS n FROM gets').first<{ n: number }>())!.n).toBe(2);
    expect(await body(await w.call('GET', '/v1/explore/gets', { token: bob }))).toEqual({ gets: [{ id: 'tide--ada', last: '2026-12-11', listed: true }] });
    // The maker sees how many accounts got it.
    expect((await body(await w.call('GET', '/v1/apps/mine', { token: ada }))).apps).toEqual([{ id: 'tide--ada', version: 1, listed: true, gets: 1 }]);
    const s = await body(await w.call('GET', '/v1/admin/stats?days=2', { token: boss }));
    expect(s.days.map((d: any) => d.explore_gets)).toEqual([1, 1]);
  });

  it('limits gets per account', async () => {
    const w = world({ GETS_PER_HOUR: '2' });
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    await listed(w, ada, boss, 'tide--ada');
    for (let i = 0; i < 2; i++) expect((await w.call('POST', '/v1/explore/get', { token: ada, body: { id: 'tide--ada' } })).status).toBe(200);
    expect((await w.call('POST', '/v1/explore/get', { token: ada, body: { id: 'tide--ada' } })).status).toBe(429);
  });

  it('takes reports, one per account and app, within a limit', async () => {
    const w = world({ REPORTS_PER_DAY: '2' });
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    await listed(w, ada, boss, 'tide--ada');
    const bob = await w.signIn('bob@example.com');
    const rep = (reason: unknown) => w.call('POST', '/v1/apps/tide--ada/report', { token: bob, body: { reason } });
    expect((await rep('')).status).toBe(400);
    expect((await rep('Asks for my password.')).status).toBe(200);
    expect((await rep('Still asks for my password.')).status).toBe(200);
    expect((await rep('Again.')).status).toBe(429);
    expect((await w.call('POST', '/v1/apps/nope/report', { token: ada, body: { reason: 'x' } })).status).toBe(404);
    expect((await w.call('GET', '/v1/admin/reports', { token: ada })).status).toBe(403);
    const r = await body(await w.call('GET', '/v1/admin/reports', { token: boss }));
    expect(r.reports).toEqual([expect.objectContaining({ app: 'tide--ada', reason: 'Still asks for my password.', count: 1 })]);
  });
});

describe('deleting an account', () => {
  it('takes away what was kept, and its apps leave Explore with their ids still taken', async () => {
    const w = world();
    const ada = await w.maker('ada');
    const boss = await w.maker('boss');
    await listed(w, ada, boss, 'tide--ada');
    await publish(w, ada, await publishForm('moon--ada', await app()));
    await w.call('POST', '/v1/explore/get', { token: ada, body: { id: 'tide--ada' } });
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
    expect((await body(await publish(w, eve, await publishForm('tide--ada', await app())))).error.code).toBe('id_taken');
  });
});

describe('Gallery wording', () => {
  it('names the Gallery, not Explore, when an app is not there', async () => {
    const w = (await import('./helpers')).world();
    const token = await w.signIn('ada@example.com');
    const got = await w.call('POST', '/v1/explore/get', { token, body: { id: 'nope' } });
    expect(got.status).toBe(404);
    expect(((await got.json()) as any).error.message).toBe('The Gallery has no app by that id.');
    const rep = await w.call('POST', '/v1/apps/nope/report', { token, body: { reason: 'bad' } });
    expect(((await rep.json()) as any).error.message).toBe('The Gallery has no app by that id.');
  });
});
