// A maker's profile: a display name, changeable, and an @handle chosen once.
// Explore shows them together as the maker, "Name (@handle)", which must fit
// the catalog's 60 characters: so a name is at most 35, a handle at most 20.

import type { Account } from './auth';
import type { Env } from './env';
import { LIMITS, text } from './listing';
import { trimSpace } from './util';

const NAME_MAX = 35;

/** Handles no one may choose: they would pass for OpenVaffel or a role.
 *  The catalog owner takes `openvaffel` by hand (README, "First admin"). */
const RESERVED_HANDLES: ReadonlySet<string> = new Set([
  'about', 'abuse', 'account', 'admin', 'administrator', 'api', 'app', 'apps', 'billing', 'contact', 'explore',
  'help', 'info', 'legal', 'mod', 'moderator', 'news', 'null', 'official', 'openas', 'openvaffel', 'owner',
  'plus', 'privacy', 'root', 'security', 'settings', 'staff', 'support', 'system', 'team', 'undefined', 'vaffel',
  'waffle', 'www',
]);

/** A handle as kept: lowercase; null if it isn't one anyone may choose. */
export function cleanHandle(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  if (raw.length > 64) return null;
  const h = trimSpace(raw).replace(/^@/, '').toLowerCase();
  if (!/^[a-z][a-z0-9_]{2,19}$/.test(h) || RESERVED_HANDLES.has(h) || passesForUs(h)) return null;
  return h;
}

/** Characters that change how text shows without showing (core `explore::hidden`). */
const HIDDEN =
  /[\u00AD\u0600-\u0605\u061C\u06DD\u070F\u0890\u0891\u08E2\u180E\u200B-\u200F\u2028-\u202E\u2060-\u2064\u2066-\u206F\uFEFF\uFFF9-\uFFFB\u{110BD}\u{110CD}\u{13430}-\u{1343F}\u{1BCA0}-\u{1BCA3}\u{1D173}-\u{1D17A}\u{E0001}\u{E0020}-\u{E007F}]/u;

/** Whether a handle or name would pass for OpenVaffel itself: it has
 *  "vaffel" in it, ignoring case and anything but letters (the owner's
 *  handle and name are set by hand, README "First admin"). */
const passesForUs = (s: string): boolean => {
  // Compatibility forms and accents set aside (ｖ, v̀), then the characters
  // that look like the letters of "vaffel" read as them.
  let folded = '';
  for (const c of s.normalize('NFKD').toLowerCase()) folded += LOOKALIKES[c] ?? c;
  return folded.replace(/[^a-z]/g, '').includes('vaffel');
};
/** Digits, Cyrillic and Greek letters that pass for a, e, f, l and v. */
const LOOKALIKES: Readonly<Record<string, string>> = {
  '4': 'a', '@': 'a', 'а': 'a', 'α': 'a',
  '3': 'e', 'е': 'e', 'ε': 'e', 'ё': 'e', 'є': 'e',
  'ғ': 'f', 'ϝ': 'f',
  '1': 'l', '|': 'l', '!': 'l', 'і': 'l', 'ӏ': 'l', 'ι': 'l', 'l': 'l', 'ı': 'l', 'ǀ': 'l',
  'ν': 'v', 'ѵ': 'v', 'ⅴ': 'v', 'υ': 'v',
};

/** A display name: one line of plain text, nothing hidden; null if not. */
export function cleanName(raw: unknown): string | null {
  // Far too long is refused before any work on it.
  if (typeof raw !== 'string' || raw.length > 4 * NAME_MAX) return null;
  const n = trimSpace(raw).replace(/\p{White_Space}+/gu, ' ');
  return text(n, NAME_MAX) && !HIDDEN.test(n) && !passesForUs(n) ? n : null;
}

/** The catalog's maker field for an account with a profile. */
export function makerOf(a: Pick<Account, 'name' | 'handle'>): string | null {
  if (!a.name || !a.handle) return null;
  const m = `${a.name} (@${a.handle})`;
  return text(m, LIMITS.maker) ? m : null;
}

export const isAdmin = (env: Env, a: Account): boolean =>
  !!a.handle &&
  env.ADMIN_HANDLES.split(',')
    .map((h) => h.trim().toLowerCase())
    .includes(a.handle);

export type Saved = { ok: true } | { ok: false; error: 'bad_name' | 'bad_handle' | 'handle_taken' | 'handle_fixed' };

/** Set the name, and the handle if none is set yet (once set, it stays). */
export async function saveProfile(env: Env, a: Account, body: Record<string, unknown>): Promise<Saved> {
  const name = cleanName(body.name);
  if (!name) return { ok: false, error: 'bad_name' };
  if (a.handle) {
    const sent = typeof body.handle === 'string' ? trimSpace(body.handle.slice(0, 64)).replace(/^@/, '').toLowerCase() : undefined;
    if (sent !== undefined && sent !== a.handle) return { ok: false, error: 'handle_fixed' };
    await env.DB.prepare('UPDATE accounts SET name = ? WHERE id = ?').bind(name, a.id).run();
    return { ok: true };
  }
  const handle = cleanHandle(body.handle);
  if (!handle) return { ok: false, error: 'bad_handle' };
  try {
    const res = await env.DB.prepare(
      'UPDATE accounts SET name = ?1, handle = ?2 WHERE id = ?3 AND handle IS NULL AND NOT EXISTS (SELECT 1 FROM retired_handles WHERE handle = ?2)',
    )
      .bind(name, handle, a.id)
      .run();
    if (res.meta.changes !== 1 && (await env.DB.prepare('SELECT 1 FROM retired_handles WHERE handle = ?').bind(handle).first()))
      return { ok: false, error: 'handle_taken' };
    return res.meta.changes === 1 ? { ok: true } : { ok: false, error: 'handle_fixed' };
  } catch (e) {
    if (String(e).includes('UNIQUE')) return { ok: false, error: 'handle_taken' };
    throw e;
  }
}
