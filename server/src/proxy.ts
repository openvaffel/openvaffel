// OpenVaffel's own model, behind an OpenAI-compatible endpoint the app points
// at like any other: POST /v1/chat/completions, streaming or not. It needs a
// session and builds left. `model` names a tier from MODELS ("openvaffel",
// or Pro's "openvaffel-best"); the provider's model behind it is the
// server's choice. The provider's key stays in the server's settings; the
// provider's own headers and error texts never reach the caller.

import type { Account } from './auth';
import { costOf, hold, holdFor, settle, tiers, tokensIn, type Tier, type Usage } from './credits';
import { isPro } from './paddle';
import { buildIdOf, noteUse } from './stats';
import type { Deps, Env } from './env';
import { dayOf, fail, json, num, readText } from './util';

/** The largest request: a build sends its code along, so this is generous. */
export const MAX_BODY = 4 * 1024 * 1024;

/** Fields passed on to the provider; anything else is dropped (so a caller
 *  can't pick a dearer tier, store data at the provider, or ask for n copies). */
const PASSED = [
  'messages', 'stream', 'temperature', 'top_p', 'stop', 'tools', 'tool_choice', 'parallel_tool_calls',
  'response_format', 'seed', 'presence_penalty', 'frequency_penalty', 'reasoning_effort',
] as const;

export const FREE_CAP = 'Free builds are taken for today. Get OpenVaffel Pro, or use your own key.';
export const FREE_USED = "Today's free build is used. Get OpenVaffel Pro for more each month, or use your own key.";
export const PRO_USED = "This month's Pro builds are used up. Use your own key until they renew.";
export const PRO_ONLY = 'This model comes with OpenVaffel Pro.';

/** The tier a request asks for: the one it names, else the default. */
export function tierFor(env: Env, asked: unknown): Tier | null {
  const all = tiers(env);
  return all.find((t) => t.name === asked) ?? all.find((t) => t.name === env.DEFAULT_TIER) ?? null;
}

export async function chatCompletions(req: Request, env: Env, deps: Deps, account: Account): Promise<Response> {
  const raw = await readText(req, MAX_BODY);
  if (raw === null) return fail(413, 'too_large', 'This request is too large.');
  let asked: Record<string, unknown>;
  try {
    asked = JSON.parse(raw) as Record<string, unknown>;
  } catch {
    return fail(400, 'bad_request', 'The request must be JSON.');
  }
  if (!asked || typeof asked !== 'object' || !Array.isArray(asked.messages) || asked.messages.length === 0)
    return fail(400, 'bad_request', 'The request needs messages.');
  // Text and pictures only: audio and files are priced differently from the tokens metered here.
  const parts = asked.messages.flatMap((m: unknown) => {
    const c = (m as { content?: unknown } | null)?.content;
    return Array.isArray(c) ? c : [];
  });
  if (parts.some((p: unknown) => !['text', 'image_url'].includes(String((p as { type?: unknown } | null)?.type))))
    return fail(400, 'bad_request', 'Only text and pictures can be sent to the model.');

  const now = deps.now();
  const pro = isPro(account, now);
  const tier = tierFor(env, asked.model);
  if (!tier) {
    console.error('no tier for', String(asked.model));
    return fail(503, 'model_unavailable', "OpenVaffel's model isn't available right now. Use your own key meanwhile.");
  }
  if (tier.pro && !pro) return fail(403, 'pro_only', PRO_ONLY);

  const cap = Math.max(1, num(env.MAX_OUTPUT_TOKENS, 16_000));
  const body: Record<string, unknown> = { model: tier.model };
  for (const k of PASSED) if (asked[k] !== undefined) body[k] = asked[k];
  const stream = body.stream === true;
  // Output is capped in whichever field the caller used (newer models take only the second).
  const field = asked.max_completion_tokens !== undefined ? 'max_completion_tokens' : 'max_tokens';
  const wanted = Number(asked[field]);
  const maxOut = Number.isInteger(wanted) && wanted > 0 ? Math.min(wanted, cap) : cap;
  body[field] = maxOut;
  if (stream) body.stream_options = { include_usage: true };

  const bytes = new TextEncoder().encode(raw).length;
  const build = buildIdOf(req);
  // A build already going (the same build id as the account's last call,
  // started within BUILD_MINUTES) may finish past its budget and the free
  // cap. The id is the app's to choose, so the time bound is what keeps a
  // changed app from calling everything one endless build.
  const window = Math.max(1, num(env.BUILD_MINUTES, 60)) * 60_000;
  const continuing = build !== null && build === account.last_build && now - (account.last_build_at ?? 0) < window;
  const held = await hold(env, account, pro, continuing, holdFor(tier, bytes, maxOut), dayOf(now));
  if (!held.ok) {
    if (held.why === 'free_cap') return fail(402, 'free_cap', FREE_CAP);
    return fail(402, 'out_of_credits', pro ? PRO_USED : FREE_USED);
  }
  const h = held.hold;
  await noteUse(env, account.id, build, pro, h.day, now);

  // From here the call runs as background work, so that it is settled even
  // if the caller leaves before the answer starts: the handler only waits
  // for its first outcome.
  const { readable, writable } = new TransformStream<Uint8Array, Uint8Array>();
  let answered!: (r: Response) => void;
  const first = new Promise<Response>((done) => (answered = done));
  deps.waitUntil(
    (async () => {
      const upstream = await deps
        .fetch(`${env.PROVIDER_BASE_URL}/chat/completions`, {
          method: 'POST',
          headers: { authorization: `Bearer ${env.PROVIDER_API_KEY}`, 'content-type': 'application/json' },
          body: JSON.stringify(body),
        })
        .catch(() => null);
      if (!upstream?.ok || !upstream.body) {
        await settle(env, account.id, h, 0);
        console.error('provider failed', upstream?.status ?? 'unreachable');
        // A request the provider refused as malformed is the caller's to fix; anything else is ours.
        if (upstream?.status === 400) return answered(fail(400, 'bad_request', 'The model refused this request.'));
        return answered(fail(502, 'model_unavailable', "OpenVaffel's model didn't answer. Try again in a moment."));
      }

      if (!stream) {
        const answer = (await upstream.json().catch(() => null)) as { usage?: Usage } | null;
        // No usage report: the hold stands (the most the call could have cost).
        await settle(env, account.id, h, answer?.usage ? costOf(tier, answer.usage) : h.microUsd);
        if (!answer) return answered(fail(502, 'model_unavailable', "OpenVaffel's model sent an answer that couldn't be read."));
        return answered(json(answer));
      }

      // The stream is passed on as it comes; its last event carries the
      // usage, and the hold is settled once it ends. Cut short with no
      // usage, the call is charged for what it used, as far as can be told:
      // the input as estimated, and the output that came.
      answered(new Response(readable, { headers: { 'content-type': 'text/event-stream; charset=utf-8', 'cache-control': 'no-store' } }));
      const { usage, outputBytes } = await relay(upstream.body, writable);
      await settle(env, account.id, h, costOf(tier, usage ?? { prompt_tokens: tokensIn(bytes), completion_tokens: tokensIn(outputBytes) }));
    })().catch((e: unknown) => {
      // Something of ours failed (the database): the hold stands, and the caller hears it.
      console.error('model call failed', e instanceof Error ? e.message : String(e));
      answered(fail(500, 'server_error', 'Something went wrong on our side. Try again in a moment.'));
    }),
  );
  return first;
}

/** How long a stream the caller left is still read, for its usage report. */
export const DRAIN_MS = 20_000;

/**
 * Copies a server-sent event stream to the caller. Returns the usage it
 * reported (null if none came) and how many bytes of output it carried
 * (text, reasoning and tool arguments), for when there is no report.
 *
 * If the caller goes, the rest of the stream is still read (for at most
 * DRAIN_MS) without being passed on, so its usage report at the end says
 * exactly what the call cost (README: draining or cancelling).
 */
export async function relay(from: ReadableStream<Uint8Array>, to: WritableStream<Uint8Array>, drainMs = DRAIN_MS): Promise<{ usage: Usage | null; outputBytes: number }> {
  const reader = from.getReader();
  const writer = to.getWriter();
  const decoder = new TextDecoder();
  const encoder = new TextEncoder();
  let usage: Usage | null = null;
  let outputBytes = 0;
  let pending = '';
  const scan = (line: string) => {
    if (!line.startsWith('data:')) return;
    const data = line.slice(5).trim();
    if (!data.startsWith('{')) return;
    try {
      const event = JSON.parse(data) as { usage?: Usage | null; choices?: { delta?: Record<string, unknown> }[] };
      if (event.usage) usage = event.usage;
      for (const c of event.choices ?? []) {
        const d = c?.delta ?? {};
        const calls = Array.isArray(d.tool_calls) ? d.tool_calls : [];
        for (const t of [d.content, d.reasoning_content, d.reasoning, ...calls.map((x) => (x as { function?: { arguments?: unknown } })?.function?.arguments)])
          if (typeof t === 'string') outputBytes += encoder.encode(t).length;
      }
    } catch {
      // Not ours to judge: passed on as it came.
    }
  };
  // Once the caller is gone: resolves when the drain's time is up.
  let timeUp: Promise<'time up'> | null = null;
  try {
    for (;;) {
      const next = await (timeUp ? Promise.race([reader.read(), timeUp]) : reader.read());
      if (next === 'time up') throw new Error('drain took too long');
      const { done, value } = next;
      if (done) break;
      pending += decoder.decode(value, { stream: true });
      const lines = pending.split('\n');
      pending = lines.pop() ?? '';
      lines.forEach(scan);
      if (!timeUp) {
        try {
          await writer.write(value);
        } catch {
          timeUp = new Promise((done) => setTimeout(() => done('time up'), drainMs));
        }
      }
    }
    scan(pending);
    if (!timeUp) await writer.close();
  } catch {
    // The provider broke off, or the drain ran out of time: stop both.
    await reader.cancel().catch(() => {});
    await writer.abort().catch(() => {});
  }
  return { usage, outputBytes };
}

/** GET /v1/models: the tiers this account may use, by the names the app sends. */
export const models = (env: Env, account: Account, now: number): Response =>
  json({
    object: 'list',
    data: tiers(env)
      .filter((t) => !t.pro || isPro(account, now))
      .map((t) => ({ id: t.name, object: 'model', owned_by: 'openvaffel' })),
  });
