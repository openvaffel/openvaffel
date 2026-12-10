// JSON Web Tokens, as far as signing in with Google and Apple needs them,
// with WebCrypto and nothing else:
//
// - `verifyIdToken`: a provider's ID token, RS256 only, checked against the
//   provider's published keys (JWKS), then its issuer, audience, expiry and
//   nonce. Any other `alg` (none, HS256, ES256...) is refused before a key
//   is looked at, so a token can't choose how it is checked.
// - `signEs256`: the short-lived client secret Apple asks for, signed with
//   the .p8 key Apple gives (PKCS#8, P-256).
//
// Keys are cached per isolate for as long as the provider's Cache-Control
// says (an hour to a day), and fetched again early when a token names a key
// not in the cache (a provider rotating its keys), at most once a minute.

import type { Deps } from './env';
import { same } from './util';

const enc = new TextEncoder();
const dec = new TextDecoder();

export function b64url(bytes: ArrayBuffer | Uint8Array): string {
  let s = '';
  for (const b of new Uint8Array(bytes)) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** base64url without padding, strictly; null if it isn't. */
export function unb64url(s: string): Uint8Array | null {
  if (!/^[A-Za-z0-9_-]*$/.test(s) || s.length % 4 === 1) return null;
  try {
    const bin = atob(s.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((s.length + 3) % 4));
    return Uint8Array.from(bin, (c) => c.charCodeAt(0));
  } catch {
    return null;
  }
}

/** The PKCE S256 challenge of `verifier` (RFC 7636): base64url(SHA-256(verifier)). */
export async function s256(verifier: string): Promise<string> {
  return b64url(await crypto.subtle.digest('SHA-256', enc.encode(verifier)));
}

/** `bytes` random bytes, base64url. */
export const randomToken = (bytes = 32): string => b64url(crypto.getRandomValues(new Uint8Array(bytes)));

interface Jwk {
  kty?: string;
  kid?: string;
  alg?: string;
  use?: string;
  n?: string;
  e?: string;
}

interface KeySet {
  keys: Map<string, CryptoKey>;
  fetchedAt: number;
  expiresAt: number;
}

const MIN_KEYS_MS = 3600_000;
const MAX_KEYS_MS = 24 * 3600_000;
/** How soon after a fetch an unknown key may fetch again. */
const REFETCH_MS = 60_000;
/** Clocks differ a little: a token is taken this long past its expiry. */
export const SKEW_S = 60;

const keySets = new Map<string, KeySet>();

/** Forgets cached keys (tests). */
export function forgetKeys(): void {
  keySets.clear();
}

async function fetchKeys(deps: Deps, url: string, now: number): Promise<KeySet | null> {
  const res = await deps.fetch(url, { headers: { accept: 'application/json' } }).catch(() => null);
  if (!res?.ok) return null;
  const body = (await res.json().catch(() => null)) as { keys?: unknown } | null;
  if (!body || !Array.isArray(body.keys)) return null;
  const keys = new Map<string, CryptoKey>();
  for (const k of body.keys as Jwk[]) {
    if (!k || k.kty !== 'RSA' || typeof k.kid !== 'string' || typeof k.n !== 'string' || typeof k.e !== 'string') continue;
    if ((k.alg !== undefined && k.alg !== 'RS256') || (k.use !== undefined && k.use !== 'sig')) continue;
    try {
      keys.set(k.kid, await crypto.subtle.importKey('jwk', { kty: 'RSA', n: k.n, e: k.e, alg: 'RS256', ext: true }, { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' }, false, ['verify']));
    } catch {
      // A key that can't be read is skipped; the others still work.
    }
  }
  const maxAge = Number(/max-age=(\d+)/.exec(res.headers.get('cache-control') ?? '')?.[1] ?? NaN) * 1000;
  const life = Number.isFinite(maxAge) ? Math.min(MAX_KEYS_MS, Math.max(MIN_KEYS_MS, maxAge)) : MIN_KEYS_MS;
  return { keys, fetchedAt: now, expiresAt: now + life };
}

/** The provider's key `kid`, from the cache or fetched. */
async function keyFor(deps: Deps, url: string, kid: string, now: number): Promise<CryptoKey | null> {
  let set = keySets.get(url);
  if (!set || set.expiresAt <= now || (!set.keys.has(kid) && now - set.fetchedAt >= REFETCH_MS)) {
    const fresh = await fetchKeys(deps, url, now);
    // A failed fetch keeps the keys there were.
    if (fresh) keySets.set(url, (set = fresh));
  }
  // Keys kept past twice their longest life after fetches keep failing are not used.
  if (!set || now - set.fetchedAt > 2 * MAX_KEYS_MS) return null;
  return set.keys.get(kid) ?? null;
}

export interface IdClaims {
  iss: string;
  sub: string;
  aud: string | string[];
  exp: number;
  iat?: number;
  nonce?: string;
  email?: string;
  email_verified?: boolean | string;
  /** Google: the Workspace domain the account belongs to. */
  hd?: string;
  azp?: string;
  is_private_email?: boolean | string;
}

export interface Expect {
  jwks: string;
  issuers: string[];
  audience: string;
  nonce: string;
}

export type TokenError = 'malformed' | 'bad_alg' | 'unknown_key' | 'bad_signature' | 'bad_issuer' | 'bad_audience' | 'expired' | 'bad_nonce' | 'no_subject';

/** The token's claims if it is a valid ID token for `expect`, else why not. */
export async function verifyIdToken(deps: Deps, token: unknown, expect: Expect, now: number): Promise<{ ok: true; claims: IdClaims } | { ok: false; error: TokenError }> {
  if (typeof token !== 'string' || token.length > 16_384) return { ok: false, error: 'malformed' };
  const parts = token.split('.');
  if (parts.length !== 3) return { ok: false, error: 'malformed' };
  const [h, p, s] = parts as [string, string, string];
  const headerBytes = unb64url(h);
  const payloadBytes = unb64url(p);
  const sig = unb64url(s);
  if (!headerBytes || !payloadBytes || !sig) return { ok: false, error: 'malformed' };
  let header: Record<string, unknown>;
  let claims: IdClaims;
  try {
    header = JSON.parse(dec.decode(headerBytes));
    claims = JSON.parse(dec.decode(payloadBytes));
  } catch {
    return { ok: false, error: 'malformed' };
  }
  if (!header || typeof header !== 'object' || !claims || typeof claims !== 'object') return { ok: false, error: 'malformed' };
  // Only RS256, and no extension the token says must be understood.
  if (header.alg !== 'RS256' || header.crit !== undefined) return { ok: false, error: 'bad_alg' };
  if (typeof header.kid !== 'string') return { ok: false, error: 'unknown_key' };
  const key = await keyFor(deps, expect.jwks, header.kid, now);
  if (!key) return { ok: false, error: 'unknown_key' };
  const good = await crypto.subtle.verify('RSASSA-PKCS1-v1_5', key, sig, enc.encode(`${h}.${p}`)).catch(() => false);
  if (!good) return { ok: false, error: 'bad_signature' };

  if (typeof claims.iss !== 'string' || !expect.issuers.includes(claims.iss)) return { ok: false, error: 'bad_issuer' };
  const aud = claims.aud;
  const forUs =
    aud === expect.audience ||
    (Array.isArray(aud) && aud.includes(expect.audience) && (aud.length === 1 || claims.azp === expect.audience));
  if (!forUs) return { ok: false, error: 'bad_audience' };
  if (typeof claims.exp !== 'number' || claims.exp + SKEW_S <= now / 1000) return { ok: false, error: 'expired' };
  if (claims.iat !== undefined && (typeof claims.iat !== 'number' || claims.iat - SKEW_S > now / 1000)) return { ok: false, error: 'expired' };
  if (typeof claims.nonce !== 'string' || !same(claims.nonce, expect.nonce)) return { ok: false, error: 'bad_nonce' };
  if (typeof claims.sub !== 'string' || !claims.sub || claims.sub.length > 255) return { ok: false, error: 'no_subject' };
  return { ok: true, claims };
}

/** A PEM (or bare base64) PKCS#8 key as bytes. Secrets set from a shell
 *  sometimes keep `\n` as two characters: those count as line breaks. */
function pemBytes(pem: string): Uint8Array | null {
  const body = pem
    .replace(/\\n/g, '\n')
    .replace(/-----(BEGIN|END) PRIVATE KEY-----/g, '')
    .replace(/\s+/g, '');
  if (!/^[A-Za-z0-9+/]+=*$/.test(body)) return null;
  try {
    return Uint8Array.from(atob(body), (c) => c.charCodeAt(0));
  } catch {
    return null;
  }
}

/** A compact JWS of `claims`, ES256 with the PKCS#8 P-256 key `pem`. */
export async function signEs256(pem: string, kid: string, claims: Record<string, unknown>): Promise<string> {
  const der = pemBytes(pem);
  if (!der) throw new Error('the Apple key is not a PKCS#8 PEM');
  const key = await crypto.subtle.importKey('pkcs8', der, { name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign']);
  const head = b64url(enc.encode(JSON.stringify({ alg: 'ES256', kid, typ: 'JWT' })));
  const body = b64url(enc.encode(JSON.stringify(claims)));
  // WebCrypto signs ECDSA as r||s, which is what JWS wants (not DER).
  const sig = await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, key, enc.encode(`${head}.${body}`));
  return `${head}.${body}.${b64url(sig)}`;
}
