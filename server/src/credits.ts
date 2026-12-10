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
// give or take (account.ts). The best tier costs more per token, so its
// builds take more of the budget.
//
// The budgets a call draws on, in order:
//   1. Pro's month (PRO_MONTHLY_USD), filled when a period is paid for;
//   2. today's (the free_daily_usd setting, settings.ts), refilled each UTC
//      day, the rest of yesterday's gone;
//   3. the sign-up budget (STARTER_USD), given once, kept until used.
// What free accounts spend from 2 and 3 counts towards a cap for everyone a
// UTC day (FREE_CAP_USD); once it is reached, new free builds wait for
// tomorrow. Pro is never stopped by that cap and never counts towards it.
//
// A new build starts only while a budget has something left. A build that
// has started (its calls carry the same `OpenVaffel-Build` id) may finish
// past the end of the budget, down to OVERDRAFT_USD below zero, so no one is
// left with half an app; the overdraft is taken from the next refill.
//
// Before a call, its most possible cost is held: the input estimated from
// the request's size, plus every output token it may use. After it, the hold
// is settled to the real cost from the provider's usage report (proxy.ts
// says what happens when a stream is cut short).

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

/** A model the server offers: the provider's model id, its prices ($ per million tokens), and whether it is Pro's. */
export interface Tier {
  name: string;
  model: string;
  input: number;
  cached_input: number;
  output: number;
  pro: boolean;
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
  return Object.entries(table as Record<string, Partial<Tier>>).flatMap(([name, t]) =>
    t && typeof t.model === 'string' && t.model && price(t.input) && price(t.cached_input) && price(t.output)
      ? [{ name, model: t.model, input: t.input, cached_input: t.cached_input, output: t.output, pro: t.pro === true }]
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

/** Roughly the tokens in `bytes` of text: one for every three bytes (generous for English, about right for CJK). */
export const tokensIn = (bytes: number): number => Math.ceil(bytes / 3);

/** The most a call may cost: its input estimated from its size, and all of its output. */
export const holdFor = (t: Tier, bodyBytes: number, maxOutput: number): number =>
  costOf(t, { prompt_tokens: tokensIn(bodyBytes), completion_tokens: maxOutput });

/** A dollar amount in millionths of a dollar. */
export const micro = (usd: number): number => Math.round(Math.max(0, usd) * 1_000_000);

export const starterBudget = (env: Env): number => micro(num(env.STARTER_USD, 0.6));
export const monthlyBudget = (env: Env): number => micro(num(env.PRO_MONTHLY_USD, 8));
export const dailyBudget = async (env: Env): Promise<number> => micro(await setting(env, 'free_daily_usd'));

export type Pool = 'monthly_micro' | 'daily_micro' | 'starter_micro';
export interface Hold {
  pool: Pool;
  microUsd: number;
  /** Counted towards the free cap. */
  free: boolean;
  day: string;
}
export type Held = { ok: true; hold: Hold } | { ok: false; why: 'out_of_credits' | 'free_cap' };

/** Today's budget, if the account hasn't had today's yet. Yesterday's unused
 *  part goes; what it overspent (below zero) is taken from today's. */
export async function refreshDaily(env: Env, accountId: string, day: string): Promise<void> {
  await env.DB.prepare('UPDATE accounts SET daily_micro = MIN(daily_micro, 0) + ?, daily_day = ? WHERE id = ? AND daily_day IS NOT ?')
    .bind(await dailyBudget(env), day, accountId, day)
    .run();
}

/**
 * Hold `most` on the account. A new build takes it from the first budget
 * with something left; a build already going (`continuing`) may also go into
 * the overdraft. Each check-and-take is one statement, so calls at the same
 * moment can't all pass a check only one of them should.
 */
export async function hold(env: Env, a: Account, pro: boolean, continuing: boolean, most: number, day: string): Promise<Held> {
  const db = env.DB;
  await refreshDaily(env, a.id, day);
  const take = async (pool: Pool, floor: number) =>
    (await db.prepare(`UPDATE accounts SET ${pool} = ${pool} - ? WHERE id = ? AND ${pool} > ?`).bind(most, a.id, floor).run()).meta.changes === 1;
  const held = (pool: Pool, free: boolean): Held => ({ ok: true, hold: { pool, microUsd: most, free, day } });

  const pools: Pool[] = pro ? ['monthly_micro', 'daily_micro', 'starter_micro'] : ['daily_micro', 'starter_micro'];
  for (const pool of pools) {
    if (!(await take(pool, 0))) continue;
    // Pro, and a build already going, are never stopped by the free cap.
    if (pro) return held(pool, false);
    if (continuing) {
      await countFree(env, day, most, true);
      return held(pool, true);
    }
    if (await countFree(env, day, most)) return held(pool, true);
    await db.prepare(`UPDATE accounts SET ${pool} = ${pool} + ? WHERE id = ?`).bind(most, a.id).run();
    return { ok: false, why: 'free_cap' };
  }
  if (continuing) {
    // The overdraft, from the budget that refills next: the month for Pro, the day for Free.
    const pool: Pool = pro ? 'monthly_micro' : 'daily_micro';
    if (await take(pool, -micro(num(env.OVERDRAFT_USD, 0.3)))) {
      if (!pro) await countFree(env, day, most, true);
      return held(pool, !pro);
    }
  }
  return { ok: false, why: 'out_of_credits' };
}

/** Counts free spending towards today's cap for everyone: whether it was
 *  under the cap. With `always`, it is counted whatever the cap. */
async function countFree(env: Env, day: string, amount: number, always = false): Promise<boolean> {
  const cap = always ? Number.MAX_SAFE_INTEGER : micro(num(env.FREE_CAP_USD, 0));
  const counted = await env.DB.prepare(
    `INSERT INTO spend (scope, day, micro_usd) SELECT 'free', ?1, ?2 WHERE ?3 > 0
     ON CONFLICT (scope, day) DO UPDATE SET micro_usd = micro_usd + excluded.micro_usd WHERE spend.micro_usd < ?3`,
  )
    .bind(day, amount, cap)
    .run();
  return counted.meta.changes === 1;
}

/** Turn a hold into the call's real cost (zero when it never ran). */
export async function settle(env: Env, accountId: string, h: Hold, cost: number): Promise<void> {
  const db = env.DB;
  const delta = cost - h.microUsd;
  const steps =
    h.pool === 'daily_micro'
      ? [
          db.prepare('UPDATE accounts SET daily_micro = daily_micro - ? WHERE id = ? AND daily_day = ?').bind(delta, accountId, h.day),
          // Held yesterday, settled today: the new day began with the hold
          // still taken, so what wasn't spent comes back to today's, never
          // past a full day's budget, and nothing more is taken from it.
          // (If today's has been spent from meanwhile, this can give back up
          // to the part of the hold that wasn't below zero: at most one hold,
          // once, at midnight.)
          db.prepare('UPDATE accounts SET daily_micro = MIN(daily_micro - ?, MAX(daily_micro, ?)) WHERE id = ? AND daily_day IS NOT ?').bind(
            Math.min(delta, 0),
            await dailyBudget(env),
            accountId,
            h.day,
          ),
        ]
      : [db.prepare(`UPDATE accounts SET ${h.pool} = ${h.pool} - ? WHERE id = ?`).bind(delta, accountId)];
  if (h.free) steps.push(db.prepare("UPDATE spend SET micro_usd = micro_usd + ? WHERE scope = 'free' AND day = ?").bind(delta, h.day));
  if (cost) steps.push(bumpStatement(env, h.day, h.free ? 'free_micro_usd' : 'pro_micro_usd', cost));
  await db.batch(steps);
}
