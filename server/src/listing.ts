// The Explore catalog's rules (docs/explore-catalog.md), ported from core
// `explore.rs` (`Entry::valid`, `valid_id`, `relative`, `POWERS`,
// `powers_in`, `picture_type`). OpenVaffel skips any listing that breaks
// them, so the server refuses such a listing before it is ever published.

import { trimSpace, trimStart } from './util';

/** The newest catalog format. */
export const FORMAT = 1;

/** The permissions a listing may declare (the Runner's `powers::KNOWN`,
 *  without full access, which a shared app never gets), in this order. */
export const POWERS = ['internet', 'folder', 'notifications', 'menu-bar', 'shortcuts', 'overlay'] as const;

/** The largest app file Explore lists: 25 MiB. */
export const MAX_FILE = 25 * 1024 * 1024;

/** The largest screenshot: 4 MiB, PNG or JPEG. */
export const MAX_SCREENSHOT = 4 * 1024 * 1024;

/** One app in the catalog, every field of format 1, plus `remixed_from`
 *  (optional, an id: readers ignore fields they don't know). */
export interface Entry {
  id: string;
  name: string;
  tagline: string;
  description: string;
  category: string;
  maker: string;
  licence: string;
  version: number;
  published: string;
  powers: string[];
  file: string;
  sha256: string;
  size: number;
  icon: string;
  screenshot: string;
  remixed_from?: string;
}

/** Text limits, in characters. */
export const LIMITS = { name: 60, tagline: 100, description: 1000, category: 30, maker: 60, licence: 40, published: 40 } as const;

const CONTROL = /\p{Cc}/u;
/** Characters that change how text reads without showing: bidi controls, zero-width space and joiners
 *  that aren't part of emoji or scripts, the BOM, tags, interlinear annotation and other format
 *  marks (Arabic, Syriac, Egyptian), line and paragraph separators. (ZWJ and ZWNJ
 *  stay: emoji and some scripts need them.) */
export const INVISIBLE = /[\u00AD\u061C\u180E\u200B\u200E\u200F\u2028-\u202E\u2060-\u2064\u2066-\u206F\uFEFF\uFFF9-\uFFFB\u0600-\u0605\u06DD\u070F\u08E2\u{13430}-\u{1343F}\u{E0000}-\u{E007F}]/u;

/** Characters, as Rust counts them (code points). */
function chars(s: string): number {
  let n = 0;
  for (let i = 0; i < s.length; i++, n++) {
    const c = s.charCodeAt(i);
    if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
      const d = s.charCodeAt(i + 1);
      if (d >= 0xdc00 && d <= 0xdfff) i++;
    }
  }
  return n;
}

/** One line of plain text: not blank, at most `max` characters, no control
 *  or invisible characters. The length is checked first, so a huge value costs nothing. */
export const text = (s: unknown, max: number): s is string =>
  typeof s === 'string' && s.length <= 2 * max && chars(s) <= max && trimSpace(s) !== '' && !CONTROL.test(s) && !INVISIBLE.test(s);

/** A listing id: lowercase letters, digits and `-`, at most 40, not starting with `-`. */
export const validId = (id: unknown): id is string =>
  typeof id === 'string' && id.length >= 1 && id.length <= 40 && /^[a-z0-9-]+$/.test(id) && !id.startsWith('-');

/** A path inside the catalog: plain names joined by `/`, nothing above it. */
export const relative = (p: string): boolean =>
  p.length >= 1 && p.length <= 200 && p.split('/').every((part) => part !== '' && part !== '.' && part !== '..' && /^[A-Za-z0-9._-]+$/.test(part));

const isPower = (p: unknown): boolean => typeof p === 'string' && (POWERS as readonly string[]).includes(p);

/** What is wrong with a listing, for the maker to fix; null when it is valid. */
export function listingProblem(e: Entry): string | null {
  if (!validId(e.id)) return 'The id must be lowercase letters, digits and -, at most 40 characters, not starting with -.';
  if (typeof e.sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(e.sha256)) return "The file's sha256 must be 64 lowercase hex characters.";
  if (!text(e.name, LIMITS.name)) return `The name must be one line of 1 to ${LIMITS.name} characters.`;
  if (!text(e.tagline, LIMITS.tagline)) return `The tagline must be one line of 1 to ${LIMITS.tagline} characters.`;
  if (e.description !== '' && !text(e.description, LIMITS.description))
    return `The description must be at most ${LIMITS.description} characters, with no line breaks or control characters.`;
  if (!text(e.category, LIMITS.category)) return `The category must be one line of 1 to ${LIMITS.category} characters.`;
  if (!text(e.maker, LIMITS.maker)) return `The maker must be one line of 1 to ${LIMITS.maker} characters.`;
  if (!text(e.licence, LIMITS.licence)) return `The licence must be one line of 1 to ${LIMITS.licence} characters.`;
  if (!text(e.published, LIMITS.published)) return 'The published date is missing.';
  if (!Number.isSafeInteger(e.version) || e.version < 1) return 'The version must be a whole number from 1.';
  if (!Number.isSafeInteger(e.size) || e.size < 1 || e.size > MAX_FILE) return 'The app file must be at most 25 MiB.';
  if (!Array.isArray(e.powers) || !e.powers.every(isPower))
    return `Permissions must be from: ${POWERS.join(', ')}. Full access is never allowed.`;
  if (![e.file, e.icon, e.screenshot].every((p) => typeof p === 'string' && relative(p))) return 'A file path in the listing is not inside the catalog.';
  if (e.remixed_from !== undefined && !validId(e.remixed_from)) return 'remixed_from must be a listing id.';
  return null;
}

/** A screenshot's type by its first bytes: PNG or JPEG, else null. */
export function pictureType(b: Uint8Array): 'png' | 'jpg' | null {
  const png = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
  if (b.length >= 8 && png.every((x, i) => b[i] === x)) return 'png';
  if (b.length >= 3 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff) return 'jpg';
  return null;
}

const QUOTES = ['"', "'", '`'];

/**
 * The permissions an app's code asks for, in the order of `POWERS`: the names
 * in each `permissions.request([...])` call (or `call("permissions.request",
 * [...])`), which must be a literal list of quoted names. Anything else can't
 * be read safely, so it throws: the maker then declares the powers. Full
 * access is left out, since a shared app never gets it.
 */
export function powersIn(code: string): string[] {
  const asked = new Set<string>();
  const needle = 'permissions.request';
  // Each search starts after the last list read, so no text is read twice.
  // (A list can't hold another call: its items would be refused anyway.)
  for (let i = code.indexOf(needle); i !== -1; ) {
    const after = trimStart(code.slice(i + needle.length));
    let args: string | null = null;
    if (after.startsWith('(')) args = after.slice(1);
    else {
      const q = QUOTES.find((q) => after.startsWith(q));
      const rest = q === undefined ? null : trimStart(after.slice(1));
      if (rest !== null && rest.startsWith(',')) args = rest.slice(1);
    }
    if (args === null) {
      i = code.indexOf(needle, i + needle.length); // a mention, not an ask
      continue;
    }
    const r = trimStart(args);
    const end = r.indexOf(']');
    if (!r.startsWith('[') || end === -1)
      throw new Error('A permissions.request call doesn\'t list its permissions as ["name", ...]; declare the powers by hand.');
    for (const raw of r.slice(1, end).split(',')) {
      const item = trimSpace(raw);
      if (item === '') continue;
      const q = QUOTES.find((q) => item.length >= 2 && item.startsWith(q) && item.endsWith(q));
      if (q === undefined) throw new Error(`A permissions.request call names a permission that isn't a quoted name (${item}); declare the powers by hand.`);
      const name = item.slice(1, -1);
      if (name === 'full') continue;
      if (!isPower(name)) throw new Error(`The code asks for an unknown permission "${name}".`);
      asked.add(name);
    }
    i = code.indexOf(needle, code.length - r.length + end);
  }
  return POWERS.filter((p) => asked.has(p));
}

/** Only the listing's own fields, in the documented order (anything else dropped). */
export function pick(e: Entry): Entry {
  const out: Entry = {
    id: e.id, name: e.name, tagline: e.tagline, description: e.description ?? '', category: e.category, maker: e.maker,
    licence: e.licence, version: e.version, published: e.published, powers: e.powers, file: e.file, sha256: e.sha256,
    size: e.size, icon: e.icon, screenshot: e.screenshot,
  };
  if (e.remixed_from !== undefined) out.remixed_from = e.remixed_from;
  return out;
}
