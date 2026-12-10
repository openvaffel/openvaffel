import { beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { b64url, forgetKeys, s256, unb64url } from '../src/jwt';
import { FLOW_LIFE_MS, HANDOFF_LIFE_MS } from '../src/oauth';
import { NOON, world, type World } from './helpers';

const body = async (r: Response) => (await r.json()) as any;
const enc = new TextEncoder();

const GOOGLE_ID = 'google-client.apps.googleusercontent.com';
const APPLE_ID = 'com.openvaffel.signin';
const SECRETS = {
  API_BASE: 'https://account.test',
  GOOGLE_CLIENT_ID: GOOGLE_ID,
  GOOGLE_CLIENT_SECRET: 'google-secret',
  APPLE_SERVICES_ID: APPLE_ID,
  APPLE_TEAM_ID: 'TEAM123456',
  APPLE_KEY_ID: 'KEY1234567',
  APPLE_PRIVATE_KEY: '',
};

const GOOGLE_JWKS = 'https://www.googleapis.com/oauth2/v3/certs';
const APPLE_JWKS = 'https://appleid.apple.com/auth/keys';
const GOOGLE_TOKEN = 'https://oauth2.googleapis.com/token';
const APPLE_TOKEN = 'https://appleid.apple.com/auth/token';

type Keys = { privateKey: CryptoKey; publicKey: CryptoKey };
let google: Keys, apple: Keys, stranger: Keys, appleTeam: Keys;
let appleJwk: JsonWebKey, googleJwk: JsonWebKey;

const rsa = () =>
  crypto.subtle.generateKey({ name: 'RSASSA-PKCS1-v1_5', modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' }, true, ['sign', 'verify']) as Promise<Keys>;

beforeAll(async () => {
  [google, apple, stranger] = await Promise.all([rsa(), rsa(), rsa()]);
  googleJwk = (await crypto.subtle.exportKey('jwk', google.publicKey)) as JsonWebKey;
  appleJwk = (await crypto.subtle.exportKey('jwk', apple.publicKey)) as JsonWebKey;
  appleTeam = (await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify'])) as Keys;
  const der = new Uint8Array((await crypto.subtle.exportKey('pkcs8', appleTeam.privateKey)) as ArrayBuffer);
  const b64 = btoa(String.fromCharCode(...der));
  SECRETS.APPLE_PRIVATE_KEY = `-----BEGIN PRIVATE KEY-----\n${b64.match(/.{1,64}/g)!.join('\n')}\n-----END PRIVATE KEY-----`;
});

beforeEach(() => forgetKeys());

/** A compact JWS of `claims`, signed RS256 (or as `header` says) with `key`. */
async function token(key: CryptoKey, claims: Record<string, unknown>, header: Record<string, unknown> = { alg: 'RS256', kid: 'k1' }): Promise<string> {
  const h = b64url(enc.encode(JSON.stringify(header)));
  const p = b64url(enc.encode(JSON.stringify(claims)));
  const sig = await crypto.subtle.sign('RSASSA-PKCS1-v1_5', key, enc.encode(`${h}.${p}`));
  return `${h}.${p}.${b64url(sig)}`;
}

interface Provider {
  /** What the next ID token says, given the nonce the server sent. */
  claims: (nonce: string) => Record<string, unknown>;
  /** The ID token itself, when a test wants to make it by hand. */
  idToken?: (nonce: string) => Promise<string>;
  tokenStatus?: number;
  /** What the token endpoint was sent. */
  forms: URLSearchParams[];
  jwksFetches: number;
}

/** A world with both providers set up and answering from stand-ins. */
function oauthWorld(over: Record<string, string> = {}): { w: World; g: Provider; a: Provider; nonce: { value: string } } {
  const w = world({ ...SECRETS, ...over });
  const nonce = { value: '' };
  const now = () => Math.floor(w.t.now / 1000);
  const g: Provider = {
    claims: (n) => ({ iss: 'https://accounts.google.com', aud: GOOGLE_ID, sub: 'g-sub-1', email: 'ada@gmail.com', email_verified: true, exp: now() + 3600, iat: now(), nonce: n }),
    forms: [],
    jwksFetches: 0,
  };
  const a: Provider = {
    claims: (n) => ({ iss: 'https://appleid.apple.com', aud: APPLE_ID, sub: '001234.apple', email: 'ada@privaterelay.appleid.com', email_verified: 'true', is_private_email: 'true', exp: now() + 3600, iat: now(), nonce: n }),
    forms: [],
    jwksFetches: 0,
  };
  w.route(GOOGLE_JWKS, () => {
    g.jwksFetches++;
    return Response.json({ keys: [{ ...googleJwk, kid: 'k1', alg: 'RS256', use: 'sig' }] }, { headers: { 'cache-control': 'public, max-age=20000' } });
  });
  w.route(APPLE_JWKS, () => {
    a.jwksFetches++;
    return Response.json({ keys: [{ ...appleJwk, kid: 'k1', alg: 'RS256', use: 'sig' }] });
  });
  const tokenEndpoint = (prov: Provider, key: () => CryptoKey) => async (init: RequestInit | undefined) => {
    prov.forms.push(new URLSearchParams(String(init?.body)));
    if (prov.tokenStatus) return Response.json({ error: 'invalid_grant' }, { status: prov.tokenStatus });
    const id_token = prov.idToken ? await prov.idToken(nonce.value) : await token(key(), prov.claims(nonce.value));
    return Response.json({ access_token: 'at', id_token });
  };
  w.route(GOOGLE_TOKEN, tokenEndpoint(g, () => google.privateKey));
  w.route(APPLE_TOKEN, tokenEndpoint(a, () => apple.privateKey));
  return { w, g, a, nonce };
}

const VERIFIER = 'dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk';
const APP_STATE = 'app-state-0123456789abcdef';

/** The app's link on the page the browser lands on: its query, or null. */
async function appLink(res: Response): Promise<URLSearchParams | null> {
  const html = await res.text();
  const m = /href="(openvaffel:\/\/signin\?[^"]+)"/.exec(html);
  return m ? new URLSearchParams(m[1]!.replaceAll('&#38;', '&').split('?')[1]) : null;
}

/** Start in the app, go to the provider, come back: the page the browser shows. */
async function signInAt(o: ReturnType<typeof oauthWorld>, p: 'google' | 'apple', opts: { verifier?: string; ip?: string; params?: Record<string, string> } = {}) {
  const challenge = await s256(opts.verifier ?? VERIFIER);
  const start = await o.w.call('GET', `/v1/oauth/${p}/start?challenge=${challenge}&state=${APP_STATE}`, { ip: opts.ip });
  expect(start.status).toBe(302);
  const to = new URL(start.headers.get('location')!);
  o.nonce.value = to.searchParams.get('nonce')!;
  const params = { code: 'provider-code', state: to.searchParams.get('state')!, ...opts.params };
  const res =
    p === 'google'
      ? await o.w.call('GET', `/v1/oauth/google/callback?${new URLSearchParams(params)}`, { ip: opts.ip })
      : await o.w.call('POST', '/v1/oauth/apple/callback', { raw: new URLSearchParams(params).toString(), headers: { 'content-type': 'application/x-www-form-urlencoded' }, ip: opts.ip });
  return { res, to, link: await appLink(res.clone()) };
}

const redeem = (w: World, code: string, verifier = VERIFIER, ip?: string) => w.call('POST', '/v1/oauth/redeem', { body: { code, verifier }, ip });

describe('PKCE', () => {
  it('matches RFC 7636 Appendix B', async () => {
    expect(await s256(VERIFIER)).toBe('E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM');
  });
  it('reads base64url strictly', () => {
    expect(unb64url('AQAB')).toEqual(new Uint8Array([1, 0, 1]));
    expect(unb64url('A+B/')).toBeNull();
    expect(unb64url('A')).toBeNull();
  });
});

describe('which providers', () => {
  it('lists only the providers whose secrets are set', async () => {
    const o = oauthWorld();
    expect(await body(await o.w.call('GET', '/v1/oauth/providers'))).toEqual({ providers: ['google', 'apple'] });
    const none = world();
    expect(await body(await none.call('GET', '/v1/oauth/providers'))).toEqual({ providers: [] });
    const start = await none.call('GET', `/v1/oauth/google/start?challenge=${await s256(VERIFIER)}&state=${APP_STATE}`);
    expect(start.status).toBe(503);
    expect(await start.text()).toContain('Google sign-in isn&#39;t available');
    // Apple with its key missing is not set up.
    const half = oauthWorld({ APPLE_PRIVATE_KEY: '' });
    expect(await body(await half.w.call('GET', '/v1/oauth/providers'))).toEqual({ providers: ['google'] });
  });
});

describe('starting', () => {
  it('sends the browser to Google with its own state, a nonce and PKCE, and the fixed redirect', async () => {
    const o = oauthWorld();
    const start = await o.w.call('GET', `/v1/oauth/google/start?challenge=${await s256(VERIFIER)}&state=${APP_STATE}`);
    expect(start.status).toBe(302);
    expect(start.headers.get('cache-control')).toBe('no-store');
    const to = new URL(start.headers.get('location')!);
    expect(to.origin + to.pathname).toBe('https://accounts.google.com/o/oauth2/v2/auth');
    const q = to.searchParams;
    expect(q.get('client_id')).toBe(GOOGLE_ID);
    expect(q.get('redirect_uri')).toBe('https://account.test/v1/oauth/google/callback');
    expect(q.get('response_type')).toBe('code');
    expect(q.get('scope')).toBe('openid email');
    expect(q.get('code_challenge_method')).toBe('S256');
    expect(q.get('code_challenge')).toMatch(/^[A-Za-z0-9_-]{43}$/);
    // The server's state, not the app's (the app's goes only to the app).
    expect(q.get('state')).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(q.get('state')).not.toBe(APP_STATE);
    expect(q.get('nonce')).toMatch(/^[A-Za-z0-9_-]{43}$/);
    // Only a hash of the state is kept.
    const row = await o.w.env.DB.prepare('SELECT * FROM oauth_flows').first<Record<string, unknown>>();
    expect(JSON.stringify(row)).not.toContain(q.get('state'));
  });

  it('sends the browser to Apple as a form POST asking for the email', async () => {
    const o = oauthWorld();
    const start = await o.w.call('GET', `/v1/oauth/apple/start?challenge=${await s256(VERIFIER)}&state=${APP_STATE}`);
    const q = new URL(start.headers.get('location')!).searchParams;
    expect(q.get('client_id')).toBe(APPLE_ID);
    expect(q.get('response_mode')).toBe('form_post');
    expect(q.get('scope')).toBe('email');
    expect(q.get('redirect_uri')).toBe('https://account.test/v1/oauth/apple/callback');
  });

  it('defaults the redirect to api.openvaffel.com, never the request host', async () => {
    const o = oauthWorld({ API_BASE: '' });
    const start = await o.w.call('GET', `/v1/oauth/google/start?challenge=${await s256(VERIFIER)}&state=${APP_STATE}`);
    expect(new URL(start.headers.get('location')!).searchParams.get('redirect_uri')).toBe('https://api.openvaffel.com/v1/oauth/google/callback');
  });

  it('refuses a challenge or state that is not the right shape, and limits starts per network', async () => {
    const o = oauthWorld();
    const c = await s256(VERIFIER);
    for (const q of [`challenge=${c}`, `state=${APP_STATE}`, `challenge=short&state=${APP_STATE}`, `challenge=${c}&state=short`, `challenge=${c}&state=${APP_STATE}%22%3E`])
      expect((await o.w.call('GET', `/v1/oauth/google/start?${q}`)).status, q).toBe(400);
    for (let i = 0; i < 30; i++) expect((await o.w.call('GET', `/v1/oauth/google/start?challenge=${c}&state=${APP_STATE}`)).status).toBe(302);
    expect((await o.w.call('GET', `/v1/oauth/google/start?challenge=${c}&state=${APP_STATE}`)).status).toBe(429);
  });
});

describe('signing in with Google', () => {
  it('makes an account with the sign-up budget, and the one-time code gives a session', async () => {
    const o = oauthWorld();
    const { res, link } = await signInAt(o, 'google');
    expect(res.status).toBe(200);
    expect(res.headers.get('content-security-policy')).toContain("default-src 'none'");
    expect(res.headers.get('cache-control')).toBe('no-store');
    expect(res.headers.get('referrer-policy')).toBe('no-referrer');
    expect(link!.get('state')).toBe(APP_STATE);
    const code = link!.get('code')!;
    expect(code).toMatch(/^[A-Za-z0-9_-]{43}$/);
    // The exchange: the client secret, the PKCE verifier, the fixed redirect.
    const form = o.g.forms[0]!;
    expect(form.get('client_secret')).toBe('google-secret');
    expect(form.get('code')).toBe('provider-code');
    expect(form.get('redirect_uri')).toBe('https://account.test/v1/oauth/google/callback');
    // The handoff code is kept only as a hash.
    expect(JSON.stringify((await o.w.env.DB.prepare('SELECT * FROM oauth_handoffs').all()).results)).not.toContain(code);

    const r = await redeem(o.w, code);
    expect(r.status).toBe(200);
    const b = await body(r);
    expect(b.created).toBe(true);
    expect(b.session).toMatch(/^[0-9a-f]{64}$/);
    expect(b.account).toMatchObject({ email: 'ada@gmail.com', plan: 'free', left: { usd: { starter: 0.6 } } });
    expect((await body(await o.w.call('GET', '/v1/account', { token: b.session }))).email).toBe('ada@gmail.com');

    // The second time, the same account by `sub`, not a new one.
    const again = await signInAt(o, 'google');
    const b2 = await body(await redeem(o.w, again.link!.get('code')!));
    expect(b2.created).toBe(false);
    expect((await o.w.env.DB.prepare('SELECT COUNT(*) AS n FROM accounts').first<{ n: number }>())!.n).toBe(1);
  });

  it('sends Google the S256 of the verifier it later sends with the code', async () => {
    const o = oauthWorld();
    const { to } = await signInAt(o, 'google');
    expect(await s256(o.g.forms[0]!.get('code_verifier')!)).toBe(to.searchParams.get('code_challenge'));
  });

  it('signs in to the account that already has the Gmail address, even written with dots', async () => {
    const o = oauthWorld();
    const token = await o.w.signIn('a.d.a@gmail.com');
    const before = await body(await o.w.call('GET', '/v1/account', { token }));
    const { link } = await signInAt(o, 'google');
    const b = await body(await redeem(o.w, link!.get('code')!));
    expect(b.created).toBe(false);
    expect(b.account.email).toBe(before.email);
    expect((await o.w.env.DB.prepare('SELECT COUNT(*) AS n FROM accounts').first<{ n: number }>())!.n).toBe(1);
  });

  it('links a Workspace address (hd) to its account, but not an outside address Google only once checked', async () => {
    const o = oauthWorld();
    await o.w.signIn('ada@firm.example');
    o.g.claims = ((base) => (n: string) => ({ ...base(n), email: 'ada@firm.example' }))(o.g.claims);
    const outside = await signInAt(o, 'google');
    expect(outside.link!.get('error')).toBe('use_email');
    expect(outside.link!.get('code')).toBeNull();
    expect(await outside.res.text()).toContain('This email already has an account');
    expect(await o.w.env.DB.prepare('SELECT * FROM oauth_identities').first()).toBeNull();

    o.g.claims = ((base) => (n: string) => ({ ...base(n), hd: 'firm.example' }))(o.g.claims);
    const workspace = await signInAt(o, 'google');
    const b = await body(await redeem(o.w, workspace.link!.get('code')!));
    expect(b.created).toBe(false);
    expect(b.account.email).toBe('ada@firm.example');
  });

  it('refuses an email Google has not verified, and a throwaway domain', async () => {
    const o = oauthWorld();
    const base = o.g.claims;
    o.g.claims = (n) => ({ ...base(n), email_verified: false });
    expect((await signInAt(o, 'google')).link!.get('error')).toBe('unverified_email');
    o.g.claims = (n) => ({ ...base(n), email_verified: 'false' });
    expect((await signInAt(o, 'google')).link!.get('error')).toBe('unverified_email');
    o.g.claims = (n) => ({ ...base(n), email: 'x@mailinator.com' });
    expect((await signInAt(o, 'google')).link!.get('error')).toBe('disposable_email');
    expect((await o.w.env.DB.prepare('SELECT COUNT(*) AS n FROM accounts').first<{ n: number }>())!.n).toBe(0);
  });

  it('gives the sign-up budget once per mailbox, as the email code does', async () => {
    const o = oauthWorld();
    const t = await o.w.signIn('ada+x@example.com');
    await o.w.call('DELETE', '/v1/account', { token: t });
    o.g.claims = ((base) => (n: string) => ({ ...base(n), email: 'ada@example.com' }))(o.g.claims);
    const b = await body(await redeem(o.w, (await signInAt(o, 'google')).link!.get('code')!));
    expect(b.created).toBe(true);
    expect(b.account.left.usd.starter).toBe(0);
  });

  it('says cancelled when the person says no at Google, and spends the flow', async () => {
    const o = oauthWorld();
    const { res, link } = await signInAt(o, 'google', { params: { error: 'access_denied', code: '' } });
    expect(link!.get('error')).toBe('cancelled');
    expect(link!.get('state')).toBe(APP_STATE);
    expect(await res.text()).toContain('Sign-in was cancelled');
    expect(o.g.forms).toHaveLength(0);
  });

  it('says failed when the token exchange fails', async () => {
    const o = oauthWorld();
    o.g.tokenStatus = 400;
    expect((await signInAt(o, 'google')).link!.get('error')).toBe('failed');
  });
});

describe('the ID token', () => {
  /** Signs in with an ID token made by `make`, and says what the app is told. */
  async function withToken(make: (nonce: string, now: number) => Promise<string>) {
    const o = oauthWorld();
    o.g.idToken = (n) => make(n, Math.floor(o.w.t.now / 1000));
    const { link } = await signInAt(o, 'google');
    return { link: link!, o };
  }
  const good = (n: string, now: number) => ({ iss: 'https://accounts.google.com', aud: GOOGLE_ID, sub: 'g-sub-1', email: 'ada@gmail.com', email_verified: true, exp: now + 3600, iat: now, nonce: n });

  it('is taken when right (the control)', async () => {
    const { link } = await withToken((n, now) => token(google.privateKey, good(n, now)));
    expect(link.get('code')).toBeTruthy();
  });

  const refused: [string, (n: string, now: number) => Promise<string>][] = [
    ['signed by another key', (n, now) => token(stranger.privateKey, good(n, now))],
    ['naming a key Google does not have', (n, now) => token(google.privateKey, good(n, now), { alg: 'RS256', kid: 'nope' })],
    ['with no key id', (n, now) => token(google.privateKey, good(n, now), { alg: 'RS256' })],
    ['for another client', (n, now) => token(google.privateKey, { ...good(n, now), aud: 'someone-else' })],
    ['for several clients without us as azp', (n, now) => token(google.privateKey, { ...good(n, now), aud: [GOOGLE_ID, 'other'] })],
    ['from another issuer', (n, now) => token(google.privateKey, { ...good(n, now), iss: 'https://evil.example' })],
    ['from Apple at the Google callback', (n, now) => token(google.privateKey, { ...good(n, now), iss: 'https://appleid.apple.com' })],
    ['expired', (n, now) => token(google.privateKey, { ...good(n, now), exp: now - 120 })],
    ['with no expiry', (n, now) => token(google.privateKey, { ...good(n, now), exp: undefined })],
    ['issued in the future', (n, now) => token(google.privateKey, { ...good(n, now), iat: now + 600 })],
    ['with another nonce', (n, now) => token(google.privateKey, { ...good(n, now), nonce: 'replayed-nonce' })],
    ['with no nonce', (n, now) => token(google.privateKey, { ...good(n, now), nonce: undefined })],
    ['with no subject', (n, now) => token(google.privateKey, { ...good(n, now), sub: '' })],
    [
      'unsigned (alg none)',
      async (n, now) => `${b64url(enc.encode('{"alg":"none","kid":"k1"}'))}.${b64url(enc.encode(JSON.stringify(good(n, now))))}.`,
    ],
    [
      'HS256 keyed with the public key',
      async (n, now) => {
        const h = b64url(enc.encode('{"alg":"HS256","kid":"k1"}'));
        const p = b64url(enc.encode(JSON.stringify(good(n, now))));
        const key = await crypto.subtle.importKey('raw', enc.encode(googleJwk.n!), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
        return `${h}.${p}.${b64url(await crypto.subtle.sign('HMAC', key, enc.encode(`${h}.${p}`)))}`;
      },
    ],
    ['with a claim changed after signing', async (n, now) => {
      const [h, , s] = (await token(google.privateKey, good(n, now))).split('.');
      return `${h}.${b64url(enc.encode(JSON.stringify({ ...good(n, now), sub: 'g-sub-2' })))}.${s}`;
    }],
    ['not a JWT', async () => 'not.a-jwt'],
  ];
  for (const [what, make] of refused)
    it(`is refused ${what}`, async () => {
      const { link, o } = await withToken(make);
      expect(link.get('error')).toBe('failed');
      expect(link.get('code')).toBeNull();
      expect(await o.w.env.DB.prepare('SELECT * FROM accounts').first()).toBeNull();
    });

  it('takes a token a little past its expiry (clock skew) but not more', async () => {
    expect((await withToken((n, now) => token(google.privateKey, { ...good(n, now), exp: now - 30 }))).link.get('code')).toBeTruthy();
    expect((await withToken((n, now) => token(google.privateKey, { ...good(n, now), exp: now - 61 }))).link.get('error')).toBe('failed');
  });

  it('keeps the keys, and fetches again only for a key it has not seen, at most once a minute', async () => {
    const o = oauthWorld();
    await signInAt(o, 'google');
    await signInAt(o, 'google');
    expect(o.g.jwksFetches).toBe(1);
    o.g.idToken = async (n) => token(google.privateKey, good(n, Math.floor(o.w.t.now / 1000)), { alg: 'RS256', kid: 'rotated' });
    await signInAt(o, 'google');
    await signInAt(o, 'google');
    expect(o.g.jwksFetches).toBe(1);
    o.w.t.now += 61_000;
    await signInAt(o, 'google');
    expect(o.g.jwksFetches).toBe(2);
  });
});

describe('the handoff code', () => {
  it('is used once', async () => {
    const o = oauthWorld();
    const code = (await signInAt(o, 'google')).link!.get('code')!;
    expect((await redeem(o.w, code)).status).toBe(200);
    expect((await body(await redeem(o.w, code))).error.code).toBe('expired_handoff');
  });

  it('needs the verifier whose challenge started it, and a wrong one spends it', async () => {
    const o = oauthWorld();
    const code = (await signInAt(o, 'google')).link!.get('code')!;
    const wrong = await redeem(o.w, code, 'x'.repeat(43));
    expect(wrong.status).toBe(400);
    expect((await body(wrong)).error.code).toBe('wrong_verifier');
    expect((await body(await redeem(o.w, code))).error.code).toBe('expired_handoff');
    expect(await o.w.env.DB.prepare('SELECT * FROM sessions').first()).toBeNull();
  });

  it('lasts two minutes', async () => {
    const o = oauthWorld();
    const code = (await signInAt(o, 'google')).link!.get('code')!;
    o.w.t.now += HANDOFF_LIFE_MS;
    expect((await body(await redeem(o.w, code))).error.code).toBe('expired_handoff');
  });

  it('refuses what is not shaped like a code and verifier, and limits tries per network', async () => {
    const o = oauthWorld();
    for (const b of [{}, { code: 'a', verifier: VERIFIER }, { code: 'a'.repeat(43), verifier: 'short' }, { code: 'a'.repeat(43), verifier: 7 }])
      expect((await body(await o.w.call('POST', '/v1/oauth/redeem', { body: b }))).error.code).toBe('bad_request');
    for (let i = 0; i < 30; i++) await redeem(o.w, 'a'.repeat(43));
    expect((await redeem(o.w, 'a'.repeat(43))).status).toBe(429);
  });
});

describe('the flow', () => {
  it('is used once: a callback replayed with the same state is refused', async () => {
    const o = oauthWorld();
    const { to } = await signInAt(o, 'google');
    const again = await o.w.call('GET', `/v1/oauth/google/callback?code=provider-code&state=${to.searchParams.get('state')}`);
    expect(again.status).toBe(400);
    expect(await appLink(again)).toBeNull();
    expect(o.g.forms).toHaveLength(1);
  });

  it('lasts ten minutes, and is for its own provider only', async () => {
    const o = oauthWorld();
    const c = await s256(VERIFIER);
    const s1 = new URL((await o.w.call('GET', `/v1/oauth/google/start?challenge=${c}&state=${APP_STATE}`)).headers.get('location')!).searchParams.get('state');
    o.w.t.now += FLOW_LIFE_MS;
    expect((await o.w.call('GET', `/v1/oauth/google/callback?code=x&state=${s1}`)).status).toBe(400);
    const s2 = new URL((await o.w.call('GET', `/v1/oauth/google/start?challenge=${c}&state=${APP_STATE}`)).headers.get('location')!).searchParams.get('state')!;
    const apple = await o.w.call('POST', '/v1/oauth/apple/callback', { raw: `code=x&state=${s2}`, headers: { 'content-type': 'application/x-www-form-urlencoded' } });
    expect(apple.status).toBe(400);
    expect(o.g.forms).toHaveLength(0);
    expect(o.a.forms).toHaveLength(0);
  });

  it('takes only a page the browser goes to, not one another site embeds', async () => {
    const o = oauthWorld();
    const q = `/v1/oauth/google/start?challenge=${await s256(VERIFIER)}&state=${APP_STATE}`;
    for (const mode of ['no-cors', 'cors', 'same-origin'])
      expect((await o.w.call('GET', q, { headers: { 'sec-fetch-mode': mode } })).status).toBe(400);
    expect(await o.w.env.DB.prepare('SELECT * FROM oauth_flows').first()).toBeNull();
    expect((await o.w.call('GET', q, { headers: { 'sec-fetch-mode': 'navigate' } })).status).toBe(302);
  });

  it('gives the expired page for an Apple form that is too big or not text', async () => {
    const o = oauthWorld();
    const big = await o.w.call('POST', '/v1/oauth/apple/callback', { raw: 'state=' + 'a'.repeat(70_000), headers: { 'content-type': 'application/x-www-form-urlencoded' } });
    expect(big.status).toBe(400);
    const bad = await o.w.call('POST', '/v1/oauth/apple/callback', { raw: new Uint8Array([0xff, 0xfe, 0x3d]), headers: { 'content-type': 'application/x-www-form-urlencoded' } });
    expect(bad.status).toBe(400);
  });

  it('refuses a made-up state, and the wrong method at a callback', async () => {
    const o = oauthWorld();
    expect((await o.w.call('GET', '/v1/oauth/google/callback?code=x&state=' + 'a'.repeat(43))).status).toBe(400);
    expect((await o.w.call('GET', '/v1/oauth/google/callback?code=x&state=<script>')).status).toBe(400);
    expect((await o.w.call('GET', '/v1/oauth/apple/callback?code=x&state=x')).status).toBe(401);
  });
});

describe('signing in with Apple', () => {
  it('signs its client secret with the team key, and makes the account from the email Apple sends the first time', async () => {
    const o = oauthWorld();
    const { link } = await signInAt(o, 'apple');
    const form = o.a.forms[0]!;
    expect(form.get('client_id')).toBe(APPLE_ID);
    expect(form.get('code_verifier')).toBeNull();
    const [h, p, s] = form.get('client_secret')!.split('.') as [string, string, string];
    const header = JSON.parse(new TextDecoder().decode(unb64url(h)!));
    const claims = JSON.parse(new TextDecoder().decode(unb64url(p)!));
    expect(header).toMatchObject({ alg: 'ES256', kid: 'KEY1234567' });
    expect(claims).toMatchObject({ iss: 'TEAM123456', sub: APPLE_ID, aud: 'https://appleid.apple.com', iat: NOON / 1000 });
    expect(claims.exp - claims.iat).toBeLessThanOrEqual(300);
    expect(await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, appleTeam.publicKey, unb64url(s)!, enc.encode(`${h}.${p}`))).toBe(true);

    const b = await body(await redeem(o.w, link!.get('code')!));
    expect(b.created).toBe(true);
    expect(b.account.email).toBe('ada@privaterelay.appleid.com');
  });

  it('finds the account by sub when Apple sends no email the next time', async () => {
    const o = oauthWorld();
    await redeem(o.w, (await signInAt(o, 'apple')).link!.get('code')!);
    const base = o.a.claims;
    o.a.claims = (n) => {
      const { email: _, email_verified: __, is_private_email: ___, ...rest } = base(n) as Record<string, unknown>;
      return rest;
    };
    const b = await body(await redeem(o.w, (await signInAt(o, 'apple')).link!.get('code')!));
    expect(b.created).toBe(false);
    expect(b.account.email).toBe('ada@privaterelay.appleid.com');
  });

  it('says so when Apple sends no email and the sub is new, and never trusts the form for one', async () => {
    const o = oauthWorld();
    const base = o.a.claims;
    o.a.claims = (n) => ({ ...base(n), email: undefined, email_verified: undefined });
    const { link, res } = await signInAt(o, 'apple', { params: { user: JSON.stringify({ email: 'victim@example.com', name: { firstName: 'X' } }) } });
    expect(link!.get('error')).toBe('no_email');
    expect(await res.text()).toContain('Apple didn&#39;t share an email address');
    expect(await o.w.env.DB.prepare('SELECT * FROM accounts').first()).toBeNull();
  });

  it('links to an existing account only for an address Apple runs or relays', async () => {
    const o = oauthWorld();
    await o.w.signIn('ada@icloud.com');
    await o.w.signIn('bob@example.com');
    const base = o.a.claims;
    o.a.claims = (n) => ({ ...base(n), email: 'Ada@iCloud.com', is_private_email: 'false' });
    const b = await body(await redeem(o.w, (await signInAt(o, 'apple')).link!.get('code')!));
    expect(b.created).toBe(false);
    expect(b.account.email).toBe('ada@icloud.com');
    // An address Apple checked once, maybe long ago: never into an existing account.
    o.a.claims = (n) => ({ ...base(n), sub: 'apple-2', email: 'bob@example.com', is_private_email: 'false' });
    expect((await signInAt(o, 'apple')).link!.get('error')).toBe('use_email');
    expect((await o.w.env.DB.prepare("SELECT COUNT(*) AS n FROM oauth_identities WHERE sub = 'apple-2'").first<{ n: number }>())!.n).toBe(0);
  });

  it('says cancelled when the person stops at Apple', async () => {
    const o = oauthWorld();
    expect((await signInAt(o, 'apple', { params: { error: 'user_cancelled_authorize', code: '' } })).link!.get('error')).toBe('cancelled');
  });
});

describe('an address the provider only once checked', () => {
  it('makes an account with a tie that goes once someone proves the address by email code', async () => {
    const o = oauthWorld();
    o.g.claims = ((base) => (n: string) => ({ ...base(n), email: 'ada@corp.example' }))(o.g.claims);
    const first = await body(await redeem(o.w, (await signInAt(o, 'google')).link!.get('code')!));
    expect(first.created).toBe(true);
    expect((await o.w.env.DB.prepare('SELECT trusted FROM oauth_identities').first<{ trusted: number }>())!.trusted).toBe(0);
    // Signing in with Google again works while no one has proved the address.
    expect((await body(await redeem(o.w, (await signInAt(o, 'google')).link!.get('code')!))).account.email).toBe('ada@corp.example');
    // Whoever holds the mailbox now signs in by code: the Google tie goes,
    // and every session it opened ends.
    const fresh = await o.w.signIn('ada@corp.example');
    expect((await o.w.call('GET', '/v1/account', { token: first.session })).status).toBe(401);
    expect((await o.w.call('GET', '/v1/account', { token: fresh })).status).toBe(200);
    expect(await o.w.env.DB.prepare('SELECT * FROM oauth_identities').first()).toBeNull();
    expect((await signInAt(o, 'google')).link!.get('error')).toBe('use_email');
  });

  it('keeps a tie the provider vouches for when the email code is used too', async () => {
    const o = oauthWorld();
    await redeem(o.w, (await signInAt(o, 'google')).link!.get('code')!);
    await o.w.signIn('ada@gmail.com');
    expect((await o.w.env.DB.prepare('SELECT trusted FROM oauth_identities').first<{ trusted: number }>())!.trusted).toBe(1);
    expect((await body(await redeem(o.w, (await signInAt(o, 'google')).link!.get('code')!))).created).toBe(false);
  });
});

describe('deleting the account', () => {
  it('spends a handoff made just before', async () => {
    const o = oauthWorld();
    const b = await body(await redeem(o.w, (await signInAt(o, 'google')).link!.get('code')!));
    const code = (await signInAt(o, 'google')).link!.get('code')!;
    await o.w.call('DELETE', '/v1/account', { token: b.session });
    expect((await body(await redeem(o.w, code))).error.code).toBe('expired_handoff');
  });

  it('removes its ties to Google and Apple, so signing in again makes a new account', async () => {
    const o = oauthWorld();
    const b = await body(await redeem(o.w, (await signInAt(o, 'google')).link!.get('code')!));
    expect((await o.w.call('DELETE', '/v1/account', { token: b.session })).status).toBe(200);
    expect(await o.w.env.DB.prepare('SELECT * FROM oauth_identities').first()).toBeNull();
    const again = await body(await redeem(o.w, (await signInAt(o, 'google')).link!.get('code')!));
    expect(again.created).toBe(true);
    expect(again.account.left.usd.starter).toBe(0);
  });
});

describe('the page', () => {
  it('shows nothing the provider sent, and no script', async () => {
    const o = oauthWorld();
    const { res } = await signInAt(o, 'google', { params: { error: '<script>alert(1)</script>', code: '' } });
    const html = await res.text();
    expect(html).not.toContain('<script');
    expect(html).not.toContain('alert');
    expect(html).not.toContain('—');
  });
});
