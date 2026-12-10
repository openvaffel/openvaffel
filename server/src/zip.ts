// A strict reader for the zip files `.vaffel` apps are: stored or deflated
// entries, read through the central directory, each checked against its
// local header and its CRC. Anything unusual is refused rather than guessed
// at: zip64, encryption, other methods, links, overlapping or duplicated
// entries (ignoring case, as the Mac and Windows do), a name that is both a
// file and a folder, names that leave the folder, and names that aren't
// plain ASCII unless the zip marks them UTF-8 (unmarked ones are CP437,
// which the app would read differently). Unpacking runs against a byte
// budget, so a small file can't unpack into a huge one.
//
// The layout must be exactly the plain one, so every zip reader sees the same
// files: entries one after another from the first byte, then the central
// directory, then one end record with no comment as the file's last 22 bytes,
// each local header agreeing with its central one. Nothing else may be in
// the file (a second end record, a prefix, gaps, a tail), so no reader can
// find other entries than the ones checked here. Names must also be ones
// Windows can hold (no trailing dot or space, none of < > : " | ? *, no
// CON, PRN, AUX, NUL, COM1-9 or LPT1-9) and hold no invisible formatting
// characters (bidi controls, zero-width ones, tags) that could make one name
// look like another.

import { INVISIBLE } from './listing';
import { strictUtf8 } from './util';

export class ZipError extends Error {}

export interface ZipEntry {
  name: string;
  dir: boolean;
  /** The entry's bytes (empty for a folder). */
  data: Uint8Array;
}

const EOCD = 0x06054b50;
const CENTRAL = 0x02014b50;
const LOCAL = 0x04034b50;
const S_IFMT = 0o170000;
const S_IFREG = 0o100000;
const S_IFDIR = 0o040000;

/**
 * Every entry of `zip`, in central-directory order, unpacked. At most
 * `maxEntries` entries and `budget` unpacked bytes in all.
 */
export async function unzip(zip: Uint8Array, maxEntries: number, budget: number): Promise<ZipEntry[]> {
  const v = new DataView(zip.buffer, zip.byteOffset, zip.byteLength);
  const bad = (why: string): never => {
    throw new ZipError(why);
  };
  // The end record: the file's last 22 bytes, with no comment.
  if (zip.length < 22) bad('not a zip file');
  const end = zip.length - 22;
  if (v.getUint32(end, true) !== EOCD) bad('not a zip file');
  if (v.getUint16(end + 20, true) !== 0) bad('a zip with a comment');
  const count = v.getUint16(end + 10, true);
  const cdSize = v.getUint32(end + 12, true);
  const cdStart = v.getUint32(end + 16, true);
  if (v.getUint16(end + 4, true) !== 0 || v.getUint16(end + 6, true) !== 0 || v.getUint16(end + 8, true) !== count) bad('a zip split across disks');
  if (count === 0xffff || cdSize === 0xffffffff || cdStart === 0xffffffff) bad('zip64 is not supported');
  if (count > maxEntries) bad('too many files');
  if (cdStart + cdSize !== end) bad('a malformed zip');

  // Lowercased: names that differ only by case are one file on most disks.
  const names = new Set<string>();
  const files: string[] = [];
  const folders = new Set<string>();
  const spans: [number, number][] = [];
  const out: ZipEntry[] = [];
  let left = budget;
  let p = cdStart;
  for (let n = 0; n < count; n++) {
    if (p + 46 > end || v.getUint32(p, true) !== CENTRAL) bad('a malformed zip');
    const madeBy = v.getUint16(p + 4, true) >> 8;
    const flags = v.getUint16(p + 8, true);
    const method = v.getUint16(p + 10, true);
    const crc = v.getUint32(p + 16, true);
    const packed = v.getUint32(p + 20, true);
    const size = v.getUint32(p + 24, true);
    const nameLen = v.getUint16(p + 28, true);
    const extraLen = v.getUint16(p + 30, true);
    const commentLen = v.getUint16(p + 32, true);
    const external = v.getUint32(p + 38, true);
    const offset = v.getUint32(p + 42, true);
    const nameBytes = zip.subarray(p + 46, p + 46 + nameLen);
    p += 46 + nameLen + extraLen + commentLen;
    if (p > end) bad('a malformed zip');
    if (commentLen !== 0) bad('a zip with a comment');
    if (flags & 0x1) bad('an encrypted zip');
    if (method !== 0 && method !== 8) bad('a zip compressed in an unknown way');
    if (packed === 0xffffffff || size === 0xffffffff || offset === 0xffffffff) bad('zip64 is not supported');

    // Without the UTF-8 flag (bit 11) a name is CP437: only its ASCII part reads the same.
    if (!(flags & 0x800) && nameBytes.some((b) => b >= 0x80)) bad('a file name that is not marked as UTF-8');
    let name: string;
    try {
      name = strictUtf8().decode(nameBytes);
    } catch {
      return bad('a file name that is not text');
    }
    const dir = name.endsWith('/');
    const parts = (dir ? name.slice(0, -1) : name).split('/');
    if (name.length === 0 || name.includes('\\') || /\p{Cc}/u.test(name) || parts.some((s) => s === '' || s === '.' || s === '..'))
      bad('a file name that leaves its folder');
    if (HIDDEN.test(name)) bad('a file name with hidden characters');
    if (parts.some((s) => !windowsSafe(s))) bad('a file name Windows can\'t hold');
    // One file on a disk that ignores case and Unicode form (APFS, NTFS).
    const key = name.normalize('NFC').toLowerCase();
    if (names.has(key)) bad('a file listed twice');
    names.add(key);
    const path = dir ? key.slice(0, -1) : key;
    if (dir) folders.add(path);
    else files.push(path);
    // Every folder above it is a folder.
    for (let i = path.indexOf('/'); i !== -1; i = path.indexOf('/', i + 1)) folders.add(path.slice(0, i));
    // Unix modes, when the zip records a type: only plain files and folders.
    const kind = (external >>> 16) & S_IFMT;
    if (madeBy === 3 && kind !== 0 && kind !== (dir ? S_IFDIR : S_IFREG)) bad('a link or a special file');
    if (dir && size !== 0) bad('a folder with contents');

    // The local header must agree with the central one: name, flags, method, CRC and sizes.
    if (offset + 30 > cdStart || v.getUint32(offset, true) !== LOCAL) bad('a malformed zip');
    const localName = zip.subarray(offset + 30, offset + 30 + v.getUint16(offset + 26, true));
    if (localName.length !== nameBytes.length || localName.some((b, i) => b !== nameBytes[i])) bad('a malformed zip');
    if (v.getUint16(offset + 6, true) !== flags || v.getUint16(offset + 8, true) !== method) bad('a malformed zip');
    // With a data descriptor (bit 3) the local header may leave CRC and sizes as 0; they follow the data instead.
    const described = (flags & 0x8) !== 0;
    const lCrc = v.getUint32(offset + 14, true);
    const lPacked = v.getUint32(offset + 18, true);
    const lSize = v.getUint32(offset + 22, true);
    const agrees = lCrc === crc && lPacked === packed && lSize === size;
    if (!agrees && !(described && lCrc === 0 && lPacked === 0 && lSize === 0)) bad('a malformed zip');
    const dataStart = offset + 30 + localName.length + v.getUint16(offset + 28, true);
    const dataEnd = dataStart + packed;
    let spanEnd = dataEnd;
    if (described) {
      // CRC and sizes, after an optional signature, exactly as the central directory says.
      const sig = dataEnd + 16 <= cdStart && v.getUint32(dataEnd, true) === 0x08074b50 ? 4 : 0;
      const at = dataEnd + sig;
      if (at + 12 > cdStart || v.getUint32(at, true) !== crc || v.getUint32(at + 4, true) !== packed || v.getUint32(at + 8, true) !== size)
        bad('a malformed zip');
      spanEnd = at + 12;
    }
    if (spanEnd > cdStart) bad('a malformed zip');
    spans.push([offset, spanEnd]);

    if (size > left) bad('it unpacks too big');
    const raw = zip.subarray(dataStart, dataEnd);
    let data: Uint8Array;
    if (method === 0) {
      if (packed !== size) bad('a malformed zip');
      data = raw;
    } else {
      data = await inflate(raw, size);
    }
    if (data.length !== size || crc32(data) !== crc) bad('a damaged zip');
    left -= size;
    out.push({ name, dir, data: dir ? new Uint8Array() : data });
  }
  if (p !== end) bad('a malformed zip');
  if (files.some((f) => folders.has(f))) bad('a name that is both a file and a folder');
  // The entries fill the file from its first byte to the central directory, one after another, with nothing between.
  spans.sort((a, b) => a[0] - b[0]);
  let at = 0;
  for (const [from, to] of spans) {
    if (from < at) bad('entries that overlap');
    if (from > at) bad('a zip with something hidden in it');
    at = to;
  }
  if (at !== cdStart) bad('a zip with something hidden in it');
  return out;
}

/** Characters that change how a name reads without showing themselves, as
 *  for listing text (listing.ts): bidi controls, zero-width space, tags, the
 *  BOM, line and paragraph separators. ZWJ and ZWNJ stay: emoji and some
 *  scripts need them. */
export const HIDDEN = INVISIBLE;

/** Whether Windows can hold `part` as one file or folder name. */
function windowsSafe(part: string): boolean {
  if (/[<>:"|?*]/.test(part) || /[. ]$/.test(part)) return false;
  // Reserved device names, with any extension (con.txt is CON too).
  return !/^(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])(\.|$)/i.test(part);
}

/** Deflated bytes unpacked, stopping as soon as they pass `expected`. */
async function inflate(raw: Uint8Array, expected: number): Promise<Uint8Array> {
  const reader = new Blob([raw]).stream().pipeThrough(new DecompressionStream('deflate-raw')).getReader();
  const out = new Uint8Array(expected);
  let at = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (at + value.length > expected) {
        await reader.cancel();
        throw new ZipError('it unpacks bigger than it says');
      }
      out.set(value, at);
      at += value.length;
    }
  } catch (e) {
    throw e instanceof ZipError ? e : new ZipError('a damaged zip');
  }
  if (at !== expected) throw new ZipError('a damaged zip');
  return out;
}

let table: Uint32Array | undefined;

export function crc32(data: Uint8Array): number {
  if (!table) {
    table = new Uint32Array(256);
    for (let i = 0; i < 256; i++) {
      let c = i;
      for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      table[i] = c >>> 0;
    }
  }
  let c = 0xffffffff;
  for (const b of data) c = table[(c ^ b) & 0xff]! ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
