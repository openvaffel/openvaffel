// Daily numbers for everyone together: counters per UTC day, bumped as
// things happen, so nothing here is ever about one person.
//
//   accounts_new      accounts made
//   accounts_active   accounts that used OpenVaffel's model
//   free_builds       builds started on free builds (counted by the app's build id)
//   free_micro_usd    what free use of the model cost, in millionths of a dollar
//   pro_builds        builds started on Pro
//   pro_micro_usd     what Pro use cost
//   pro_new           subscriptions that became Pro
//   pro_cancelled     subscriptions that went back to Free
//   explore_gets      apps got from the Gallery (an account, app and day count once)
//   second_build      accounts that made their 2nd build
//   third_build       accounts that made their 3rd build

import type { Env } from './env';
import { allSettings } from './settings';
import { PAST_DUE_GRACE, RENEWAL_GRACE } from './paddle';
import { DAY_MS, dayOf, json, num } from './util';

const METRICS = [
  'accounts_new', 'accounts_active', 'free_builds', 'free_micro_usd', 'pro_builds', 'pro_micro_usd',
  'pro_new', 'pro_cancelled', 'explore_gets', 'second_build', 'third_build',
] as const;
export type Metric = (typeof METRICS)[number];

export function bumpStatement(env: Env, day: string, metric: Metric, by = 1): D1PreparedStatement {
  return env.DB.prepare('INSERT INTO stats (day, metric, value) VALUES (?, ?, ?) ON CONFLICT (day, metric) DO UPDATE SET value = value + excluded.value').bind(
    day,
    metric,
    by,
  );
}

export async function bump(env: Env, day: string, metric: Metric, by = 1): Promise<void> {
  if (by !== 0) await bumpStatement(env, day, metric, by).run();
}

/** GET /v1/admin/stats?days=N: the last N UTC days (default 30, at most 365), newest first. */
export async function report(env: Env, url: URL, now: number): Promise<Response> {
  const days = Math.min(365, Math.max(1, Math.floor(num(url.searchParams.get('days') ?? undefined, 30))));
  const since = dayOf(now - (days - 1) * DAY_MS);
  const { results } = await env.DB.prepare('SELECT day, metric, value FROM stats WHERE day >= ? ORDER BY day DESC')
    .bind(since)
    .all<{ day: string; metric: Metric; value: number }>();
  const byDay = new Map<string, Record<Metric, number>>();
  for (let i = 0; i < days; i++) {
    const d = dayOf(now - i * DAY_MS);
    byDay.set(d, Object.fromEntries(METRICS.map((m) => [m, 0])) as Record<Metric, number>);
  }
  for (const r of results) {
    const row = byDay.get(r.day);
    if (row && (METRICS as readonly string[]).includes(r.metric)) row[r.metric] = r.value;
  }
  // Pro now, by the same rule as paddle.ts isPro: within its paid period and its grace.
  const pro = await env.DB.prepare(
    "SELECT COUNT(*) AS n FROM accounts WHERE plan = 'pro' AND pro_until + CASE WHEN paddle_status = 'past_due' THEN ? ELSE ? END > ?",
  )
    .bind(PAST_DUE_GRACE, RENEWAL_GRACE, now)
    .first<{ n: number }>();
  return json({
    pro_subscribers: pro?.n ?? 0,
    settings: await allSettings(env),
    days: [...byDay].map(([day, m]) => {
      const { free_micro_usd, pro_micro_usd, ...rest } = m;
      return { day, ...rest, free_usd: free_micro_usd / 1e6, pro_usd: pro_micro_usd / 1e6 };
    }),
  });
}

/**
 * A call to the model by an account: marks it active today, and counts a
 * build when the app's build id (the `OpenVaffel-Build` header) is a new one.
 */
export async function noteUse(env: Env, accountId: string, buildId: string | null, pro: boolean, day: string, now: number): Promise<void> {
  const active = await env.DB.prepare('UPDATE accounts SET last_active_day = ?1 WHERE id = ?2 AND last_active_day IS NOT ?1').bind(day, accountId).run();
  if (active.meta.changes === 1) await bump(env, day, 'accounts_active');
  if (!buildId) return;
  const made = await env.DB.prepare('UPDATE accounts SET builds_made = builds_made + 1, last_build = ?1, last_build_at = ?3 WHERE id = ?2 AND last_build IS NOT ?1 RETURNING builds_made')
    .bind(buildId, accountId, now)
    .first<{ builds_made: number }>();
  if (!made) return;
  await bump(env, day, pro ? 'pro_builds' : 'free_builds');
  if (made.builds_made === 2) await bump(env, day, 'second_build');
  if (made.builds_made === 3) await bump(env, day, 'third_build');
}

/** The app's id for the build a call belongs to: 1 to 64 letters, digits, - and _. */
export const buildIdOf = (req: Request): string | null => {
  const v = req.headers.get('openvaffel-build');
  return v && /^[A-Za-z0-9_-]{1,64}$/.test(v) ? v : null;
};
