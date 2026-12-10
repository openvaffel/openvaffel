// The Gallery's web pages (openvaffel.com/gallery/<id>/), where no one is
// signed in: a heart for an app, and a report of one. A page keeps a random
// id in the browser and sends it with each; only a keyed hash of it is kept
// (the `voter`), so there is one heart and one report per browser and app,
// and a copied table can't be tied back to a browser. The network asking is
// counted only by the rate limits, as a keyed hash (limits.ts).
//
// Browsers may call these only from the site itself (PUBLIC_BASE): the
// Gallery's overlay is moved into that same page, and the apps running in
// it are sandboxed (origin "null"), so no other origin is let in.

import type { Env } from './env';
import { addressOf, allow, DAY, HOUR, network48 } from './limits';
import { validId } from './listing';
import { fail, hmac, json, num, readJson } from './util';

/** What a report may say is wrong. */
export const REASONS = ['broken', 'unsafe', 'copy', 'other'] as const;
export const NOTE_MAX = 500;
/** The browser's id: random letters, digits, - and _ (a UUID or hex fits). */
const VOTER = /^[A-Za-z0-9_-]{16,64}$/;

const voterOf = (env: Env, id: string) => hmac(env.HASH_SECRET, `voter|${id}`);

/**
 * Counts one try against `max` for the network and, for IPv6, against
 * `wide` times as many for its /48 (a free tunnel gives 65,536 /64s, so
 * a new network is cheap; many from one place count together).
 */
async function allowNet(env: Env, req: Request, what: string, max: number, windowMs: number, wide: number, now: number): Promise<boolean> {
  const address = addressOf(req);
  if (!(await allow(env, `${what}:${address}`, max, windowMs, now))) return false;
  const net = network48(address);
  return !net || allow(env, `${what}48:${net}`, wide * max, windowMs, now);
}

/** The statement that sets an app's kept count from its hearts (run with every change, so reading all counts is cheap). */
export const recount = (env: Env, id: string) =>
  env.DB.prepare(
    `INSERT INTO heart_counts (app_id, n) VALUES (?1, (SELECT COUNT(*) FROM hearts WHERE app_id = ?1))
     ON CONFLICT (app_id) DO UPDATE SET n = excluded.n`,
  ).bind(id);

/** Whether `req` came from the site, or from no page at all (no Origin). */
const fromSite = (env: Env, req: Request): boolean => {
  const origin = req.headers.get('origin');
  return origin === null || origin === env.PUBLIC_BASE;
};

/** The site's pages may read the answer; no other page may. */
function withCors(env: Env, req: Request, res: Response): Response {
  res.headers.append('vary', 'Origin');
  if (req.headers.get('origin') === env.PUBLIC_BASE) res.headers.set('access-control-allow-origin', env.PUBLIC_BASE);
  return res;
}

/**
 *   GET  /v1/gallery/hearts                        {counts: {id: n}} for every listed app
 *   POST /v1/gallery/:id/heart   {voter, on}        {count, on}
 *   POST /v1/gallery/:id/report  {voter, reason, note}
 */
export async function gallery(req: Request, env: Env, path: string, now: number): Promise<Response> {
  if (req.method === 'OPTIONS') {
    const res = new Response(null, {
      status: 204,
      headers: { 'access-control-allow-methods': 'GET, POST', 'access-control-allow-headers': 'content-type', 'access-control-max-age': '86400' },
    });
    return withCors(env, req, res);
  }
  return withCors(env, req, await route(req, env, path, now));
}

async function route(req: Request, env: Env, path: string, now: number): Promise<Response> {
  if (path === '/v1/gallery/hearts' && req.method === 'GET') return counts(env);
  const m = /^\/v1\/gallery\/([^/]{1,40})\/(heart|report)$/.exec(path);
  if (!m || req.method !== 'POST') return fail(404, 'not_found', 'No such route.');
  if (!fromSite(env, req)) return fail(403, 'not_allowed', "Only the Gallery's pages can do this.");
  const id = m[1]!;
  const body = await readJson(req, 8 << 10);
  const voter = body?.voter;
  if (typeof voter !== 'string' || !VOTER.test(voter)) return fail(400, 'bad_request', 'Send {voter} as the id this browser keeps.');
  return m[2] === 'heart' ? heart(req, env, id, voter, body!, now) : report(req, env, id, voter, body!, now);
}

const listed = async (env: Env, id: string) => validId(id) && !!(await env.DB.prepare('SELECT 1 FROM catalog WHERE id = ?').bind(id).first());

/** GET /v1/gallery/hearts: every listed app's hearts, 0 included. The same for everyone, so it may be cached. */
async function counts(env: Env): Promise<Response> {
  const { results } = await env.DB.prepare(
    'SELECT c.id, COALESCE(k.n, 0) AS n FROM catalog c LEFT JOIN heart_counts k ON k.app_id = c.id',
  ).all<{ id: string; n: number }>();
  const out: Record<string, number> = {};
  for (const r of results) out[r.id] = r.n;
  return json({ counts: out }, 200, { 'cache-control': 'public, max-age=30' });
}

/**
 * POST /v1/gallery/:id/heart {voter, on}: this browser's heart on or off; the app's count.
 * A new browser id is free to make, so what a network may give is limited
 * (and its /48's, for IPv6): changes an hour, hearts a day, and hearts to
 * one app a day, so one place can't lift an app far. Hearts given anyway
 * can be taken off by a reviewer (DELETE /v1/admin/gallery/:id/hearts).
 */
async function heart(req: Request, env: Env, id: string, voter: string, body: Record<string, unknown>, now: number): Promise<Response> {
  if (typeof body.on !== 'boolean') return fail(400, 'bad_request', 'Send {voter, on} with on true or false.');
  const tooMany = () => fail(429, 'too_many', 'Too many hearts at once. Try again in a while.');
  if (!(await allowNet(env, req, 'heart-ip', num(env.HEARTS_PER_HOUR, 60), HOUR, 3, now))) return tooMany();
  if (body.on) {
    if (!(await allowNet(env, req, 'heart-day', num(env.HEARTS_PER_DAY, 40), DAY, 5, now))) return tooMany();
    if (!(await allowNet(env, req, `heart-app:${id}`, num(env.HEARTS_PER_APP_DAY, 3), DAY, 3, now))) return tooMany();
  }
  if (!(await listed(env, id))) return fail(404, 'not_found', 'The Gallery has no app by that id.');
  const who = await voterOf(env, voter);
  const [, , counted] = await env.DB.batch<{ n: number }>([
    body.on
      ? env.DB.prepare('INSERT INTO hearts (app_id, voter, created_at) VALUES (?, ?, ?) ON CONFLICT DO NOTHING').bind(id, who, now)
      : env.DB.prepare('DELETE FROM hearts WHERE app_id = ? AND voter = ?').bind(id, who),
    recount(env, id),
    env.DB.prepare('SELECT n FROM heart_counts WHERE app_id = ?').bind(id),
  ]);
  return json({ count: counted?.results[0]?.n ?? 0, on: body.on });
}

/** POST /v1/gallery/:id/report {voter, reason, note}: once per browser and app; the newest stands. */
async function report(req: Request, env: Env, id: string, voter: string, body: Record<string, unknown>, now: number): Promise<Response> {
  const reason = body.reason;
  if (typeof reason !== 'string' || !(REASONS as readonly string[]).includes(reason))
    return fail(400, 'bad_request', `Say what is wrong: one of ${REASONS.join(', ')}.`);
  const raw = body.note ?? '';
  if (typeof raw !== 'string' || raw.length > NOTE_MAX) return fail(400, 'bad_request', `A note is text of at most ${NOTE_MAX} characters.`);
  const note = raw.replace(/\p{Cc}/gu, ' ').trim();
  if (!(await allowNet(env, req, 'web-report-ip', num(env.WEB_REPORTS_PER_DAY, 10), DAY, 3, now)))
    return fail(429, 'too_many', "You've sent a lot of reports today. Thank you; try again tomorrow.");
  if (!(await listed(env, id))) return fail(404, 'not_found', 'The Gallery has no app by that id.');
  await env.DB.prepare(
    `INSERT INTO web_reports (app_id, voter, reason, note, created_at) VALUES (?, ?, ?, ?, ?)
     ON CONFLICT (app_id, voter) DO UPDATE SET reason = excluded.reason, note = excluded.note, created_at = excluded.created_at`,
  )
    .bind(id, await voterOf(env, voter), reason, note, now)
    .run();
  return json({ ok: true });
}

/** DELETE /v1/admin/gallery/:id/hearts?from=&to= (ms, both needed): takes off an
 *  app's hearts given in that time (from inclusive, to not), e.g. a burst
 *  from many networks at once. How many went. */
export async function dropHearts(env: Env, id: string, url: URL): Promise<Response> {
  const from = Number(url.searchParams.get('from') ?? NaN);
  const to = Number(url.searchParams.get('to') ?? NaN);
  if (!validId(id) || !Number.isSafeInteger(from) || !Number.isSafeInteger(to) || from >= to)
    return fail(400, 'bad_request', 'Name an app and a time: ?from=&to= in milliseconds, from before to.');
  const [gone] = await env.DB.batch([
    env.DB.prepare('DELETE FROM hearts WHERE app_id = ? AND created_at >= ? AND created_at < ?').bind(id, from, to),
    recount(env, id),
  ]);
  return json({ deleted: gone!.meta.changes });
}
