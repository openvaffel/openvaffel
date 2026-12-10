// Signing in: an email gets a six-digit code; the code gets a session.
//
// - A code lasts 10 minutes, is used once, and takes 5 wrong tries before it
//   is spent. It is kept only as a keyed hash (HASH_SECRET), so a copied
//   table can't be read back into codes.
// - Sending is limited per email an hour and per network address a day;
//   checking is limited per network address an hour.
// - A session is 32 random bytes the app keeps in the OS keychain and sends
//   as `Authorization: Bearer <token>`. Only its SHA-256 is kept. It lasts
//   until signed out, revoked, or unused for SESSION_IDLE_DAYS.

import { isDisposable } from './disposable';
import type { Deps, Env } from './env';
import { allow, DAY, HOUR } from './limits';
import { hmac, num, randomHex, sha256, same } from './util';

export const CODE_LIFE_MS = 10 * 60_000;
export const CODE_TRIES = 5;
/** Code checks an email may have a day, whatever the codes and addresses. */
export const VERIFIES_PER_EMAIL_DAY = 15;

export interface Account {
  id: string;
  email: string;
  created_at: number;
  handle: string | null;
  name: string | null;
  starter_micro: number;
  daily_micro: number;
  daily_day: string | null;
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
export function cleanEmail(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const e = raw.trim().toLowerCase();
  if (e.length > 254 || !/^[^\s@]+@[a-z0-9-]+(\.[a-z0-9-]+)+$/.test(e)) return null;
  return e;
}

/** A six-digit code, every one as likely. */
export function newCode(): string {
  const limit = 2 ** 32 - (2 ** 32 % 1_000_000);
  for (;;) {
    const n = crypto.getRandomValues(new Uint32Array(1))[0]!;
    if (n < limit) return String(n % 1_000_000).padStart(6, '0');
  }
}

const codeHash = (env: Env, email: string, code: string) => hmac(env.HASH_SECRET, `code|${email}|${code}`);

/** The mailbox an address reaches, for the once-only starter builds: no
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

/** Make a code for `email` and mail it, within the limits. */
export async function startSignIn(env: Env, deps: Deps, rawEmail: unknown, address: string, send: (email: string, code: string) => Promise<boolean>): Promise<Started> {
  const email = cleanEmail(rawEmail);
  if (!email) return { ok: false, error: 'bad_email' };
  if (isDisposable(email.split('@')[1]!)) return { ok: false, error: 'disposable_email' };
  const now = deps.now();
  if (!(await allow(env, `code-email:${email}`, num(env.CODES_PER_EMAIL_HOUR, 5), HOUR, now))) return { ok: false, error: 'too_many' };
  if (!(await allow(env, `code-ip:${address}`, num(env.CODES_PER_IP_DAY, 20), DAY, now))) return { ok: false, error: 'too_many' };
  const code = newCode();
  await env.DB.prepare(
    `INSERT INTO login_codes (email, code_hash, expires_at, tries) VALUES (?, ?, ?, 0)
     ON CONFLICT (email) DO UPDATE SET code_hash = excluded.code_hash, expires_at = excluded.expires_at, tries = 0`,
  )
    .bind(email, await codeHash(env, email, code), now + CODE_LIFE_MS)
    .run();
  if (!(await send(email, code))) {
    await env.DB.prepare('DELETE FROM login_codes WHERE email = ?').bind(email).run();
    return { ok: false, error: 'mail_failed' };
  }
  return { ok: true };
}

export type Verified =
  | { ok: true; session: string; account: Account; created: boolean }
  | { ok: false; error: 'bad_email' | 'wrong_code' | 'expired_code' | 'too_many' };

/** The code is right: the account (made now, with its starter credits, if new) and a new session. */
export async function finishSignIn(env: Env, deps: Deps, rawEmail: unknown, rawCode: unknown, address: string, starter: number): Promise<Verified> {
  const email = cleanEmail(rawEmail);
  if (!email) return { ok: false, error: 'bad_email' };
  const now = deps.now();
  if (!(await allow(env, `verify-ip:${address}`, num(env.VERIFIES_PER_IP_HOUR, 30), HOUR, now))) return { ok: false, error: 'too_many' };
  // Per email too, across codes and addresses: a new code doesn't buy new guesses.
  if (!(await allow(env, `verify-email:${email}`, VERIFIES_PER_EMAIL_DAY, DAY, now))) return { ok: false, error: 'too_many' };
  const code = typeof rawCode === 'string' ? rawCode.trim() : '';
  // The try is counted before the code is compared, in one statement, so
  // guesses at the same moment can't get more than CODE_TRIES between them.
  const row = await env.DB.prepare(
    'UPDATE login_codes SET tries = tries + 1 WHERE email = ? AND expires_at > ? AND tries < ? RETURNING code_hash, tries',
  )
    .bind(email, now, CODE_TRIES)
    .first<{ code_hash: string; tries: number }>();
  if (!row) return { ok: false, error: 'expired_code' };
  const hash = await codeHash(env, email, /^\d{6}$/.test(code) ? code : '');
  if (!/^\d{6}$/.test(code) || !same(hash, row.code_hash)) return { ok: false, error: row.tries >= CODE_TRIES ? 'expired_code' : 'wrong_code' };
  // Used once: only the request that deletes it goes on.
  const used = await env.DB.prepare('DELETE FROM login_codes WHERE email = ? AND code_hash = ?').bind(email, row.code_hash).run();
  if (used.meta.changes !== 1) return { ok: false, error: 'expired_code' };

  const made = await env.DB.prepare('INSERT INTO accounts (id, email, created_at) VALUES (?, ?, ?) ON CONFLICT (email) DO NOTHING')
    .bind(randomHex(16), email, now)
    .run();
  if (made.meta.changes > 0) {
    // The starter builds, once per mailbox ever.
    const first = await env.DB.prepare('INSERT INTO starter_given (email_key) VALUES (?) ON CONFLICT DO NOTHING')
      .bind(await hmac(env.HASH_SECRET, `starter|${mailbox(email)}`))
      .run();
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
  if (!row) return null;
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
