// Whether an app's icon is plain drawing, ported from core `explore.rs`
// (`icon_is_inert`, `ICON_ELEMENTS`, `ICON_ATTRIBUTES`). The icon is served
// from the website, where an SVG opened by itself could run scripts, so it is
// checked against an allowlist, not for known dangers.
//
// Workers have no XML parser, so this file has a small strict one. It accepts
// a subset of XML (anything it doesn't fully understand is refused), so it
// may refuse an icon the app's check would take, never the other way round.

import { trimSpace } from './util';

/** The largest icon, in bytes. */
export const MAX_ICON = 256 * 1024;

/** The longest attribute value, in UTF-16 units (an `image`'s embedded
 *  picture excepted: it is checked by a single linear pattern). */
const MAX_VALUE = 16 * 1024;
/** Namespace declarations in a whole icon, and attributes on one element: far more than any drawing needs. */
const MAX_DECLARATIONS = 16;
const MAX_ATTRIBUTES = 64;

const ICON_ELEMENTS: ReadonlySet<string> = new Set([
  'svg', 'g', 'defs', 'title', 'desc', 'path', 'rect', 'circle', 'ellipse', 'line', 'polyline', 'polygon',
  'linearGradient', 'radialGradient', 'stop', 'clipPath', 'mask', 'pattern', 'filter', 'feGaussianBlur',
  'feDropShadow', 'feOffset', 'feFlood', 'feMerge', 'feMergeNode', 'feBlend', 'feComposite', 'feColorMatrix', 'image',
]);

const ICON_ATTRIBUTES: ReadonlySet<string> = new Set([
  'id', 'class', 'version', 'viewBox', 'preserveAspectRatio', 'width', 'height', 'x', 'y', 'x1', 'y1', 'x2', 'y2',
  'cx', 'cy', 'r', 'rx', 'ry', 'fx', 'fy', 'fr', 'd', 'points', 'pathLength', 'transform', 'opacity', 'fill',
  'fill-opacity', 'fill-rule', 'stroke', 'stroke-width', 'stroke-opacity', 'stroke-linecap', 'stroke-linejoin',
  'stroke-miterlimit', 'stroke-dasharray', 'stroke-dashoffset', 'paint-order', 'vector-effect', 'shape-rendering',
  'color', 'display', 'visibility', 'clip-path', 'clip-rule', 'clipPathUnits', 'mask', 'maskUnits',
  'maskContentUnits', 'offset', 'stop-color', 'stop-opacity', 'gradientUnits', 'gradientTransform', 'spreadMethod',
  'patternUnits', 'patternContentUnits', 'patternTransform', 'filter', 'filterUnits', 'primitiveUnits', 'in', 'in2',
  'result', 'stdDeviation', 'dx', 'dy', 'flood-color', 'flood-opacity', 'mode', 'operator', 'k1', 'k2', 'k3', 'k4',
  'type', 'values', 'color-interpolation-filters',
]);

const SVG_NS = 'http://www.w3.org/2000/svg';
const XLINK_NS = 'http://www.w3.org/1999/xlink';
const XML_NS = 'http://www.w3.org/XML/1998/namespace';
const ENTITIES: Record<string, string> = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'" };

/**
 * Whether `svg` is plain drawing:
 * - well-formed XML; no DOCTYPE and no processing instructions (a leading
 *   `<?xml …?>` declaration is fine); `&` only as one of the five named
 *   entities (no numeric character references anywhere);
 * - the root is `svg`, and every element is in the SVG namespace and in
 *   `ICON_ELEMENTS`;
 * - every attribute is unprefixed and in `ICON_ATTRIBUTES`, except that an
 *   `image` has exactly one `href` or `xlink:href`, whose value is a PNG or
 *   JPEG `data:` address in base64;
 * - values have no `\`, call only `ICON_FUNCTIONS`, and use `url(` only as
 *   exactly `url(#name)`;
 * - only characters XML allows, and UTF-8 (a declaration naming another
 *   encoding is refused, so a browser can't read the bytes differently).
 */
export function iconIsInert(svg: string): boolean {
  if (/&(?!(?:amp|lt|gt|quot|apos);)/.test(svg)) return false;
  if (NOT_XML_CHAR.test(svg)) return false;
  const doc = parse(svg);
  if (!doc) return false;
  const [root] = doc;
  if (!root || root.local !== 'svg') return false;
  return doc.every(elementIsInert);
}

interface Element {
  local: string;
  ns: string | null;
  attrs: { local: string; ns: string | null; value: string }[];
}

function elementIsInert(n: Element): boolean {
  if (n.ns !== SVG_NS || !ICON_ELEMENTS.has(n.local)) return false;
  const image = n.local === 'image';
  const isHref = (a: Element['attrs'][number]) => a.local === 'href' && (a.ns === null || a.ns === XLINK_NS);
  if (image && n.attrs.filter(isHref).length !== 1) return false;
  return n.attrs.every((a) =>
    image && isHref(a)
      ? embeddedPicture(a.value)
      : a.ns === null && ICON_ATTRIBUTES.has(a.local) && a.value.length <= MAX_VALUE && plainValue(a.value),
  );
}

/** Whether an `image`'s address is a PNG or JPEG picture held in the icon. */
function embeddedPicture(href: string): boolean {
  const prefix = ['data:image/png;base64,', 'data:image/jpeg;base64,'].find((p) => href.startsWith(p));
  return prefix !== undefined && /^[A-Za-z0-9+/=]+$/.test(href.slice(prefix.length));
}

/** The functions an attribute value may call: a reference inside the icon, colours, transforms. */
const ICON_FUNCTIONS: ReadonlySet<string> = new Set(['url', 'rgb', 'rgba', 'hsl', 'hsla', 'translate', 'rotate', 'scale', 'matrix', 'skewx', 'skewy']);

/**
 * Whether a value is plain (core `plain_value`): no `\` (no CSS escapes),
 * only `ICON_FUNCTIONS` (the ASCII letters and `-` just before each `(`,
 * ignoring case), and `url(` only as exactly `url(#name)`. Scanned by hand:
 * each `(` looks back only over the letters before it, so this is linear.
 */
function plainValue(value: string): boolean {
  if (value.includes('\\')) return false;
  let url = false;
  for (let i = value.indexOf('('); i !== -1; i = value.indexOf('(', i + 1)) {
    let j = i;
    while (j > 0 && isFunctionChar(value.charCodeAt(j - 1))) j--;
    const name = value.slice(j, i).toLowerCase();
    if (!ICON_FUNCTIONS.has(name)) return false;
    if (name === 'url') url = true;
  }
  if (!url) return true;
  const t = trimSpace(value);
  return t.startsWith('url(#') && t.endsWith(')') && /^[A-Za-z0-9_.-]+$/.test(t.slice(5, -1));
}

/** ASCII letters and `-`: what makes a function's name. */
const isFunctionChar = (c: number): boolean => (c >= 0x41 && c <= 0x5a) || (c >= 0x61 && c <= 0x7a) || c === 0x2d;

/** Anything outside XML 1.0's `Char` (control characters, lone surrogates, U+FFFE/FFFF). */
const NOT_XML_CHAR = /[^\t\n\r\x20-\uD7FF\uE000-\uFFFD\u{10000}-\u{10FFFF}]/u;

const NAME = /^[A-Za-z_][A-Za-z0-9._-]*(?::[A-Za-z_][A-Za-z0-9._-]*)?/;
const SPACE = /^[ \t\r\n]+/;

/**
 * Every element of a small strict XML document, in document order (the root
 * first), with names resolved to namespaces; null if it isn't one this
 * parser fully understands.
 */
function parse(src: string): Element[] | null {
  let s = src;
  const out: Element[] = [];
  const open: { qname: string; scope: Map<string, string> }[] = [];
  let scope = new Map<string, string>([['xml', XML_NS]]);
  let declarations = 0;
  let rootDone = false;
  const skipSpace = () => {
    const m = SPACE.exec(s);
    if (m) s = s.slice(m[0].length);
  };
  // The declaration, only at the very start.
  if (s.startsWith('<?xml')) {
    const end = s.indexOf('?>');
    const decl = end === -1 ? '' : s.slice(0, end);
    if (!/^<\?xml[ \t\r\n]/.test(decl) || decl.includes('<', 1)) return null;
    // UTF-8 or nothing: another encoding would let a browser read the bytes as something else.
    const enc = /encoding[ \t\r\n]*=[ \t\r\n]*["']([^"']*)["']/.exec(decl);
    if (enc ? !/^utf-8$/i.test(enc[1]!) : /encoding/.test(decl)) return null;
    s = s.slice(end + 2);
  }
  while (s.length) {
    if (s.startsWith('<!--')) {
      const end = s.indexOf('-->', 4);
      if (end === -1 || s.slice(4, end).includes('--')) return null;
      s = s.slice(end + 3);
    } else if (s.startsWith('<![CDATA[')) {
      if (!open.length) return null;
      const end = s.indexOf(']]>');
      if (end === -1) return null;
      s = s.slice(end + 3);
    } else if (s.startsWith('<!') || s.startsWith('<?')) {
      return null; // DOCTYPE, other declarations, processing instructions
    } else if (s.startsWith('</')) {
      s = s.slice(2);
      const m = NAME.exec(s);
      const top = open.pop();
      if (!m || !top || m[0] !== top.qname) return null;
      s = s.slice(m[0].length);
      skipSpace();
      if (!s.startsWith('>')) return null;
      s = s.slice(1);
      scope = top.scope;
      if (!open.length) rootDone = true;
    } else if (s.startsWith('<')) {
      if (rootDone) return null;
      s = s.slice(1);
      const m = NAME.exec(s);
      if (!m) return null;
      const qname = m[0];
      s = s.slice(qname.length);
      const raw: { qname: string; value: string }[] = [];
      const seen = new Set<string>();
      for (;;) {
        const hadSpace = SPACE.test(s);
        skipSpace();
        if (s.startsWith('/>') || s.startsWith('>')) break;
        const a = NAME.exec(s);
        if (!a || !hadSpace) return null;
        s = s.slice(a[0].length);
        skipSpace();
        if (!s.startsWith('=')) return null;
        s = s.slice(1);
        skipSpace();
        const q = s[0];
        if (q !== '"' && q !== "'") return null;
        const end = s.indexOf(q, 1);
        if (end === -1) return null;
        const value = s.slice(1, end);
        if (value.includes('<')) return null;
        if (seen.has(a[0]) || seen.size >= MAX_ATTRIBUTES) return null;
        seen.add(a[0]);
        raw.push({ qname: a[0], value: decode(value) });
        s = s.slice(end + 1);
      }
      const selfClosing = s.startsWith('/>');
      s = s.slice(selfClosing ? 2 : 1);
      // Namespace declarations first, then the names they bind. The scope is
      // copied only by an element that declares one, and a drawing needs a
      // few: copying a big scope for every element would be quadratic.
      let inner = scope;
      const declares = raw.filter((r) => r.qname === 'xmlns' || r.qname.startsWith('xmlns:')).length;
      if (declares) {
        declarations += declares;
        if (declarations > MAX_DECLARATIONS) return null;
        inner = new Map(scope);
      }
      const attrs: Element['attrs'] = [];
      const resolved = new Set<string>();
      for (const r of raw) {
        if (r.qname === 'xmlns') inner.set('', r.value);
        else if (r.qname.startsWith('xmlns:')) {
          const prefix = r.qname.slice(6);
          if (r.value === '' || prefix === 'xml' || prefix === 'xmlns') return null;
          inner.set(prefix, r.value);
        }
      }
      for (const r of raw) {
        if (r.qname === 'xmlns' || r.qname.startsWith('xmlns:')) continue;
        const [prefix, local] = split(r.qname);
        const ns = prefix === null ? null : inner.get(prefix);
        if (ns === undefined) return null;
        // The same name in the same namespace twice, through two prefixes.
        const key = `${ns ?? ''} ${local}`;
        if (resolved.has(key)) return null;
        resolved.add(key);
        attrs.push({ local, ns, value: r.value });
      }
      const [prefix, local] = split(qname);
      const ns = inner.get(prefix ?? '');
      if (prefix !== null && ns === undefined) return null;
      out.push({ local, ns: ns || null, attrs });
      if (selfClosing) {
        if (!open.length) rootDone = true;
      } else {
        open.push({ qname, scope });
        scope = inner;
      }
    } else {
      const end = s.indexOf('<');
      const chunk = end === -1 ? s : s.slice(0, end);
      // Outside the root only white space may stand.
      if (!open.length && !/^[ \t\r\n]*$/.test(chunk)) return null;
      s = end === -1 ? '' : s.slice(end);
    }
  }
  return rootDone && !open.length ? out : null;
}

function split(qname: string): [string | null, string] {
  const i = qname.indexOf(':');
  return i === -1 ? [null, qname] : [qname.slice(0, i), qname.slice(i + 1)];
}

/** The five named entities, decoded (the caller has refused any other `&`). */
const decode = (v: string): string => v.replace(/&(amp|lt|gt|quot|apos);/g, (_, n: string) => ENTITIES[n] ?? '');
