// OpenVaffel's own model, behind an OpenAI-compatible endpoint the app points
// at like any other: POST /v1/chat/completions, streaming or not. It needs a
// session and a budget, or for Pro a build (credits.ts). `model` names a
// tier from MODELS ("openvaffel", or Pro's "openvaffel-best"; once a
// period's best builds are used, Pro's builds run on the standard tier, and
// the answer names the tier that answered); the provider's model behind it
// is the server's choice. The provider's key stays in the server's settings;
// the provider's headers, error texts and own fields never reach the caller:
// answers and stream events are rebuilt with only the fields OpenAI's format
// has (and the reasoning text the app shows).

import type { Account } from './auth';
import {
  buildCeiling, claimBuild, claimSlot, costOf, creditMicro, hold, holdFor, holdPro, likelyInput, mostOutput, releaseBuild, releaseSlot, settle, standardTier, tiers,
  type Hold, type Sent, type Tier, type Usage,
} from './credits';
import type { Deps, Env } from './env';
import { isPro } from './paddle';
import { buildIdOf, noteUse } from './stats';
import { dayOf, fail, json, num, randomHex, readJson, readText } from './util';

/** The largest request: a build sends its code and screenshots along, so this is generous. */
const MAX_BODY = 4 * 1024 * 1024;
/** The largest answer that isn't streamed, and the longest line of a stream. */
const MAX_ANSWER = 4 * 1024 * 1024;
/** Pictures a request may carry: a build's checks add screenshots as it goes. */
const MAX_IMAGES = 32;

/** Fields passed on to the provider as they came (after the checks in
 *  `problemWith`); anything else is dropped, so a caller can't pick a dearer
 *  tier, store data at the provider, or ask for n copies. */
const PASSED = [
  'messages', 'stream', 'temperature', 'top_p', 'stop', 'tools', 'tool_choice', 'parallel_tool_calls',
  'response_format', 'seed', 'presence_penalty', 'frequency_penalty', 'reasoning_effort',
] as const;

export const FREE_CAP = 'Free builds are taken for today. Get OpenVaffel Pro, or use your own key.';
export const FREE_USED = 'No credits left. More come tomorrow, or get OpenVaffel Pro for 100 a month, or use your own key.';
export const PRO_USED = 'No Pro credits left. More come when your month renews; use your own key until then.';
/** The month's cost backstop reached: builds come back with the next period (`date`, its start), or, when Pro is set to end, don't. */
export const proBudgetUsed = (date: string | null): string =>
  date ? `This month's Pro budget is used up. Builds come back on ${date}.` : "This month's Pro budget is used up.";
/** A new build waits for what builds just run are kept: free again within minutes. */
export const PRO_BUSY = 'Too many builds at once. Try again in a few minutes.';
export const PRO_ONLY = 'This model comes with OpenVaffel Pro.';
export const BUILD_LIMIT = 'This build has used all one build may. Start a new one to carry on.';
export const TOO_LARGE_FOR_BUILD = 'This request is too large for one build. Make it smaller, or use your own key.';
export const BUSY = 'OpenVaffel is still answering your other requests. Try again when one is done.';
const STOPPED = "OpenVaffel's model stopped answering. Try again in a moment.";

/** A day for people, e.g. "January 9" (UTC), or null. */
export const dateOf = (ms: number | null): string | null =>
  ms === null ? null : new Date(ms).toLocaleDateString('en-US', { month: 'long', day: 'numeric', timeZone: 'UTC' });

/** When Pro's builds come back, for people: the paid period's end, unless Pro is set to end or that has passed. */
const comesBack = (a: Account, now: number): string | null =>
  a.cancels_at === null && a.pro_until !== null && a.pro_until > now ? dateOf(a.pro_until) : null;

/** The tier a request asks for: the one it names, else the default. */
function tierFor(all: Tier[], env: Env, asked: unknown): Tier | null {
  return all.find((t) => t.name === asked) ?? all.find((t) => t.name === env.DEFAULT_TIER) ?? null;
}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
const onlyKeys = (o: Record<string, unknown>, keys: string[]) => Object.keys(o).every((k) => keys.includes(k));
const PICTURE = /^data:image\/(?:png|jpeg|gif|webp);base64,[A-Za-z0-9+/=]*$/;

/**
 * What is wrong with a request, to tell the caller; or what it sends, for
 * the hold. Text and pictures only (audio and files are priced differently
 * from the tokens metered here), pictures only held in the request (the
 * provider fetches nothing), and tools only functions described by a JSON
 * schema (a provider's own tools, like web search, cost on their own).
 */
function problemWith(asked: Record<string, unknown>, rawBytes: number): string | Sent {
  if (!Array.isArray(asked.messages) || asked.messages.length === 0) return 'The request needs messages.';
  if (asked.stream !== undefined && typeof asked.stream !== 'boolean') return 'stream must be true or false.';
  let pictureBytes = 0;
  let images = 0;
  for (const m of asked.messages as unknown[]) {
    if (!isObject(m)) return 'Each message must be an object.';
    if (!Array.isArray(m.content)) continue;
    for (const p of m.content as unknown[]) {
      if (!isObject(p) || (p.type !== 'text' && p.type !== 'image_url')) return 'Only text and pictures can be sent to the model.';
      if (p.type === 'text') continue;
      const url = isObject(p.image_url) ? p.image_url.url : undefined;
      if (typeof url !== 'string' || !PICTURE.test(url)) return 'Pictures must be sent in the request, as PNG, JPEG, GIF or WebP data: addresses.';
      pictureBytes += url.length;
      images++;
    }
  }
  if (images > MAX_IMAGES) return `A request may carry at most ${MAX_IMAGES} pictures.`;
  if (asked.tools !== undefined) {
    if (!Array.isArray(asked.tools)) return 'tools must be a list.';
    for (const t of asked.tools as unknown[]) {
      const f = isObject(t) ? t.function : undefined;
      if (!isObject(t) || t.type !== 'function' || !onlyKeys(t, ['type', 'function']) || !isObject(f))
        return 'Only function tools can be used with OpenVaffel\'s model.';
      if (!onlyKeys(f, ['name', 'description', 'parameters', 'strict']) || typeof f.name !== 'string' || !/^[A-Za-z0-9_-]{1,64}$/.test(f.name))
        return 'A tool needs a name of letters, digits, _ and -, and only a description and parameters besides.';
      if ((f.description !== undefined && typeof f.description !== 'string') || (f.parameters !== undefined && !isObject(f.parameters)))
        return "A tool's description must be text, and its parameters a JSON schema object.";
    }
  }
  const choice = asked.tool_choice;
  if (
    choice !== undefined &&
    !['auto', 'none', 'required'].includes(choice as string) &&
    !(isObject(choice) && choice.type === 'function' && isObject(choice.function) && typeof choice.function.name === 'string')
  )
    return 'tool_choice must be auto, none, required, or a function by name.';
  return { textBytes: rawBytes - pictureBytes, messages: asked.messages.length, images };
}

/** A message as passed on: only the fields OpenAI's format has for it, so
 *  nothing priced differently from what is metered (a provider's cache
 *  writes, audio) rides along inside one. */
function messageSent(m: Record<string, unknown>): Record<string, unknown> {
  const content = Array.isArray(m.content)
    ? (m.content as Record<string, unknown>[]).map((p) =>
        p.type === 'text'
          ? { type: 'text', text: p.text }
          : defined({ type: 'image_url', image_url: defined({ url: (p.image_url as Record<string, unknown>).url, detail: str((p.image_url as Record<string, unknown>).detail) }) }),
      )
    : m.content;
  const calls = Array.isArray(m.tool_calls)
    ? m.tool_calls.filter(isObject).map((c) => {
        const f = isObject(c.function) ? c.function : {};
        return defined({ id: c.id, type: c.type, function: defined({ name: f.name, arguments: f.arguments }) });
      })
    : undefined;
  return defined({ role: m.role, content, name: m.name, tool_calls: calls, tool_call_id: m.tool_call_id });
}

export async function chatCompletions(req: Request, env: Env, deps: Deps, account: Account): Promise<Response> {
  const raw = await readText(req, MAX_BODY);
  if (raw === null) return fail(413, 'too_large', 'This request is too large.');
  let asked: unknown;
  try {
    asked = JSON.parse(raw);
  } catch {
    return fail(400, 'bad_request', 'The request must be JSON.');
  }
  if (!isObject(asked)) return fail(400, 'bad_request', 'The request must be a JSON object.');
  const sent = problemWith(asked, new TextEncoder().encode(raw).length);
  if (typeof sent === 'string') return fail(400, 'bad_request', sent);

  const now = deps.now();
  const pro = isPro(account, now);
  const all = tiers(env);
  const asks = tierFor(all, env, asked.model);
  const standard = standardTier(all, env);
  if (!asks || !standard) {
    console.error('no tier: check MODELS and DEFAULT_TIER');
    return fail(503, 'model_unavailable', "OpenVaffel's model isn't available right now. Use your own key meanwhile.");
  }
  if (asks.pro && !pro) return fail(403, 'pro_only', PRO_ONLY);

  const cap = Math.max(1, num(env.MAX_OUTPUT_TOKENS, 16_000));
  // Output is capped in whichever field the caller used (newer models take only the second).
  const field = asked.max_completion_tokens !== undefined ? 'max_completion_tokens' : 'max_tokens';
  const wanted = Number(asked[field]);
  const maxOut = Number.isInteger(wanted) && wanted > 0 ? Math.min(wanted, cap) : cap;

  // At most CALLS_AT_ONCE calls at once per account; the slot is given back
  // on every way out below, once the provider's answer has ended (not when
  // the caller stops listening: a stream the caller left is still running).
  const slot = randomHex(12);
  if (!(await claimSlot(env, account.id, slot, now))) return fail(429, 'busy', BUSY);
  let slotHeld = true;
  const freeSlot = async () => {
    if (!slotHeld) return;
    slotHeld = false;
    await releaseSlot(env, slot).catch(() => {});
  };

  let h: Hold | undefined;
  // The tier that answers: the one asked for, except for a Pro build that
  // didn't get the best tier (its period's best builds were used).
  let tier = asks;
  const build = buildIdOf(req);
  // A Pro build this call claimed, given back if the call never runs.
  let claimed: { id: string; best: boolean } | null = null;
  try {
    if (pro) {
      // A call with no build id is a build of its own: every call counts.
      const id = build ?? `call-${slot}`;
      const claim = await claimBuild(env, account, id, asks.pro, now);
      if (!claim.ok) {
        await freeSlot();
        if (claim.why === 'budget') return fail(402, 'pro_budget_used', proBudgetUsed(comesBack(account, now)));
        if (claim.why === 'busy') return fail(429, 'pro_busy', PRO_BUSY);
        return fail(402, 'out_of_credits', PRO_USED);
      }
      if (claim.fresh) claimed = { id, best: claim.best };
      if (asks.pro && !claim.best) tier = standard;
      const most = holdFor(tier, sent, maxOut);
      // One call that alone could cost more than a whole build is turned away.
      const held = most > buildCeiling(env, claim.best) ? null : await holdPro(env, account, id, !claim.fresh, most, dayOf(now), now);
      if (!held?.ok) {
        if (claim.fresh) await releaseBuild(env, account, id, claim.best);
        await freeSlot();
        if (!held) return fail(413, 'too_large', TOO_LARGE_FOR_BUILD);
        if (held.why === 'build_limit') return fail(402, 'build_limit', BUILD_LIMIT);
        return fail(402, 'pro_budget_used', proBudgetUsed(comesBack(account, now)));
      }
      h = held.hold;
    } else {
      // A build already going (the same build id as the account's last call,
      // started within BUILD_MINUTES) may finish past its budget and the free
      // cap. The id is the app's to choose, so the time bound is what keeps a
      // changed app from calling everything one endless build.
      const window = Math.max(1, num(env.BUILD_MINUTES, 60)) * 60_000;
      const continuing = build !== null && build === account.last_build && now - (account.last_build_at ?? 0) < window;
      const held = await hold(env, account, continuing, holdFor(tier, sent, maxOut), dayOf(now));
      if (!held.ok) {
        await freeSlot();
        if (held.why === 'free_cap') return fail(402, 'free_cap', FREE_CAP);
        return fail(402, 'out_of_credits', FREE_USED);
      }
      h = held.hold;
    }
    await noteUse(env, account.id, build, pro, h.day, now);
  } catch (e) {
    // Nothing was asked of the provider: whatever was held goes back.
    if (h) await settle(env, h, 0).catch(() => {});
    if (claimed) await releaseBuild(env, account, claimed.id, claimed.best).catch(() => {});
    await freeSlot();
    throw e;
  }
  const body: Record<string, unknown> = { model: tier.model };
  for (const k of PASSED) if (asked[k] !== undefined) body[k] = asked[k];
  body.messages = (asked.messages as Record<string, unknown>[]).map(messageSent);
  const stream = body.stream === true;
  body[field] = maxOut;
  if (stream) body.stream_options = { include_usage: true };
  const hold_ = h;
  const claimed_ = claimed;

  // From here the call runs as background work, so that it is settled even
  // if the caller leaves before the answer starts: the handler only waits
  // for its first outcome.
  const { readable, writable } = new TransformStream<Uint8Array, Uint8Array>();
  let answered!: (r: Response) => void;
  const first = new Promise<Response>((done) => (answered = done));
  deps.waitUntil(
    (async () => {
      // From the request, so time the model spent thinking before its first byte counts.
      const started = deps.now();
      const upstream = await deps
        .fetch(`${env.PROVIDER_BASE_URL}/chat/completions`, {
          method: 'POST',
          headers: { authorization: `Bearer ${env.PROVIDER_API_KEY}`, 'content-type': 'application/json' },
          body: JSON.stringify(body),
        })
        .catch(() => null);
      if (!upstream?.ok || !upstream.body) {
        await settle(env, hold_, 0, deps.now());
        // A Pro build whose first call got no answer isn't spent (unless another of its calls has begun).
        if (claimed_) await releaseBuild(env, account, claimed_.id, claimed_.best);
        console.error('provider failed', upstream?.status ?? 'unreachable');
        // A request the provider refused as malformed is the caller's to fix; anything else is ours.
        if (upstream?.status === 400) return answered(fail(400, 'bad_request', 'The model refused this request.'));
        return answered(fail(502, 'model_unavailable', "OpenVaffel's model didn't answer. Try again in a moment."));
      }

      if (!stream) {
        const answer = await readJson(upstream, MAX_ANSWER);
        // No usage report: the hold stands (the most the call could have cost).
        await settle(env, hold_, isObject(answer?.usage) ? costOf(tier, answer.usage) : hold_.microUsd, deps.now());
        if (!answer) return answered(fail(502, 'model_unavailable', "OpenVaffel's model sent an answer that couldn't be read."));
        return answered(json(answerOf(answer, tier, now, creditMicro(env))));
      }

      // The stream is passed on as it comes, rebuilt event by event; its
      // last event carries the usage, and the hold is settled once it ends.
      answered(new Response(readable, { headers: { 'content-type': 'text/event-stream; charset=utf-8', 'cache-control': 'no-store' } }));
      // The slot stays taken while the rest is drained: the provider is still writing (and charging) until then.
      const { usage, outputBytes } = await relay(upstream.body, writable, (e) => eventOf(e, tier, now, creditMicro(env)));
      await settle(env, hold_, usage ? costOf(tier, usage) : cutShort(tier, sent, maxOut, outputBytes, deps.now() - started, hold_.microUsd), deps.now());
    })()
      .catch((e: unknown) => {
        // Something of ours failed (the database): the hold stands, and the caller hears it.
        console.error('model call failed', e instanceof Error ? e.message : String(e));
        answered(fail(500, 'server_error', 'Something went wrong on our side. Try again in a moment.'));
      })
      .finally(freeSlot),
  );
  return first;
}

/**
 * What a stream that ended with no usage report is charged: its input as
 * estimated, and the more of the output that came (three bytes a token) and
 * what the model could have written in the time it ran (thinking it never
 * showed, say), never more than was held.
 */
function cutShort(t: Tier, s: Sent, maxOut: number, outputBytes: number, ranMs: number, held: number): number {
  const written = Math.ceil(outputBytes / 3);
  const timed = Math.ceil((Math.max(0, ranMs) / 1000) * t.tokens_per_second);
  const out = Math.min(mostOutput(t, maxOut), Math.max(written, timed));
  return Math.min(held, costOf(t, { prompt_tokens: likelyInput(t, s), completion_tokens: out }));
}

const str = (v: unknown): string | undefined => (typeof v === 'string' ? v : undefined);
const whole = (v: unknown): number | undefined => (typeof v === 'number' && Number.isInteger(v) && v >= 0 ? v : undefined);

/** Only defined fields, so a rebuilt object has no `"x": undefined`. */
function defined<T extends Record<string, unknown>>(o: T): Partial<T> {
  return Object.fromEntries(Object.entries(o).filter(([, v]) => v !== undefined)) as Partial<T>;
}

/** A usage report as the caller gets it: the token counts, and what the call cost in credits
 *  (`openvaffel_credits`, to the thousandth; the provider's dollar charge itself stays here). */
function usageOf(u: unknown, t: Tier, unit: number): Record<string, unknown> | undefined {
  if (!isObject(u)) return undefined;
  const cached = isObject(u.prompt_tokens_details) ? whole(u.prompt_tokens_details.cached_tokens) : undefined;
  const counted: Usage = {
    prompt_tokens: whole(u.prompt_tokens),
    completion_tokens: whole(u.completion_tokens),
    prompt_tokens_details: cached === undefined ? undefined : { cached_tokens: cached },
    cost: costIn(u),
  };
  return defined({
    prompt_tokens: counted.prompt_tokens,
    completion_tokens: counted.completion_tokens,
    total_tokens: whole(u.total_tokens),
    prompt_tokens_details: counted.prompt_tokens_details,
    openvaffel_credits: Math.round((costOf(t, counted) / unit) * 1000) / 1000,
  });
}

function toolCallsOf(v: unknown): unknown[] | undefined {
  if (!Array.isArray(v)) return undefined;
  return v.filter(isObject).map((c) => {
    const f = isObject(c.function) ? c.function : {};
    return defined({ index: whole(c.index), id: str(c.id), type: str(c.type), function: defined({ name: str(f.name), arguments: str(f.arguments) }) });
  });
}

/** A message or a stream delta, with only what OpenAI's format has, and the reasoning text. */
function messageOf(m: unknown): Record<string, unknown> {
  if (!isObject(m)) return {};
  return defined({
    role: str(m.role),
    content: typeof m.content === 'string' || m.content === null ? m.content : undefined,
    reasoning_content: str(m.reasoning_content),
    reasoning: str(m.reasoning),
    refusal: str(m.refusal),
    tool_calls: toolCallsOf(m.tool_calls),
  });
}

/** A whole answer, rebuilt: the tier's name as the model, nothing of the provider's own. */
function answerOf(a: Record<string, unknown>, t: Tier, now: number, unit: number): Record<string, unknown> {
  const choices = Array.isArray(a.choices) ? a.choices.filter(isObject) : [];
  return defined({
    id: str(a.id) ?? `chatcmpl-${randomHex(12)}`,
    object: 'chat.completion',
    created: whole(a.created) ?? Math.floor(now / 1000),
    model: t.name,
    choices: choices.map((c, i) => defined({ index: whole(c.index) ?? i, message: messageOf(c.message), finish_reason: str(c.finish_reason) ?? null })),
    usage: usageOf(a.usage, t, unit),
  });
}

/** One stream event, rebuilt the same way; an error from the provider becomes ours. */
function eventOf(e: Record<string, unknown>, t: Tier, now: number, unit: number): Record<string, unknown> {
  if (e.error !== undefined) return { error: { code: 'model_unavailable', message: STOPPED, type: 'model_unavailable' } };
  const choices = Array.isArray(e.choices) ? e.choices.filter(isObject) : [];
  return defined({
    id: str(e.id),
    object: 'chat.completion.chunk',
    created: whole(e.created) ?? Math.floor(now / 1000),
    model: t.name,
    choices: choices.map((c, i) => defined({ index: whole(c.index) ?? i, delta: messageOf(c.delta), finish_reason: str(c.finish_reason) ?? null })),
    usage: e.usage === null || e.usage === undefined ? undefined : usageOf(e.usage, t, unit),
  });
}

/** How long a stream the caller left is still read, for its usage report. */
const DRAIN_MS = 20_000;

/**
 * Copies a server-sent event stream to the caller, each `data:` event
 * rebuilt by `rewrite` (other lines as they came). Returns the usage the
 * stream reported (null if none came) and how many bytes of output it
 * carried (text, reasoning and tool arguments), for when there is no report.
 *
 * If the caller goes, `gone` is called, and the rest of the stream is still
 * read (for at most DRAIN_MS) without being passed on, so its usage report
 * at the end says exactly what the call cost (README: draining or cancelling).
 */
/** A line not passed on. */
const DROP = '\u0000drop';

export async function relay(
  from: ReadableStream<Uint8Array>,
  to: WritableStream<Uint8Array>,
  rewrite: (event: Record<string, unknown>) => Record<string, unknown>,
  gone: () => unknown = () => {},
  drainMs = DRAIN_MS,
): Promise<{ usage: Usage | null; outputBytes: number }> {
  const reader = from.getReader();
  const writer = to.getWriter();
  const decoder = new TextDecoder();
  const encoder = new TextEncoder();
  let usage: Usage | null = null;
  let outputBytes = 0;
  let pending = '';
  /** A line as it is passed on: a data event rebuilt, the end marker, and
   *  the blank line between events; nothing else of the provider's
   *  (comments, event names, text) reaches the caller. */
  const line = (l: string): string => {
    if (l === '' || l === '\r') return '';
    if (!l.startsWith('data:')) return DROP;
    const data = l.slice(5).trim();
    if (data === '[DONE]') return 'data: [DONE]';
    if (!data.startsWith('{')) return DROP;
    let event: unknown;
    try {
      event = JSON.parse(data);
    } catch {
      return DROP; // half an event is no use to anyone
    }
    if (!isObject(event)) return DROP;
    const out = rewrite(event);
    // The cost stays here: it is the provider's charge, not the caller's.
    if (isObject(out.usage)) usage = { ...(out.usage as Usage), cost: costIn(event.usage) };
    for (const c of (out.choices as { delta?: Record<string, unknown> }[] | undefined) ?? []) {
      const d = c.delta ?? {};
      const calls = (d.tool_calls as { function?: { arguments?: string } }[] | undefined) ?? [];
      for (const t of [d.content, d.reasoning_content, d.reasoning, ...calls.map((x) => x.function?.arguments)])
        if (typeof t === 'string') outputBytes += encoder.encode(t).length;
    }
    return `data: ${JSON.stringify(out)}`;
  };
  // Once the caller is gone: resolves when the drain's time is up.
  let timeUp = null as Promise<'time up'> | null;
  const send = async (text: string) => {
    if (timeUp || !text) return;
    try {
      await writer.write(encoder.encode(text));
    } catch {
      timeUp = new Promise((done) => setTimeout(() => done('time up'), drainMs));
      await gone();
    }
  };
  try {
    for (;;) {
      const next = await (timeUp ? Promise.race([reader.read(), timeUp]) : reader.read());
      if (next === 'time up') throw new Error('drain took too long');
      const { done, value } = next;
      if (done) break;
      pending += decoder.decode(value, { stream: true });
      if (pending.length > MAX_ANSWER) throw new Error('a line too long');
      const lines = pending.split('\n');
      pending = lines.pop() ?? '';
      const out = lines.map(line).filter((l) => l !== DROP);
      if (out.length) await send(out.join('\n') + '\n');
    }
    pending += decoder.decode();
    const last = pending ? line(pending) : DROP;
    if (last !== DROP) await send(last);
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

/** The provider's charge for a call (OpenRouter's `usage.cost`, in dollars), if it says. */
const costIn = (u: unknown): number | undefined => (isObject(u) && typeof u.cost === 'number' ? u.cost : undefined);
