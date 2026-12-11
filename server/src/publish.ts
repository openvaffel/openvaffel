// Publishing to the Gallery: a maker sends an app file and its listing; it waits
// in a review queue (files under pending/, never served); an admin approves
// it into the catalog or rejects it. Every check the app makes on a listing
// (listing.ts, icon.ts, vaffel.ts) is made here before anything is kept.
//
// - An id belongs to the account that first sent it, for good (apps table).
// - Sending a new file for a listed id is a new version; a newer sending
//   replaces one still waiting.
// - Powers: the permissions the code asks for are read from it (powersIn).
//   A maker may list more (the app may ask later), never fewer; when the
//   code can't be read, the maker's list stands and the reviewer sees that.

import type { Account } from './auth';
import { deletePrefix, listStatement, publicKey, unlist, writeIndex } from './catalog';
import type { Env } from './env';
import { iconIsInert, MAX_ICON } from './icon';
import { allow, DAY } from './limits';
import { listingProblem, MAX_FILE, MAX_SCREENSHOT, pictureType, POWERS, powersIn, validId, type Entry } from './listing';
import { isAdmin, makerOf } from './profile';
import { readVaffel, VaffelError } from './vaffel';
import { cappedStream, dayOf, fail, json, num, randomHex, sha256, strictUtf8 } from './util';

/** What the maker says about the app; the rest of the entry comes from the file and the server. */
interface Listing {
  name: string;
  tagline: string;
  description: string;
  category: string;
  licence: string;
  powers: string[];
  remixed_from?: string;
}

interface Submission {
  id: string;
  app_id: string;
  account_id: string;
  status: string;
  listing: string;
  detected_powers: string | null;
  sha256: string;
  size: number;
  shot_ext: 'png' | 'jpg';
  created_at: number;
  decided_at: number | null;
  reason: string | null;
}

const pendingKey = (sid: string, name: string) => `pending/${sid}/${name}`;

/** The longest text field a listing form may have (the description is at most 1,000 characters). */
const MAX_FIELD = 8 * 1024;

const field = (form: FormData, k: string): string => {
  const v = form.get(k);
  return typeof v === 'string' ? v : '';
};

async function fileBytes(form: FormData, k: string, max: number): Promise<Uint8Array | null | 'too_big'> {
  const v = form.get(k) as unknown;
  if (!(v instanceof File)) return null;
  if (v.size > max) return 'too_big';
  return new Uint8Array(await v.arrayBuffer());
}

/** The entry a submission becomes as `version`. */
function entryOf(appId: string, l: Listing, maker: string, version: number, sub: { sha256: string; size: number; shot_ext: string }, now: number): Entry {
  const rel = (name: string) => `apps/${appId}/${name}`;
  const e: Entry = {
    id: appId,
    name: l.name,
    tagline: l.tagline,
    description: l.description,
    category: l.category,
    maker,
    licence: l.licence,
    version,
    published: dayOf(now),
    powers: l.powers,
    file: rel(`${version}.vaffel`),
    sha256: sub.sha256,
    size: sub.size,
    icon: rel('icon.svg'),
    screenshot: rel(`${version}.${sub.shot_ext}`),
  };
  if (l.remixed_from) e.remixed_from = l.remixed_from;
  return e;
}

/** POST /v1/apps: a new app or a new version, for review. */
export async function submit(env: Env, a: Account, req: Request, now: number): Promise<Response> {
  const maker = makerOf(a);
  if (!maker) return fail(409, 'profile_needed', 'Choose a name and a handle before publishing.');
  if (!(await allow(env, `submit:${a.id}`, num(env.SUBMITS_PER_DAY, 20), DAY, now)))
    return fail(429, 'too_many', "You've sent a lot of apps today. Try again tomorrow.");
  // The file, the screenshot, the icon and the fields at most: refused as
  // soon as more arrives, whatever Content-Length says.
  const max = MAX_FILE + MAX_SCREENSHOT + MAX_ICON + (1 << 20);
  const tooLarge = () => fail(413, 'too_large', 'The app file must be at most 25 MiB.');
  if (Number(req.headers.get('content-length') ?? '0') > max) return tooLarge();
  let form: FormData;
  let over = false;
  try {
    if (!req.body) throw new Error('no body');
    const body = cappedStream(req.body, max, () => (over = true));
    form = await new Response(body, { headers: { 'content-type': req.headers.get('content-type') ?? '' } }).formData();
  } catch {
    return over ? tooLarge() : fail(400, 'bad_request', 'Send the app as multipart/form-data.');
  }
  // Each text field is short; a long one is refused before any work on it.
  for (const [, v] of form) if (typeof v === 'string' && v.length > MAX_FIELD) return fail(400, 'bad_listing', 'A field of the listing is far too long.');

  const appId = field(form, 'id');
  if (!validId(appId)) return fail(400, 'bad_listing', 'The id must be lowercase letters, digits and -, at most 40 characters, not starting with -.');
  const owner = await env.DB.prepare('SELECT account_id FROM apps WHERE id = ?').bind(appId).first<{ account_id: string | null }>();
  if (owner && owner.account_id !== a.id) return fail(403, 'id_taken', 'That id belongs to another app. Choose another.');
  // A new id ends in the maker's handle (`<app>--<handle>`, its _ as -), as
  // OpenVaffel makes them, so no one takes a name another maker would want.
  // Ids already the maker's stay theirs; the admins may choose any.
  if (!owner && !isAdmin(env, a) && !ownsId(appId, a.handle))
    return fail(400, 'bad_listing', `A new app's id ends in --${idHandle(a.handle)}.`);

  // The file: its size, its hash as the maker computed it, and what's inside.
  const file = await fileBytes(form, 'file', MAX_FILE);
  if (file === 'too_big') return fail(413, 'too_large', 'The app file must be at most 25 MiB.');
  if (!file || file.length === 0) return fail(400, 'bad_file', 'Attach the app file (.vaffel).');
  const claimed = field(form, 'sha256');
  const hash = await sha256(file);
  if (claimed !== hash) return fail(400, 'bad_hash', "The file's sha256 doesn't match the file that arrived. Send it again.");
  let code: string[];
  let ownIcon: string | null;
  try {
    ({ code, icon: ownIcon } = await readVaffel(file));
  } catch (e) {
    if (e instanceof VaffelError) return fail(400, 'bad_file', e.message);
    throw e;
  }

  // The icon: one sent beside the file, or the file's own.
  const sentIcon = await fileBytes(form, 'icon', MAX_ICON);
  if (sentIcon === 'too_big') return fail(400, 'bad_icon', 'The icon must be at most 256 KiB.');
  let icon = ownIcon;
  if (sentIcon) {
    try {
      icon = strictUtf8().decode(sentIcon);
    } catch {
      icon = null;
    }
  }
  if (!icon || new TextEncoder().encode(icon).length > MAX_ICON || !iconIsInert(icon))
    return fail(400, 'bad_icon', "The icon must be a plain SVG drawing: no scripts, styles, links or outside pictures.");

  const shot = await fileBytes(form, 'screenshot', MAX_SCREENSHOT);
  if (shot === 'too_big') return fail(400, 'bad_screenshot', 'The screenshot must be at most 4 MB.');
  const shotExt = shot ? pictureType(shot) : null;
  if (!shot || !shotExt) return fail(400, 'bad_screenshot', 'Attach a screenshot, PNG or JPEG.');

  // Powers: read from the code; a maker's list may add to them, never leave one out.
  let detected: string[] | null = null;
  let unreadable = '';
  try {
    detected = powersIn(code.join('\n'));
  } catch (e) {
    unreadable = (e as Error).message;
  }
  let declared: string[] | null = null;
  const rawPowers = field(form, 'powers');
  if (rawPowers) {
    try {
      const v: unknown = JSON.parse(rawPowers);
      if (Array.isArray(v) && v.every((p) => typeof p === 'string')) declared = v;
    } catch {
      // Refused below.
    }
    if (!declared) return fail(400, 'bad_listing', 'powers must be a JSON list of names, like ["internet"].');
  }
  if (declared) {
    if (declared.some((p) => !(POWERS as readonly string[]).includes(p)))
      return fail(400, 'bad_listing', `Permissions must be from: ${POWERS.join(', ')}. Full access is never allowed.`);
    const left = (detected ?? []).filter((p) => !declared.includes(p));
    if (left.length) return fail(400, 'powers_missing', `The code asks for ${left.join(', ')}; list it too.`);
  } else if (!detected) return fail(400, 'powers_unreadable', unreadable);
  const chosen = declared ?? detected ?? [];
  const powers = POWERS.filter((p) => chosen.includes(p));

  const listing: Listing = {
    name: field(form, 'name'),
    tagline: field(form, 'tagline'),
    description: field(form, 'description'),
    category: field(form, 'category'),
    licence: field(form, 'licence'),
    powers,
  };
  const remix = field(form, 'remixed_from');
  if (remix) {
    if (remix === appId) return fail(400, 'bad_listing', 'An app is not a remix of itself.');
    listing.remixed_from = remix;
  }
  const version = ((await env.DB.prepare('SELECT version FROM apps WHERE id = ?').bind(appId).first<{ version: number }>())?.version ?? 0) + 1;
  const problem = listingProblem(entryOf(appId, listing, maker, version, { sha256: hash, size: file.length, shot_ext: shotExt }, now));
  if (problem) return fail(400, 'bad_listing', problem);

  // All checked: the id is the maker's from now on.
  await env.DB.prepare('INSERT INTO apps (id, account_id, version, created_at) VALUES (?, ?, 0, ?) ON CONFLICT (id) DO NOTHING').bind(appId, a.id, now).run();
  const own = await env.DB.prepare('SELECT account_id FROM apps WHERE id = ?').bind(appId).first<{ account_id: string | null }>();
  if (own?.account_id !== a.id) return fail(403, 'id_taken', 'That id belongs to another app. Choose another.');

  const sid = randomHex(12);
  await env.FILES.put(pendingKey(sid, 'app.vaffel'), file);
  await env.FILES.put(pendingKey(sid, `shot.${shotExt}`), shot);
  await env.FILES.put(pendingKey(sid, 'icon.svg'), icon);
  // A newer sending replaces one still waiting.
  const { results: older } = await env.DB.prepare("SELECT id FROM submissions WHERE app_id = ? AND status = 'pending'").bind(appId).all<{ id: string }>();
  await env.DB.batch([
    env.DB.prepare("UPDATE submissions SET status = 'withdrawn', decided_at = ? WHERE app_id = ? AND status = 'pending'").bind(now, appId),
    env.DB.prepare(
      `INSERT INTO submissions (id, app_id, account_id, status, listing, detected_powers, sha256, size, shot_ext, created_at)
       VALUES (?, ?, ?, 'pending', ?, ?, ?, ?, ?, ?)`,
    ).bind(sid, appId, a.id, JSON.stringify(listing), detected ? JSON.stringify(detected) : null, hash, file.length, shotExt, now),
  ]);
  for (const o of older) await deletePrefix(env, `pending/${o.id}/`);
  return json({ submission: sid, app: appId, status: 'pending' }, 201);
}

/** GET /v1/admin/submissions: what waits for review, oldest first. */
export async function pending(env: Env): Promise<Response> {
  const { results } = await env.DB.prepare(
    `SELECT s.*, a.handle, a.name FROM submissions s LEFT JOIN accounts a ON a.id = s.account_id
     WHERE s.status = 'pending' ORDER BY s.created_at`,
  ).all<Submission & { handle: string | null; name: string | null }>();
  return json({
    submissions: results.map((s) => ({
      id: s.id,
      app: s.app_id,
      maker: s.handle ? `@${s.handle}` : null,
      listing: JSON.parse(s.listing) as Listing,
      // null: the code's permissions couldn't be read, so the maker's list stands.
      detected_powers: s.detected_powers ? (JSON.parse(s.detected_powers) as string[]) : null,
      sha256: s.sha256,
      size: s.size,
      created_at: s.created_at,
      files: { file: `/v1/admin/submissions/${s.id}/file`, icon: `/v1/admin/submissions/${s.id}/icon`, screenshot: `/v1/admin/submissions/${s.id}/screenshot` },
    })),
  });
}

/** GET /v1/admin/submissions/:id/(file|icon|screenshot): a waiting file, for the reviewer. */
export async function pendingFile(env: Env, sid: string, which: string): Promise<Response> {
  const s = await env.DB.prepare('SELECT * FROM submissions WHERE id = ?').bind(sid).first<Submission>();
  const name = { file: 'app.vaffel', icon: 'icon.svg', screenshot: `shot.${s?.shot_ext}` }[which];
  const obj = s && name ? await env.FILES.get(pendingKey(sid, name)) : null;
  if (!obj) return fail(404, 'not_found', 'No such file.');
  // Downloaded, never shown in place: it is unreviewed.
  return new Response(obj.body, {
    headers: { 'content-type': 'application/octet-stream', 'content-disposition': `attachment; filename="${name}"`, 'x-content-type-options': 'nosniff' },
  });
}

/** Longer than any approval takes: a claim this old was left by one that died. */
const STALE_CLAIM_MS = 10 * 60_000;

/** POST /v1/admin/submissions/:id/approve: into the catalog, as the app's next version. */
export async function approve(env: Env, sid: string, now: number): Promise<Response> {
  // Claimed first, so two approvals of one sending can't both go on, nor
  // two sendings of one app at once (versions and the icon go in order). A
  // claim older than STALE_CLAIM_MS was an approval that died half-way: it
  // blocks nothing, and its sending can be approved again.
  const stale = now - STALE_CLAIM_MS;
  const claim = await env.DB.prepare(
    `UPDATE submissions SET status = 'approving', decided_at = ?2
     WHERE id = ?1 AND (status = 'pending' OR (status = 'approving' AND COALESCE(decided_at, 0) <= ?3))
     AND NOT EXISTS (SELECT 1 FROM submissions o WHERE o.app_id = submissions.app_id AND o.id != ?1 AND o.status = 'approving' AND o.decided_at > ?3)`,
  )
    .bind(sid, now, stale)
    .run();
  if (claim.meta.changes !== 1) {
    const busy = await env.DB.prepare("SELECT 1 FROM submissions WHERE id = ? AND status = 'pending'").bind(sid).first();
    return busy
      ? fail(409, 'app_busy', 'Another version of this app is being approved. Try again in a moment.')
      : fail(409, 'not_pending', 'This submission is not waiting for review.');
  }
  const back = () => env.DB.prepare("UPDATE submissions SET status = 'pending', decided_at = NULL WHERE id = ? AND status = 'approving'").bind(sid).run();
  try {
    return await approveClaimed(env, sid, now, back);
  } catch (e) {
    // Whatever failed, the sending waits for review again (unless the maker withdrew it meanwhile).
    await back();
    throw e;
  }
}

async function approveClaimed(env: Env, sid: string, now: number, back: () => Promise<unknown>): Promise<Response> {
  const s = (await env.DB.prepare('SELECT * FROM submissions WHERE id = ?').bind(sid).first<Submission>())!;
  const maker = await env.DB.prepare('SELECT * FROM accounts WHERE id = ?').bind(s.account_id).first<Account>();
  const makerName = maker ? makerOf(maker) : null;
  if (!makerName) {
    await back();
    return fail(409, 'maker_gone', "The maker's account or profile is gone.");
  }
  // The version number is taken now and never given again, even if this fails.
  const v = await env.DB.prepare('UPDATE apps SET version = version + 1 WHERE id = ? AND account_id = ? RETURNING version')
    .bind(s.app_id, s.account_id)
    .first<{ version: number }>();
  if (!v) {
    await back();
    return fail(409, 'not_owner', 'The app id no longer belongs to this maker.');
  }
  const entry = entryOf(s.app_id, JSON.parse(s.listing) as Listing, makerName, v.version, s, now);
  const problem = listingProblem(entry);
  if (problem) {
    await back();
    return fail(409, 'bad_listing', problem);
  }
  // This version's own files are new names, unreferenced until the index
  // lists them: copied first, and deleted again if anything after fails.
  const versioned = [
    ['app.vaffel', entry.file, 'application/zip'],
    [`shot.${s.shot_ext}`, entry.screenshot, s.shot_ext === 'png' ? 'image/png' : 'image/jpeg'],
  ] as const;
  const copy = async (from: string, to: string, contentType: string) => {
    const obj = await env.FILES.get(pendingKey(sid, from));
    if (!obj) throw new Error(`pending file missing: ${from}`);
    await env.FILES.put(publicKey(to), await obj.arrayBuffer(), { httpMetadata: { contentType } });
  };
  const dropVersion = () => env.FILES.delete(versioned.map(([, to]) => publicKey(to)));
  const stillApproving = async () =>
    (await env.DB.prepare('SELECT status FROM submissions WHERE id = ?').bind(sid).first<{ status: string }>())?.status === 'approving';
  // The maker may remove the app meanwhile: only removing (or deleting the
  // account) withdraws a sending being approved.
  const withdrawn = () => fail(409, 'not_pending', 'The maker withdrew this app while it was being approved.');
  try {
    for (const [from, to, type] of versioned) await copy(from, to, type);
  } catch (e) {
    await dropVersion();
    if (!(await stillApproving())) return withdrawn();
    throw e;
  }

  // Listed only if it is still being approved, and the app still its maker's.
  const before = await env.DB.prepare('SELECT entry FROM catalog WHERE id = ?').bind(entry.id).first<{ entry: string }>();
  const [done] = await env.DB.batch([
    env.DB.prepare("UPDATE submissions SET status = 'approved', decided_at = ? WHERE id = ? AND status = 'approving'").bind(now, sid),
    listStatement(env, entry, sid),
  ]);
  if (done?.meta.changes !== 1) {
    await dropVersion();
    return withdrawn();
  }

  // The icon is the app's, not a version's (one name, the newest shows):
  // written only now. If that fails, the catalog goes back to what it listed.
  try {
    await copy('icon.svg', entry.icon, 'image/svg+xml; charset=utf-8');
  } catch (e) {
    await env.DB.batch([
      before
        ? env.DB.prepare('UPDATE catalog SET entry = ? WHERE id = ?').bind(before.entry, entry.id)
        : env.DB.prepare('DELETE FROM catalog WHERE id = ?').bind(entry.id),
      env.DB.prepare("UPDATE submissions SET status = 'pending', decided_at = NULL WHERE id = ? AND status = 'approved'").bind(sid),
    ]);
    // Another change may have written the index with this version meanwhile.
    await writeIndex(env, now).catch(() => {});
    await dropVersion();
    throw e;
  }
  // Removed while the icon was being copied: nothing of it stays.
  const listed = await env.DB.prepare('SELECT entry FROM catalog WHERE id = ?').bind(entry.id).first<{ entry: string }>();
  if (!listed || (JSON.parse(listed.entry) as Entry).version !== entry.version) {
    if (!listed) await deletePrefix(env, publicKey(`apps/${entry.id}/`));
    else await dropVersion();
    return withdrawn();
  }
  // If writing the index fails, the next change to the catalog writes it whole again.
  await writeIndex(env, now);
  await deletePrefix(env, `pending/${sid}/`);
  return json({ app: entry });
}

/** POST /v1/admin/submissions/:id/reject {reason}: the maker sees the reason. */
export async function reject(env: Env, sid: string, reason: unknown, now: number): Promise<Response> {
  const why = typeof reason === 'string' ? reason.trim().slice(0, 500) : '';
  const res = await env.DB.prepare("UPDATE submissions SET status = 'rejected', reason = ?, decided_at = ? WHERE id = ? AND status = 'pending'")
    .bind(why || null, now, sid)
    .run();
  if (res.meta.changes !== 1) return fail(409, 'not_pending', 'This submission is not waiting for review.');
  await deletePrefix(env, `pending/${sid}/`);
  return json({ ok: true });
}

/** DELETE /v1/apps/:id: the maker (or an admin) takes an app out of the Gallery. The id stays theirs. */
export async function remove(env: Env, a: Account, appId: string, admin: boolean, now: number): Promise<Response> {
  const app = await env.DB.prepare('SELECT account_id FROM apps WHERE id = ?').bind(appId).first<{ account_id: string | null }>();
  if (!app) return fail(404, 'not_found', 'No such app.');
  if (app.account_id !== a.id && !admin) return fail(403, 'not_yours', 'Only its maker can remove this app.');
  const { results } = await env.DB.prepare("SELECT id FROM submissions WHERE app_id = ? AND status IN ('pending', 'approving')").bind(appId).all<{ id: string }>();
  await env.DB.prepare("UPDATE submissions SET status = 'withdrawn', decided_at = ? WHERE app_id = ? AND status IN ('pending', 'approving')").bind(now, appId).run();
  for (const r of results) await deletePrefix(env, `pending/${r.id}/`);
  const listed = await unlist(env, appId, now);
  return json({ removed: listed, withdrawn: results.length });
}

/** GET /v1/apps/mine: the maker's apps, whether each is listed, how many got it, and its sendings. */
export async function mine(env: Env, a: Account): Promise<Response> {
  const { results: apps } = await env.DB.prepare(
    `SELECT p.id, p.version, c.entry IS NOT NULL AS listed,
            (SELECT COUNT(DISTINCT g.account_id) FROM gets g WHERE g.app_id = p.id) AS gets
     FROM apps p LEFT JOIN catalog c ON c.id = p.id WHERE p.account_id = ? ORDER BY p.created_at`,
  )
    .bind(a.id)
    .all<{ id: string; version: number; listed: number; gets: number }>();
  const { results: subs } = await env.DB.prepare(
    "SELECT id, app_id, status, reason, created_at, decided_at FROM submissions WHERE account_id = ? AND status != 'withdrawn' ORDER BY created_at DESC LIMIT 100",
  )
    .bind(a.id)
    .all();
  return json({ apps: apps.map((p) => ({ ...p, listed: !!p.listed })), submissions: subs });
}

/** The handle as it ends an app id: its _ as -. */
export const idHandle = (handle: string | null): string => (handle ?? '').replace(/_/g, '-');

/** Whether `id` is `<app>--<handle>` for this handle. */
export const ownsId = (id: string, handle: string | null): boolean => {
  const end = `--${idHandle(handle)}`;
  return !!handle && id.length > end.length && id.endsWith(end);
};
