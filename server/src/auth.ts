// Signing in: an email gets a six-digit code; the code gets a session.
//
// - A code lasts 10 minutes and is used once. It is made from a random seed
//   kept for it and HASH_SECRET, so a copied table can't be read back into
//   codes. Every ask makes a new code (past NEW_CODES_PER_DAY, the newest
//   live one is mailed again), and no ask ends a code made before: whoever
//   asks, the code the owner asked for still works, so no one can replace
//   or undo a code someone else is about to type.
// - Guessing: the network that asked for a code may make TRIES_PER_NETWORK
//   wrong tries at it (tried only against the codes it asked for), then asks
//   again for a fresh one. A network that asked for none of the live codes
//   (a code mailed again, or typed elsewhere) tries against all of them, and
//   has STRANGER_TRIES_PER_DAY wrong tries a day at the email, all such
//   networks together (and TRIES_PER_NETWORK each); once they are spent only
//   those networks are turned away, never one that asked. So each code meets
//   at most TRIES_PER_NETWORK guesses from its asker, and an email at most
//   STRANGER_TRIES_PER_DAY others a day: under 2 in 10,000 a day.
//   These bounds are per email, whoever asks: someone asking from many
//   networks can still use up an email's mails for an hour, or its new codes
//   and strangers' tries for a day, and so keep its owner from a code until
//   then (signing in with Google or Apple isn't affected). Tying a code to
//   the app that asked for it, with a challenge, would end that; it needs
//   the app to send one.
// - Sending is limited per email and network an hour (CODES_PER_EMAIL_HOUR),
//   per network a day (and per IPv6 /48, at three networks' worth), and per email an hour (MAILS_PER_EMAIL_HOUR, so no one
//   can flood a mailbox); checking is limited per network an hour.
// - A session is 32 random bytes the app keeps in the OS keychain and sends
//   as `Authorization: Bearer <token>`. Only its SHA-256 is kept. It lasts
//   until signed out, revoked, or unused for SESSION_IDLE_DAYS.

import { isDisposable } from './disposable';
import type { Deps, Env } from './env';
import { allow, DAY, HOUR, network48 } from './limits';
import { hmac, num, randomHex, sha256, same, trimSpace } from './util';

export const CODE_LIFE_MS = 10 * 60_000;
/** Wrong tries a network may make at the codes it asked for (each new code gives it these again). */
export const TRIES_PER_NETWORK = 3;
/** Wrong tries a day at an email from networks that asked for none of its live codes, together. */
export const STRANGER_TRIES_PER_DAY = 10;
/** New codes an email may get a day (past that, asking mails the newest live one again). */
export const NEW_CODES_PER_DAY = 30;
/** Mails of codes an email may get an hour, whoever asks. */
export const MAILS_PER_EMAIL_HOUR = 10;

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
export function cleanEmail(raw: unknown): string | null {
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
export const mailboxKey = (env: Env, email: string): Promise<string> => hmac(env.HASH_SECRET, `mailbox|${mailbox(email)}`);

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

/** The keyed hash a network is kept as on the codes it asked for. */
const askerOf = (env: Env, address: string): Promise<string> => hmac(env.HASH_SECRET, `asker|${address}`);

interface LiveCode {
  seed: string;
  asker: string;
  fails: number;
}

/** Mail `email` a code (a new one, or the newest live one), within the limits. */
export async function startSignIn(env: Env, deps: Deps, rawEmail: unknown, address: string, send: (email: string, code: string) => Promise<boolean>): Promise<Started> {
  const email = cleanEmail(rawEmail);
  if (!email) return { ok: false, error: 'bad_email' };
  if (isDisposable(email.split('@')[1]!)) return { ok: false, error: 'disposable_email' };
  const now = deps.now();
  // Per email and network: someone else asking doesn't use up the owner's asks.
  if (!(await allow(env, `code-email:${email}|${address}`, num(env.CODES_PER_EMAIL_HOUR, 5), HOUR, now))) return { ok: false, error: 'too_many' };
  if (!(await allow(env, `code-ip:${address}`, num(env.CODES_PER_IP_DAY, 20), DAY, now))) return { ok: false, error: 'too_many' };
  // Many /64s from one /48 (a free tunnel gives 65,536) count together too, at three networks' worth.
  const wide = network48(address);
  if (wide && !(await allow(env, `code-ip48:${wide}`, 3 * num(env.CODES_PER_IP_DAY, 20), DAY, now))) return { ok: false, error: 'too_many' };
  if (!(await allow(env, `code-mail:${email}`, MAILS_PER_EMAIL_HOUR, HOUR, now))) return { ok: false, error: 'too_many' };
  await env.DB.prepare('DELETE FROM email_codes WHERE email = ? AND expires_at <= ?').bind(email, now).run();
  const live = await env.DB.prepare('SELECT seed FROM email_codes WHERE email = ? ORDER BY created_at DESC, rowid DESC').bind(email).all<{ seed: string }>();
  let seed = live.results[0]?.seed;
  let made = false;
  if (await allow(env, `code-new:${email}`, NEW_CODES_PER_DAY, DAY, now)) {
    seed = randomHex(16);
    await env.DB.prepare('INSERT INTO email_codes (email, seed, asker, created_at, expires_at) VALUES (?, ?, ?, ?, ?)')
      .bind(email, seed, await askerOf(env, address), now, now + CODE_LIFE_MS)
      .run();
    made = true;
  }
  // No new code to be had, and none live to mail again.
  if (!seed) return { ok: false, error: 'too_many' };
  if (!(await send(email, await codeOf(env, email, seed)))) {
    // A code no one received is no use; one mailed before still stands.
    if (made) await env.DB.prepare('DELETE FROM email_codes WHERE email = ? AND seed = ?').bind(email, seed).run();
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
  const live = (
    await env.DB.prepare('SELECT seed, asker, fails FROM email_codes WHERE email = ? AND expires_at > ?').bind(email, now).all<LiveCode>()
  ).results;
  if (!live.length) return { ok: false, error: 'expired_code' };
  // The try is counted before the code is compared, each count-and-check one
  // statement, so tries at the same moment can't get more between them.
  const asker = await askerOf(env, address);
  // The codes the try is compared with: an asking network's own, or for any other network all of them.
  let against: string[];
  if (live.some((c) => c.asker === asker)) {
    // The network asked for a code: the try is charged to its own codes still open to tries.
    const tried = await env.DB.prepare('UPDATE email_codes SET fails = fails + 1 WHERE email = ? AND asker = ? AND expires_at > ? AND fails < ? RETURNING seed')
      .bind(email, asker, now, TRIES_PER_NETWORK)
      .all<{ seed: string }>();
    // Its tries are spent: it asks for a new code.
    if (!tried.results.length) return { ok: false, error: 'expired_code' };
    against = tried.results.map((c) => c.seed);
  } else {
    if (
      !(await allow(env, `verify-net:${email}|${address}`, TRIES_PER_NETWORK, CODE_LIFE_MS, now)) ||
      !(await allow(env, `verify-stranger:${email}`, STRANGER_TRIES_PER_DAY, DAY, now))
    )
      return { ok: false, error: 'too_many' };
    against = live.map((c) => c.seed);
  }
  const code = typeof rawCode === 'string' ? trimSpace(rawCode.slice(0, 32)) : '';
  let right: string | null = null;
  if (/^\d{6}$/.test(code)) for (const seed of against) if (same(code, await codeOf(env, email, seed))) right = seed;
  if (!right) return { ok: false, error: 'wrong_code' };
  // Used once: only the request that deletes it goes on; the email's other codes go with it.
  const used = await env.DB.prepare('DELETE FROM email_codes WHERE email = ? AND seed = ?').bind(email, right).run();
  if (used.meta.changes !== 1) return { ok: false, error: 'expired_code' };
  await env.DB.prepare('DELETE FROM email_codes WHERE email = ?').bind(email).run();

  const { account, created } = await accountFor(env, email, now, starter);
  // Whoever holds the mailbox now has proved it: a Google or Apple tie made
  // on the provider's older word for this address goes (oauth.ts `vouched`).
  // Sessions those ties opened end too: only the mailbox's holder stays in.
  const dropped = await env.DB.prepare('DELETE FROM oauth_identities WHERE account_id = ? AND trusted = 0').bind(account.id).run();
  if (dropped.meta.changes > 0) await env.DB.prepare('DELETE FROM sessions WHERE account_id = ?').bind(account.id).run();
  const session = await newSession(env, account.id, now);
  return { ok: true, session, account, created };
}

/**
 * The account for an email whose owner has just proved it (a code, or a
 * provider that verified it): made now if there is none, with the sign-up
 * budget if its mailbox never had one. The only way accounts are made.
 */
export async function accountFor(env: Env, email: string, now: number, starter: number): Promise<{ account: Account; created: boolean }> {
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
  return { account, created: made.meta.changes > 0 };
}

/** A new session for the account: the token, which only the caller ever sees. */
export async function newSession(env: Env, accountId: string, now: number): Promise<string> {
  const session = randomHex(32);
  await env.DB.prepare('INSERT INTO sessions (token_hash, account_id, created_at, last_seen) VALUES (?, ?, ?, ?)')
    .bind(await sha256(`session|${session}`), accountId, now, now)
    .run();
  return session;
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
