// The outside world standing in for tests: the provider, Loops and Paddle
// answer from here (a real request would fail: the network is shut in
// setup.ts), the clock is set by hand, and background work is awaited.

import { env as bound } from 'cloudflare:test';
import type { Deps, Env } from '../src/env';
import { handle } from '../src/handler';
import { crc32 } from '../src/zip';

export const ENV: Env = {
  ...(bound as unknown as Env),
  HASH_SECRET: 'test-hash-secret',
  PROVIDER_API_KEY: 'sk-provider-secret',
  LOOPS_API_KEY: 'loops-key',
  LOOPS_CODE_ID: 'tx_code',
  PADDLE_API_KEY: 'paddle-key',
  PADDLE_WEBHOOK_SECRET: 'whsec',
  PADDLE_API_URL: 'https://paddle.test',
  PADDLE_PRO_PRICE_ID: 'pri_pro',
  PROVIDER_BASE_URL: 'https://provider.test/v1',
  PUBLIC_BASE: 'https://site.test',
  ADMIN_HANDLES: 'boss',
  DEV_LOG_CODES: '0',
  MODELS: JSON.stringify({
    openvaffel: { model: 'mid-1', input: 1, cached_input: 0.1, output: 4, pro: false },
    'openvaffel-best': { model: 'best-1', input: 5, cached_input: 0.5, output: 20, pro: true },
  }),
  DEFAULT_TIER: 'openvaffel',
  BUILD_USD: '0.18',
  MAX_OUTPUT_TOKENS: '1000',
  STARTER_USD: '0.6',
  DAILY_FREE_USD: '0.2',
  PRO_BUILDS: '30',
  PRO_BEST_BUILDS: '5',
  BUILD_MAX_USD_BEST: '6',
  BUILD_MAX_USD_STANDARD: '0.6',
  PRO_MONTHLY_MAX_USD: '14',
  OVERDRAFT_USD: '0.3',
  BUILD_MINUTES: '60',
  BUILD_RESERVE_MINUTES: '1',
  BUILD_RESERVE_USD_BEST: '3.5',
  BUILD_RESERVE_USD_STANDARD: '0.25',
  CALLS_AT_ONCE: '2',
  FREE_CAP_USD: '50',
  // Credits off unless a test turns them on (the deploy's own wrangler.toml may set them).
  CREDIT_USD: '',
  FREE_CARRY_MAX_USD: '',
  PRO_CARRY_MAX_USD: '',
  START_MIN_USD: '',
  BUILD_USD_BEST: '',
};

export const NOON = Date.parse('2026-12-10T12:00:00Z');

export interface Reply {
  status?: number;
  /** A JSON answer, or the events of a stream. */
  json?: unknown;
  events?: unknown[];
  /** The stream breaks off after its events. */
  breaks?: boolean;
  /** The provider answers only once this settles. */
  gate?: Promise<unknown>;
  /** Each stream event comes this many milliseconds after the one before (the clock moves). */
  stepMs?: number;
  /** The stream's events from the fourth on come only once this settles. */
  pause?: Promise<unknown>;
}

export function world(over: Partial<Env> = {}) {
  const e: Env = { ...ENV, ...over };
  const mail: { email: string; code: string }[] = [];
  const sent: { url: string; body: any; auth: string | null }[] = [];
  const background: Promise<unknown>[] = [];
  const t = { now: NOON };
  let reply: Reply = { json: { choices: [], usage: { prompt_tokens: 0, completion_tokens: 0 } } };
  let mailWorks = true;
  /** More stand-ins, by exact URL (the providers' token and key endpoints). */
  const routes = new Map<string, (init: RequestInit | undefined) => Response | Promise<Response>>();

  const fetcher = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    let body: any = null;
    if (init?.body) {
      // JSON, or (a token endpoint's form) the text as it is.
      try {
        body = JSON.parse(String(init.body));
      } catch {
        body = String(init.body);
      }
    }
    const auth = new Headers(init?.headers).get('authorization');
    sent.push({ url, body, auth });
    if (url === 'https://app.loops.so/api/v1/transactional') {
      if (!mailWorks) return new Response('down', { status: 500 });
      mail.push({ email: body.email, code: body.dataVariables.code });
      return Response.json({ success: true });
    }
    if (url === 'https://paddle.test/transactions') return Response.json({ data: { id: 'txn_1', checkout: { url: 'https://pay.test/?_ptxn=txn_1' } } }, { status: 201 });
    if (url === 'https://provider.test/v1/chat/completions') {
      const now = reply;
      if (now.gate) await now.gate;
      if (reply.status && reply.status !== 200) return new Response('{"error":"provider secret detail sk-xyz"}', { status: reply.status });
      if (reply.events) {
        const enc = new TextEncoder();
        const events = reply.events;
        const breaks = reply.breaks;
        const step = reply.stepMs ?? 0;
        const pause = reply.pause;
        // One event per pull, so a caller can leave half-way.
        let i = 0;
        const stream = new ReadableStream<Uint8Array>({
          async pull(c) {
            if (pause && i === 3) await pause;
            t.now += step;
            if (i < events.length) {
              const e = events[i++];
              // A string is sent as it is (raw lines); anything else as a data event.
              c.enqueue(enc.encode(typeof e === 'string' ? e : `data: ${JSON.stringify(e)}\n\n`));
            }
            else if (breaks) c.error(new Error('cut'));
            else {
              c.enqueue(enc.encode('data: [DONE]\n\n'));
              c.close();
            }
          },
        }, { highWaterMark: 0 });
        return new Response(stream, { headers: { 'content-type': 'text/event-stream', 'x-provider-secret': 'no' } });
      }
      return Response.json(reply.json, { headers: { 'x-provider-secret': 'no' } });
    }
    const route = routes.get(url);
    if (route) return route(init);
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;

  const deps: Deps = { fetch: fetcher, now: () => t.now, waitUntil: (p) => void background.push(p) };

  /** A request to the server, as `ip` (default 192.0.2.1). */
  async function call(method: string, path: string, o: { body?: unknown; token?: string; ip?: string; headers?: Record<string, string>; raw?: BodyInit } = {}) {
    const headers = new Headers(o.headers);
    headers.set('cf-connecting-ip', o.ip ?? '192.0.2.1');
    if (o.token) headers.set('authorization', `Bearer ${o.token}`);
    let body: BodyInit | undefined = o.raw;
    if (o.body !== undefined) {
      headers.set('content-type', 'application/json');
      body = JSON.stringify(o.body);
    }
    const res = await handle(new Request(`https://account.test${path}`, { method, headers, body }), e, deps);
    return res;
  }

  /** Signed in as `email` (a new account the first time): its session token. */
  async function signIn(email: string, ip?: string): Promise<string> {
    const start = await call('POST', '/v1/auth/start', { body: { email }, ip });
    if (start.status !== 200) throw new Error(`start ${start.status} ${await start.text()}`);
    const code = mail.filter((m) => m.email === email.toLowerCase()).at(-1)!.code;
    const res = await call('POST', '/v1/auth/verify', { body: { email, code }, ip });
    if (res.status !== 200) throw new Error(`verify ${res.status} ${await res.text()}`);
    return ((await res.json()) as { session: string }).session;
  }

  /** Signed in with a profile set. */
  async function maker(handle: string): Promise<string> {
    const token = await signIn(`${handle}@example.com`);
    const res = await call('PUT', '/v1/profile', { token, body: { name: handle.toUpperCase(), handle } });
    if (res.status !== 200) throw new Error(`profile ${res.status} ${await res.text()}`);
    return token;
  }

  return {
    env: e,
    deps,
    mail,
    sent,
    t,
    call,
    signIn,
    maker,
    reply: (r: Reply) => void (reply = r),
    route: (url: string, f: (init: RequestInit | undefined) => Response | Promise<Response>) => void routes.set(url, f),
    mailDown: () => void (mailWorks = false),
    settled: async () => {
      while (background.length) await background.shift();
    },
  };
}

export type World = ReturnType<typeof world>;

export interface ZipOptions {
  stored?: boolean;
  mode?: number;
  sizeLie?: number;
  /** General-purpose flags for every entry (bit 11: names are UTF-8). */
  flags?: number;
  /** Changes to an entry's headers after they are written: (central, local, index). */
  patch?: (central: DataView, local: DataView, i: number) => void;
}

/** A zip of `files` (name to bytes, or a list of pairs, so a name can come
 *  twice; a name ending in / is a folder), deflated. */
export async function zip(files: Record<string, string | Uint8Array> | [string, string | Uint8Array][], o: ZipOptions = {}): Promise<Uint8Array> {
  const enc = new TextEncoder();
  const locals: Uint8Array[] = [];
  const centrals: Uint8Array[] = [];
  let offset = 0;
  let i = 0;
  for (const [name, content] of Array.isArray(files) ? files : Object.entries(files)) {
    const data = typeof content === 'string' ? enc.encode(content) : content;
    const nameBytes = enc.encode(name);
    const method = o.stored || name.endsWith('/') ? 0 : 8;
    const packed = method === 0 ? data : new Uint8Array(await new Response(new Blob([data]).stream().pipeThrough(new CompressionStream('deflate-raw'))).arrayBuffer());
    const crc = crc32(data);
    const size = data.length + (o.sizeLie ?? 0);
    const local = new DataView(new ArrayBuffer(30));
    local.setUint32(0, 0x04034b50, true);
    local.setUint16(4, 20, true);
    local.setUint16(6, o.flags ?? 0, true);
    local.setUint16(8, method, true);
    local.setUint32(14, crc, true);
    local.setUint32(18, packed.length, true);
    local.setUint32(22, size, true);
    local.setUint16(26, nameBytes.length, true);
    const central = new DataView(new ArrayBuffer(46));
    central.setUint32(0, 0x02014b50, true);
    central.setUint16(4, (3 << 8) | 20, true);
    central.setUint16(6, 20, true);
    central.setUint16(8, o.flags ?? 0, true);
    central.setUint16(10, method, true);
    central.setUint32(16, crc, true);
    central.setUint32(20, packed.length, true);
    central.setUint32(24, size, true);
    central.setUint16(28, nameBytes.length, true);
    const mode = o.mode ?? (name.endsWith('/') ? 0o40755 : 0o100644);
    central.setUint32(38, (mode << 16) >>> 0, true);
    central.setUint32(42, offset, true);
    o.patch?.(central, local, i++);
    const l = concat([new Uint8Array(local.buffer), nameBytes, packed]);
    locals.push(l);
    centrals.push(concat([new Uint8Array(central.buffer), nameBytes]));
    offset += l.length;
  }
  const cd = concat(centrals);
  const end = new DataView(new ArrayBuffer(22));
  end.setUint32(0, 0x06054b50, true);
  end.setUint16(8, centrals.length, true);
  end.setUint16(10, centrals.length, true);
  end.setUint32(12, cd.length, true);
  end.setUint32(16, offset, true);
  return concat([...locals, cd, new Uint8Array(end.buffer)]);
}

export function concat(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

export const ICON = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="gold"/></svg>';
export const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0]);

/** A good app file: a page asking for the internet, and an icon. */
export const app = (extra: Record<string, string> = {}) =>
  zip({
    'app/': '',
    'app/index.html': '<script>app.permissions.request(["internet"], "weather")</script>',
    'icon.svg': ICON,
    'vaffel.json': '{"format":1,"name":"Tide"}',
    ...extra,
  });

export async function sha(b: Uint8Array): Promise<string> {
  return [...new Uint8Array(await crypto.subtle.digest('SHA-256', b))].map((x) => x.toString(16).padStart(2, '0')).join('');
}

/** The multipart form for publishing `file` as `id`. */
export async function publishForm(id: string, file: Uint8Array, over: Record<string, string | Blob | null> = {}): Promise<FormData> {
  const f = new FormData();
  const fields: Record<string, string | Blob | null> = {
    id,
    name: 'Tide Clock',
    tagline: 'When the sea comes in.',
    description: 'Shows the tides.',
    category: 'Weather',
    licence: 'MIT',
    sha256: await sha(file),
    file: new File([file], 'tide.vaffel'),
    screenshot: new File([PNG], 'shot.png'),
    ...over,
  };
  for (const [k, v] of Object.entries(fields)) if (v !== null) f.set(k, v);
  return f;
}
