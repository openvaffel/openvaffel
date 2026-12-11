// What the app shows about the account, and deleting it.

import type { Account } from './auth';
import { deletePrefix, unlist } from './catalog';
import { buildReserve, creditMicro, dailyBudget, daysBetween, freeCarryMax, freeInMonth, micro, monthlyBudget, proBestBuilds, proBuilds, proCarryMax, proLeft, standardTier, tiers, toppedUp } from './credits';
import type { Env } from './env';
import { isAdmin } from './profile';
import { isPro } from './paddle';
import { dayOf, num } from './util';

/**
 * Builds a free budget makes, give or take: budget / BUILD_USD, from 10%
 * fewer to 10% more, rounded to fives past twenty (so $0.6 at $0.18 a build
 * is "about 3-4"). Free is metered by cost, not builds, so this is only a
 * guide. (Pro counts its builds: credits.ts `proLeft`.)
 */
export function aboutBuilds(env: Env, microUsd: number): { low: number; high: number } {
  const n = Math.max(0, microUsd) / micro(num(env.BUILD_USD, 0.18) || 0.18);
  const round = (x: number, up: boolean) => (x < 20 ? (up ? Math.ceil(x) : Math.floor(x)) : (up ? Math.ceil(x / 5) : Math.floor(x / 5)) * 5);
  return { low: round(n * 0.9, false), high: round(n * 1.1, true) };
}

const usd = (m: number) => Math.max(0, m) / 1_000_000;

/** A sign-up budget below a cent is as good as used: no call fits in it. */
const STARTER_USED_BELOW = 10_000;

/**
 * GET /v1/account: who, the plan, and what is left. Free: dollars of model
 * cost, and about how many builds. Pro: builds left of the period's, how
 * many of them on the best tier, and the tier the next build gets
 * (`pro_builds`); `left` says the same for apps that read only that.
 */
export async function summary(env: Env, a: Account, now: number) {
  const pro = isPro(a, now);
  // Today's budget (per mailbox) comes once the sign-up budget is used; until
  // the first call of the day gives it, it counts as full, less what the day
  // before overspent. Pro draws on neither.
  const perDay = await dailyBudget(env);
  const row = await env.DB.prepare('SELECT day, micro FROM daily_free WHERE mailbox = ?').bind(a.mailbox).first<{ day: string; micro: number }>();
  const starterUsed = a.starter_micro < STARTER_USED_BELOW;
  const today = dayOf(now);
  const carry = await freeCarryMax(env);
  // Not yet given today: what the first call of the day will make it (credits.ts `refreshDaily`).
  const daily = row?.day === today ? row.micro : starterUsed ? (row ? toppedUp(row.micro, perDay * daysBetween(row.day, today), carry) : perDay) : 0;
  const freeNow = pro && a.period_start !== null ? await freeInMonth(env, a, now) : a.monthly_micro;
  const left = pro
    ? // What new builds may still draw on: the month less what builds going may cost.
      { month: Math.max(0, freeNow), today: 0, starter: 0 }
    : { month: 0, today: Math.max(0, daily), starter: Math.max(0, a.starter_micro) };
  const total = left.month + left.today + left.starter;
  let builds = aboutBuilds(env, total);
  let proBuildsLeft = null;
  if (pro) {
    const n = await proLeft(env, a, now);
    const all = tiers(env);
    const best = all.find((t) => t.pro);
    // With credits (CREDIT_USD set), Pro is limited by its budget, not a count of builds: apps from before
    // credits are shown builds no more than the month's budget makes at about a build's cost each.
    const credited = !!env.CREDIT_USD;
    const perBuild = micro(num(env.BUILD_USD, 0.18)) || 1;
    const perBest = micro(num(env.BUILD_USD_BEST ?? '', 2)) || 1;
    const fit = (m: number, each: number) => (credited ? Math.floor(Math.max(0, m) / each) : Number.MAX_SAFE_INTEGER);
    // At least one while a build may still start (credits.ts `standardStart`), and never more than `of`.
    const of = Math.min(proBuilds(env), Math.max(1, fit(monthlyBudget(env), perBuild)));
    const nLeft = Math.min(n.builds, of, Math.max(n.builds > 0 ? 1 : 0, fit(freeNow, perBuild)));
    builds = { low: nLeft, high: nLeft };
    proBuildsLeft = {
      left: nLeft,
      of,
      best_left: Math.min(n.best, nLeft, Math.max(n.best > 0 ? 1 : 0, fit(freeNow, perBest))),
      best_of: Math.min(proBestBuilds(env), fit(monthlyBudget(env), perBest)),
      // The tier a new build asking for the best gets now (while builds just run are kept for, maybe the standard one).
      next_model: n.builds === 0 ? null : n.best > 0 && best && freeNow >= buildReserve(env, true) ? best.name : (standardTier(all, env)?.name ?? null),
      // When the period ends and its builds go: Pro's paid period end.
      period_end: a.pro_until,
    };
  }
  // Credits: what people see (CREDIT_USD of model cost each), worked out from the budgets above.
  const unit = creditMicro(env);
  const inCredits = (m: number) => Math.floor((Math.max(0, m) / unit) * 10) / 10;
  const all = tiers(env);
  const newApp = (best: boolean) => Math.round(micro(num(best ? env.BUILD_USD_BEST ?? '' : env.BUILD_USD, best ? 2 : 0.18)) / unit);
  const credits = {
    left: inCredits(total),
    plan_left: inCredits(pro ? left.month : left.today + left.starter),
    topup: 0,
    per: inCredits(pro ? monthlyBudget(env) : perDay),
    every: pro ? 'month' : 'day',
    max: inCredits(pro ? proCarryMax(env) : carry),
    renews_at: pro ? a.pro_until : Date.parse(`${today}T00:00:00Z`) + 86_400_000,
    new_app: { standard: newApp(false), best: newApp(true) },
    best: !!proBuildsLeft?.next_model && proBuildsLeft.next_model === all.find((t) => t.pro)?.name,
  };
  return {
    email: a.email,
    handle: a.handle,
    name: a.name,
    admin: isAdmin(env, a),
    plan: pro ? 'pro' : 'free',
    // Pro: when the paid period ends (and, if cancelled, Pro with it).
    pro_until: pro ? a.pro_until : null,
    cancels_at: pro ? a.cancels_at : null,
    past_due: pro && a.paddle_status === 'past_due',
    // Pro: what the month's cost backstop has left for new builds (usd.month), and its builds left (builds, low = high).
    left: { usd: { month: usd(left.month), today: usd(left.today), starter: usd(left.starter), total: usd(total) }, builds },
    pro_builds: proBuildsLeft,
    // The free budget each day once the sign-up budget is used, in dollars.
    daily_usd: usd(perDay),
    credits,
  };
}

/**
 * DELETE /v1/account: the account goes, and with it its sessions, its ties
 * to Google or Apple, its gets and reports, its Pro builds, and its submissions. Its apps leave Explore; their ids stay
 * taken (no one else may reuse an id installed copies trust), owned by no one.
 */
export async function deleteAccount(env: Env, a: Account, now: number): Promise<void> {
  const db = env.DB;
  const { results: apps } = await db.prepare('SELECT id FROM apps WHERE account_id = ?').bind(a.id).all<{ id: string }>();
  const { results: subs } = await db.prepare("SELECT id FROM submissions WHERE account_id = ? AND status IN ('pending', 'approving')").bind(a.id).all<{ id: string }>();
  // First the apps stop being the account's and its sendings go, so an
  // approval running now can't list one (catalog.ts listStatement); then
  // what is listed comes down.
  await db.batch([
    db.prepare('UPDATE apps SET account_id = NULL WHERE account_id = ?').bind(a.id),
    db.prepare('DELETE FROM submissions WHERE account_id = ?').bind(a.id),
  ]);
  for (const { id } of apps) await unlist(env, id, now);
  for (const { id } of subs) await deletePrefix(env, `pending/${id}/`);
  await db.batch([
    db.prepare('DELETE FROM gets WHERE account_id = ?').bind(a.id),
    db.prepare('DELETE FROM reports WHERE account_id = ?').bind(a.id),
    db.prepare('DELETE FROM sessions WHERE account_id = ?').bind(a.id),
    db.prepare('DELETE FROM calls WHERE account_id = ?').bind(a.id),
    db.prepare('DELETE FROM pro_builds WHERE account_id = ?').bind(a.id),
    // Kept without anything tying it to anyone, so a late event for it is known to be for an account that is gone.
    db.prepare('UPDATE subscriptions SET account_id = NULL, customer = NULL WHERE account_id = ?').bind(a.id),
    db.prepare('DELETE FROM login_codes WHERE email = ?').bind(a.email),
    db.prepare('DELETE FROM email_codes WHERE email = ?').bind(a.email),
    db.prepare('DELETE FROM oauth_identities WHERE account_id = ?').bind(a.id),
    db.prepare('DELETE FROM oauth_handoffs WHERE account_id = ?').bind(a.id),
    db.prepare('DELETE FROM accounts WHERE id = ?').bind(a.id),
    ...(a.handle ? [db.prepare('INSERT INTO retired_handles (handle) VALUES (?) ON CONFLICT DO NOTHING').bind(a.handle)] : []),
  ]);
}
