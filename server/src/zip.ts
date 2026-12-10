// A strict reader for the zip files `.vaffel` apps are: stored or deflated
// entries, read through the central directory, each checked against its
// local header and its CRC. Anything unusual is refused rather than guessed
// at: zip64, encryption, other methods, links, overlapping or duplicated
// entries (ignoring case, as the Mac and Windows do), a name that is both a
// file and a folder, names that leave the folder, and names that aren't
// plain ASCII unless the zip marks them UTF-8 (unmarked ones are CP437,
// which the app would read differently). Unpacking runs against a byte
// budget, so a small file can't unpack into a huge one.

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
  // The end record: its comment must run exactly to the end of the file.
  let end = -1;
  for (let i = zip.length - 22; i >= Math.max(0, zip.length - 22 - 0xffff); i--) {
    if (v.getUint32(i, true) === EOCD && i + 22 + v.getUint16(i + 20, true) === zip.length) {
      end = i;
      break;
    }
  }
  if (end === -1) bad('not a zip file');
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

    // The local header must agree on the name; its data may not overlap another's.
    if (offset + 30 > cdStart || v.getUint32(offset, true) !== LOCAL) bad('a malformed zip');
    const localName = zip.subarray(offset + 30, offset + 30 + v.getUint16(offset + 26, true));
    if (localName.length !== nameBytes.length || localName.some((b, i) => b !== nameBytes[i])) bad('a malformed zip');
    const dataStart = offset + 30 + localName.length + v.getUint16(offset + 28, true);
    const dataEnd = dataStart + packed;
    if (dataEnd > cdStart) bad('a malformed zip');
    spans.push([offset, dataEnd]);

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
  spans.sort((a, b) => a[0] - b[0]);
  for (let i = 1; i < spans.length; i++) if (spans[i]![0] < spans[i - 1]![1]) bad('entries that overlap');
  return out;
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
