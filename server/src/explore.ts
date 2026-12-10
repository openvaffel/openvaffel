// Explore for people getting apps. The catalog's files are public, static
// files (served here from the bucket, or by the site); getting an app needs
// an account, which the app asks this server for when someone presses Get:
// the get is recorded (account, app, day) for the maker's counts, and the
// answer is the listing to check the download against.

import type { Account } from './auth';
import { INDEX_KEY, publicKey } from './catalog';
import type { Env } from './env';
import { allow, DAY, HOUR } from './limits';
import { relative, validId, type Entry } from './listing';
import { bump } from './stats';
import { dayOf, fail, json, num } from './util';

/** POST /v1/explore/get {id}: the listing, with the addresses of its files. */
export async function getApp(env: Env, a: Account, body: Record<string, unknown> | null, now: number): Promise<Response> {
  const id = body?.id;
  if (!validId(id)) return fail(400, 'bad_request', 'Name an app by its id.');
  if (!(await allow(env, `get:${a.id}`, num(env.GETS_PER_HOUR, 120), HOUR, now))) return fail(429, 'too_many', 'Too many apps at once. Try again in a while.');
  const row = await env.DB.prepare('SELECT entry FROM catalog WHERE id = ?').bind(id).first<{ entry: string }>();
  if (!row) return fail(404, 'not_found', 'The Gallery has no app by that id.');
  const entry = JSON.parse(row.entry) as Entry;
  const got = await env.DB.prepare('INSERT INTO gets (account_id, app_id, day) VALUES (?, ?, ?) ON CONFLICT DO NOTHING').bind(a.id, id, dayOf(now)).run();
  if (got.meta.changes === 1) await bump(env, dayOf(now), 'explore_gets');
  const at = (rel: string) => `${env.PUBLIC_BASE}/explore/${rel}`;
  return json({ app: entry, file_url: at(entry.file), icon_url: at(entry.icon), screenshot_url: at(entry.screenshot) });
}

/** GET /v1/explore/gets: the apps this account got, newest first, and whether each is still listed. */
export async function myGets(env: Env, a: Account): Promise<Response> {
  const { results } = await env.DB.prepare(
    `SELECT g.app_id AS id, MAX(g.day) AS last, c.id IS NOT NULL AS listed
     FROM gets g LEFT JOIN catalog c ON c.id = g.app_id WHERE g.account_id = ?
     GROUP BY g.app_id ORDER BY last DESC LIMIT 500`,
  )
    .bind(a.id)
    .all<{ id: string; last: string; listed: number }>();
  return json({ gets: results.map((r) => ({ ...r, listed: !!r.listed })) });
}

/** POST /v1/apps/:id/report {reason}: once per account and app; the newest reason stands. */
export async function report(env: Env, a: Account, appId: string, body: Record<string, unknown> | null, now: number): Promise<Response> {
  const reason = typeof body?.reason === 'string' ? body.reason.trim().replace(/\p{Cc}/gu, ' ').slice(0, 500) : '';
  if (!reason) return fail(400, 'bad_request', 'Say what is wrong with the app.');
  if (!(await allow(env, `report:${a.id}`, num(env.REPORTS_PER_DAY, 20), DAY, now))) return fail(429, 'too_many', "You've sent a lot of reports today. Thank you; try again tomorrow.");
  if (!(await env.DB.prepare('SELECT 1 FROM catalog WHERE id = ?').bind(appId).first())) return fail(404, 'not_found', 'The Gallery has no app by that id.');
  await env.DB.prepare(
    `INSERT INTO reports (app_id, account_id, reason, created_at) VALUES (?, ?, ?, ?)
     ON CONFLICT (app_id, account_id) DO UPDATE SET reason = excluded.reason, created_at = excluded.created_at`,
  )
    .bind(appId, a.id, reason, now)
    .run();
  return json({ ok: true });
}

/** GET /v1/admin/reports: reports from accounts (in the app) and from the
 *  Gallery's web pages (`source`: account or web; a web report's reason is
 *  broken, unsafe, copy or other, with its note), the most reported apps first:
 *  account reports before any web report, so reports from browsers (free to
 *  make) can't push them out of the list. */
export async function reports(env: Env): Promise<Response> {
  const { results } = await env.DB.prepare(
    `SELECT t.app, t.reason, t.note, t.source, t.created_at,
       (SELECT COUNT(*) FROM reports x WHERE x.app_id = t.app) + (SELECT COUNT(*) FROM web_reports y WHERE y.app_id = t.app) AS count
     FROM (SELECT app_id AS app, reason, NULL AS note, 'account' AS source, created_at FROM reports
           UNION ALL SELECT app_id, reason, note, 'web', created_at FROM web_reports) t
     ORDER BY t.source = 'web', count DESC, t.app, t.created_at DESC LIMIT 500`,
  ).all();
  return json({ reports: results });
}

const TYPES: Record<string, string> = {
  json: 'application/json; charset=utf-8',
  vaffel: 'application/zip',
  png: 'image/png',
  jpg: 'image/jpeg',
  svg: 'image/svg+xml; charset=utf-8',
};

/**
 * GET /explore/<path>: the public catalog from the bucket. Only index.json
 * and files under apps/ are served; an icon opened by itself gets a policy
 * that lets nothing in it run or load.
 */
export async function serve(env: Env, path: string): Promise<Response> {
  if (path !== 'index.json' && !(path.startsWith('apps/') && relative(path))) return fail(404, 'not_found', 'No such file.');
  const ext = path.slice(path.lastIndexOf('.') + 1);
  const type = TYPES[ext];
  const obj = type ? await env.FILES.get(path === 'index.json' ? INDEX_KEY : publicKey(path)) : null;
  if (!obj || !type) return fail(404, 'not_found', 'No such file.');
  return new Response(obj.body, {
    headers: {
      'content-type': type,
      'cache-control': path === 'index.json' ? 'public, max-age=60' : 'public, max-age=300',
      'x-content-type-options': 'nosniff',
      'content-security-policy': "default-src 'none'; img-src data:; style-src 'unsafe-inline'; sandbox",
      'access-control-allow-origin': '*',
    },
  });
}
