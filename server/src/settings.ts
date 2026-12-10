// Settings an admin changes without a deploy, kept in D1 and read on each
// request; with no row, the value in wrangler.toml stands.
//
//   free_daily_usd   the budget each account gets each UTC day, in dollars of
//                    model cost (0 turns the daily build off; the sign-up
//                    budget stays)

import type { Env } from './env';
import { num } from './util';

export const SETTINGS = {
  free_daily_usd: (env: Env) => num(env.DAILY_FREE_USD, 0.2),
} as const;
export type Setting = keyof typeof SETTINGS;

/** A setting's value now: the stored one, else the default from the environment. */
export async function setting(env: Env, key: Setting): Promise<number> {
  const row = await env.DB.prepare('SELECT value FROM settings WHERE key = ?').bind(key).first<{ value: string }>();
  return row ? num(row.value, SETTINGS[key](env)) : SETTINGS[key](env);
}

export async function allSettings(env: Env): Promise<Record<Setting, number>> {
  const out = {} as Record<Setting, number>;
  for (const k of Object.keys(SETTINGS) as Setting[]) out[k] = await setting(env, k);
  return out;
}

/** Stores the settings given (numbers from 0 to 100); null back to the default. False if one isn't valid. */
export async function saveSettings(env: Env, body: Record<string, unknown>): Promise<boolean> {
  const steps: D1PreparedStatement[] = [];
  for (const [k, v] of Object.entries(body)) {
    if (!Object.hasOwn(SETTINGS, k)) return false;
    if (v === null) steps.push(env.DB.prepare('DELETE FROM settings WHERE key = ?').bind(k));
    else if (typeof v === 'number' && Number.isFinite(v) && v >= 0 && v <= 100)
      steps.push(env.DB.prepare('INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value').bind(k, String(v)));
    else return false;
  }
  if (steps.length) await env.DB.batch(steps);
  return true;
}
