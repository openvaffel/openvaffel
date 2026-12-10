// Small helpers used everywhere: hashing, random tokens, comparing secrets,
// and the JSON answers every route gives.

const enc = new TextEncoder();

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

/** A request body as JSON, at most `max` bytes; null if it isn't. */
export async function readJson(req: Request, max = 64 << 10): Promise<Record<string, unknown> | null> {
  const text = await readText(req, max);
  if (text === null) return null;
  try {
    const v: unknown = JSON.parse(text);
    return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

/** A request body as text, at most `max` bytes; null if longer. */
export async function readText(req: Request, max: number): Promise<string | null> {
  const declared = Number(req.headers.get('content-length') ?? '0');
  if (declared > max) return null;
  const buf = await req.arrayBuffer();
  return buf.byteLength > max ? null : new TextDecoder().decode(buf);
}

/** A setting from the environment as a number, or `fallback` when unset or not one. */
export function num(v: string | undefined, fallback: number): number {
  const n = Number(v);
  return v !== undefined && v.trim() !== '' && Number.isFinite(n) ? n : fallback;
}
