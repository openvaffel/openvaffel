// The public catalog: the `catalog` table, in its order, written out as
// explore/index.json (format 1, docs/explore-catalog.md) after every change,
// and the app files beside it under explore/apps/<id>/.

import type { Env } from './env';
import { FORMAT, listingProblem, pick, type Entry } from './listing';
import { dayOf } from './util';

export const INDEX_KEY = 'explore/index.json';
export const publicKey = (rel: string) => `explore/${rel}`;

/**
 * Writes index.json from the table: the catalog owner's order, new apps
 * last. Two writers at once could each read the table before the other's
 * change and finish in either order, so each takes a number first (the
 * `index` counter); one that sees a newer number when it is done writes
 * again, so the last write always holds every change before it.
 */
export async function writeIndex(env: Env, now: number): Promise<void> {
  const turn = () =>
    env.DB.prepare("INSERT INTO counters (name, value) VALUES ('index', 1) ON CONFLICT (name) DO UPDATE SET value = value + 1 RETURNING value").first<{ value: number }>();
  for (let tries = 0; tries < 5; tries++) {
    const mine = (await turn())!.value;
    const { results } = await env.DB.prepare('SELECT entry FROM catalog ORDER BY position').all<{ entry: string }>();
    const index = { format: FORMAT, updated: dayOf(now), apps: results.map((r) => JSON.parse(r.entry) as Entry) };
    await env.FILES.put(INDEX_KEY, JSON.stringify(index, null, 2), {
      httpMetadata: { contentType: 'application/json; charset=utf-8', cacheControl: 'public, max-age=60' },
    });
    const latest = await env.DB.prepare("SELECT value FROM counters WHERE name = 'index'").first<{ value: number }>();
    if (latest?.value === mine) return;
  }
  throw new Error('index.json kept changing while it was written');
}

/** Lists `entry`: in its old place if it was listed, else last. With
 *  `approved`, only if that submission is approved by then and the app
 *  still belongs to its maker (not removed, nor the account deleted). */
export function listStatement(env: Env, entry: Entry, approved = ''): D1PreparedStatement {
  return env.DB.prepare(
    `INSERT INTO catalog (id, position, entry) SELECT ?1, (SELECT COALESCE(MAX(position), 0) + 1 FROM catalog), ?2
     WHERE ?3 = '' OR EXISTS (
       SELECT 1 FROM submissions s JOIN apps p ON p.id = s.app_id AND p.account_id = s.account_id WHERE s.id = ?3 AND s.status = 'approved')
     ON CONFLICT (id) DO UPDATE SET entry = excluded.entry`,
  ).bind(entry.id, JSON.stringify(entry), approved);
}

/** Takes an app out of the catalog and its files off the site. Whether it was listed. */
export async function unlist(env: Env, id: string, now: number): Promise<boolean> {
  const gone = await env.DB.prepare('DELETE FROM catalog WHERE id = ?').bind(id).run();
  if (gone.meta.changes === 0) return false;
  await writeIndex(env, now);
  await deletePrefix(env, publicKey(`apps/${id}/`));
  return true;
}

export async function deletePrefix(env: Env, prefix: string): Promise<void> {
  let cursor: string | undefined;
  do {
    const page = await env.FILES.list({ prefix, cursor });
    if (page.objects.length) await env.FILES.delete(page.objects.map((o) => o.key));
    cursor = page.truncated ? page.cursor : undefined;
  } while (cursor);
}

/**
 * Brings in a catalog from before the server (format 1), keeping its order:
 * each valid listing whose id is new becomes a catalog row owned by no
 * maker. Its files must already be in the bucket under explore/.
 */
export async function importIndex(env: Env, index: unknown, now: number): Promise<{ imported: string[]; skipped: string[] }> {
  const apps = (index as { format?: unknown; apps?: unknown } | null)?.apps;
  if ((index as { format?: unknown } | null)?.format !== FORMAT || !Array.isArray(apps)) throw new Error('not a format 1 catalog');
  const imported: string[] = [];
  const skipped: string[] = [];
  for (const raw of apps) {
    const e = typeof raw === 'object' && raw !== null ? pick(raw as Entry) : null;
    const id = typeof e?.id === 'string' ? e.id : '?';
    if (!e || listingProblem(e) !== null) {
      skipped.push(id);
      continue;
    }
    const claimed = await env.DB.prepare('INSERT INTO apps (id, account_id, version, created_at) VALUES (?, NULL, ?, ?) ON CONFLICT (id) DO NOTHING')
      .bind(e.id, e.version, now)
      .run();
    if (claimed.meta.changes !== 1) {
      skipped.push(id);
      continue;
    }
    await listStatement(env, e).run();
    imported.push(e.id);
  }
  if (imported.length) await writeIndex(env, now);
  return { imported, skipped };
}
