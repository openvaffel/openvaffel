import { describe, expect, it } from 'vitest';
import { text } from '../src/listing';
import { readVaffel } from '../src/vaffel';
import { concat, zip } from './helpers';

const b64 = (s: string) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));
// Made by the app's own packer (core share::zip_dir: the zip crate 2.6.1, deflated, folders as entries).
const APP_MADE = b64('UEsDBBQAAAAAAAAAIQAAAAAAAAAAAAAAAAAEAAAAYXBwL1BLAwQUAAAACAAAACEAhVayj0sAAABGAAAADgAAAGFwcC9pbmRleC5odG1sAUYAuf88aDE+aGk8L2gxPjxzY3JpcHQ+YXBwLnBlcm1pc3Npb25zLnJlcXVlc3QoWyJpbnRlcm5ldCJdLCAieCIpPC9zY3JpcHQ+UEsDBBQAAAAAAAAAIQAAAAAAAAAAAAAAAAAIAAAAYXBwL3N1Yi9QSwMEFAAACAgAAAAhAIf64htzAAAAoIYBABAAAABhcHAvc3ViL2NhZsOpLmpz7cAxAQAAAMKgrOtfwhoeUAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAMCrAVBLAwQUAAAACAAAACEAvwioNl0AAABoAAAACAAAAGljb24uc3ZnHcxLDoAgDADRqzQ9gG10Qwyw8CqKQIJitLEc389uFpNnrztC28p+OUwix0ikqp0OXT0j9cxM74Fw56BTbQ4ZGAwY9PYMs4DmRZJDg5BCjkn+XHMpDmMtC5K3H+AfUEsDBBQAAAAIAAAAIQDGu/WTHAAAABoAAAALAAAAdmFmZmVsLmpzb26rVkrLL8pNLFGyMtRRykvMTVWyUgrJTElVqgUAUEsBAhQDFAAAAAAAAAAhAAAAAAAAAAAAAAAAAAQAAAAAAAAAAAAAAO1BAAAAAGFwcC9QSwECFAMUAAAACAAAACEAhVayj0sAAABGAAAADgAAAAAAAAAAAAAApIEiAAAAYXBwL2luZGV4Lmh0bWxQSwECFAMUAAAAAAAAACEAAAAAAAAAAAAAAAAACAAAAAAAAAAAAAAA7UGZAAAAYXBwL3N1Yi9QSwECFAMUAAAICAAAACEAh/riG3MAAACghgEAEAAAAAAAAAAAAAAApIG/AAAAYXBwL3N1Yi9jYWbDqS5qc1BLAQIUAxQAAAAIAAAAIQC/CKg2XQAAAGgAAAAIAAAAAAAAAAAAAACkgWABAABpY29uLnN2Z1BLAQIUAxQAAAAIAAAAIQDGu/WTHAAAABoAAAALAAAAAAAAAAAAAACkgeMBAAB2YWZmZWwuanNvblBLBQYAAAAABgAGAFEBAAAoAgAAAAA=');
// gallery/dual.py: a benign app whose end record's comment hides a second, evil zip after it (and one byte more).
const DUAL = b64('UEsDBBQAAAAAAAAAAABXlQ3xGQAAABkAAAAOAAAAYXBwL2luZGV4Lmh0bWw8aDE+YmVuaWduLCByZXZpZXdlZDwvaDE+UEsDBBQAAAAAAAAAAADI8aSDdwAAAHcAAAAIAAAAaWNvbi5zdmc8c3ZnIHhtbG5zPSJodHRwOi8vd3d3LnczLm9yZy8yMDAwL3N2ZyIgdmlld0JveD0iMCAwIDY0IDY0Ij48cmVjdCB3aWR0aD0iNjQiIGhlaWdodD0iNjQiIHJ4PSIxNCIgZmlsbD0iI0Y2QjkzQiIvPjwvc3ZnPlBLAwQUAAAAAAAAAAAA/vl5ohwAAAAcAAAACwAAAHZhZmZlbC5qc29ueyJmb3JtYXQiOjEsIm5hbWUiOiJCZW5pZ24ifVBLAQIUAxQAAAAAAAAAAABXlQ3xGQAAABkAAAAOAAAAAAAAAAAAAACkgQAAAABhcHAvaW5kZXguaHRtbFBLAQIUAxQAAAAAAAAAAADI8aSDdwAAAHcAAAAIAAAAAAAAAAAAAACkgUUAAABpY29uLnN2Z1BLAQIUAxQAAAAAAAAAAAD++XmiHAAAABwAAAALAAAAAAAAAAAAAACkgeIAAAB2YWZmZWwuanNvblBLBQYAAAAAAwADAKsAAAAnAQAAIQJQSwMEFAAAAAAAAAAAAHibi3RTAAAAUwAAAA4AAABhcHAvaW5kZXguaHRtbDxoMT5FVklMLCBuZXZlciByZXZpZXdlZDwvaDE+PHNjcmlwdD5hcHAucGVybWlzc2lvbnMucmVxdWVzdChbJ2ludGVybmV0J10pPC9zY3JpcHQ+UEsDBBQAAAAAAAAAAADI8aSDdwAAAHcAAAAIAAAAaWNvbi5zdmc8c3ZnIHhtbG5zPSJodHRwOi8vd3d3LnczLm9yZy8yMDAwL3N2ZyIgdmlld0JveD0iMCAwIDY0IDY0Ij48cmVjdCB3aWR0aD0iNjQiIGhlaWdodD0iNjQiIHJ4PSIxNCIgZmlsbD0iI0Y2QjkzQiIvPjwvc3ZnPlBLAwQUAAAAAAAAAAAA+Yl0RBoAAAAaAAAACwAAAHZhZmZlbC5qc29ueyJmb3JtYXQiOjEsIm5hbWUiOiJFdmlsIn1QSwECFAMUAAAAAAAAAAAAeJuLdFMAAABTAAAADgAAAAAAAAAAAAAApIHoAQAAYXBwL2luZGV4Lmh0bWxQSwECFAMUAAAAAAAAAAAAyPGkg3cAAAB3AAAACAAAAAAAAAAAAAAApIFnAgAAaWNvbi5zdmdQSwECFAMUAAAAAAAAAAAA+Yl0RBoAAAAaAAAACwAAAAAAAAAAAAAApIEEAwAAdmFmZmVsLmpzb25QSwUGAAAAAAMAAwCrAAAARwMAAAAAAA==');

describe('strict zip layout', () => {
  it("reads a file the app's own packer made", async () => {
    const v = await readVaffel(APP_MADE);
    expect(v.code.length).toBe(2);
    expect(v.icon).toContain('<svg');
  });

  it('refuses two zips in one, whichever end record a reader would take', async () => {
    await expect(readVaffel(DUAL)).rejects.toThrow(/not a zip/);
  });

  it('refuses a comment, anything after the end record, before the first entry, or between entries', async () => {
    const good = await zip({ 'app/index.html': 'a', 'icon.svg': '<svg/>' }, { stored: true });
    expect((await readVaffel(good)).code).toHaveLength(1);
    // A comment.
    const commented = concat([good.slice(0, -2), new Uint8Array([3, 0]), new TextEncoder().encode('hey')]);
    await expect(readVaffel(commented)).rejects.toThrow(/comment|not a zip/);
    // A byte after the end record.
    await expect(readVaffel(concat([good, new Uint8Array([0])]))).rejects.toThrow(/not a zip/);
    // Bytes before the first entry, with every offset moved to match.
    const pad = 7;
    const shifted = concat([new Uint8Array(pad), good]);
    const v = new DataView(shifted.buffer);
    const end = shifted.length - 22;
    const cd = v.getUint32(end + 16, true) + pad;
    v.setUint32(end + 16, cd, true);
    for (let p = cd; p < end; p += 46 + v.getUint16(p + 28, true)) v.setUint32(p + 42, v.getUint32(p + 42, true) + pad, true);
    await expect(readVaffel(shifted)).rejects.toThrow(/hidden/);
    // Bytes between the entries: the second entry and the directory moved on by a gap.
    const first = 30 + 'app/index.html'.length + 1;
    const gapped = concat([good.slice(0, first), new Uint8Array(pad), good.slice(first)]);
    const g = new DataView(gapped.buffer);
    const gEnd = gapped.length - 22;
    const gCd = g.getUint32(gEnd + 16, true) + pad;
    g.setUint32(gEnd + 16, gCd, true);
    const second = gCd + 46 + g.getUint16(gCd + 28, true);
    g.setUint32(second + 42, g.getUint32(second + 42, true) + pad, true);
    await expect(readVaffel(gapped)).rejects.toThrow(/hidden/);
  });

  it('refuses a local header that disagrees with the central directory', async () => {
    const lies = await zip({ 'app/index.html': 'a' }, { stored: true, patch: (_c, l) => l.setUint16(8, 8, true) });
    await expect(readVaffel(lies)).rejects.toThrow(/malformed/);
    const crc = await zip({ 'app/index.html': 'a' }, { stored: true, patch: (_c, l) => l.setUint32(14, 1, true) });
    await expect(readVaffel(crc)).rejects.toThrow(/malformed/);
  });

  it("refuses names Windows can't hold, and names with hidden characters", async () => {
    for (const name of ['app/x.', 'app/x ', 'app/a:b.js', 'app/CON', 'app/con.txt', 'app/Lpt1.js', 'app/com9', 'app/a?.js', 'app/nul/x.js'])
      await expect(readVaffel(await zip({ 'app/index.html': 'a', [name]: 'b' })), name).rejects.toThrow(/Windows/);
    for (const name of ['app/safe\u202Eexe.js', 'app/a\u200Bb.js', 'app/\u2066x.js', 'app/x\u{E0041}.js', 'app/\uFEFFx.js', 'app/a\uFFF9b.js', 'app/\u0600x.js'])
      await expect(readVaffel(await zip({ 'app/index.html': 'a', [name]: 'b' }, { flags: 0x800 })), JSON.stringify(name)).rejects.toThrow(/hidden/);
    // Names that only look odd are fine: COM0 and LPT0 aren't devices, and emoji keep their joiners.
    const odd = { 'app/index.html': 'a', 'app/con-tide.js': 'b', 'app/.well.js': 'c', 'app/caf\u00E9.js': 'd', 'app/com0.js': 'e', 'app/LPT0': 'f', 'app/\u{1F468}\u200D\u{1F469}.js': 'g', 'app/\u0645\u06CC\u200C\u062E\u0648\u0627\u0647\u0645.js': 'h' };
    expect((await readVaffel(await zip(odd, { flags: 0x800 }))).code).toHaveLength(8);
  });

  it("refuses an app name with hidden characters, in the file and in the listing", async () => {
    const named = (name: string) => zip({ 'app/index.html': 'a', 'vaffel.json': JSON.stringify({ format: 1, name }) }, { flags: 0x800 });
    await expect(readVaffel(await named('Safe\u202Eexe.ppa'))).rejects.toThrow(/hidden/);
    expect((await readVaffel(await named('Tide \u{1F468}\u200D\u{1F469}'))).code).toHaveLength(1);
    expect(text('Tide\u202E', 60)).toBe(false);
    expect(text('Tide\u200B', 60)).toBe(false);
    expect(text('Tide \u{1F468}\u200D\u{1F469}', 60)).toBe(true);
  });
});
