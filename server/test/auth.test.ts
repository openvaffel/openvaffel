import { describe, expect, it } from 'vitest';
import { CODE_LIFE_MS } from '../src/auth';
import { world } from './helpers';

const body = async (r: Response) => (await r.json()) as any;

describe('signing in', () => {
  it('mails a code, and the code gives a session to a new account with its starter builds', async () => {
    const w = world();
    const start = await w.call('POST', '/v1/auth/start', { body: { email: ' Ada@Example.com ' } });
    expect(start.status).toBe(200);
    expect(w.mail).toHaveLength(1);
    expect(w.mail[0]!.email).toBe('ada@example.com');
    expect(w.mail[0]!.code).toMatch(/^\d{6}$/);
    expect(w.sent[0]!.auth).toBe('Bearer loops-key');
    expect(w.sent[0]!.body.transactionalId).toBe('tx_code');

    const res = await w.call('POST', '/v1/auth/verify', { body: { email: 'ada@example.com', code: w.mail[0]!.code } });
    expect(res.status).toBe(200);
    const b = await body(res);
    expect(b.created).toBe(true);
    expect(b.session).toMatch(/^[0-9a-f]{64}$/);
    expect(b.account).toMatchObject({ email: 'ada@example.com', plan: 'free', handle: null, left: { usd: { starter: 0.6, today: 0.2, month: 0, total: 0.8 } } });

    const me = await w.call('GET', '/v1/account', { token: b.session });
    expect(me.status).toBe(200);
    expect((await body(me)).email).toBe('ada@example.com');
  });

  it('keeps codes and sessions only as hashes', async () => {
    const w = world();
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' } });
    const code = w.mail[0]!.code;
    const row = await w.env.DB.prepare('SELECT code_hash FROM login_codes').first<{ code_hash: string }>();
    expect(row!.code_hash).toMatch(/^[0-9a-f]{64}$/);
    expect(row!.code_hash).not.toContain(code);
    const token = await w.signIn('bob@example.com');
    const dump = JSON.stringify((await w.env.DB.prepare('SELECT * FROM sessions').all()).results);
    expect(dump).not.toContain(token);
    // The network address never sits in a table, only keyed hashes of the limits' keys.
    const hits = JSON.stringify((await w.env.DB.prepare('SELECT * FROM rate_hits').all()).results);
    expect(hits).not.toContain('192.0.2.1');
    expect(hits).not.toContain('example.com');
  });

  it('takes a code once, for ten minutes, and five tries', async () => {
    const w = world();
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' } });
    const code = w.mail[0]!.code;
    const wrong = code === '000000' ? '111111' : '000000';
    const verify = (c: string) => w.call('POST', '/v1/auth/verify', { body: { email: 'ada@example.com', code: c } });
    expect((await body(await verify(wrong))).error.code).toBe('wrong_code');
    expect((await verify(code)).status).toBe(200);
    // Used once.
    expect((await body(await verify(code))).error.code).toBe('expired_code');

    // Expired after ten minutes.
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' } });
    w.t.now += CODE_LIFE_MS + 1;
    expect((await body(await verify(w.mail[1]!.code))).error.code).toBe('expired_code');

    // The fifth wrong try spends it: the right code no longer works.
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' } });
    const fresh = w.mail[2]!.code;
    const other = fresh === '000000' ? '111111' : '000000';
    for (let i = 0; i < 4; i++) expect((await body(await verify(other))).error.code).toBe('wrong_code');
    expect((await body(await verify(other))).error.code).toBe('expired_code');
    expect((await body(await verify(fresh))).error.code).toBe('expired_code');
  });

  it('limits codes per email and per network address, and checks per address', async () => {
    const w = world({ CODES_PER_EMAIL_HOUR: '2', CODES_PER_IP_DAY: '3', VERIFIES_PER_IP_HOUR: '2' });
    const start = (email: string, ip?: string) => w.call('POST', '/v1/auth/start', { body: { email }, ip });
    expect((await start('a@example.com')).status).toBe(200);
    expect((await start('a@example.com')).status).toBe(200);
    expect((await start('a@example.com', '192.0.2.9')).status).toBe(429);
    expect((await start('b@example.com')).status).toBe(200);
    // The address's fourth today, whatever the email.
    expect((await start('c@example.com')).status).toBe(429);
    expect((await start('c@example.com', '192.0.2.7')).status).toBe(200);
    // An hour on, the email may ask again (the address still may not today).
    w.t.now += 3600_000;
    expect((await start('a@example.com', '192.0.2.8')).status).toBe(200);

    const verify = () => w.call('POST', '/v1/auth/verify', { body: { email: 'a@example.com', code: '123456' }, ip: '198.51.100.1' });
    await verify();
    await verify();
    expect((await body(await verify())).error.code).toBe('too_many');
  });

  it('refuses addresses that are not ones, or are throwaway ones', async () => {
    const w = world();
    for (const email of ['nope', 'a@b', 'a b@example.com', 42]) expect((await body(await w.call('POST', '/v1/auth/start', { body: { email } }))).error.code).toBe('bad_email');
    for (const email of ['x@mailinator.com', 'x@eu.mailinator.com', 'x@YOPMAIL.com'])
      expect((await body(await w.call('POST', '/v1/auth/start', { body: { email } }))).error.code).toBe('disposable_email');
    expect(w.mail).toHaveLength(0);
  });

  it('says so when the mail could not be sent, and keeps no code', async () => {
    const w = world();
    w.mailDown();
    const res = await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' } });
    expect(res.status).toBe(502);
    expect(await w.env.DB.prepare('SELECT * FROM login_codes').first()).toBeNull();
  });

  it('signs out one session, or all of them', async () => {
    const w = world();
    const one = await w.signIn('ada@example.com');
    const two = await w.signIn('ada@example.com');
    expect((await w.call('POST', '/v1/auth/signout', { token: one })).status).toBe(200);
    expect((await w.call('GET', '/v1/account', { token: one })).status).toBe(401);
    expect((await w.call('GET', '/v1/account', { token: two })).status).toBe(200);
    const three = await w.signIn('ada@example.com');
    await w.call('POST', '/v1/auth/signout-all', { token: three });
    for (const t of [two, three]) expect((await w.call('GET', '/v1/account', { token: t })).status).toBe(401);
    expect((await w.call('GET', '/v1/account', { token: 'f'.repeat(64) })).status).toBe(401);
    expect((await w.call('GET', '/v1/account')).status).toBe(401);
  });

  it('ends a session unused for the idle time', async () => {
    const w = world({ SESSION_IDLE_DAYS: '30' });
    const token = await w.signIn('ada@example.com');
    w.t.now += 29 * 86_400_000;
    expect((await w.call('GET', '/v1/account', { token })).status).toBe(200);
    w.t.now += 31 * 86_400_000;
    expect((await w.call('GET', '/v1/account', { token })).status).toBe(401);
  });
});

describe('starter budgets and guessing', () => {
  it('gives the sign-up budget once per mailbox, even after deleting the account', async () => {
    const w = world();
    const first = await w.signIn('ada.l+one@gmail.com');
    expect((await body(await w.call('GET', '/v1/account', { token: first }))).left.usd.starter).toBe(0.6);
    await w.call('DELETE', '/v1/account', { token: first });
    for (const again of ['ada.l+one@gmail.com', 'adal@googlemail.com', 'a.d.a.l+two@gmail.com']) {
      const t = await w.signIn(again);
      expect((await body(await w.call('GET', '/v1/account', { token: t }))).left.usd.starter, again).toBe(0);
    }
    // Another mailbox is another person.
    const other = await w.signIn('ada.l@example.com');
    expect((await body(await w.call('GET', '/v1/account', { token: other }))).left.usd.starter).toBe(0.6);
    // Only a keyed hash is kept.
    expect(JSON.stringify((await w.env.DB.prepare('SELECT * FROM starter_given').all()).results)).not.toContain('ada');
  });

  it('caps code checks per email a day, whatever the codes and addresses', async () => {
    const w = world({ CODES_PER_EMAIL_HOUR: '100', CODES_PER_IP_DAY: '100' });
    let ip = 0;
    for (let i = 0; i < 15; i++) {
      if (i % 5 === 0) await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip: `198.51.100.${++ip}` });
      await w.call('POST', '/v1/auth/verify', { body: { email: 'ada@example.com', code: '000000' }, ip: `198.51.100.${++ip}` });
    }
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip: '203.0.113.9' });
    const res = await w.call('POST', '/v1/auth/verify', { body: { email: 'ada@example.com', code: w.mail.at(-1)!.code }, ip: '203.0.113.10' });
    expect((await body(res)).error.code).toBe('too_many');
  });
});

describe('profiles', () => {
  it('sets a name, and a handle once', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    const put = (b: unknown, t = token) => w.call('PUT', '/v1/profile', { token: t, body: b });
    expect((await body(await put({ name: 'Ada' }))).error.code).toBe('bad_handle');
    expect((await body(await put({ name: 'Ada', handle: 'admin' }))).error.code).toBe('bad_handle');
    expect((await body(await put({ name: '', handle: 'ada' }))).error.code).toBe('bad_name');
    const ok = await put({ name: 'Ada Lovelace', handle: '@Ada' });
    expect(ok.status).toBe(200);
    expect(await body(ok)).toMatchObject({ name: 'Ada Lovelace', handle: 'ada' });
    // The name may change; the handle may not.
    expect((await put({ name: 'Ada L.' })).status).toBe(200);
    expect((await put({ name: 'Ada L.', handle: 'ada' })).status).toBe(200);
    expect((await body(await put({ name: 'Ada', handle: 'lovelace' }))).error.code).toBe('handle_fixed');
    // Another account can't take it.
    const bob = await w.signIn('bob@example.com');
    expect((await body(await put({ name: 'Bob', handle: 'ada' }, bob))).error.code).toBe('handle_taken');
  });

  it("never gives a deleted account's handle to anyone else", async () => {
    const w = world();
    const boss = await w.maker('boss');
    expect((await body(await w.call('GET', '/v1/account', { token: boss }))).admin).toBe(true);
    await w.call('DELETE', '/v1/account', { token: boss });
    const eve = await w.signIn('eve@example.com');
    const res = await w.call('PUT', '/v1/profile', { token: eve, body: { name: 'Eve', handle: 'boss' } });
    expect((await body(res)).error.code).toBe('handle_taken');
  });
});
