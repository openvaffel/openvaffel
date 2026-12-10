// Budgets for OpenVaffel's own model, and how each call is metered.
//
// Every allowance is a budget of model cost, kept in millionths of a dollar
// (whole numbers, so nothing drifts). A call costs what the provider charges
// for its tokens, at its tier's prices in MODELS (dollars per million tokens):
//
//   cost = uncached input × input + cached input × cached_input + output × output
//          (tokens × $ per million tokens = millionths of a dollar)
//
// The server sees calls, not builds (a build is about 20 calls), so people
// are shown a budget as about how many builds it makes: budget / BUILD_USD,
// give or take (account.ts).
//
// The budgets a call draws on, in order:
//   1. Pro's month (PRO_MONTHLY_USD), filled when a period is paid for;
//   2. the sign-up budget (STARTER_USD), once per mailbox, kept until used;
//   3. today's (the free_daily_usd setting), per mailbox, given on the first
//      call of a UTC day that the sign-up budget can't pay for; the rest of
//      the day before goes, what it overspent is taken from it.
// What free accounts spend counts towards a cap for everyone a UTC day
// (FREE_CAP_USD); once it is reached, new free builds wait for tomorrow. Pro
// is never stopped by that cap and never counts towards it.
//
// Before a call, the most it can cost is held, and a call starts only if a
// budget can hold all of it: every byte of text as a token, a few tokens a
// message, each picture at its tier's most (image_tokens), and all of its
// output and thinking (reasoning_tokens). After it, the hold is settled to
// the real cost from the provider's usage report.
//
// A build that has started (its calls carry the same `OpenVaffel-Build` id,
// proxy.ts) may finish past the end of the budget: its hold may take the
// next budget to refill (the month for Pro, the day for Free) down to
// OVERDRAFT_USD below zero. Nothing ever goes further below than that: a
// call that costs more than was held is charged down to that floor, and the
// rest is ours. With at most CALLS_AT_ONCE calls running per account, no one
// can overspend by calling many times at once.

import type { Account } from './auth';
import type { Env } from './env';
import { setting } from './settings';
import { bumpStatement } from './stats';
import { num } from './util';

export interface Usage {
  prompt_tokens?: number;
  completion_tokens?: number;
  prompt_tokens_details?: { cached_tokens?: number } | null;
}

/**
 * A model the server offers: the provider's model id, its prices ($ per
 * million tokens), whether it is Pro's, and what bounds a call's cost: the
 * most tokens a picture can be (image_tokens), the thinking a call may do
 * beyond its output cap (reasoning_tokens), and how fast it writes
 * (tokens_per_second, for a stream cut off before its usage report).
 */
export interface Tier {
  name: string;
  model: string;
  input: number;
  cached_input: number;
  output: number;
  pro: boolean;
  image_tokens: number;
  reasoning_tokens: number;
  tokens_per_second: number;
}

/** The tiers in MODELS, or [] if it can't be read. Badly priced tiers are left out. */
export function tiers(env: Env): Tier[] {
  let table: unknown;
  try {
    table = JSON.parse(env.MODELS);
  } catch {
    return [];
  }
  if (!table || typeof table !== 'object') return [];
  const price = (n: unknown): n is number => typeof n === 'number' && Number.isFinite(n) && n >= 0;
  const whole = (n: unknown, fallback: number) => (typeof n === 'number' && Number.isInteger(n) && n >= 0 ? n : fallback);
  return Object.entries(table as Record<string, Partial<Tier>>).flatMap(([name, t]) =>
    t && typeof t.model === 'string' && t.model && price(t.input) && price(t.cached_input) && price(t.output)
      ? [
          {
            name,
            model: t.model,
            input: t.input,
            cached_input: t.cached_input,
            output: t.output,
            pro: t.pro === true,
            image_tokens: whole(t.image_tokens, 3000),
            reasoning_tokens: whole(t.reasoning_tokens, 0),
            tokens_per_second: Math.max(1, whole(t.tokens_per_second, 100)),
          },
        ]
      : [],
  );
}

const count = (n: unknown): number => (typeof n === 'number' && Number.isFinite(n) && n > 0 ? Math.floor(n) : 0);

/** A call's cost in millionths of a dollar. */
export function costOf(t: Tier, u: Usage): number {
  const input = count(u.prompt_tokens);
  const cached = Math.min(input, count(u.prompt_tokens_details?.cached_tokens));
  const out = count(u.completion_tokens);
  return Math.ceil((input - cached) * t.input + cached * t.cached_input + out * t.output);
}

/** What a request sends: bytes of text (pictures not counted), messages, pictures. */
export interface Sent {
  textBytes: number;
  messages: number;
  images: number;
}

/** Tokens a message costs besides its text (role and separators). */
const PER_MESSAGE = 16;

/** The most input tokens a request can be: a token is at least a byte. */
const mostInput = (t: Tier, s: Sent): number => s.textBytes + s.messages * PER_MESSAGE + s.images * t.image_tokens;

/** About the input tokens of a request, for when no usage report comes: three bytes a token. */
export const likelyInput = (t: Tier, s: Sent): number => Math.ceil(s.textBytes / 3) + s.messages * PER_MESSAGE + s.images * t.image_tokens;

/** The most output tokens a call can be: its cap, and the thinking beyond it. */
export const mostOutput = (t: Tier, maxOut: number): number => maxOut + t.reasoning_tokens;

/** The most a call can cost. */
export const holdFor = (t: Tier, s: Sent, maxOut: number): number => costOf(t, { prompt_tokens: mostInput(t, s), completion_tokens: mostOutput(t, maxOut) });

/** A dollar amount in millionths of a dollar. */
export const micro = (usd: number): number => Math.round(Math.max(0, usd) * 1_000_000);

export const starterBudget = (env: Env): number => micro(num(env.STARTER_USD, 0.6));
export const monthlyBudget = (env: Env): number => micro(num(env.PRO_MONTHLY_USD, 8));
export const dailyBudget = async (env: Env): Promise<number> => micro(await setting(env, 'free_daily_usd'));
const overdraft = (env: Env): number => micro(num(env.OVERDRAFT_USD, 0.3));

export type Pool = 'monthly' | 'starter' | 'daily';
export interface Hold {
  pool: Pool;
  microUsd: number;
  /** Free use: counted towards the free cap. */
  free: boolean;
  day: string;
  account: string;
  mailbox: string;
}
export type Held = { ok: true; hold: Hold } | { ok: false; why: 'out_of_credits' | 'free_cap' };

/** The statement taking `amount` from `pool`, only if it stays at or above `floor`. */
function take(env: Env, a: Account, pool: Pool, amount: number, floor: number, day: string): D1PreparedStatement {
  if (pool === 'daily')
    return env.DB.prepare('UPDATE daily_free SET micro = micro - ?1 WHERE mailbox = ?2 AND day = ?3 AND micro - ?1 >= ?4').bind(amount, a.mailbox, day, floor);
  const col = pool === 'monthly' ? 'monthly_micro' : 'starter_micro';
  return env.DB.prepare(`UPDATE accounts SET ${col} = ${col} - ?1 WHERE id = ?2 AND ${col} - ?1 >= ?3`).bind(amount, a.id, floor);
}

/** Today's budget for the mailbox, if it hasn't had today's yet: the rest
 *  of the day before goes; what it overspent is taken from today's. */
export async function refreshDaily(env: Env, mailbox: string, day: string): Promise<void> {
  await env.DB.prepare(
    `INSERT INTO daily_free (mailbox, day, micro) VALUES (?1, ?2, ?3)
     ON CONFLICT (mailbox) DO UPDATE SET micro = MIN(micro, 0) + ?3, day = ?2 WHERE day IS NOT ?2`,
  )
    .bind(mailbox, day, await dailyBudget(env))
    .run();
}

/** Whether free use today is still under the cap for everyone. */
async function underFreeCap(env: Env, day: string): Promise<boolean> {
  const cap = micro(num(env.FREE_CAP_USD, 0));
  const spent = await env.DB.prepare("SELECT micro_usd FROM spend WHERE scope = 'free' AND day = ?").bind(day).first<{ micro_usd: number }>();
  return (spent?.micro_usd ?? 0) < cap;
}

/**
 * Hold `most` on the account, from the first budget that can hold all of
 * it; for a build already going (`continuing`), from the overdraft if none
 * can. Each check-and-take is one statement, so calls at the same moment
 * can't all pass a check only one of them should.
 */
export async function hold(env: Env, a: Account, pro: boolean, continuing: boolean, most: number, day: string): Promise<Held> {
  // A new free build waits while free use is at the cap; Pro, and a build already going, never do.
  if (!pro && !continuing && !(await underFreeCap(env, day))) return { ok: false, why: 'free_cap' };
  const held = (pool: Pool): Held => ({ ok: true, hold: { pool, microUsd: most, free: !pro, day, account: a.id, mailbox: a.mailbox } });
  const takes = async (pool: Pool, floor: number) => (await take(env, a, pool, most, floor, day).run()).meta.changes === 1;

  if (pro && (await takes('monthly', 0))) return held('monthly');
  if (await takes('starter', 0)) return held('starter');
  // The sign-up budget can't pay: today's comes now.
  await refreshDaily(env, a.mailbox, day);
  if (await takes('daily', 0)) return held('daily');
  if (continuing) {
    const pool: Pool = pro ? 'monthly' : 'daily';
    if (await takes(pool, -overdraft(env))) return held(pool);
  }
  return { ok: false, why: 'out_of_credits' };
}

/**
 * Turn a hold into the call's real cost (zero when it never ran). A call
 * that cost more than was held takes its budget no lower than the overdraft
 * floor. Today's budget is settled only on the day it was held: a call
 * across UTC midnight gives back what it held but didn't spend to the new
 * day (never past a full day's), and takes nothing more from it.
 */
export async function settle(env: Env, h: Hold, cost: number): Promise<void> {
  const db = env.DB;
  const delta = cost - h.microUsd;
  const floor = -overdraft(env);
  const steps: D1PreparedStatement[] = [];
  if (h.pool === 'daily') {
    steps.push(
      db.prepare('UPDATE daily_free SET micro = MAX(micro - ?1, MIN(micro, ?2)) WHERE mailbox = ?3 AND day = ?4').bind(delta, floor, h.mailbox, h.day),
      db
        .prepare('UPDATE daily_free SET micro = MIN(micro - ?1, MAX(micro, ?2)) WHERE mailbox = ?3 AND day IS NOT ?4')
        .bind(Math.min(delta, 0), await dailyBudget(env), h.mailbox, h.day),
    );
  } else {
    const col = h.pool === 'monthly' ? 'monthly_micro' : 'starter_micro';
    steps.push(db.prepare(`UPDATE accounts SET ${col} = MAX(${col} - ?1, MIN(${col}, ?2)) WHERE id = ?3`).bind(delta, floor, h.account));
  }
  if (cost > 0) {
    // The free cap counts what free use really cost, not what was held.
    if (h.free)
      steps.push(
        db
          .prepare("INSERT INTO spend (scope, day, micro_usd) VALUES ('free', ?1, ?2) ON CONFLICT (scope, day) DO UPDATE SET micro_usd = micro_usd + excluded.micro_usd")
          .bind(h.day, cost),
      );
    steps.push(bumpStatement(env, h.day, h.free ? 'free_micro_usd' : 'pro_micro_usd', cost));
  }
  await db.batch(steps);
}

/** Longer than any call can run (16,000 tokens at 20 a second is under 14 minutes). */
export const STALE_CALL_MS = 15 * 60_000;

/**
 * At most CALLS_AT_ONCE calls at once per account (a build makes one at a
 * time): claims a slot for call `id`, or says no. A slot older than
 * STALE_CALL_MS belongs to a call that can't still be running, and doesn't
 * count.
 */
export async function claimSlot(env: Env, accountId: string, id: string, now: number): Promise<boolean> {
  const max = Math.max(1, num(env.CALLS_AT_ONCE, 2));
  const res = await env.DB.prepare(
    `INSERT INTO calls (id, account_id, started_at) SELECT ?1, ?2, ?3
     WHERE (SELECT COUNT(*) FROM calls WHERE account_id = ?2 AND started_at > ?4) < ?5`,
  )
    .bind(id, accountId, now, now - STALE_CALL_MS, max)
    .run();
  return res.meta.changes === 1;
}

export async function releaseSlot(env: Env, id: string): Promise<void> {
  await env.DB.prepare('DELETE FROM calls WHERE id = ?').bind(id).run();
}
