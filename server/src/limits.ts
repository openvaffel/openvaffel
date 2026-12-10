// Rate limits: a counter per key and fixed window in D1. Keys are kept only
// as a keyed hash (an email or a network address never sits in the table),
// and a row is deleted once its window is over (`sweep`).

import type { Env } from './env';
import { hmac } from './util';

export const HOUR = 3600_000;
export const DAY = 24 * HOUR;

/**
 * Count one try for `what` (e.g. `code-ip:<address>`) and say whether it is
 * within `max` per `windowMs`. Counting and reading are one statement, so
 * tries at the same moment can't all slip under the limit.
 */
export async function allow(env: Env, what: string, max: number, windowMs: number, now: number): Promise<boolean> {
  const key = await hmac(env.HASH_SECRET, `rate|${what}`);
  const window = Math.floor(now / windowMs);
  const row = await env.DB.prepare(
    `INSERT INTO rate_hits (key, window, n, expires_at) VALUES (?, ?, 1, ?)
     ON CONFLICT (key, window) DO UPDATE SET n = n + 1 RETURNING n`,
  )
    .bind(key, window, (window + 1) * windowMs)
    .first<{ n: number }>();
  return (row?.n ?? Infinity) <= max;
}

/** The caller's network address, as Cloudflare gives it. */
export const addressOf = (req: Request): string => req.headers.get('cf-connecting-ip') ?? 'unknown';

/** Rows past their time: rate windows over, codes expired, sessions long unused. */
export async function sweep(env: Env, now: number, sessionIdleMs: number): Promise<void> {
  await env.DB.batch([
    env.DB.prepare('DELETE FROM rate_hits WHERE expires_at <= ?').bind(now),
    env.DB.prepare('DELETE FROM login_codes WHERE expires_at <= ?').bind(now),
    env.DB.prepare('DELETE FROM sessions WHERE last_seen <= ?').bind(now - sessionIdleMs),
  ]);
}
