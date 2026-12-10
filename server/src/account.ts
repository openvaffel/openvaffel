// What the app shows about the account, and deleting it.

import type { Account } from './auth';
import { deletePrefix, unlist } from './catalog';
import { dailyBudget, micro } from './credits';
import type { Env } from './env';
import { isAdmin } from './profile';
import { isPro } from './paddle';
import { dayOf, num } from './util';

/**
 * Builds a budget makes, give or take: budget / BUILD_USD, from 10% fewer to
 * 10% more, rounded to fives past twenty (so $8 at $0.18 a build is "about
 * 40-50"). The server meters cost, not builds, so this is only a guide.
 */
export function aboutBuilds(env: Env, microUsd: number): { low: number; high: number } {
  const n = Math.max(0, microUsd) / micro(num(env.BUILD_USD, 0.18) || 0.18);
  const round = (x: number, up: boolean) => (x < 20 ? (up ? Math.ceil(x) : Math.floor(x)) : (up ? Math.ceil(x / 5) : Math.floor(x / 5)) * 5);
  return { low: round(n * 0.9, false), high: round(n * 1.1, true) };
}

const usd = (m: number) => Math.max(0, m) / 1_000_000;

/** A sign-up budget below a cent is as good as used: no call fits in it. */
const STARTER_USED_BELOW = 10_000;

/** GET /v1/account: who, the plan, and what is left to spend (in dollars of model cost, and about how many builds). */
export async function summary(env: Env, a: Account, now: number) {
  const pro = isPro(a, now);
  // Today's budget (per mailbox) comes once the sign-up budget is used; until
  // the first call of the day gives it, it counts as full, less what the day
  // before overspent.
  const perDay = await dailyBudget(env);
  const row = await env.DB.prepare('SELECT day, micro FROM daily_free WHERE mailbox = ?').bind(a.mailbox).first<{ day: string; micro: number }>();
  const starterUsed = a.starter_micro < STARTER_USED_BELOW;
  const daily = row?.day === dayOf(now) ? row.micro : starterUsed ? Math.min(row?.micro ?? 0, 0) + perDay : 0;
  const left = { month: pro ? Math.max(0, a.monthly_micro) : 0, today: Math.max(0, daily), starter: Math.max(0, a.starter_micro) };
  const total = left.month + left.today + left.starter;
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
    left: { usd: { month: usd(left.month), today: usd(left.today), starter: usd(left.starter), total: usd(total) }, builds: aboutBuilds(env, total) },
    // The free budget each day once the sign-up budget is used, in dollars.
    daily_usd: usd(perDay),
  };
}

/**
 * DELETE /v1/account: the account goes, and with it its sessions, its gets
 * and reports, and its submissions. Its apps leave Explore; their ids stay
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
    // Kept without anything tying it to anyone, so a late event for it is known to be for an account that is gone.
    db.prepare('UPDATE subscriptions SET account_id = NULL, customer = NULL WHERE account_id = ?').bind(a.id),
    db.prepare('DELETE FROM login_codes WHERE email = ?').bind(a.email),
    db.prepare('DELETE FROM accounts WHERE id = ?').bind(a.id),
    ...(a.handle ? [db.prepare('INSERT INTO retired_handles (handle) VALUES (?) ON CONFLICT DO NOTHING').bind(a.handle)] : []),
  ]);
}
