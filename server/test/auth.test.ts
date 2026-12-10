import { describe, expect, it } from 'vitest';
import { CODE_LIFE_MS, CODE_TRIES, NEW_CODES_PER_DAY, TRIES_PER_NETWORK } from '../src/auth';
import { world } from './helpers';

const body = async (r: Response) => (await r.json()) as any;

describe('signing in', () => {
  it('mails a code, and the code gives a session to a new account with its sign-up budget', async () => {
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
    expect(b.account).toMatchObject({ email: 'ada@example.com', plan: 'free', handle: null, left: { usd: { starter: 0.6, today: 0, month: 0, total: 0.6 } } });

    const me = await w.call('GET', '/v1/account', { token: b.session });
    expect(me.status).toBe(200);
    expect((await body(me)).email).toBe('ada@example.com');
  });

  it('keeps no code and no session, only what is no use without the secret', async () => {
    const w = world();
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' } });
    const code = w.mail[0]!.code;
    const row = await w.env.DB.prepare('SELECT * FROM login_codes').first<Record<string, unknown>>();
    expect(row!.seed).toMatch(/^[0-9a-f]{32}$/);
    expect(JSON.stringify(row)).not.toContain(code);
    const token = await w.signIn('bob@example.com');
    const dump = JSON.stringify((await w.env.DB.prepare('SELECT * FROM sessions').all()).results);
    expect(dump).not.toContain(token);
    // The network address never sits in a table, only keyed hashes of the limits' keys.
    const hits = JSON.stringify((await w.env.DB.prepare('SELECT * FROM rate_hits').all()).results);
    expect(hits).not.toContain('192.0.2.1');
    expect(hits).not.toContain('example.com');
  });

  it('takes a code once, for ten minutes, and thirty tries, at most three from one network', async () => {
    const w = world();
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' } });
    const code = w.mail[0]!.code;
    const wrong = code === '000000' ? '111111' : '000000';
    const verify = (c: string, ip = '192.0.2.1') => w.call('POST', '/v1/auth/verify', { body: { email: 'ada@example.com', code: c }, ip });
    expect((await body(await verify(wrong))).error.code).toBe('wrong_code');
    expect((await verify(code)).status).toBe(200);
    // Used once.
    expect((await body(await verify(code))).error.code).toBe('expired_code');

    // Expired after ten minutes.
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' } });
    w.t.now += CODE_LIFE_MS + 1;
    expect((await body(await verify(w.mail[1]!.code))).error.code).toBe('expired_code');

    // Three wrong tries from one network, then that network waits; the thirtieth try in all spends the code.
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' } });
    const fresh = w.mail[2]!.code;
    const other = fresh === '000000' ? '111111' : '000000';
    for (let i = 0; i < TRIES_PER_NETWORK; i++) expect((await body(await verify(other, '198.51.100.1'))).error.code).toBe('wrong_code');
    expect((await body(await verify(other, '198.51.100.1'))).error.code).toBe('too_many');
    // The rest from other networks, three each: the last of them spends it.
    for (let n = TRIES_PER_NETWORK + 1; n <= CODE_TRIES; n++) {
      const net = `198.51.${100 + Math.ceil(n / TRIES_PER_NETWORK)}.1`;
      expect((await body(await verify(other, net))).error.code, `try ${n}`).toBe(n < CODE_TRIES ? 'wrong_code' : 'expired_code');
    }
    expect((await body(await verify(fresh, '203.0.113.50'))).error.code).toBe('expired_code');
    // A new one can be asked for.
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' } });
    expect((await verify(w.mail[3]!.code, '198.51.100.3')).status).toBe(200);
  });

  it("can't be used to lock someone out, or to replace the code they're about to type", async () => {
    const w = world();
    const verify = (code: string, ip: string) => w.call('POST', '/v1/auth/verify', { body: { email: 'victim@example.com', code }, ip });
    // Guesses before there is a code count for nothing.
    for (let i = 0; i < 20; i++) expect((await body(await verify('000000', `198.51.100.${i}`))).error.code).toBe('expired_code');
    await w.call('POST', '/v1/auth/start', { body: { email: 'victim@example.com' }, ip: '203.0.113.9' });
    const code = w.mail.at(-1)!.code;
    // Someone asks again: the same code is mailed, nothing replaced.
    await w.call('POST', '/v1/auth/start', { body: { email: 'victim@example.com' }, ip: '198.51.100.50' });
    expect(w.mail.at(-1)!.code).toBe(code);
    // One network guessing can't spend it.
    const wrong = code === '000000' ? '111111' : '000000';
    for (let i = 0; i < 5; i++) await verify(wrong, '198.51.100.60');
    // Nor two, nor a few.
    for (let i = 0; i < 3; i++) await verify(wrong, '198.51.100.61');
    for (let i = 0; i < 3; i++) await verify(wrong, '2001:db8:9::1');
    expect((await verify(code, '203.0.113.9')).status).toBe(200);
  });

  it('makes an email at most a few new codes a day', async () => {
    const w = world({ CODES_PER_EMAIL_HOUR: '100' });
    const verify = (code: string) => w.call('POST', '/v1/auth/verify', { body: { email: 'ada@example.com', code } });
    for (let i = 0; i < NEW_CODES_PER_DAY; i++) {
      expect((await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip: `198.51.100.${i}` })).status).toBe(200);
      w.t.now += CODE_LIFE_MS + 1;
    }
    expect((await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip: '198.51.100.99' })).status).toBe(429);
    w.t.now += 86_400_000;
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip: '198.51.100.98' });
    expect((await verify(w.mail.at(-1)!.code)).status).toBe(200);
  });

  it('limits code requests from one IPv6 network as from one address', async () => {
    const w = world();
    let sent = 0;
    for (let i = 0; i < 40; i++) {
      const r = await w.call('POST', '/v1/auth/start', { body: { email: `u${i}@example.com` }, ip: `2001:db8:1:2::${(i + 1).toString(16)}` });
      if (r.status === 200) sent++;
    }
    expect(sent).toBe(20);
    // Another network is another place.
    expect((await w.call('POST', '/v1/auth/start', { body: { email: 'z@example.com' }, ip: '2001:db8:1:3::1' })).status).toBe(200);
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
    const w = world({ CODES_PER_IP_DAY: '100' });
    for (const email of ['nope', 'a@b', 'a b@example.com', 42, `${'a'.repeat(400)}@example.com`])
      expect((await body(await w.call('POST', '/v1/auth/start', { body: { email } }))).error.code).toBe('bad_email');
    for (const email of ['x@mailinator.com', 'x@eu.mailinator.com', 'x@YOPMAIL.com', 'x@guerrillamail.com', 'x@10minutemail.com'])
      expect((await body(await w.call('POST', '/v1/auth/start', { body: { email } }))).error.code).toBe('disposable_email');
    expect(w.mail).toHaveLength(0);
    // The everyday providers are not on the list.
    for (const email of ['x@gmail.com', 'x@outlook.com', 'x@hotmail.com', 'x@icloud.com', 'x@proton.me', 'x@protonmail.com', 'x@yahoo.com', 'x@fastmail.com'])
      expect((await w.call('POST', '/v1/auth/start', { body: { email } })).status, email).toBe(200);
  });

  it('reads at most a small body, as it arrives', async () => {
    const w = world();
    let sent = 0;
    const endless = new ReadableStream<Uint8Array>({
      pull(c) {
        sent += 16_384;
        c.enqueue(new Uint8Array(16_384).fill(32));
      },
    });
    expect((await w.call('POST', '/v1/auth/start', { raw: endless, headers: { 'content-type': 'application/json' } })).status).toBe(400);
    expect(sent).toBeLessThan(200_000);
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
    expect(await w.env.DB.prepare('SELECT COUNT(*) AS n FROM sessions').first('n')).toBe(0);
  });
});

describe('sign-up budgets', () => {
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
