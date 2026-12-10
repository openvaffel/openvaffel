// What a `.vaffel` file holds, checked the way OpenVaffel checks a shared
// file before installing it (core `share::open`): a zip with only `app/`,
// `icon.svg` and its manifest at the top, a page to show at
// `app/index.html`, at most 2,000 files and 60 MiB unpacked, no links and
// nothing outside its folder.

import { strictUtf8 } from './util';
import { INVISIBLE } from './listing';
import { unzip, ZipError } from './zip';

/** Files and unpacked bytes a shared app may hold (core `share::MAX_FILES`, `MAX_BYTES * 2`). */
const MAX_FILES = 2000;
const MAX_UNPACKED = 60 * 1024 * 1024;
/** Characters of each code file read for permissions (core `share::code`). */
const MAX_CODE_CHARS = 400_000;
const TOP = new Set(['app', 'icon.svg', 'vaffel.json', 'openas.json']);

export interface Vaffel {
  /** The code's text files, as `share::code` reads them (UTF-8 only, each cut at 400,000 characters). */
  code: string[];
  /** The file's own `icon.svg`, if it has one. */
  icon: string | null;
}

export class VaffelError extends Error {}

/** The first `n` characters (code points) of `t`, without copying it whole. */
function firstChars(t: string, n: number): string {
  if (t.length <= n) return t;
  let i = 0;
  for (let k = 0; k < n && i < t.length; k++) i += t.codePointAt(i)! > 0xffff ? 2 : 1;
  return t.slice(0, i);
}

export async function readVaffel(bytes: Uint8Array): Promise<Vaffel> {
  let entries;
  try {
    // A folder entry for each file at most, besides the files themselves.
    entries = await unzip(bytes, MAX_FILES * 2, MAX_UNPACKED);
  } catch (e) {
    if (e instanceof ZipError) throw new VaffelError(`This isn't an OpenVaffel app file (${e.message}).`);
    throw e;
  }
  const files = entries.filter((e) => !e.dir);
  if (files.length > MAX_FILES) throw new VaffelError('This app has more than 2,000 files.');
  for (const e of entries) {
    const top = e.name.split('/')[0]!;
    if (!TOP.has(top)) throw new VaffelError(`This app file has something unexpected in it (${top}).`);
    // `app` is a folder; the others are files at the top.
    const fits = top === 'app' ? e.name !== 'app' : e.name === top && !e.dir;
    if (!fits) throw new VaffelError('This app file has an unexpected layout.');
  }
  if (!files.some((e) => e.name === 'app/index.html')) throw new VaffelError('This app has no page to show (app/index.html).');
  /** Text, or null if it isn't UTF-8. With `most`, only its first `most`
   *  characters are decoded (a character is at most 4 bytes), so a big file
   *  is never turned whole into a string. */
  const asText = (d: Uint8Array, most?: number): string | null => {
    try {
      if (most === undefined) return strictUtf8().decode(d);
      return firstChars(strictUtf8().decode(d.subarray(0, most * 4), { stream: true }), most);
    } catch {
      return null;
    }
  };
  const code = files
    .filter((e) => e.name.startsWith('app/'))
    .sort((a, b) => (a.name < b.name ? -1 : 1))
    .map((e) => asText(e.data, MAX_CODE_CHARS))
    .filter((t): t is string => t !== null);
  // The name the app shows when the file is opened: no characters that hide how it reads.
  for (const m of files.filter((e) => e.name === 'vaffel.json' || e.name === 'openas.json')) {
    let name: unknown;
    try {
      name = (JSON.parse(asText(m.data) ?? '') as { name?: unknown } | null)?.name;
    } catch {
      name = undefined;
    }
    if (typeof name === 'string' && (INVISIBLE.test(name) || /\p{Cc}/u.test(name))) throw new VaffelError("This app's name has hidden characters in it.");
  }
  const iconEntry = files.find((e) => e.name === 'icon.svg');
  const icon = iconEntry ? asText(iconEntry.data) : null;
  return { code, icon: icon !== null && icon.includes('<svg') ? icon : null };
}
