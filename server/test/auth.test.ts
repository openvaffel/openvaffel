import { describe, expect, it } from 'vitest';
import { CODE_LIFE_MS, MAILS_PER_EMAIL_HOUR, NEW_CODES_PER_DAY, STRANGER_TRIES_PER_DAY, TRIES_PER_NETWORK } from '../src/auth';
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
    const row = await w.env.DB.prepare('SELECT * FROM email_codes').first<Record<string, unknown>>();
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

  it('takes a code once, for ten minutes, and three wrong tries from the network that asked, then a new code', async () => {
    const w = world();
    const start = (ip = '192.0.2.1') => w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip });
    const verify = (c: string, ip = '192.0.2.1') => w.call('POST', '/v1/auth/verify', { body: { email: 'ada@example.com', code: c }, ip });
    const wrongFor = (c: string) => (c === '000000' ? '111111' : '000000');
    await start();
    const code = w.mail[0]!.code;
    expect((await body(await verify(wrongFor(code)))).error.code).toBe('wrong_code');
    expect((await verify(code)).status).toBe(200);
    // Used once.
    expect((await body(await verify(code))).error.code).toBe('expired_code');

    // Expired after ten minutes.
    await start();
    w.t.now += CODE_LIFE_MS + 1;
    expect((await body(await verify(w.mail[1]!.code))).error.code).toBe('expired_code');

    // Three typos spend the code for this network; "Send a new code" really sends a new one, which works.
    await start();
    const typoed = w.mail[2]!.code;
    for (let i = 0; i < TRIES_PER_NETWORK; i++) expect((await body(await verify(wrongFor(typoed)))).error.code).toBe('wrong_code');
    expect((await body(await verify(typoed))).error.code).toBe('expired_code');
    await start();
    const fresh = w.mail[3]!.code;
    expect(fresh).not.toBe(typoed);
    expect((await verify(fresh)).status).toBe(200);
  });

  it("can't be used to lock someone out, or to replace or spend the code they're about to type", async () => {
    const w = world();
    const verify = (code: string, ip: string) => w.call('POST', '/v1/auth/verify', { body: { email: 'victim@example.com', code }, ip });
    const start = (ip: string) => w.call('POST', '/v1/auth/start', { body: { email: 'victim@example.com' }, ip });
    // Guesses before there is a code count for nothing.
    for (let i = 0; i < 20; i++) expect((await body(await verify('000000', `198.51.100.${i}`))).error.code).toBe('expired_code');
    // Strangers ask from many networks, before the owner and after.
    for (let i = 0; i < 5; i++) await start(`198.51.101.${i}`);
    expect((await start('203.0.113.9')).status).toBe(200);
    const code = w.mail.at(-1)!.code;
    for (let i = 5; i < 30; i++) await start(`198.51.101.${i}`);
    // Strangers guessing from many networks, and from the networks that asked, can't spend it.
    const wrong = code === '000000' ? '111111' : '000000';
    for (let i = 0; i < 30; i++) await verify(wrong, `198.51.103.${i}`);
    for (let i = 0; i < 30; i++) for (let j = 0; j < 4; j++) await verify(wrong, `198.51.101.${i}`);
    expect((await verify(code, '203.0.113.9')).status).toBe(200);
  });

  it('gives a stranger who asked nothing only a few tries a day at an email', async () => {
    const w = world({ VERIFIES_PER_IP_HOUR: '1000' });
    await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip: '203.0.113.9' });
    const code = w.mail.at(-1)!.code;
    const wrong = code === '000000' ? '111111' : '000000';
    const verify = (c: string, ip: string) => w.call('POST', '/v1/auth/verify', { body: { email: 'ada@example.com', code: c }, ip });
    // Three from one network, then it waits.
    for (let i = 0; i < TRIES_PER_NETWORK; i++) expect((await body(await verify(wrong, '198.51.100.1'))).error.code).toBe('wrong_code');
    expect((await body(await verify(wrong, '198.51.100.1'))).error.code).toBe('too_many');
    // All networks that asked nothing: a few a day together.
    let tries = TRIES_PER_NETWORK;
    for (let n = 2; tries < STRANGER_TRIES_PER_DAY; n++) for (let i = 0; i < TRIES_PER_NETWORK && tries < STRANGER_TRIES_PER_DAY; i++, tries++)
      expect((await body(await verify(wrong, `198.51.100.${n}`))).error.code).toBe('wrong_code');
    expect((await body(await verify(code, '198.51.100.99'))).error.code).toBe('too_many');
    // The network that asked is never turned away by them.
    expect((await verify(code, '203.0.113.9')).status).toBe(200);
  });

  it('makes an email a day of new codes, then mails the newest live one again', async () => {
    const w = world({ CODES_PER_EMAIL_HOUR: '100', CODES_PER_IP_DAY: '1000' });
    const start = (ip: string) => w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip });
    const verify = (code: string, ip: string) => w.call('POST', '/v1/auth/verify', { body: { email: 'ada@example.com', code }, ip });
    for (let i = 0; i < NEW_CODES_PER_DAY; i++) {
      expect((await start(`198.51.100.${i}`)).status).toBe(200);
      // Past the mails an hour.
      if (i % 5 === 4 && i < NEW_CODES_PER_DAY - 1) w.t.now += 3600_000;
    }
    expect(new Set(w.mail.map((m) => m.code)).size).toBe(NEW_CODES_PER_DAY);
    // No more new ones today: the newest live one is mailed again, and works.
    const last = w.mail.at(-1)!.code;
    expect((await start('198.51.102.1')).status).toBe(200);
    expect(w.mail.at(-1)!.code).toBe(last);
    // None live: wait for tomorrow.
    w.t.now += CODE_LIFE_MS + 1;
    expect((await start('198.51.102.2')).status).toBe(429);
    w.t.now += 86_400_000;
    await start('198.51.102.3');
    expect((await verify(w.mail.at(-1)!.code, '198.51.102.3')).status).toBe(200);
  });

  it("limits the mails to one mailbox an hour, whoever asks", async () => {
    const w = world();
    for (let i = 0; i < MAILS_PER_EMAIL_HOUR; i++) expect((await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip: `198.51.100.${i}` })).status).toBe(200);
    expect((await w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip: '198.51.100.99' })).status).toBe(429);
    expect(w.mail).toHaveLength(MAILS_PER_EMAIL_HOUR);
  });

  it('keeps every network together within fixed budgets per email: wrong tries a day and mails an hour', async () => {
    const w = world({ CODES_PER_IP_DAY: '1000', VERIFIES_PER_IP_HOUR: '1000' });
    const start = (ip: string) => w.call('POST', '/v1/auth/start', { body: { email: 'ada@example.com' }, ip });
    const verify = (code: string, ip: string) => w.call('POST', '/v1/auth/verify', { body: { email: 'ada@example.com', code }, ip });
    // Within one hour, any number of networks get at most the hour's mails.
    let mailed = 0;
    for (let i = 0; i < 40; i++) if ((await start(`198.51.100.${i}`)).status === 200) mailed++;
    expect(mailed).toBe(MAILS_PER_EMAIL_HOUR);
    expect(w.mail).toHaveLength(MAILS_PER_EMAIL_HOUR);
    // The rest of the UTC day, from 300 networks: each asks, then guesses until turned away.
    let wrong = 0;
    for (let i = 0; i < 300; i++) {
      const ip = `10.${Math.floor(i / 250)}.${i % 250}.1`;
      w.t.now += 130_000;
      await start(ip);
      const right = w.mail.at(-1)!.code;
      const guess = right === '000000' ? '111111' : '000000';
      for (let t = 0; t < 5; t++) if ((await body(await verify(guess, ip))).error?.code === 'wrong_code') wrong++;
    }
    // A wrong guess is a try counted: at most a day's new codes' tries by those that asked, and the strangers' few.
    expect(wrong).toBeLessThanOrEqual(NEW_CODES_PER_DAY * TRIES_PER_NETWORK + STRANGER_TRIES_PER_DAY);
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

  it('limits code requests from many IPv6 networks of one /48 together', async () => {
    const w = world();
    let sent = 0;
    for (let i = 0; i < 100; i++) {
      const r = await w.call('POST', '/v1/auth/start', { body: { email: `u${i}@example.com` }, ip: `2001:db8:7:${(i + 1).toString(16)}::1` });
      if (r.status === 200) sent++;
    }
    expect(sent).toBe(60);
    expect((await w.call('POST', '/v1/auth/start', { body: { email: 'z@example.com' }, ip: '2001:db8:8:1::1' })).status).toBe(200);
  });

  it('limits codes per email and network, and per network address, and checks per address', async () => {
    const w = world({ CODES_PER_EMAIL_HOUR: '2', CODES_PER_IP_DAY: '3', VERIFIES_PER_IP_HOUR: '2' });
    const start = (email: string, ip?: string) => w.call('POST', '/v1/auth/start', { body: { email }, ip });
    expect((await start('a@example.com')).status).toBe(200);
    expect((await start('a@example.com')).status).toBe(200);
    expect((await start('a@example.com')).status).toBe(429);
    // Another network asking for the same email isn't held back by the first.
    expect((await start('a@example.com', '192.0.2.9')).status).toBe(200);
    // The address's fourth today, whatever the email.
    expect((await start('b@example.com')).status).toBe(200);
    expect((await start('c@example.com')).status).toBe(429);
    expect((await start('c@example.com', '192.0.2.7')).status).toBe(200);
    // An hour on, the email may ask again from the first network's neighbour (the address itself still may not today).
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
    expect(await w.env.DB.prepare('SELECT * FROM email_codes').first()).toBeNull();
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

describe('sign-in mail can only be asked for by the app', () => {
  it('refuses sign-in requests that are not JSON, so other sites cannot send them', async () => {
    const w = world();
    for (const path of ['/v1/auth/start', '/v1/auth/verify', '/v1/oauth/redeem']) {
      for (const type of [undefined, 'text/plain', 'application/x-www-form-urlencoded', 'multipart/form-data; boundary=x']) {
        const r = await w.call('POST', path, { raw: JSON.stringify({ email: 'ada@example.com', code: '123456' }), headers: type ? { 'content-type': type } : {} });
        expect(r.status, `${path} ${type}`).toBe(415);
      }
    }
    expect(w.mail).toHaveLength(0);
    expect((await w.call('POST', '/v1/auth/start', { raw: JSON.stringify({ email: 'ada@example.com' }), headers: { 'content-type': 'Application/JSON; charset=utf-8' } })).status).toBe(200);
  });

});
