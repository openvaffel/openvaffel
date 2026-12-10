// Signing in: an email gets a six-digit code; the code gets a session.
//
// - A code lasts 10 minutes and is used once. It is made from a random seed
//   kept for it and HASH_SECRET, so a copied table can't be read back into
//   codes, and asking again mails the same code: no one can replace or undo
//   a code someone else is about to type.
// - Guessing: one network may try a code at most TRIES_PER_NETWORK times,
//   and a code is spent after CODE_TRIES wrong tries in all: ten networks'
//   worth, so spending someone's code takes many networks, while a guess
//   still has at most 30 in a million chances a code. An email gets at most
//   NEW_CODES_PER_DAY new codes a day. Nothing counts against an email while
//   it has no live code, so no one can lock an address out before its owner
//   asks for a code. (Tying a code to the app that asked for it would end
//   spending by others entirely; that needs the app to send a challenge.)
// - Sending is limited per email an hour and per network a day; checking is
//   limited per network an hour.
// - A session is 32 random bytes the app keeps in the OS keychain and sends
//   as `Authorization: Bearer <token>`. Only its SHA-256 is kept. It lasts
//   until signed out, revoked, or unused for SESSION_IDLE_DAYS.

import { isDisposable } from './disposable';
import type { Deps, Env } from './env';
import { allow, DAY, HOUR } from './limits';
import { hmac, num, randomHex, sha256, same, trimSpace } from './util';

export const CODE_LIFE_MS = 10 * 60_000;
/** Tries a code takes before it is spent. */
export const CODE_TRIES = 30;
/** Tries one network may make at one code: far fewer than CODE_TRIES. */
export const TRIES_PER_NETWORK = 3;
/** New codes an email may get a day (asking again within a code's life mails the same one). */
export const NEW_CODES_PER_DAY = 8;

export interface Account {
  id: string;
  email: string;
  mailbox: string;
  created_at: number;
  handle: string | null;
  name: string | null;
  starter_micro: number;
  monthly_micro: number;
  period_start: number | null;
  plan: string;
  pro_until: number | null;
  cancels_at: number | null;
  paddle_customer: string | null;
  paddle_subscription: string | null;
  paddle_status: string | null;
  paddle_seen: number;
  builds_made: number;
  last_build: string | null;
  last_build_at: number | null;
  last_active_day: string | null;
}

/** A tidy email, or null when it isn't one. */
function cleanEmail(raw: unknown): string | null {
  if (typeof raw !== 'string' || raw.length > 320) return null;
  const e = trimSpace(raw).toLowerCase();
  if (e.length > 254 || !/^[^\s@]+@[a-z0-9-]+(\.[a-z0-9-]+)+$/.test(e)) return null;
  return e;
}

/** The six-digit code a seed makes for an email. */
async function codeOf(env: Env, email: string, seed: string): Promise<string> {
  const h = await hmac(env.HASH_SECRET, `code|${email}|${seed}`);
  // 48 bits taken down to six digits: as good as even.
  return String(parseInt(h.slice(0, 12), 16) % 1_000_000).padStart(6, '0');
}

/** The keyed hash of the mailbox an address reaches: what free budgets are per. */
const mailboxKey = (env: Env, email: string): Promise<string> => hmac(env.HASH_SECRET, `mailbox|${mailbox(email)}`);

/** The mailbox an address reaches, for the free budgets (once per mailbox): no
 *  `+tag`, and Gmail's dots (which Gmail ignores) taken out. */
export function mailbox(email: string): string {
  const at = email.lastIndexOf('@');
  let local = email.slice(0, at).split('+')[0]!;
  let domain = email.slice(at + 1);
  if (domain === 'googlemail.com') domain = 'gmail.com';
  if (domain === 'gmail.com') local = local.replaceAll('.', '');
  return `${local}@${domain}`;
}

export type Started = { ok: true } | { ok: false; error: 'bad_email' | 'disposable_email' | 'too_many' | 'mail_failed' };

/** Mail `email` its code (the live one, or a new one), within the limits. */
export async function startSignIn(env: Env, deps: Deps, rawEmail: unknown, address: string, send: (email: string, code: string) => Promise<boolean>): Promise<Started> {
  const email = cleanEmail(rawEmail);
  if (!email) return { ok: false, error: 'bad_email' };
  if (isDisposable(email.split('@')[1]!)) return { ok: false, error: 'disposable_email' };
  const now = deps.now();
  if (!(await allow(env, `code-email:${email}`, num(env.CODES_PER_EMAIL_HOUR, 5), HOUR, now))) return { ok: false, error: 'too_many' };
  if (!(await allow(env, `code-ip:${address}`, num(env.CODES_PER_IP_DAY, 20), DAY, now))) return { ok: false, error: 'too_many' };
  await env.DB.prepare('DELETE FROM login_codes WHERE email = ? AND (expires_at <= ? OR fails >= ?)').bind(email, now, CODE_TRIES).run();
  let live = await env.DB.prepare('SELECT seed FROM login_codes WHERE email = ?').bind(email).first<{ seed: string }>();
  let made = false;
  if (!live) {
    if (!(await allow(env, `code-new:${email}`, NEW_CODES_PER_DAY, DAY, now))) return { ok: false, error: 'too_many' };
    const seed = randomHex(16);
    // Two asks at once: one code is made, and both mail it.
    made = (await env.DB.prepare('INSERT INTO login_codes (email, seed, expires_at) VALUES (?, ?, ?) ON CONFLICT (email) DO NOTHING').bind(email, seed, now + CODE_LIFE_MS).run()).meta.changes === 1;
    live = await env.DB.prepare('SELECT seed FROM login_codes WHERE email = ?').bind(email).first<{ seed: string }>();
    if (!live) return { ok: false, error: 'mail_failed' };
  }
  if (!(await send(email, await codeOf(env, email, live.seed)))) {
    // A code no one received is no use; one mailed before still stands.
    if (made) await env.DB.prepare('DELETE FROM login_codes WHERE email = ? AND seed = ?').bind(email, live.seed).run();
    return { ok: false, error: 'mail_failed' };
  }
  return { ok: true };
}

export type Verified =
  | { ok: true; session: string; account: Account; created: boolean }
  | { ok: false; error: 'bad_email' | 'wrong_code' | 'expired_code' | 'too_many' };

/** The code is right: the account (made now, with its sign-up budget if its mailbox never had one) and a new session. */
export async function finishSignIn(env: Env, deps: Deps, rawEmail: unknown, rawCode: unknown, address: string, starter: number): Promise<Verified> {
  const email = cleanEmail(rawEmail);
  if (!email) return { ok: false, error: 'bad_email' };
  const now = deps.now();
  if (!(await allow(env, `verify-ip:${address}`, num(env.VERIFIES_PER_IP_HOUR, 30), HOUR, now))) return { ok: false, error: 'too_many' };
  const live = await env.DB.prepare('SELECT seed FROM login_codes WHERE email = ? AND expires_at > ? AND fails < ?')
    .bind(email, now, CODE_TRIES)
    .first<{ seed: string }>();
  if (!live) return { ok: false, error: 'expired_code' };
  if (!(await allow(env, `verify-net:${email}|${address}|${live.seed}`, TRIES_PER_NETWORK, CODE_LIFE_MS, now))) return { ok: false, error: 'too_many' };
  // The try is counted before the code is compared, in one statement, so
  // tries at the same moment can't get more than CODE_TRIES between them.
  const tried = await env.DB.prepare('UPDATE login_codes SET fails = fails + 1 WHERE email = ? AND seed = ? AND expires_at > ? AND fails < ? RETURNING fails')
    .bind(email, live.seed, now, CODE_TRIES)
    .first<{ fails: number }>();
  if (!tried) return { ok: false, error: 'expired_code' };
  const code = typeof rawCode === 'string' ? trimSpace(rawCode.slice(0, 32)) : '';
  if (!/^\d{6}$/.test(code) || !same(code, await codeOf(env, email, live.seed)))
    return { ok: false, error: tried.fails >= CODE_TRIES ? 'expired_code' : 'wrong_code' };
  // Used once: only the request that deletes it goes on.
  const used = await env.DB.prepare('DELETE FROM login_codes WHERE email = ? AND seed = ?').bind(email, live.seed).run();
  if (used.meta.changes !== 1) return { ok: false, error: 'expired_code' };

  const box = await mailboxKey(env, email);
  const made = await env.DB.prepare('INSERT INTO accounts (id, email, mailbox, created_at) VALUES (?, ?, ?, ?) ON CONFLICT (email) DO NOTHING')
    .bind(randomHex(16), email, box, now)
    .run();
  if (made.meta.changes > 0) {
    // The sign-up budget, once per mailbox ever.
    const first = await env.DB.prepare('INSERT INTO starter_given (mailbox) VALUES (?) ON CONFLICT DO NOTHING').bind(box).run();
    if (first.meta.changes === 1) await env.DB.prepare('UPDATE accounts SET starter_micro = ? WHERE email = ?').bind(starter, email).run();
  }
  const account = (await env.DB.prepare('SELECT * FROM accounts WHERE email = ?').bind(email).first<Account>())!;
  const session = randomHex(32);
  await env.DB.prepare('INSERT INTO sessions (token_hash, account_id, created_at, last_seen) VALUES (?, ?, ?, ?)')
    .bind(await sha256(`session|${session}`), account.id, now, now)
    .run();
  return { ok: true, session, account, created: made.meta.changes > 0 };
}

const bearer = (req: Request): string | null => {
  const m = /^Bearer ([0-9a-f]{64})$/.exec(req.headers.get('authorization') ?? '');
  return m ? m[1]! : null;
};

/** The signed-in account and its session's hash, if the request has a live session. */
export async function sessionOf(env: Env, req: Request, now: number): Promise<{ account: Account; tokenHash: string } | null> {
  const token = bearer(req);
  if (!token) return null;
  const tokenHash = await sha256(`session|${token}`);
  const idle = num(env.SESSION_IDLE_DAYS, 365) * DAY;
  const row = await env.DB.prepare(
    'SELECT a.*, s.last_seen AS session_seen FROM sessions s JOIN accounts a ON a.id = s.account_id WHERE s.token_hash = ? AND s.last_seen > ?',
  )
    .bind(tokenHash, now - idle)
    .first<Account & { session_seen: number }>();
  if (!row) {
    // An idle session found on use goes now, not only at the daily sweep.
    await env.DB.prepare('DELETE FROM sessions WHERE token_hash = ? AND last_seen <= ?').bind(tokenHash, now - idle).run();
    return null;
  }
  // Written at most once an hour, not on every call.
  if (now - row.session_seen > HOUR) await env.DB.prepare('UPDATE sessions SET last_seen = ? WHERE token_hash = ?').bind(now, tokenHash).run();
  const { session_seen: _, ...account } = row;
  return { account, tokenHash };
}

export async function signOut(env: Env, tokenHash: string): Promise<void> {
  await env.DB.prepare('DELETE FROM sessions WHERE token_hash = ?').bind(tokenHash).run();
}

/** Every session of the account ends (a lost laptop). */
export async function signOutEverywhere(env: Env, accountId: string): Promise<void> {
  await env.DB.prepare('DELETE FROM sessions WHERE account_id = ?').bind(accountId).run();
}
