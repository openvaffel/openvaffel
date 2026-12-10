// Signing in with Google or Apple, for a desktop app (RFC 8252's way: the
// system browser, never a web view, and a one-time code only the app that
// asked can use).
//
//   1. The app makes a random verifier and keeps it, and opens the browser at
//      GET /v1/oauth/<provider>/start?challenge=<S256 of the verifier>&state=<random>.
//   2. The server keeps a flow under a fresh state of its own (a hash of it),
//      with a nonce for the ID token and, for Google, a PKCE verifier of its
//      own, and sends the browser to the provider.
//   3. The provider sends the browser back to /v1/oauth/<provider>/callback
//      (Apple as a form POST). The flow is taken (used once, 10 minutes), the
//      code is exchanged with the client secret, and the ID token checked
//      (jwt.ts): signature, issuer, audience, expiry, nonce.
//   4. The account: the one already tied to the provider's `sub`; else the
//      one with the same verified email (see `linkable`); else a new one,
//      made the way the email code makes one (`accountFor`).
//   5. A one-time code (kept as a hash, 2 minutes, tied to the app's
//      challenge) goes back to the app as openvaffel://signin?code=…&state=…,
//      from a small page the browser shows. The app checks the state is its
//      own and POSTs /v1/oauth/redeem {code, verifier}: a session, as the
//      email code gives.
//
// No cookie ties the browser to the flow: Apple's form POST is cross-site
// and a SameSite cookie wouldn't come with it. What stops a stranger's
// sign-in landing in someone's app is the app's own state check and the
// verifier only that app has; the server's state stops a forged callback.

import { accountFor, cleanEmail, mailboxKey, newSession, type Account } from './auth';
import { isDisposable } from './disposable';
import type { Deps, Env } from './env';
import { randomToken, s256, signEs256, verifyIdToken, type IdClaims } from './jwt';
import { allow, DAY, HOUR } from './limits';
import { num, readText, same, sha256 } from './util';

export type Provider = 'google' | 'apple';
export const PROVIDERS: Provider[] = ['google', 'apple'];

export const FLOW_LIFE_MS = 10 * 60_000;
export const HANDOFF_LIFE_MS = 2 * 60_000;
/** Where the app is sent back to. Fixed: nothing the caller sends picks it. */
export const APP_RETURN = 'openvaffel://signin';
/** The server's own address for the providers' redirect URIs, unless API_BASE names another. */
export const DEFAULT_API_BASE = 'https://api.openvaffel.com';

const GOOGLE = {
  authorize: 'https://accounts.google.com/o/oauth2/v2/auth',
  token: 'https://oauth2.googleapis.com/token',
  jwks: 'https://www.googleapis.com/oauth2/v3/certs',
  issuers: ['https://accounts.google.com', 'accounts.google.com'],
};
const APPLE = {
  authorize: 'https://appleid.apple.com/auth/authorize',
  token: 'https://appleid.apple.com/auth/token',
  jwks: 'https://appleid.apple.com/auth/keys',
  issuers: ['https://appleid.apple.com'],
};

const NAMES: Record<Provider, string> = { google: 'Google', apple: 'Apple' };

/** Whether the provider's secrets are all set. */
export function configured(env: Env, p: Provider): boolean {
  if (p === 'google') return !!(env.GOOGLE_CLIENT_ID && env.GOOGLE_CLIENT_SECRET);
  return !!(env.APPLE_SERVICES_ID && env.APPLE_TEAM_ID && env.APPLE_KEY_ID && env.APPLE_PRIVATE_KEY);
}

const clientId = (env: Env, p: Provider): string => (p === 'google' ? env.GOOGLE_CLIENT_ID : env.APPLE_SERVICES_ID) ?? '';

const apiBase = (env: Env): string => (env.API_BASE || DEFAULT_API_BASE).replace(/\/+$/, '');
export const redirectUri = (env: Env, p: Provider): string => `${apiBase(env)}/v1/oauth/${p}/callback`;

/** A PKCE verifier or challenge, or the app's state: base64url, bounded. */
const CHALLENGE = /^[A-Za-z0-9_-]{43}$/;
const APP_STATE = /^[A-Za-z0-9_-]{16,128}$/;
const VERIFIER = /^[A-Za-z0-9._~-]{43,128}$/;
/** What the server makes: 32 random bytes, base64url. */
const TOKEN = /^[A-Za-z0-9_-]{43}$/;

// ---- Start -------------------------------------------------------------------

/** GET /v1/oauth/<provider>/start: the browser goes to the provider. */
export async function start(env: Env, deps: Deps, p: Provider, req: Request, address: string): Promise<Response> {
  const url = new URL(req.url);
  if (!configured(env, p)) return page(503, { title: `${NAMES[p]} sign-in isn't available`, text: 'Continue with email in OpenVaffel instead.' });
  // Only the browser going to this page, never a picture or script another
  // site embeds (which could use up a network's starts). Browsers say which
  // with Sec-Fetch-Mode; one that sends nothing is let through.
  const mode = req.headers.get('sec-fetch-mode');
  if (mode !== null && mode !== 'navigate') return page(400, { title: "This sign-in link isn't right", text: 'Start again from OpenVaffel.' });
  const challenge = url.searchParams.get('challenge') ?? '';
  const appState = url.searchParams.get('state') ?? '';
  if (!CHALLENGE.test(challenge) || !APP_STATE.test(appState))
    return page(400, { title: "This sign-in link isn't right", text: 'Start again from OpenVaffel.' });
  const now = deps.now();
  if (!(await allow(env, `oauth-start-ip:${address}`, num(env.OAUTH_STARTS_PER_IP_HOUR, 30), HOUR, now)))
    return page(429, { title: 'Too many tries', text: 'Wait a while, then start again from OpenVaffel.' });

  const state = randomToken();
  const nonce = randomToken();
  const verifier = p === 'google' ? randomToken() : '';
  await env.DB.prepare('DELETE FROM oauth_flows WHERE expires_at <= ?').bind(now).run();
  await env.DB.prepare('INSERT INTO oauth_flows (state_hash, provider, app_challenge, app_state, nonce, verifier, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?)')
    .bind(await sha256(`oauth-state|${state}`), p, challenge, appState, nonce, verifier, now + FLOW_LIFE_MS)
    .run();

  const q = new URLSearchParams({ client_id: clientId(env, p), redirect_uri: redirectUri(env, p), response_type: 'code', state, nonce });
  if (p === 'google') {
    q.set('scope', 'openid email');
    q.set('code_challenge', await s256(verifier));
    q.set('code_challenge_method', 'S256');
    q.set('prompt', 'select_account');
  } else {
    // Apple sends the email (first time only) when asked for it, and then
    // only as a form POST.
    q.set('scope', 'email');
    q.set('response_mode', 'form_post');
  }
  return new Response(null, { status: 302, headers: { location: `${(p === 'google' ? GOOGLE : APPLE).authorize}?${q}`, ...NO_STORE } });
}

// ---- Callback ------------------------------------------------------------------

interface Flow {
  provider: string;
  app_challenge: string;
  app_state: string;
  nonce: string;
  verifier: string;
  expires_at: number;
}

/** Why a sign-in stopped, sent to the app as `error` (it shows its own words). */
export type Stop = 'cancelled' | 'no_email' | 'unverified_email' | 'use_email' | 'disposable_email' | 'too_many' | 'failed';

const STOPS: Record<Stop, [string, string]> = {
  cancelled: ['Sign-in was cancelled', 'You can close this tab.'],
  no_email: [
    "Apple didn't share an email address",
    'In your Apple Account settings, stop using Sign in with Apple for OpenVaffel, then try again. Or continue with email.',
  ],
  unverified_email: ["This email isn't verified", 'Verify it with Google, or continue with email in OpenVaffel.'],
  use_email: ['This email already has an account', 'Continue with email in OpenVaffel to sign in to it.'],
  disposable_email: ["Throwaway email addresses can't make an account", 'Use one you keep.'],
  too_many: ['Too many tries', 'Wait a while, then try again from OpenVaffel.'],
  failed: ["Signing in didn't work", 'Try again from OpenVaffel in a moment.'],
};

/** GET (Google) or POST (Apple) /v1/oauth/<provider>/callback. */
export async function callback(env: Env, deps: Deps, p: Provider, req: Request, address: string, starter: number): Promise<Response> {
  let params: URLSearchParams;
  if (req.method === 'POST') {
    const raw = await readText(req, 64 << 10);
    params = new URLSearchParams(raw ?? '');
  } else params = new URL(req.url).searchParams;
  const now = deps.now();
  const state = params.get('state') ?? '';
  const flow = TOKEN.test(state)
    ? await env.DB.prepare('DELETE FROM oauth_flows WHERE state_hash = ? RETURNING provider, app_challenge, app_state, nonce, verifier, expires_at')
        .bind(await sha256(`oauth-state|${state}`))
        .first<Flow>()
    : null;
  if (!flow || flow.provider !== p || flow.expires_at <= now)
    return page(400, { title: 'This sign-in has expired', text: 'Start again from OpenVaffel.' });

  const stop = (why: Stop) => toApp(flow.app_state, { error: why }, STOPS[why]);
  const error = params.get('error');
  if (error) return stop(error === 'access_denied' || error === 'user_cancelled_authorize' ? 'cancelled' : 'failed');
  const code = params.get('code') ?? '';
  if (!code || code.length > 4096 || !configured(env, p)) return stop('failed');
  if (!(await allow(env, `oauth-callback-ip:${address}`, num(env.VERIFIES_PER_IP_HOUR, 30), HOUR, now))) return stop('too_many');

  const claims = await exchange(env, deps, p, code, flow, now);
  if (!claims) return stop('failed');
  const found = await accountOf(env, p, claims, address, now, starter);
  if (!found.ok) return stop(found.stop);

  const handoff = randomToken();
  await env.DB.prepare('DELETE FROM oauth_handoffs WHERE expires_at <= ?').bind(now).run();
  await env.DB.prepare('INSERT INTO oauth_handoffs (code_hash, account_id, challenge, created, expires_at) VALUES (?, ?, ?, ?, ?)')
    .bind(await sha256(`oauth-handoff|${handoff}`), found.account.id, flow.app_challenge, found.created ? 1 : 0, now + HANDOFF_LIFE_MS)
    .run();
  // Counted as a new account when the app redeems it (handler.ts).
  return toApp(flow.app_state, { code: handoff }, ["You're signed in", 'You can close this tab.']);
}

/** The provider's code for a checked ID token's claims, or null (logged without anything personal). */
async function exchange(env: Env, deps: Deps, p: Provider, code: string, flow: Flow, now: number): Promise<IdClaims | null> {
  const spec = p === 'google' ? GOOGLE : APPLE;
  const form = new URLSearchParams({ grant_type: 'authorization_code', code, redirect_uri: redirectUri(env, p), client_id: clientId(env, p) });
  try {
    if (p === 'google') {
      form.set('client_secret', env.GOOGLE_CLIENT_SECRET!);
      form.set('code_verifier', flow.verifier);
    } else form.set('client_secret', await appleSecret(env, now));
  } catch (e) {
    console.error('oauth secret', p, e instanceof Error ? e.message : 'unknown');
    return null;
  }
  const res = await deps
    .fetch(spec.token, {
      method: 'POST',
      headers: { 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' },
      body: form.toString(),
    })
    .catch(() => null);
  if (!res?.ok) {
    // The status and the error code only: the answer could hold tokens.
    const said = res ? ((await res.json().catch(() => null)) as { error?: unknown } | null)?.error : null;
    console.error('oauth token', p, res?.status ?? 'unreachable', typeof said === 'string' ? said.slice(0, 60) : '');
    return null;
  }
  const body = (await res.json().catch(() => null)) as { id_token?: unknown } | null;
  // Only the ID token the provider's token endpoint gives is trusted, never
  // one the browser carried (Apple's form also has one).
  const checked = await verifyIdToken(deps, body?.id_token, { jwks: spec.jwks, issuers: spec.issuers, audience: clientId(env, p), nonce: flow.nonce }, now);
  if (!checked.ok) {
    console.error('oauth id token', p, checked.error);
    return null;
  }
  return checked.claims;
}

/** Apple's client secret: a JWT signed with the team's key, good for 5 minutes. */
export async function appleSecret(env: Env, now: number): Promise<string> {
  const iat = Math.floor(now / 1000);
  return signEs256(env.APPLE_PRIVATE_KEY!, env.APPLE_KEY_ID!, {
    iss: env.APPLE_TEAM_ID,
    iat,
    exp: iat + 300,
    aud: 'https://appleid.apple.com',
    sub: env.APPLE_SERVICES_ID,
  });
}

const isTrue = (v: unknown) => v === true || v === 'true';
const isGmail = (email: string) => /@(gmail|googlemail)\.com$/.test(email);
/** Addresses run by the provider that never pass to someone else. */
const PROVIDER_RUN = /@(gmail\.com|googlemail\.com|icloud\.com|me\.com|mac\.com|privaterelay\.appleid\.com)$/;

/**
 * Whether the provider's word that this email is the person's holds today.
 * For an address the provider runs (Gmail, iCloud, Apple's relay) or a
 * Google Workspace account (`hd`), it does. For any other address, Google
 * and Apple checked it once, maybe long ago: whoever held it then (a former
 * employee, a lapsed domain) could still sign in with it. Such an email
 * never signs in to an account that already has it, and an account it
 * makes is tied with `trusted = 0`, a tie that goes once someone proves
 * the address with an email code (auth.ts `finishSignIn`).
 */
function vouched(p: Provider, email: string, claims: IdClaims): boolean {
  if (PROVIDER_RUN.test(email)) return true;
  return p === 'google' && typeof claims.hd === 'string' && claims.hd.length > 0;
}

type Found = { ok: true; account: Account; created: boolean } | { ok: false; stop: Stop };

/** The account for checked claims (see the top of this file, step 4). */
async function accountOf(env: Env, p: Provider, claims: IdClaims, address: string, now: number, starter: number): Promise<Found> {
  const tied = await env.DB.prepare('SELECT a.* FROM oauth_identities i JOIN accounts a ON a.id = i.account_id WHERE i.provider = ? AND i.sub = ?')
    .bind(p, claims.sub)
    .first<Account>();
  if (tied) return { ok: true, account: tied, created: false };
  // One left behind by an account that is gone (deleting removes them; this is a safety net).
  await env.DB.prepare('DELETE FROM oauth_identities WHERE provider = ? AND sub = ?').bind(p, claims.sub).run();

  // Only the ID token's email, never anything else the browser sent.
  const email = cleanEmail(claims.email);
  if (!email) return { ok: false, stop: claims.email === undefined ? 'no_email' : 'failed' };
  if (!isTrue(claims.email_verified)) return { ok: false, stop: 'unverified_email' };

  let account = await env.DB.prepare('SELECT * FROM accounts WHERE email = ?').bind(email).first<Account>();
  // Gmail ignores dots and +tags, so for Gmail the mailbox is the address.
  if (!account && isGmail(email)) {
    account = await env.DB.prepare('SELECT * FROM accounts WHERE mailbox = ? ORDER BY created_at LIMIT 1').bind(await mailboxKey(env, email)).first<Account>();
  }
  const trusted = vouched(p, email, claims);
  let created = false;
  if (account) {
    if (!trusted) return { ok: false, stop: 'use_email' };
  } else {
    if (isDisposable(email.split('@')[1]!)) return { ok: false, stop: 'disposable_email' };
    // New accounts from one network a day count with its email codes, so
    // the two ways in share one limit.
    if (!(await allow(env, `code-ip:${address}`, num(env.CODES_PER_IP_DAY, 20), DAY, now))) return { ok: false, stop: 'too_many' };
    ({ account, created } = await accountFor(env, email, now, starter));
    // Made by someone else a moment ago: the same rule as above.
    if (!created && !trusted) return { ok: false, stop: 'use_email' };
  }
  await env.DB.prepare('INSERT INTO oauth_identities (provider, sub, account_id, created_at, trusted) VALUES (?, ?, ?, ?, ?) ON CONFLICT DO NOTHING')
    .bind(p, claims.sub, account.id, now, trusted ? 1 : 0)
    .run();
  // Two sign-ins at once: the first tie stands.
  const winner = await env.DB.prepare('SELECT a.* FROM oauth_identities i JOIN accounts a ON a.id = i.account_id WHERE i.provider = ? AND i.sub = ?')
    .bind(p, claims.sub)
    .first<Account>();
  if (!winner) return { ok: false, stop: 'failed' };
  return { ok: true, account: winner, created: created && winner.id === account.id };
}

// ---- Redeem ----------------------------------------------------------------------

export type Redeemed =
  | { ok: true; session: string; account: Account; created: boolean }
  | { ok: false; error: 'bad_request' | 'expired_handoff' | 'wrong_verifier' | 'too_many' };

/** POST /v1/oauth/redeem {code, verifier}: the one-time code becomes a session. */
export async function redeem(env: Env, deps: Deps, body: Record<string, unknown> | null, address: string): Promise<Redeemed> {
  const code = body?.code;
  const verifier = body?.verifier;
  if (typeof code !== 'string' || typeof verifier !== 'string' || !TOKEN.test(code) || !VERIFIER.test(verifier)) return { ok: false, error: 'bad_request' };
  const now = deps.now();
  if (!(await allow(env, `redeem-ip:${address}`, num(env.VERIFIES_PER_IP_HOUR, 30), HOUR, now))) return { ok: false, error: 'too_many' };
  // Taken before the verifier is compared: a wrong one spends the code too.
  const row = await env.DB.prepare('DELETE FROM oauth_handoffs WHERE code_hash = ? RETURNING account_id, challenge, created, expires_at')
    .bind(await sha256(`oauth-handoff|${code}`))
    .first<{ account_id: string; challenge: string; created: number; expires_at: number }>();
  if (!row || row.expires_at <= now) return { ok: false, error: 'expired_handoff' };
  if (!same(await s256(verifier), row.challenge)) return { ok: false, error: 'wrong_verifier' };
  const account = await env.DB.prepare('SELECT * FROM accounts WHERE id = ?').bind(row.account_id).first<Account>();
  if (!account) return { ok: false, error: 'expired_handoff' };
  return { ok: true, session: await newSession(env, account.id, now), account, created: row.created === 1 };
}

// ---- The page the browser shows ---------------------------------------------------

const NO_STORE = { 'cache-control': 'no-store', pragma: 'no-cache', 'referrer-policy': 'no-referrer' };

const esc = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

/** The page that sends the browser on to the app, with a button in case it doesn't go by itself. */
function toApp(appState: string, what: { code: string } | { error: Stop }, [title, text]: [string, string]): Response {
  const q = new URLSearchParams({ ...what, state: appState });
  return page(200, { title, text, link: `${APP_RETURN}?${q}` });
}

/** A small page in openvaffel.com's dark look. No script; nothing from the provider is shown. */
export function page(status: number, o: { title: string; text: string; link?: string }): Response {
  const link = o.link ? esc(o.link) : '';
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="referrer" content="no-referrer">${link ? `<meta http-equiv="refresh" content="0;url=${link}">` : ''}
<title>${esc(o.title)} · OpenVaffel</title>
<style>
html,body{margin:0;height:100%;background:#0B0B0C;color:#F4F4F5;font:15px/1.5 "Inter",-apple-system,BlinkMacSystemFont,system-ui,sans-serif;-webkit-font-smoothing:antialiased}
main{min-height:100%;display:flex;flex-direction:column;align-items:center;justify-content:center;text-align:center;padding:32px;box-sizing:border-box}
svg{width:56px;height:56px;margin-bottom:24px}
h1{font-size:24px;line-height:1.2;font-weight:600;letter-spacing:-.02em;margin:0 0 8px}
p{margin:0;color:#A1A1AA;max-width:380px}
a{display:inline-block;margin-top:28px;padding:11px 18px;border-radius:11px;background:#FFFFFF;color:#0B0B0C;font-weight:600;text-decoration:none}
</style></head><body><main>
<svg viewBox="0 0 1024 1024" aria-hidden="true"><rect width="1024" height="1024" rx="240" fill="#F6B93B"/><rect x="312.3" y="378.9" width="112.6" height="204.8" rx="56.3" fill="#2A1D0A"/><rect x="599" y="378.9" width="112.6" height="204.8" rx="56.3" fill="#2A1D0A"/></svg>
<h1>${esc(o.title)}</h1><p>${esc(o.text)}</p>${link ? `<a href="${link}">Open OpenVaffel</a>` : ''}
</main></body></html>`;
  return new Response(html, {
    status,
    headers: {
      'content-type': 'text/html; charset=utf-8',
      'content-security-policy': "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
      'x-frame-options': 'DENY',
      'x-content-type-options': 'nosniff',
      ...NO_STORE,
    },
  });
}
