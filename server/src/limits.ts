// Rate limits: a counter per key and fixed window in D1. Keys are kept only
// as a keyed hash (an email or a network address never sits in the table),
// and a row is deleted once its window is over: when its key is next
// counted, or by the daily sweep (`sweep`), whichever comes first.

import type { Env } from './env';
import { STALE_CALL_MS } from './credits';
import { DAY_MS, dayOf, HOUR_MS, hmac } from './util';

export const HOUR = HOUR_MS;
export const DAY = DAY_MS;

/**
 * Count one try for `what` (e.g. `code-ip:<address>`) and say whether it is
 * within `max` per `windowMs`. Counting and reading are one statement, so
 * tries at the same moment can't all slip under the limit.
 */
export async function allow(env: Env, what: string, max: number, windowMs: number, now: number): Promise<boolean> {
  const key = await hmac(env.HASH_SECRET, `rate|${what}`);
  const window = Math.floor(now / windowMs);
  const [, counted] = await env.DB.batch<{ n: number }>([
    env.DB.prepare('DELETE FROM rate_hits WHERE key = ? AND expires_at <= ?').bind(key, now),
    env.DB.prepare(
      `INSERT INTO rate_hits (key, window, n, expires_at) VALUES (?, ?, 1, ?)
       ON CONFLICT (key, window) DO UPDATE SET n = n + 1 RETURNING n`,
    ).bind(key, window, (window + 1) * windowMs),
  ]);
  return (counted?.results[0]?.n ?? Infinity) <= max;
}

/**
 * The caller's network address, as Cloudflare gives it, for the limits: an
 * IPv6 address as its /64 (one home or one server gets a whole /64, so each
 * address in it is not someone else).
 */
export const addressOf = (req: Request): string => {
  const ip = req.headers.get('cf-connecting-ip') ?? 'unknown';
  // An IPv4 address written as IPv6 (::ffff:1.2.3.4) is that IPv4 address.
  const v4 = /(\d{1,3}(?:\.\d{1,3}){3})$/.exec(ip);
  if (v4) return v4[1]!;
  return ip.includes(':') ? network64(ip) : ip;
};

/** For an IPv6 network (as addressOf gives it), its /48: what one tunnel or
 *  small site is given, for limits on many /64s from one place. Null for IPv4. */
export function network48(address: string): string | null {
  const m = /^([^:]+:[^:]+:[^:]+):[^:]+::\/64$/.exec(address);
  return m ? `${m[1]}::/48` : null;
}

/** The first 64 bits of an IPv6 address, as four groups (`2001:db8:1:2::/64`). */
export function network64(ip: string): string {
  const [head = '', tail] = ip.toLowerCase().split('%')[0]!.split('::');
  const front = head ? head.split(':') : [];
  const back = tail === undefined ? [] : tail ? tail.split(':') : [];
  const groups = tail === undefined ? front : [...front, ...Array<string>(Math.max(0, 8 - front.length - back.length)).fill('0'), ...back];
  const four = groups.slice(0, 4).map((g) => (/^[0-9a-f]{1,4}$/.test(g) ? g.replace(/^0+(?=.)/, '') : '?'));
  return `${four.join(':')}::/64`;
}

/** Rows past their time: rate windows over, codes and Google or Apple
 *  sign-ins expired, sessions long unused, calls that can't still be running,
 *  days of free budget gone by (unless they still owe), and Pro builds of a
 *  period over (a day after the claim, so a build running across a renewal
 *  keeps its row), and reports from the Gallery's web pages after a year
 *  (hearts are kept). */
export async function sweep(env: Env, now: number, sessionIdleMs: number): Promise<void> {
  await env.DB.batch([
    env.DB.prepare('DELETE FROM calls WHERE started_at <= ?').bind(now - STALE_CALL_MS),
    env.DB.prepare('DELETE FROM daily_free WHERE day < ? AND micro >= 0').bind(dayOf(now - DAY_MS)),
    env.DB.prepare('DELETE FROM rate_hits WHERE expires_at <= ?').bind(now),
    env.DB.prepare('DELETE FROM login_codes WHERE expires_at <= ?').bind(now),
    env.DB.prepare('DELETE FROM email_codes WHERE expires_at <= ?').bind(now),
    env.DB.prepare('DELETE FROM oauth_flows WHERE expires_at <= ?').bind(now),
    env.DB.prepare('DELETE FROM oauth_handoffs WHERE expires_at <= ?').bind(now),
    env.DB.prepare(
      'DELETE FROM pro_builds WHERE claimed_at <= ? AND period_start IS NOT (SELECT period_start FROM accounts WHERE accounts.id = pro_builds.account_id)',
    ).bind(now - DAY_MS),
    env.DB.prepare('DELETE FROM sessions WHERE last_seen <= ?').bind(now - sessionIdleMs),
    env.DB.prepare('DELETE FROM web_reports WHERE created_at <= ?').bind(now - 365 * DAY_MS),
  ]);
}
