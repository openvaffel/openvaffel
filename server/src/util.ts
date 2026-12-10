// Small helpers used everywhere: hashing, random tokens, comparing secrets,
// and the JSON answers every route gives.

const enc = new TextEncoder();
/** UTF-8, refusing anything that isn't (no replacement characters). */
export const strictUtf8 = () => new TextDecoder('utf-8', { fatal: true, ignoreBOM: false });

export const HOUR_MS = 3600_000;
export const DAY_MS = 24 * HOUR_MS;

export function hex(bytes: ArrayBuffer | Uint8Array): string {
  return [...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

export async function sha256(data: string | ArrayBuffer | Uint8Array): Promise<string> {
  return hex(await crypto.subtle.digest('SHA-256', typeof data === 'string' ? enc.encode(data) : data));
}

/** HMAC-SHA256 with the server's secret: for what is kept only as a keyed hash
 *  (sign-in codes, network addresses), so a copied table reveals nothing. */
export async function hmac(secret: string, text: string): Promise<string> {
  const key = await crypto.subtle.importKey('raw', enc.encode(secret), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  return hex(await crypto.subtle.sign('HMAC', key, enc.encode(text)));
}

/** `bytes` random bytes as hex. */
export function randomHex(bytes: number): string {
  return hex(crypto.getRandomValues(new Uint8Array(bytes)));
}

/** Compared without stopping at the first difference. */
export function same(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let d = 0;
  for (let i = 0; i < a.length; i++) d |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return d === 0;
}

/** The day of `ms`, YYYY-MM-DD in UTC. */
export const dayOf = (ms: number): string => new Date(ms).toISOString().slice(0, 10);

export const json = (body: unknown, status = 200, headers: HeadersInit = {}): Response =>
  Response.json(body, { status, headers });

/** An error the app can show: `code` for the app to act on, `message` for people.
 *  Shaped like OpenAI's errors, so the model endpoint and the rest agree. */
export const fail = (status: number, code: string, message: string): Response =>
  json({ error: { code, message, type: code } }, status);

/** A request (or response) body as a JSON object, at most `max` bytes; null if it isn't. */
export async function readJson(req: Request | Response, max = 64 << 10): Promise<Record<string, unknown> | null> {
  const text = await readText(req, max);
  if (text === null) return null;
  try {
    const v: unknown = JSON.parse(text);
    return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

/** A request body as text, at most `max` bytes; null if longer (or not UTF-8). */
export async function readText(req: Request | Response, max: number): Promise<string | null> {
  const bytes = await readBytes(req, max);
  if (!bytes) return null;
  try {
    return strictUtf8().decode(bytes);
  } catch {
    return null;
  }
}

/**
 * A request body, at most `max` bytes; null if longer. Read as it streams
 * in and given up the moment it passes `max`, whatever Content-Length says
 * (or if it says nothing), so a big body is never held whole.
 */
async function readBytes(req: Request | Response, max: number): Promise<Uint8Array | null> {
  if (Number(req.headers.get('content-length') ?? '0') > max) return null;
  if (!req.body) return new Uint8Array();
  const parts: Uint8Array[] = [];
  let size = 0;
  for await (const part of capped(req.body, max)) {
    if (part === null) return null;
    parts.push(part);
    size += part.length;
  }
  const out = new Uint8Array(size);
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

/** The chunks of `body`, then null (and the rest cancelled) if it passes `max` bytes. */
async function* capped(body: ReadableStream<Uint8Array>, max: number): AsyncGenerator<Uint8Array | null> {
  const reader = body.getReader();
  let size = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) return;
      size += value.length;
      if (size > max) {
        yield null;
        return;
      }
      yield value;
    }
  } finally {
    await reader.cancel().catch(() => {});
  }
}

/** `body` passed on as it streams, erroring (and calling `over`) the moment
 *  it passes `max` bytes: for a parser (formData) never to be handed more. */
export function cappedStream(body: ReadableStream<Uint8Array>, max: number, over: () => void): ReadableStream<Uint8Array> {
  const it = capped(body, max);
  return new ReadableStream<Uint8Array>({
    async pull(c) {
      const { done, value } = await it.next();
      if (done) c.close();
      else if (value === null) {
        over();
        c.error(new Error('too large'));
      } else c.enqueue(value);
    },
    async cancel() {
      await it.return(undefined);
    },
  });
}

/** Whether `cp` is Unicode White_Space (what Rust's `char::is_whitespace` means). */
function isWhiteSpace(cp: number): boolean {
  return (
    (cp >= 0x09 && cp <= 0x0d) || cp === 0x20 || cp === 0x85 || cp === 0xa0 || cp === 0x1680 ||
    (cp >= 0x2000 && cp <= 0x200a) || cp === 0x2028 || cp === 0x2029 || cp === 0x202f || cp === 0x205f || cp === 0x3000
  );
}

/** Rust's `str::trim`: Unicode white space off both ends, by hand (a
 *  regex for the end is quadratic on long runs of white space). White
 *  space is all in the Basic Multilingual Plane, so UTF-16 units do. */
export function trimSpace(s: string): string {
  let a = 0;
  let b = s.length;
  while (a < b && isWhiteSpace(s.charCodeAt(a))) a++;
  while (b > a && isWhiteSpace(s.charCodeAt(b - 1))) b--;
  return a === 0 && b === s.length ? s : s.slice(a, b);
}

/** Rust's `str::trim_start`. */
export function trimStart(s: string): string {
  let a = 0;
  while (a < s.length && isWhiteSpace(s.charCodeAt(a))) a++;
  return a === 0 ? s : s.slice(a);
}

/** A setting from the environment as a number, or `fallback` when unset or not one. */
export function num(v: string | undefined, fallback: number): number {
  const n = Number(v);
  return v !== undefined && v.trim() !== '' && Number.isFinite(n) ? n : fallback;
}
