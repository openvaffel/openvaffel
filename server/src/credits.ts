// Allowances for OpenVaffel's own model, and how each call is metered.
//
// Free is a budget of model cost; Pro is a number of builds. Money is kept
// in millionths of a dollar (whole numbers, so nothing drifts). A call costs
// what the provider charges for its tokens, at its tier's prices in MODELS
// (dollars per million tokens):
//
//   cost = uncached input × input + cached input × cached_input + output × output
//          (tokens × $ per million tokens = millionths of a dollar)
//
// A tier the provider charges more for long prompts has `long_context`: a
// call whose prompt is at least its min_prompt_tokens costs that price for
// all of its tokens (OpenRouter's pricing overrides).
//
// Free draws on, in order:
//   1. the sign-up budget (STARTER_USD), once per mailbox, kept until used;
//   2. today's (the free_daily_usd setting), per mailbox, given on the first
//      call of a UTC day that the sign-up budget can't pay for; the rest of
//      the day before goes, what it overspent is taken from it.
// The server sees calls, not builds (a build is about 20 calls), so Free's
// budgets are shown as about how many builds they make: budget / BUILD_USD,
// give or take (account.ts). What free accounts spend counts towards a cap
// for everyone a UTC day (FREE_CAP_USD), each call's hold from before it
// starts (so calls at once can't all slip under it) and its real cost once
// it ends; once it is reached, new free builds wait for tomorrow (or for
// calls running now to end, if what they hold is what reached it).
//
// Pro counts builds: each paid period gives PRO_BUILDS (30), the first
// PRO_BEST_BUILDS (5) of them on the best tier when the app asks for it; a
// build asking for it after those, or once the month's cost backstop has
// no room for a best build's reserve, runs on the standard tier. A new build
// is refused for the backstop only when it has no room for a standard
// build's reserve. A build is the app's `OpenVaffel-Build` id (proxy.ts):
// its first call claims one of the period's builds, its other calls belong
// to it (pro_builds; one statement, so calls at once can't claim more than
// there are). Two limits on cost stay, so a build gone wrong can't run up
// a bill: each build may cost at most its tier's ceiling
// (BUILD_MAX_USD_BEST, BUILD_MAX_USD_STANDARD), and all of a period's
// builds together at most PRO_MONTHLY_MAX_USD (the `monthly_micro` budget,
// filled when a period is paid for), which typical use doesn't reach.
// While a build goes, about what it may still need (BUILD_RESERVE_USD_*) is
// kept free in the month for it. Pro never draws on the free budgets, is
// never stopped by the free cap and never counts towards it.
//
// Before a call, the most it can cost is held, and a call starts only if
// its budgets can hold all of it: every byte of text as a token, a few
// tokens a message, each picture at its tier's most (image_tokens), and all
// of its output and thinking (reasoning_tokens). After it, the hold is
// settled to the real cost from the provider's usage report.
//
// A build that has started may finish past the end of the budget: for Free
// (its calls carry the same `OpenVaffel-Build` id, proxy.ts) its hold may
// take today's budget down to OVERDRAFT_USD below zero, and for Pro (a
// build already claimed) Pro's month the same. A build's own ceiling has
// no overdraft: a build that reaches it stops. Nothing ever goes further
// below than that: a call that costs more than was held is charged down to
// that floor, and the rest is ours. With at most CALLS_AT_ONCE calls
// running per account, no one can overspend by calling many times at once.

import type { Account } from './auth';
import type { Env } from './env';
import { setting } from './settings';
import { bumpStatement } from './stats';
import { num } from './util';

export interface Usage {
  prompt_tokens?: number;
  completion_tokens?: number;
  prompt_tokens_details?: { cached_tokens?: number } | null;
  /** What the provider says the call cost, in dollars (OpenRouter's `usage.cost`). */
  cost?: number;
}

/**
 * A model the server offers: the provider's model id, its prices ($ per
 * million tokens), whether it is Pro's, and what bounds a call's cost: the
 * most tokens a picture can be (image_tokens), the thinking a call may do
 * beyond its output cap (reasoning_tokens), and how fast it writes
 * (tokens_per_second, for a stream cut off before its usage report).
 */
export interface Prices {
  input: number;
  cached_input: number;
  output: number;
}

export interface Tier extends Prices {
  name: string;
  model: string;
  pro: boolean;
  /** Dearer prices for a call whose prompt is at least min_prompt_tokens. */
  long_context: (Prices & { min_prompt_tokens: number }) | null;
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
  const priced = (p: Partial<Prices> | null | undefined): boolean => !!p && price(p.input) && price(p.cached_input) && price(p.output);
  // Long-context prices, if the tier has them; a tier whose long-context
  // prices can't be read is left out like any badly priced one (never billed flat).
  const long = (l: unknown): Tier['long_context'] | undefined => {
    if (l === undefined || l === null) return null;
    const p = l as Partial<Prices> & { min_prompt_tokens?: unknown };
    if (!priced(p) || typeof p.min_prompt_tokens !== 'number' || !Number.isInteger(p.min_prompt_tokens) || p.min_prompt_tokens < 1) return undefined;
    return { min_prompt_tokens: p.min_prompt_tokens, input: p.input!, cached_input: p.cached_input!, output: p.output! };
  };
  return Object.entries(table as Record<string, Partial<Tier>>).flatMap(([name, t]) =>
    t && typeof t.model === 'string' && t.model && priced(t) && long(t.long_context) !== undefined
      ? [
          {
            name,
            model: t.model,
            input: t.input!,
            cached_input: t.cached_input!,
            output: t.output!,
            pro: t.pro === true,
            long_context: long(t.long_context)!,
            image_tokens: whole(t.image_tokens, 3000),
            reasoning_tokens: whole(t.reasoning_tokens, 0),
            tokens_per_second: Math.max(1, whole(t.tokens_per_second, 100)),
          },
        ]
      : [],
  );
}

const count = (n: unknown): number => (typeof n === 'number' && Number.isFinite(n) && n > 0 ? Math.floor(n) : 0);

/** A call's cost in millionths of a dollar: at the long-context prices if its prompt is long enough for them. */
export function costOf(t: Tier, u: Usage): number {
  // What the provider charged, when it says: it knows its own discounts
  // (a cache it didn't apply, thinking it doesn't count as tokens).
  if (typeof u.cost === 'number' && Number.isFinite(u.cost) && u.cost >= 0) return Math.ceil(u.cost * 1_000_000);
  const input = count(u.prompt_tokens);
  const cached = Math.min(input, count(u.prompt_tokens_details?.cached_tokens));
  const out = count(u.completion_tokens);
  const p: Prices = t.long_context && input >= t.long_context.min_prompt_tokens ? t.long_context : t;
  return Math.ceil((input - cached) * p.input + cached * p.cached_input + out * p.output);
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

/** The most a call can cost (at the long-context prices whenever its prompt could be long enough for them). */
export const holdFor = (t: Tier, s: Sent, maxOut: number): number => costOf(t, { prompt_tokens: mostInput(t, s), completion_tokens: mostOutput(t, maxOut) });

/** A dollar amount in millionths of a dollar. */
export const micro = (usd: number): number => Math.round(Math.max(0, usd) * 1_000_000);

export const starterBudget = (env: Env): number => micro(num(env.STARTER_USD, 0.6));
/** Pro's cost backstop for a paid period: not reached by typical use. */
export const monthlyBudget = (env: Env): number => micro(num(env.PRO_MONTHLY_MAX_USD, 14));
export const dailyBudget = async (env: Env): Promise<number> => micro(await setting(env, 'free_daily_usd'));
const overdraft = (env: Env): number => micro(num(env.OVERDRAFT_USD, 0.3));
/** The most Free's daily budget piles up to, unused: never less than a day's. */
export const freeCarryMax = async (env: Env): Promise<number> => Math.max(micro(num(env.FREE_CARRY_MAX_USD ?? '', 0)), await dailyBudget(env));
/** The most Pro's month carries into a new paid period with its new budget: never less than a month's. */
export const proCarryMax = (env: Env): number => Math.max(micro(num(env.PRO_CARRY_MAX_USD ?? '', 0)), monthlyBudget(env));
/** What a new build needs left to start (0: its first call's hold must fit whole). */
export const startMin = (env: Env): number => micro(num(env.START_MIN_USD ?? '', 0));
/** Millionths of a dollar a credit is. */
export const creditMicro = (env: Env): number => micro(num(env.CREDIT_USD ?? '', 0.1)) || 100_000;
/** Whole UTC days from `from` to `to` (YYYY-MM-DD), at least one. */
export const daysBetween = (from: string, to: string): number =>
  Math.max(1, Math.round((Date.parse(`${to}T00:00:00Z`) - Date.parse(`${from}T00:00:00Z`)) / 86_400_000) || 1);
/** A budget a new day tops up: what each day since adds, no higher than what may pile up (`most`, never less than a day's). */
export const toppedUp = (left: number, add: number, most: number): number => Math.min(left + add, most);

export type Pool = 'monthly' | 'starter' | 'daily';
export interface Hold {
  pool: Pool;
  microUsd: number;
  /** Free use: counted towards the free cap. */
  free: boolean;
  day: string;
  account: string;
  mailbox: string;
  /** Pro: the build (pro_builds.build_id) whose ceiling the hold is also taken from. */
  build?: string;
}
export type Held = { ok: true; hold: Hold } | { ok: false; why: 'out_of_credits' | 'free_cap' | 'build_limit' };

/** The statement taking `amount` from `pool`, only if it stays at or above `floor`, and the pool has at least `least` before. */
function take(env: Env, a: Account, pool: Pool, amount: number, floor: number, day: string, least = -Number.MAX_SAFE_INTEGER): D1PreparedStatement {
  if (pool === 'daily')
    return env.DB.prepare('UPDATE daily_free SET micro = micro - ?1 WHERE mailbox = ?2 AND day = ?3 AND micro - ?1 >= ?4 AND micro >= ?5').bind(
      amount, a.mailbox, day, floor, least,
    );
  const col = pool === 'monthly' ? 'monthly_micro' : 'starter_micro';
  return env.DB.prepare(`UPDATE accounts SET ${col} = ${col} - ?1 WHERE id = ?2 AND ${col} - ?1 >= ?3 AND ${col} >= ?4`).bind(amount, a.id, floor, least);
}

/** Today's budget for the mailbox, if it hasn't had today's yet: a day's
 *  for each day since the last (`toppedUp`): what is left piles up to
 *  FREE_CARRY_MAX_USD (with none set, the rest of the day before goes), and
 *  what it overspent is taken from the new. */
export async function refreshDaily(env: Env, mailbox: string, day: string): Promise<void> {
  await env.DB.prepare(
    `INSERT INTO daily_free (mailbox, day, micro) VALUES (?1, ?2, ?3)
     ON CONFLICT (mailbox) DO UPDATE SET
       micro = MIN(micro + ?3 * MAX(1, CAST(ROUND(julianday(?2) - julianday(day)) AS INTEGER)), MAX(?4, ?3)), day = ?2
     WHERE day IS NOT ?2`,
  )
    .bind(mailbox, day, await dailyBudget(env), await freeCarryMax(env))
    .run();
}

/**
 * Count `most` towards today's free cap for everyone, before the call: for
 * a new build only while what free use has spent and holds today is under
 * the cap (one statement, so calls at once can't all pass a check only one
 * of them should); a build already going always. Settled to the real cost
 * after the call (`settle`).
 */
async function countTowardsCap(env: Env, day: string, most: number, continuing: boolean): Promise<boolean> {
  const cap = micro(num(env.FREE_CAP_USD, 0));
  const res = await env.DB.prepare(
    `INSERT INTO spend (scope, day, micro_usd) SELECT 'free', ?1, ?2 WHERE ?4 = 1 OR ?3 > 0
     ON CONFLICT (scope, day) DO UPDATE SET micro_usd = micro_usd + excluded.micro_usd WHERE ?4 = 1 OR micro_usd < ?3`,
  )
    .bind(day, most, cap, continuing ? 1 : 0)
    .run();
  return res.meta.changes === 1;
}

const uncount = (env: Env, day: string, amount: number) =>
  env.DB.prepare("UPDATE spend SET micro_usd = micro_usd - ? WHERE scope = 'free' AND day = ?").bind(amount, day);

/**
 * Hold `most` on a free account, from the first budget that can hold all
 * of it; for a build already going (`continuing`), from the overdraft if
 * none can. Each check-and-take is one statement, so calls at the same
 * moment can't all pass a check only one of them should.
 */
export async function hold(env: Env, a: Account, continuing: boolean, most: number, day: string): Promise<Held> {
  // A new build waits while free use is at the cap; a build already going never does.
  if (!(await countTowardsCap(env, day, most, continuing))) return { ok: false, why: 'free_cap' };
  const held = (pool: Pool): Held => ({ ok: true, hold: { pool, microUsd: most, free: true, day, account: a.id, mailbox: a.mailbox } });
  const takes = async (pool: Pool, floor: number, least?: number) => (await take(env, a, pool, most, floor, day, least).run()).meta.changes === 1;
  try {
    if (await takes('starter', 0)) return held('starter');
    // The sign-up budget can't pay: today's comes now.
    await refreshDaily(env, a.mailbox, day);
    if (await takes('daily', 0)) return held('daily');
    if (continuing && (await takes('daily', -overdraft(env)))) return held('daily');
    // A new build with at least START_MIN_USD left starts, its holds down to the overdraft too.
    const least = startMin(env);
    if (!continuing && least > 0 && (await takes('daily', -overdraft(env), least))) return held('daily');
  } catch (e) {
    await uncount(env, day, most).run().catch(() => {});
    throw e;
  }
  await uncount(env, day, most).run();
  return { ok: false, why: 'out_of_credits' };
}

// Pro's builds.

export const proBuilds = (env: Env): number => Math.max(0, Math.floor(num(env.PRO_BUILDS, 30)));
export const proBestBuilds = (env: Env): number => Math.max(0, Math.floor(num(env.PRO_BEST_BUILDS, 5)));
/** The most one build may cost on the best tier, or on the standard one. */
export const buildCeiling = (env: Env, best: boolean): number =>
  best ? micro(num(env.BUILD_MAX_USD_BEST, 6)) : micro(num(env.BUILD_MAX_USD_STANDARD, 0.6));

/** The standard tier: DEFAULT_TIER if it is one anyone may use, else the first such. */
export function standardTier(all: Tier[], env: Env): Tier | null {
  return all.find((t) => !t.pro && t.name === env.DEFAULT_TIER) ?? all.find((t) => !t.pro) ?? null;
}


/** What is kept free in Pro's month for a build still going, on the best tier or not: about the most a build was seen to cost. */
export const buildReserve = (env: Env, best: boolean): number =>
  Math.min(buildCeiling(env, best), best ? micro(num(env.BUILD_RESERVE_USD_BEST, 3.5)) : micro(num(env.BUILD_RESERVE_USD_STANDARD, 0.25)));

/** What Pro's month must have free for a new standard build: its reserve, or (with START_MIN_USD) no more than that. */
export const standardStart = (env: Env): number => (startMin(env) > 0 ? Math.min(startMin(env), buildReserve(env, false)) : buildReserve(env, false));

/** How long after its last call began or ended a Pro build counts as going, for what is kept free for it. A call running
 *  longer has its own hold out of the month already; only the build's next calls are no longer kept for. */
export const buildWindow = (env: Env): number => Math.max(30_000, num(env.BUILD_RESERVE_MINUTES, 1) * 60_000);

/**
 * What of Pro's month is free for new builds: what is left of it, less
 * what the builds still going (a call within the build window) are kept:
 * each its reserve less what it has spent, never more than its ceiling
 * leaves it. Not the whole ceiling: a build costs far less than its
 * ceiling, and keeping that for every build gone by in the window made
 * builds back to back look like the month was used. The month itself is
 * still never overspent (holdPro takes every call's hold from it). As SQL,
 * with the account, the oldest last call that counts as going, and the
 * ceilings and reserves (best, standard) as the parameters named.
 */
const freeInMonthSql = (p: { account: string; since: string; ceilBest: string; ceilStd: string; resBest: string; resStd: string }) =>
  `((SELECT monthly_micro FROM accounts WHERE id = ${p.account})
  - (SELECT COALESCE(SUM(MAX(0, MIN(micro, micro - CASE best WHEN 1 THEN ${p.ceilBest} - ${p.resBest} ELSE ${p.ceilStd} - ${p.resStd} END))), 0)
     FROM pro_builds WHERE account_id = ${p.account} AND last_at > ${p.since}))`;
const FREE_IN_MONTH = freeInMonthSql({ account: '?1', since: '?2', ceilBest: '?7', ceilStd: '?8', resBest: '?11', resStd: '?12' });

export async function freeInMonth(env: Env, a: Account, now: number): Promise<number> {
  const r = await env.DB.prepare(`SELECT ${freeInMonthSql({ account: '?1', since: '?2', ceilBest: '?3', ceilStd: '?4', resBest: '?5', resStd: '?6' })} AS free`)
    .bind(a.id, now - buildWindow(env), buildCeiling(env, true), buildCeiling(env, false), buildReserve(env, true), buildReserve(env, false))
    .first<{ free: number | null }>();
  return r?.free ?? 0;
}

/** A build of Pro's: on the best tier or not, and whether this call claimed
 *  it; or why a new one wasn't claimed: no builds left, the month's cost
 *  backstop used up, or only kept for builds still going (`busy`: free
 *  again within minutes). */
export type Claim = { ok: true; best: boolean; fresh: boolean } | { ok: false; why: 'used' | 'budget' | 'busy' };

/**
 * The Pro build `build` of the account: claimed now if it is new and the
 * paid period has a build left, or the one claimed before. A new build gets
 * the best tier if `wantsBest`, the period has a best build left, and the
 * month's cost backstop has room for a best build's reserve besides what
 * the builds still going are kept; otherwise the standard tier, if it has
 * room for a standard build's reserve. A build id claimed in an earlier
 * period is claimed afresh in this one (it counts as one of this period's,
 * and gets the best tier only as a new build would). One statement checks
 * and claims, so calls at once can't claim more builds, or more best ones,
 * or more than the month has room for. No paid period yet, no builds.
 */
export async function claimBuild(env: Env, a: Account, build: string, wantsBest: boolean, now: number): Promise<Claim> {
  if (a.period_start !== null) {
    const claimed = await env.DB.prepare(
      `INSERT INTO pro_builds (account_id, build_id, period_start, best, micro, claimed_at, last_at)
       SELECT ?1, ?3, ?4, b.best, CASE b.best WHEN 1 THEN ?7 ELSE ?8 END, ?9, ?9
       FROM (SELECT CASE WHEN ?5 = 1
                          AND (SELECT COUNT(*) FROM pro_builds WHERE account_id = ?1 AND period_start = ?4 AND best = 1) < ?6
                          AND ${FREE_IN_MONTH} >= ?11
                         THEN 1 ELSE 0 END AS best) AS b
       WHERE (SELECT COUNT(*) FROM pro_builds WHERE account_id = ?1 AND period_start = ?4) < ?10
         AND ${FREE_IN_MONTH} >= ?12
       ON CONFLICT (account_id, build_id) DO UPDATE SET period_start = excluded.period_start, best = excluded.best, micro = excluded.micro,
         claimed_at = excluded.claimed_at, last_at = excluded.last_at
       WHERE pro_builds.period_start IS NOT excluded.period_start
       RETURNING best`,
    )
      .bind(
        a.id, now - buildWindow(env), build, a.period_start, wantsBest ? 1 : 0, proBestBuilds(env), buildCeiling(env, true), buildCeiling(env, false), now, proBuilds(env),
        buildReserve(env, true), standardStart(env),
      )
      .first<{ best: number }>();
    if (claimed) return { ok: true, best: claimed.best === 1, fresh: true };
    // Claimed before in this period, or none to be had.
    const row = await env.DB.prepare('SELECT best FROM pro_builds WHERE account_id = ? AND build_id = ? AND period_start = ?')
      .bind(a.id, build, a.period_start)
      .first<{ best: number }>();
    if (row) return { ok: true, best: row.best === 1, fresh: false };
  }
  if (await usedAll(env, a)) return { ok: false, why: 'used' };
  // The month itself has no room for a standard build: used up until it renews. Else only what builds going are kept stands in the way.
  return { ok: false, why: a.monthly_micro < standardStart(env) ? 'budget' : 'busy' };
}

/** Whether the period's builds are all claimed (or there is no paid period). */
async function usedAll(env: Env, a: Account): Promise<boolean> {
  if (a.period_start === null) return true;
  const r = await env.DB.prepare('SELECT COUNT(*) AS n FROM pro_builds WHERE account_id = ? AND period_start = ?').bind(a.id, a.period_start).first<{ n: number }>();
  return (r?.n ?? 0) >= proBuilds(env);
}

/**
 * Pro's builds left in the account's paid period, and how many of them may
 * use the best tier: the period's less those claimed; none while the
 * month's cost backstop has no room for a standard build's reserve, and no
 * best ones while it has none for a best one's. Builds still going don't
 * lower them: what is kept for those comes free again within minutes.
 */
export async function proLeft(env: Env, a: Account, _now: number): Promise<{ builds: number; best: number }> {
  if (a.period_start === null) return { builds: 0, best: 0 };
  const month = a.monthly_micro;
  if (month < standardStart(env)) return { builds: 0, best: 0 };
  const used = await env.DB.prepare('SELECT COUNT(*) AS n, COALESCE(SUM(best), 0) AS best FROM pro_builds WHERE account_id = ? AND period_start = ?')
    .bind(a.id, a.period_start)
    .first<{ n: number; best: number }>();
  const builds = Math.max(0, proBuilds(env) - (used?.n ?? 0));
  const best = month < buildReserve(env, true) ? 0 : Math.max(0, proBestBuilds(env) - (used?.best ?? 0));
  return { builds, best: Math.min(builds, best) };
}

/** Gives back a build claimed by a call that then couldn't start, if nothing has been held on it since. */
export async function releaseBuild(env: Env, a: Account, build: string, best: boolean): Promise<void> {
  await env.DB.prepare('DELETE FROM pro_builds WHERE account_id = ? AND build_id = ? AND micro = ?').bind(a.id, build, buildCeiling(env, best)).run();
}

/**
 * Hold `most` on Pro's build `build`: from what the build may still cost,
 * and from Pro's month (for a build already going, down to the overdraft).
 * A call starts while its build has anything left of its ceiling, and may
 * take it past (by at most its hold, CALLS_AT_ONCE at a time): a hold is
 * the worst case, far above what a call costs, so requiring it to fit
 * whole would stop real builds well short of the ceiling. Once the build
 * is at or past its ceiling it stops: no overdraft. If the month can't
 * hold the call, the build gets back what was taken from it.
 */
export async function holdPro(env: Env, a: Account, build: string, continuing: boolean, most: number, day: string, now: number): Promise<Held> {
  const db = env.DB;
  const fromBuild = await db
    .prepare('UPDATE pro_builds SET micro = micro - ?1, last_at = ?4 WHERE account_id = ?2 AND build_id = ?3 AND micro > 0')
    .bind(most, a.id, build, now)
    .run();
  if (fromBuild.meta.changes !== 1) return { ok: false, why: 'build_limit' };
  const giveBack = () => db.prepare('UPDATE pro_builds SET micro = micro + ?1 WHERE account_id = ?2 AND build_id = ?3').bind(most, a.id, build).run();
  let fromMonth: D1Result;
  try {
    // A build going may hold down to the overdraft; a new one only what fits, or (with START_MIN_USD) down to it too once it has that much.
    const least = startMin(env);
    fromMonth = await take(env, a, 'monthly', most, continuing || least > 0 ? -overdraft(env) : 0, day, continuing ? undefined : least > 0 ? least : undefined).run();
  } catch (e) {
    await giveBack().catch(() => {});
    throw e;
  }
  if (fromMonth.meta.changes !== 1) {
    await giveBack();
    return { ok: false, why: 'out_of_credits' };
  }
  return { ok: true, hold: { pool: 'monthly', microUsd: most, free: false, day, account: a.id, mailbox: a.mailbox, build } };
}

/**
 * Turn a hold into the call's real cost (zero when it never ran). A call
 * that cost more than was held takes its budget no lower than the overdraft
 * floor. Today's budget is settled only on the day it was held: a call
 * across UTC midnight gives back what it held but didn't spend to the new
 * day (never past what may pile up), and takes nothing more from it.
 */
export async function settle(env: Env, h: Hold, cost: number, now?: number): Promise<void> {
  const db = env.DB;
  const delta = cost - h.microUsd;
  const floor = -overdraft(env);
  const steps: D1PreparedStatement[] = [];
  if (h.pool === 'daily') {
    steps.push(
      db.prepare('UPDATE daily_free SET micro = MAX(micro - ?1, MIN(micro, ?2)) WHERE mailbox = ?3 AND day = ?4').bind(delta, floor, h.mailbox, h.day),
      db
        .prepare('UPDATE daily_free SET micro = MIN(micro - ?1, MAX(micro, ?2)) WHERE mailbox = ?3 AND day IS NOT ?4')
        .bind(Math.min(delta, 0), await freeCarryMax(env), h.mailbox, h.day),
    );
  } else {
    const col = h.pool === 'monthly' ? 'monthly_micro' : 'starter_micro';
    steps.push(db.prepare(`UPDATE accounts SET ${col} = MAX(${col} - ?1, MIN(${col}, ?2)) WHERE id = ?3`).bind(delta, floor, h.account));
  }
  // A Pro build's own ceiling: what it really cost, past the hold too; and
  // (given `now`, when the call ended) the build counts as going from then.
  if (h.build !== undefined)
    steps.push(
      db
        .prepare('UPDATE pro_builds SET micro = micro - ?1, last_at = MAX(last_at, COALESCE(?4, last_at)) WHERE account_id = ?2 AND build_id = ?3')
        .bind(delta, h.account, h.build, now ?? null),
    );
  // The free cap counted the hold: now it counts what free use really cost.
  if (h.free && delta !== 0) steps.push(uncount(env, h.day, -delta));
  if (cost > 0) steps.push(bumpStatement(env, h.day, h.free ? 'free_micro_usd' : 'pro_micro_usd', cost));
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
