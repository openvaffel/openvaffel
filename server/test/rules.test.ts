// The catalog rules, with the cases of core explore.rs's own tests, so the
// server refuses what OpenVaffel would skip.

import { describe, expect, it } from 'vitest';
import { iconIsInert } from '../src/icon';
import { listingProblem, powersIn, validId, type Entry } from '../src/listing';
import { network64 } from '../src/limits';
import { cleanHandle, cleanName, makerOf } from '../src/profile';

/** Milliseconds `f` takes. The clock in workerd moves only at I/O, so the
 *  time is read again after a real step out (a timer). */
async function took(f: () => unknown): Promise<number> {
  const start = Date.now();
  f();
  await new Promise((r) => setTimeout(r, 1));
  return Date.now() - start - 1;
}

const entry = (): Entry => ({
  id: 'habit-grid',
  name: 'Habit Grid',
  tagline: 'One square a day.',
  description: '',
  category: 'Productivity',
  maker: 'OpenVaffel',
  licence: 'MIT',
  version: 1,
  published: '2026-12-09',
  powers: ['notifications'],
  file: 'apps/habit-grid/1.vaffel',
  sha256: 'a'.repeat(64),
  size: 100,
  icon: 'apps/habit-grid/icon.svg',
  screenshot: 'apps/habit-grid/1.png',
});
const withField = (k: string, v: unknown): Entry => ({ ...entry(), [k]: v }) as Entry;

describe('listings', () => {
  it('takes a good listing and refuses what a reader would skip', () => {
    expect(listingProblem(entry())).toBeNull();
    expect(listingProblem(withField('remixed_from', 'tide-clock'))).toBeNull();
    for (const [k, v] of [
      ['id', 'Habit Grid'], ['id', '../x'], ['id', ''], ['id', '-x'], ['id', 'a'.repeat(41)],
      ['sha256', 'A'.repeat(64)], ['sha256', 'abc'],
      ['powers', ['full']], ['powers', ['camera']],
      ['file', '../secret'], ['file', '/etc/passwd'], ['file', 'https://evil.example/x.vaffel'], ['screenshot', 'apps//x.png'],
      ['name', ''], ['name', '   '], ['name', 'x'.repeat(61)], ['tagline', 'line\nbreak'], ['description', 'a\u0007b'],
      ['version', 0], ['version', 1.5], ['size', 0], ['size', 31 * 1024 * 1024], ['size', 25 * 1024 * 1024 + 1],
      ['remixed_from', 'Not An Id'],
    ] as const) {
      expect(listingProblem(withField(k, v)), `${k}=${JSON.stringify(v)}`).not.toBeNull();
    }
    // Characters, not bytes, are counted.
    expect(listingProblem(withField('name', 'æ'.repeat(60)))).toBeNull();
    expect(listingProblem(withField('size', 25 * 1024 * 1024))).toBeNull();
    expect(validId('a'.repeat(40))).toBe(true);
  });

  it('finds the permissions code asks for', () => {
    const code = `
      const { internet } = await app.permissions.request(["internet"], "To show the weather");
      app.permissions.request(['folder', "notifications"]);
      app.permissions.request([\`full\`]);
      const note = "the internet is great"; // not an ask
    `;
    expect(powersIn(code)).toEqual(['internet', 'folder', 'notifications']);
    expect(powersIn("app.store.get('internet')")).toEqual([]);
    expect(() => powersIn("app.permissions.request(want); const x = ['internet'];")).toThrow();
    expect(() => powersIn("app.permissions.request(['inter' + 'net'])")).toThrow();
    expect(() => powersIn("app.permissions.request(['camera'])")).toThrow();
    expect(() => powersIn('app.permissions.request(')).toThrow();
    expect(powersIn("if (typeof app.permissions.request === 'function') {}")).toEqual([]);
    expect(powersIn('has("permissions.request") && x')).toEqual([]);
    expect(powersIn('call("permissions.request", ["menu-bar", "notifications"], why)')).toEqual(['notifications', 'menu-bar']);
    expect(() => powersIn(`app.permissions.request(${'€'.repeat(80)}`)).toThrow();
  });
});

describe('icons', () => {
  const NS = 'xmlns="http://www.w3.org/2000/svg"';
  const svg = (body: string) => `<svg ${NS} viewBox="0 0 8 8">${body}</svg>`;

  it('takes plain drawings', () => {
    for (const good of [
      svg('<rect fill="red" width="1" height="1"/>'),
      `<?xml version="1.0" encoding="UTF-8"?>${svg('<title>A &amp; B</title>')}`,
      svg('<defs><linearGradient id="g"><stop offset="0" stop-color="#fff"/></linearGradient></defs><circle r="2" fill="url(#g)"/>'),
      svg('<filter id="s"><feGaussianBlur stdDeviation="2"/></filter><g filter="url(#s)"><path d="M0 0h1"/></g>'),
      `<svg ${NS} xmlns:xlink="http://www.w3.org/1999/xlink"><!-- a note --><path d="M0 0"/></svg>`,
      svg('<image width="8" height="8" href="data:image/png;base64,iVBORw0KGgo="/>'),
      `<svg ${NS} xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="data:image/jpeg;base64,/9j/4AAQ"/></svg>`,
      // The widened allowlist: patterns, filters and their primitives.
      svg('<defs><pattern id="p" width="2" height="2" patternUnits="userSpaceOnUse"><rect width="1" height="1"/></pattern></defs><rect fill="url(#p)"/>'),
      svg('<filter id="f"><feDropShadow dx="1" dy="1" flood-color="#000"/><feOffset in="SourceGraphic"/><feFlood/><feBlend mode="multiply"/><feComposite operator="in"/><feColorMatrix type="saturate" values="0"/><feMerge><feMergeNode in="a"/></feMerge></filter>'),
      // A prefixed SVG namespace is the same drawing.
      '<s:svg xmlns:s="http://www.w3.org/2000/svg"><s:rect/></s:svg>',
      svg('<title><![CDATA[a < b]]></title>'),
      `<?xml version='1.0' encoding='utf-8'?>${svg('')}`,
      svg('<rect fill="rgb(1, 2, 3)" transform="translate(1 2) rotate(45) skewX(3)"/>'),
    ]) {
      expect(iconIsInert(good), good).toBe(true);
    }
  });

  it('refuses anything that runs, loads or links', () => {
    for (const bad of [
      svg('<script>alert(1)</script>'),
      `<svg ${NS} onload="alert(1)"/>`,
      svg('<a href="javascript:alert(1)"><rect/></a>'),
      svg('<a href="&#106;avascript:alert(1)"><rect/></a>'),
      svg('<rect fill="&#x72;ed"/>'),
      svg('<foreignObject><iframe/></foreignObject>'),
      svg('<image href="data:image/svg+xml;base64,AAAA"/>'),
      svg('<image href="data:image/png;base64,AA AA"/>'),
      svg('<image href="https://tracker.example/x.png"/>'),
      svg('<image/>'),
      `<svg ${NS} xmlns:xlink="http://www.w3.org/1999/xlink"><image href="data:image/png;base64,AA" xlink:href="data:image/png;base64,AA"/></svg>`,
      svg('<rect href="data:image/png;base64,AAAA"/>'),
      svg('<filter id="f"><feImage href="data:image/png;base64,AAAA"/></filter>'),
      `<svg ${NS} xmlns:xlink="http://www.w3.org/1999/xlink"><path xlink:href="https://x.example/"/></svg>`,
      svg('<animate attributeName="href" to="javascript:alert(1)"/>'),
      svg('<set attributeName="fill" to="red"/>'),
      svg("<use href='https://tracker.example/x.svg#a'/>"),
      svg('<style>rect { fill: url(https://tracker.example/x) }</style>'),
      svg('<rect style="fill:red"/>'),
      svg('<rect fill="url(https://tracker.example/x)"/>'),
      svg('<rect fill="url(#a) url(x)"/>'),
      svg('<rect fill="url(&quot;https://x.example/&quot;)"/>'),
      svg('<rect ONCLICK="x"/>'),
      svg('<?evil data?><rect/>'),
      '<!DOCTYPE svg [<!ENTITY x "y">]><svg xmlns="http://www.w3.org/2000/svg">&x;</svg>',
      '<svg><rect/></svg>',
      `<g ${NS}><rect/></g>`,
      svg('<rect>'),
      'no svg here',
      // Beyond the app's own cases: what the small parser must not let by.
      svg('<rect xml:base="https://x.example/"/>'),
      svg('<x:rect/>'),
      svg('<rect fill="a" fill="b"/>'),
      `${svg('')}<script/>`,
      `${svg('')}text after`,
      svg('<rect fill="a"x="1"/>'),
      svg('<!-- a -- b -->'),
      `<svg ${NS} xmlns:x="http://www.w3.org/1999/xlink"><rect x:href="data:image/png;base64,AA"/></svg>`,
      // Values: no CSS escapes, only colour, transform and inner url() functions (core plain_value).
      svg('<rect fill="\\75 rl(https://t.example/x)"/>'),
      svg(`<rect mask="image-set('https://t.example/x.png' 1x)"/>`),
      svg('<rect fill="var(--x)"/>'),
      svg('<rect fill="rgb (1,2,3)"/>'),
      // Another encoding, or characters XML doesn't allow, could make a browser read different markup.
      `<?xml version="1.0" encoding="ISO-2022-JP"?>${svg('<desc>\u001b$Bx<![CDATA[\u001b(B<script>alert(1)</script><desc class="]]>"/></desc>')}`,
      `<?xml version="1.0" encoding="UTF-16"?>${svg('')}`,
      svg('<desc>\u001b</desc>'),
      svg('<desc>\uFFFE</desc>'),
      `<svg ${NS}><g xmlns="http://www.w3.org/1999/xhtml"><rect/></g></svg>`,
    ]) {
      expect(iconIsInert(bad), bad).toBe(false);
    }
  });
});

describe('profiles', () => {
  it('takes handles once and keeps the maker within the catalog limit', () => {
    expect(cleanHandle('@Ada_L')).toBe('ada_l');
    for (const bad of ['ab', 'a'.repeat(21), '1ada', 'ada-l', 'ada l', 'admin', 'OpenVaffel', 'åda', '']) expect(cleanHandle(bad), bad).toBeNull();
    expect(cleanName('  Ada   Lovelace ')).toBe('Ada Lovelace');
    expect(cleanName('a‮b')).toBeNull();
    expect(cleanName('x'.repeat(36))).toBeNull();
    // Nothing that passes for OpenVaffel.
    for (const bad of ['openvaffel_team', 'the_vaffel', 'vaffelhq']) expect(cleanHandle(bad), bad).toBeNull();
    for (const bad of ['OpenVaffel', 'Open Vaffel', 'open-vaffel team']) expect(cleanName(bad), bad).toBeNull();
    // Nor what looks like it: digits, Cyrillic and Greek letters, wide forms, accents.
    for (const bad of ['openvaffe1', 'v4ffel', 'vaff3l']) expect(cleanHandle(bad), bad).toBeNull();
    for (const bad of ['OpenVаffel', 'Open Vaffеl', 'ОpenVaffel Team', 'Open ｖａｆｆｅｌ', 'Open Vàffel', 'Open ναffel']) expect(cleanName(bad), bad).toBeNull();
    expect(cleanName('Ada Waffle')).toBe('Ada Waffle');
    expect(cleanHandle('waffles_ada')).toBe('waffles_ada');
    expect(makerOf({ name: 'x'.repeat(35), handle: 'h'.repeat(20) })!.length).toBeLessThanOrEqual(60);
  });
});

describe('big inputs', () => {
  // Each of these took seconds to minutes with the regular expressions before.
  const spaces = ' '.repeat(60_000);
  it('checks icon values in time linear in their size', async () => {
    const big = (v: string) => `<svg xmlns="http://www.w3.org/2000/svg"><rect fill="${v}"/></svg>`;
    expect(await took(() => iconIsInert(big(`url(#a)${spaces}x`)))).toBeLessThan(500);
    expect(await took(() => iconIsInert(big('rgb('.repeat(4000))))).toBeLessThan(500);
    // A value past 16 KiB is refused outright.
    expect(iconIsInert(big('rgb(1,2,3) '.repeat(2000)))).toBe(false);
    expect(iconIsInert(big('rgb(1,2,3) '.repeat(1000)))).toBe(true);
    // Many attributes on one element: refused, and quickly.
    const many = Array.from({ length: 20_000 }, (_, i) => `x${i}="1"`).join(' ');
    expect(await took(() => expect(iconIsInert(`<svg xmlns="http://www.w3.org/2000/svg" ${many}/>`)).toBe(false))).toBeLessThan(500);
    // Many namespaces: refused; a few, with many elements, read in linear time.
    const prefixes = (n: number) => Array.from({ length: n }, (_, i) => `xmlns:p${i}="u${i}"`).join(' ');
    const svg = (decl: string, n: number) => `<svg xmlns="http://www.w3.org/2000/svg" ${decl}>${'<g/>'.repeat(n)}</svg>`;
    expect(iconIsInert(svg(prefixes(9000), 1))).toBe(false);
    // Spread over many elements, fewer each than the attribute limit: still refused.
    const spread = Array.from({ length: 300 }, (_, k) => `<g ${Array.from({ length: 50 }, (_, i) => `xmlns:q${k}_${i}="u"`).join(' ')}>`).join('');
    expect(await took(() => expect(iconIsInert(`<svg xmlns="http://www.w3.org/2000/svg">${spread}${'</g>'.repeat(300)}</svg>`)).toBe(false))).toBeLessThan(500);
    expect(await took(() => expect(iconIsInert(svg(prefixes(15), 60_000))).toBe(true))).toBeLessThan(500);
  });

  it('trims and measures long text in time linear in its size', async () => {
    const long = `a${spaces}b`;
    expect(await took(() => cleanName(long))).toBeLessThan(500);
    expect(await took(() => listingProblem({ ...entry(), description: long }))).toBeLessThan(500);
    expect(await took(() => expect(() => powersIn(`app.permissions.request(["internet" ${spaces} "x"])`)).toThrow())).toBeLessThan(500);
    expect(await took(() => expect(powersIn(`app.permissions.request([${spaces}"internet"${spaces}])`)).toEqual(['internet']))).toBeLessThan(500);
    // Many calls, one list: each list is read once.
    const calls = 'permissions.request(['.repeat(20_000) + ']';
    expect(await took(() => expect(() => powersIn(calls)).toThrow())).toBeLessThan(500);
  });
});

describe('network addresses', () => {
  it('groups an IPv6 address by its /64', () => {
    expect(network64('2001:db8:1:2::1')).toBe('2001:db8:1:2::/64');
    expect(network64('2001:0db8:0001:0002:ffff:0:0:9')).toBe('2001:db8:1:2::/64');
    expect(network64('2001:db8::1')).toBe('2001:db8:0:0::/64');
    expect(network64('::1')).toBe('0:0:0:0::/64');
    expect(network64('fe80::1%en0')).toBe('fe80:0:0:0::/64');
  });
});
