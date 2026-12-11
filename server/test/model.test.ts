import { describe, expect, it } from 'vitest';
import { aboutBuilds } from '../src/account';
import { refreshDaily } from '../src/credits';
import { BUSY, FREE_CAP, FREE_USED, PRO_ONLY, relay } from '../src/proxy';
import { ENV, world, type World } from './helpers';

const body = async (r: Response) => (await r.json()) as any;
const ask = { model: 'openvaffel', messages: [{ role: 'user', content: 'Make a tide clock' }] };
// 10,000 input and 1,000 output tokens on the standard model ($1 and $4 a million): $0.014.
const USAGE = { prompt_tokens: 10_000, completion_tokens: 1_000 };
const COST = 14_000;
const DAILY = 200_000;
const STARTER = 600_000;
const MONTH = 14_000_000;
const FLOOR = -300_000;
const TODAY = '2026-12-10';

const row = (w: World, email: string) => w.env.DB.prepare('SELECT * FROM accounts WHERE email = ?').bind(email).first<any>();
/** Today's free budget left for the mailbox `email` reaches. */
const daily = async (w: World, email: string) =>
  (await w.env.DB.prepare('SELECT micro FROM daily_free WHERE mailbox = (SELECT mailbox FROM accounts WHERE email = ?)').bind(email).first<{ micro: number }>())?.micro;
/** Sets what is left: the sign-up budget, and today's. */
async function budgets(w: World, email: string, o: { starter?: number; daily?: number; day?: string }) {
  const a = await row(w, email);
  if (o.starter !== undefined) await w.env.DB.prepare('UPDATE accounts SET starter_micro = ? WHERE id = ?').bind(o.starter, a.id).run();
  if (o.daily !== undefined)
    await w.env.DB.prepare('INSERT INTO daily_free (mailbox, day, micro) VALUES (?1, ?2, ?3) ON CONFLICT (mailbox) DO UPDATE SET day = ?2, micro = ?3')
      .bind(a.mailbox, o.day ?? TODAY, o.daily)
      .run();
}
const spent = async (w: World) => (await w.env.DB.prepare("SELECT micro_usd FROM spend WHERE scope = 'free'").first<{ micro_usd: number }>())?.micro_usd ?? 0;
/** Pro, in a paid period that began ten days ago, with `month` left of its cost backstop. */
const makePro = (w: World, email: string, month = MONTH) =>
  w.env.DB.prepare("UPDATE accounts SET plan = 'pro', pro_until = ?, period_start = ?, monthly_micro = ? WHERE email = ?")
    .bind(w.t.now + 20 * 86_400_000, w.t.now - 10 * 86_400_000, month, email)
    .run();
const complete = (w: World, token: string, b: unknown = ask, headers?: Record<string, string>) => w.call('POST', '/v1/chat/completions', { token, body: b, headers });
const build = (id: string) => ({ 'openvaffel-build': id });
const bytes = (b: unknown) => new TextEncoder().encode(JSON.stringify(b)).length;
/** The hold for a request on the standard model: each byte a token, 16 a message, 3,000 a picture ($1 a million), 1,000 of output ($4). */
const holdOf = (b: { messages: unknown[] }, pictureBytes = 0, pictures = 0) => bytes(b) - pictureBytes + 16 * b.messages.length + 3000 * pictures + 4000;
const PICTURE = `data:image/png;base64,${'A'.repeat(400)}`;

describe('the model endpoint', () => {
  it('needs a session', async () => {
    const w = world();
    const res = await complete(w, '');
    expect(res.status).toBe(401);
    expect((await body(res)).error.code).toBe('signed_out');
    expect(w.sent).toHaveLength(0);
  });

  it("passes on only what it should, with the server's model and key, and answers with nothing of the provider's own", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.reply({
      json: {
        id: 'x',
        model: 'real-provider-model',
        provider: 'SomeHost',
        choices: [{ index: 0, message: { role: 'assistant', content: 'ok', reasoning_content: 'hm', annotations: ['ad'] }, finish_reason: 'stop', logprobs: 1 }],
        usage: { ...USAGE, cost: 0.0001, total_tokens: 11_000 },
      },
    });
    const res = await complete(w, token, { ...ask, model: 'gpt-anything', n: 5, store: true, service_tier: 'priority', max_tokens: 99_999, temperature: 0.2 });
    expect(res.status).toBe(200);
    expect(res.headers.get('x-provider-secret')).toBeNull();
    const out = w.sent.at(-1)!;
    expect(out.url).toBe('https://provider.test/v1/chat/completions');
    expect(out.auth).toBe('Bearer sk-provider-secret');
    expect(out.body).toEqual({ model: 'mid-1', messages: ask.messages, temperature: 0.2, max_tokens: 1000 });
    expect(await body(res)).toEqual({
      id: 'x',
      object: 'chat.completion',
      created: Math.floor(w.t.now / 1000),
      model: 'openvaffel',
      choices: [{ index: 0, message: { role: 'assistant', content: 'ok', reasoning_content: 'hm' }, finish_reason: 'stop' }],
      // What the call cost, in credits ($0.0001 at $0.10 a credit); never the provider's dollars.
      usage: { ...USAGE, total_tokens: 11_000, openvaffel_credits: 0.001 },
    });

    w.reply({ events: [{ choices: [], usage: USAGE }] });
    await (await complete(w, token, { ...ask, stream: true, max_completion_tokens: 10 })).text();
    expect(w.sent.at(-1)!.body).toMatchObject({ stream: true, stream_options: { include_usage: true }, max_completion_tokens: 10 });
    expect(w.sent.at(-1)!.body.max_tokens).toBeUndefined();
    await w.settled();
  });

  it('passes on only the fields a message and its parts have in OpenAI\'s format, so no cache writes or audio ride along', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    const pic = `data:image/png;base64,${'A'.repeat(8)}`;
    const sentMessages = [
      { role: 'system', content: 'Be brief.', cache_control: { type: 'ephemeral', ttl: '1h' } },
      {
        role: 'user',
        name: 'ada',
        audio: { id: 'x' },
        content: [
          { type: 'text', text: 'this', cache_control: { type: 'ephemeral', ttl: '1h' } },
          { type: 'image_url', image_url: { url: pic, detail: 'low', extra: 1 }, cache_control: { type: 'ephemeral' } },
        ],
      },
      { role: 'assistant', content: null, reasoning_details: [{ x: 1 }], tool_calls: [{ id: 'c1', type: 'function', function: { name: 'f', arguments: '{}' }, cache_control: {} }] },
      { role: 'tool', tool_call_id: 'c1', content: 'done', cache_control: { type: 'ephemeral' } },
    ];
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, token, { ...ask, messages: sentMessages })).status).toBe(200);
    expect(w.sent.at(-1)!.body.messages).toEqual([
      { role: 'system', content: 'Be brief.' },
      { role: 'user', name: 'ada', content: [{ type: 'text', text: 'this' }, { type: 'image_url', image_url: { url: pic, detail: 'low' } }] },
      { role: 'assistant', content: null, tool_calls: [{ id: 'c1', type: 'function', function: { name: 'f', arguments: '{}' } }] },
      { role: 'tool', tool_call_id: 'c1', content: 'done' },
    ]);
  });

  it('meters a call by its tokens, from the sign-up budget first, then today’s', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, token)).status).toBe(200);
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(STARTER - COST);
    expect(await daily(w, 'ada@example.com')).toBeUndefined();
    // The free cap counts what was spent, not what was held.
    expect(await spent(w)).toBe(COST);
    // Cached input is cheaper: 10,000 × $0.10 + 1,000 × $4.
    w.reply({ json: { choices: [], usage: { ...USAGE, prompt_tokens_details: { cached_tokens: 10_000 } } } });
    await complete(w, token);
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(STARTER - COST - 5_000);
    // Once the sign-up budget can't hold a call, today's comes.
    await budgets(w, 'ada@example.com', { starter: 1000 });
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, token)).status).toBe(200);
    expect(await daily(w, 'ada@example.com')).toBe(DAILY - COST);
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(1000);
  });

  it("charges what the provider says a call cost, when it says, and never passes that on", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    // OpenRouter charged $0.0213 though the tokens at our prices come to less (no cache discount given).
    w.reply({ json: { choices: [], usage: { ...USAGE, prompt_tokens_details: { cached_tokens: 10_000 }, cost: 0.0213 } } });
    const res = await complete(w, token);
    expect((await body(res)).usage).not.toHaveProperty('cost');
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(STARTER - 21_300);
    expect(await spent(w)).toBe(21_300);
    // Streamed: the cost in the usage event is charged, and the caller's usage event has none.
    w.reply({ events: [{ choices: [{ delta: { content: 'hi' } }] }, { choices: [], usage: { ...USAGE, cost: 0.0042 } }] });
    const text = await (await complete(w, token, { ...ask, stream: true })).text();
    expect(text).toContain('"usage"');
    expect(text).not.toContain('cost');
    await w.settled();
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(STARTER - 21_300 - 4_200);
    // A cost that isn't a number is ignored: the tokens are counted at our prices.
    w.reply({ json: { choices: [], usage: { ...USAGE, cost: 'free' } } });
    await complete(w, token);
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(STARTER - 21_300 - 4_200 - COST);
  });

  it('shows budgets in dollars and as about how many builds', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    const me = async () => body(await w.call('GET', '/v1/account', { token }));
    // Today's comes once the sign-up budget is used.
    expect((await me()).left).toEqual({ usd: { month: 0, today: 0, starter: 0.6, total: 0.6 }, builds: { low: 3, high: 4 } });
    expect((await me()).daily_usd).toBe(0.2);
    await budgets(w, 'ada@example.com', { starter: 0 });
    expect((await me()).left).toEqual({ usd: { month: 0, today: 0.2, starter: 0, total: 0.2 }, builds: { low: 1, high: 2 } });
    expect(aboutBuilds(ENV, 8_000_000)).toEqual({ low: 40, high: 50 });
    expect(aboutBuilds(ENV, 0)).toEqual({ low: 0, high: 0 });
  });

  it("refills today's budget each UTC day, never carrying the rest over", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    await budgets(w, 'ada@example.com', { starter: 0 });
    w.reply({ json: { choices: [], usage: USAGE } });
    await complete(w, token);
    w.t.now += 86_400_000;
    await complete(w, token);
    expect(await daily(w, 'ada@example.com')).toBe(DAILY - COST);
    // Spent past zero (a build finishing): tomorrow's comes less that.
    await budgets(w, 'ada@example.com', { daily: -COST, day: '2026-12-11' });
    w.t.now += 86_400_000;
    await complete(w, token);
    expect(await daily(w, 'ada@example.com')).toBe(DAILY - COST - COST);
  });

  it('shares the free budgets between addresses that reach one mailbox', async () => {
    const w = world();
    const first = await w.signIn('ada+1@gmail.com');
    const others = [await w.signIn('ada+2@gmail.com'), await w.signIn('a.da@googlemail.com')];
    expect((await row(w, 'ada+2@gmail.com')).starter_micro).toBe(0);
    w.reply({ json: { choices: [], usage: { prompt_tokens: 0, completion_tokens: 49_500 } } }); // $0.198
    // The others share one day's budget: it lasts one of them, not each.
    expect((await complete(w, others[0]!)).status).toBe(200);
    expect((await body(await complete(w, others[1]!))).error.code).toBe('out_of_credits');
    expect((await complete(w, first)).status).toBe(200); // its sign-up budget
  });

  it('refuses a new build with a message to show when the budgets are used up', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    await budgets(w, 'ada@example.com', { starter: 0, daily: 0 });
    const res = await complete(w, token);
    expect(res.status).toBe(402);
    expect((await body(res)).error).toMatchObject({ code: 'out_of_credits', message: FREE_USED });
    expect(w.sent).toHaveLength(1); // only the sign-in mail
    await makePro(w, 'ada@example.com', 0);
    // Pro: its month's cost backstop is spent.
    expect((await body(await complete(w, token))).error.code).toBe('pro_budget_used');
  });

  it('starts a call only when a budget can hold the most it can cost, pictures included', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    const pic = { ...ask, messages: [{ role: 'user', content: [{ type: 'text', text: 'this' }, { type: 'image_url', image_url: { url: PICTURE } }] }] };
    const most = holdOf(pic, PICTURE.length, 1);
    w.reply({ json: { choices: [], usage: { prompt_tokens: 1, completion_tokens: 0 } } });
    await budgets(w, 'ada@example.com', { starter: most - 1, daily: 0 });
    expect((await body(await complete(w, token, pic))).error.code).toBe('out_of_credits');
    await budgets(w, 'ada@example.com', { starter: most });
    expect((await complete(w, token, pic)).status).toBe(200);
  });

  it('lets a build that has started finish past its budget, never below the overdraft floor, then refuses new ones', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    await budgets(w, 'ada@example.com', { starter: 0, daily: 20_000 });
    w.reply({ json: { choices: [], usage: USAGE } });
    // The build starts while a budget can hold a call, and its next calls go on past zero.
    for (let i = 0; i < 3; i++) expect((await complete(w, token, ask, build('b1'))).status).toBe(200);
    expect(await daily(w, 'ada@example.com')).toBe(20_000 - 3 * COST);
    // A new build, or a call with no build id, is refused.
    expect((await body(await complete(w, token, ask, build('b2')))).error.code).toBe('out_of_credits');
    expect((await body(await complete(w, token))).error.code).toBe('out_of_credits');
    // Calls costing far more than was held take it to the floor, no further.
    w.reply({ json: { choices: [], usage: { prompt_tokens: 0, completion_tokens: 250_000 } } }); // $1 each
    for (let i = 0; i < 3; i++) await complete(w, token, ask, build('b1'));
    expect(await daily(w, 'ada@example.com')).toBe(FLOOR);
    expect((await body(await complete(w, token, ask, build('b1')))).error.code).toBe('out_of_credits');
    // Tomorrow the overdraft comes off the new day's budget.
    w.t.now += 86_400_000;
    expect((await body(await complete(w, token, ask, build('b3')))).error.code).toBe('out_of_credits');
    expect(await daily(w, 'ada@example.com')).toBe(DAILY + FLOOR);
  });

  it("counts a build as going only for an hour after its first call, so a changed app can't call everything one build", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    await budgets(w, 'ada@example.com', { starter: 0, daily: 20_000 });
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, token, ask, build('b1'))).status).toBe(200);
    expect((await complete(w, token, ask, build('b1'))).status).toBe(200); // past zero, going
    w.t.now += 61 * 60_000;
    expect((await body(await complete(w, token, ask, build('b1')))).error.code).toBe('out_of_credits');
  });

  it('gives back what a call held across UTC midnight but did not spend, up to a full day', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    await budgets(w, 'ada@example.com', { starter: 0, daily: DAILY });
    w.t.now = Date.parse('2026-12-10T23:59:00Z');
    w.reply({ json: { choices: [], usage: { prompt_tokens: 0, completion_tokens: 0 } } });
    await complete(w, token, ask, build('b1'));
    // Little left, so the build's next call is held past zero; it then costs only $0.00014.
    await budgets(w, 'ada@example.com', { daily: 1000 });
    w.t.now = Date.parse('2026-12-10T23:59:50Z');
    w.reply({ events: [{ choices: [{ delta: { content: 'x' } }] }, { choices: [], usage: { prompt_tokens: 100, completion_tokens: 10 } }] });
    const res = await complete(w, token, { ...ask, stream: true }, build('b1'));
    expect(await daily(w, 'ada@example.com')).toBeLessThan(0);
    // The next day's first call gives today's while the stream's hold is still taken.
    w.t.now = Date.parse('2026-12-11T00:00:05Z');
    await refreshDaily(w.env, (await row(w, 'ada@example.com')).mailbox, '2026-12-11');
    expect(await daily(w, 'ada@example.com')).toBeLessThan(DAILY);
    await res.text();
    await w.settled();
    // What the hold took below zero comes back; the new day is a full one.
    expect(await daily(w, 'ada@example.com')).toBe(DAILY);
  });

  it('stops new free builds at the daily cap for everyone, but never Pro or a build already going', async () => {
    const w = world({ FREE_CAP_USD: '0.01' });
    const ada = await w.signIn('ada@example.com');
    const bob = await w.signIn('bob@example.com');
    const pro = await w.signIn('pro@example.com');
    await makePro(w, 'pro@example.com');
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, ada, ask, build('a1'))).status).toBe(200);
    const refused = await complete(w, bob, ask, build('b1'));
    expect(refused.status).toBe(402);
    expect((await body(refused)).error).toMatchObject({ code: 'free_cap', message: FREE_CAP });
    expect((await row(w, 'bob@example.com')).starter_micro).toBe(STARTER);
    // Ada's build goes on (and counts); Pro is never stopped, and never counts.
    expect((await complete(w, ada, ask, build('a1'))).status).toBe(200);
    expect(await spent(w)).toBe(2 * COST);
    expect((await complete(w, pro)).status).toBe(200);
    expect((await row(w, 'pro@example.com')).monthly_micro).toBe(MONTH - COST);
    expect(await spent(w)).toBe(2 * COST);
    w.t.now += 86_400_000;
    expect((await complete(w, bob, ask, build('b1'))).status).toBe(200);
  });

  it('keeps the best model for Pro, metered at its own price', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    const best = { ...ask, model: 'openvaffel-best' };
    const no = await complete(w, token, best);
    expect(no.status).toBe(403);
    expect((await body(no)).error).toMatchObject({ code: 'pro_only', message: PRO_ONLY });
    expect((await body(await w.call('GET', '/v1/models', { token }))).data.map((m: any) => m.id)).toEqual(['openvaffel']);

    await makePro(w, 'ada@example.com');
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, token, best)).status).toBe(200);
    expect(w.sent.at(-1)!.body.model).toBe('best-1');
    expect((await row(w, 'ada@example.com')).monthly_micro).toBe(MONTH - 5 * COST);
    expect((await body(await w.call('GET', '/v1/models', { token }))).data.map((m: any) => m.id)).toEqual(['openvaffel', 'openvaffel-best']);
  });

  it("streams the answer through, rebuilt, and charges what the usage at its end says", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.reply({
      events: [
        { id: 'c1', model: 'real-provider-model', provider: 'SomeHost', choices: [{ index: 0, delta: { role: 'assistant', content: 'Hel', secret: 1 } }] },
        { id: 'c1', choices: [{ index: 0, delta: { reasoning_content: 'hm', tool_calls: [{ index: 0, id: 't1', type: 'function', function: { name: 'view', arguments: '{}' } }] } }] },
        { id: 'c1', choices: [{ index: 0, delta: {}, finish_reason: 'tool_calls' }], usage: null },
        { id: 'c1', choices: [], usage: { ...USAGE, cost: 0.004 } },
      ],
    });
    const res = await complete(w, token, { ...ask, stream: true });
    expect(res.headers.get('content-type')).toContain('text/event-stream');
    const events = (await res.text()).split('\n').filter((l) => l.startsWith('data: {')).map((l) => JSON.parse(l.slice(6)));
    expect(events[0]).toEqual({ id: 'c1', object: 'chat.completion.chunk', created: Math.floor(w.t.now / 1000), model: 'openvaffel', choices: [{ index: 0, delta: { role: 'assistant', content: 'Hel' }, finish_reason: null }] });
    expect(events[1].choices[0].delta).toEqual({ reasoning_content: 'hm', tool_calls: [{ index: 0, id: 't1', type: 'function', function: { name: 'view', arguments: '{}' } }] });
    expect(events[2].usage).toBeUndefined();
    expect(events[3].usage).toEqual({ ...USAGE, openvaffel_credits: 0.04 });
    await w.settled();
    // Charged what the provider said it cost; the caller's usage had no cost.
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(STARTER - 4_000);
  });

  it("passes on the provider's error mid-stream as ours, and nothing else of its own lines", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.reply({
      events: [
        ': PROVIDER-X processing\n\n',
        { choices: [{ delta: { content: 'a' } }] },
        'event: error\ndata: upstream secret detail req_abc\n\n',
        { error: { message: 'upstream sk-xyz quota', code: 'internal' } },
      ],
    });
    const text = await (await complete(w, token, { ...ask, stream: true })).text();
    for (const theirs of ['sk-xyz', 'PROVIDER-X', 'secret detail', 'event:']) expect(text).not.toContain(theirs);
    expect(text).toContain('"code":"model_unavailable"');
    expect(text).toContain('data: [DONE]');
    await w.settled();
  });

  it('charges a stream the caller left for the tokens it used, and keeps its slot until the provider has ended', async () => {
    const w = world({ CALLS_AT_ONCE: '1' });
    const token = await w.signIn('ada@example.com');
    const events = [...Array.from({ length: 5 }, () => ({ choices: [{ delta: { content: 'x'.repeat(30) } }] })), { choices: [], usage: USAGE }];
    let go!: () => void;
    w.reply({ events, pause: new Promise<void>((r) => (go = r)) });
    const res = await complete(w, token, { ...ask, stream: true });
    const reader = res.body!.getReader();
    await reader.read();
    await reader.cancel();
    await new Promise((r) => setTimeout(r, 10));
    // The provider is still writing: leaving doesn't free the slot for another call.
    w.reply({ json: { choices: [], usage: USAGE } });
    const busy = await complete(w, token);
    expect(busy.status).toBe(429);
    expect((await body(busy)).error.code).toBe('busy');
    go();
    await w.settled();
    expect((await complete(w, token)).status).toBe(200);
    // The rest was read without the caller, for its usage report: exactly what it cost.
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(STARTER - 2 * COST);
  });

  it("can't be run past the free cap by many accounts calling at once", async () => {
    const w = world({ FREE_CAP_USD: '0.05', CALLS_AT_ONCE: '50' });
    const tokens: string[] = [];
    for (let i = 0; i < 20; i++) tokens.push(await w.signIn(`u${i}@example.com`, `198.51.100.${i}`));
    // Each call costs about what it holds.
    const small = { prompt_tokens: 100, completion_tokens: 1000 };
    let open!: () => void;
    w.reply({ json: { choices: [], usage: small }, gate: new Promise<void>((r) => (open = r)) });
    const calls = tokens.map((t) => complete(w, t));
    await new Promise((r) => setTimeout(r, 50));
    open();
    const statuses = await Promise.all(calls.map((c) => c.then((r) => r.status)));
    await w.settled();
    const ran = statuses.filter((s) => s === 200).length;
    expect(ran).toBeGreaterThan(0);
    expect(ran).toBeLessThan(20);
    // At most one call's worth past the cap.
    expect(await spent(w)).toBeLessThanOrEqual(50_000 + holdOf(ask));
    expect(await spent(w)).toBe(ran * (100 + 4000));
  });

  it('charges a stream cut off before its usage for its input and the more of what came and what it could write in the time', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    const streamed = { ...ask, stream: true };
    const input = Math.ceil(bytes(streamed) / 3) + 16;
    // Output that shows: 60 bytes, 20 tokens, at $4.
    w.reply({ events: [{ choices: [{ delta: { content: 'x'.repeat(30) } }] }, { choices: [{ delta: { tool_calls: [{ function: { arguments: 'y'.repeat(30) } }] } }] }], breaks: true });
    await (await complete(w, token, streamed)).text().catch(() => '');
    await w.settled();
    let used = STARTER - (await row(w, 'ada@example.com')).starter_micro;
    expect(used).toBe(input + 20 * 4);
    // Thinking that never shows, for three seconds at 100 tokens a second: 300 tokens.
    w.reply({ events: [{ choices: [{ delta: {} }] }, { choices: [{ delta: {} }] }], breaks: true, stepMs: 1000 });
    const before = (await row(w, 'ada@example.com')).starter_micro;
    await (await complete(w, token, streamed)).text().catch(() => '');
    await w.settled();
    used = before - (await row(w, 'ada@example.com')).starter_micro;
    expect(used).toBe(input + 300 * 4);
    // Never more output than the call could write, however long it ran, and never more than was held.
    w.reply({ events: [{ choices: [{ delta: {} }] }], breaks: true, stepMs: 600_000 });
    const then = (await row(w, 'ada@example.com')).starter_micro;
    await (await complete(w, token, streamed)).text().catch(() => '');
    await w.settled();
    used = then - (await row(w, 'ada@example.com')).starter_micro;
    expect(used).toBe(input + 1000 * 4);
    expect(used).toBeLessThanOrEqual(holdOf(streamed));
  });

  it('allows two calls at once per account, and refuses the rest until one ends', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    let open!: () => void;
    w.reply({ json: { choices: [], usage: USAGE }, gate: new Promise<void>((r) => (open = r)) });
    let refused = 0;
    const calls = Array.from({ length: 40 }, () =>
      complete(w, token).then(async (r) => {
        if (r.status === 429) {
          expect((await body(r)).error).toMatchObject({ code: 'busy', message: BUSY });
          refused++;
        }
        return r.status;
      }),
    );
    for (let i = 0; i < 200 && refused < 38; i++) await new Promise((r) => setTimeout(r, 5));
    open();
    const statuses = await Promise.all(calls);
    expect(statuses.filter((s) => s === 200)).toHaveLength(2);
    expect(statuses.filter((s) => s === 429)).toHaveLength(38);
    await w.settled();
    // Done, the slots are free again.
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, token)).status).toBe(200);
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(STARTER - 3 * COST);
  });

  it("gives everything back when the provider fails, and doesn't pass on its error", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.reply({ status: 500 });
    const res = await complete(w, token);
    expect(res.status).toBe(502);
    const text = await res.text();
    expect(text).not.toContain('sk-xyz');
    expect(JSON.parse(text).error.code).toBe('model_unavailable');
    await w.settled();
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(STARTER);
    expect(await spent(w)).toBe(0);
    expect(await w.env.DB.prepare('SELECT COUNT(*) AS n FROM calls').first('n')).toBe(0);
  });

  it("refuses what isn't text, pictures in the request, and function tools", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    const user = (content: unknown) => ({ ...ask, messages: [{ role: 'user', content }] });
    const picture = (url: string) => ({ type: 'image_url', image_url: { url } });
    const fn = { type: 'function', function: { name: 'view', description: 'd', parameters: { type: 'object' } } };
    for (const [why, b] of [
      ['no messages', { model: 'openvaffel' }],
      ['not an object', [ask]],
      ['audio', user([{ type: 'input_audio', input_audio: { data: 'AA', format: 'wav' } }])],
      ['a picture to fetch', user([picture('https://x.test/a.png')])],
      ['an SVG picture', user([picture('data:image/svg+xml;base64,AA')])],
      ['too many pictures', user(Array.from({ length: 33 }, () => picture(PICTURE)))],
      ["the provider's own tool", { ...ask, tools: [{ type: 'web_search', web_search: { enable: true } }] }],
      ['a built-in function', { ...ask, tools: [{ type: 'builtin_function', function: { name: '$web_search' } }] }],
      ['a tool with more', { ...ask, tools: [{ ...fn, function: { ...fn.function, url: 'x' } }] }],
      ['a tool with a strange name', { ...ask, tools: [{ type: 'function', function: { name: '$web_search' } }] }],
      ['parameters that are not an object', { ...ask, tools: [{ type: 'function', function: { name: 'v', parameters: 'x' } }] }],
      ['a strange tool_choice', { ...ask, tools: [fn], tool_choice: 'web' }],
      ['stream as text', { ...ask, stream: 'yes' }],
    ] as const)
      expect((await complete(w, token, b)).status, why).toBe(400);
    expect((await w.call('POST', '/v1/chat/completions', { token, raw: 'not json', headers: { 'content-type': 'application/json' } })).status).toBe(400);
    expect((await w.call('POST', '/v1/chat/completions', { token, raw: 'x'.repeat(4 * 1024 * 1024 + 1) })).status).toBe(413);
    expect(w.sent).toHaveLength(1);
    // What the app sends: function tools, auto, and screenshots in the request.
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, token, { ...user([{ type: 'text', text: 'this' }, picture(PICTURE)]), tools: [fn], tool_choice: 'auto', stream: false })).status).toBe(200);
    expect(w.sent.at(-1)!.body.tools).toEqual([fn]);
  });

  it('refuses a request body past the limit as it arrives, with no Content-Length', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    let sent = 0;
    const endless = new ReadableStream<Uint8Array>({
      pull(c) {
        sent += 65_536;
        c.enqueue(new Uint8Array(65_536).fill(32));
      },
    });
    expect((await w.call('POST', '/v1/chat/completions', { token, raw: endless })).status).toBe(413);
    expect(sent).toBeLessThan(5 * 1024 * 1024);
  });
});

describe('relaying a stream', () => {
  it('stops reading a stream the caller left once the drain time is up, counting the output that came', async () => {
    const enc = new TextEncoder();
    let sent = 0;
    // A provider that never ends and never reports usage.
    const from = new ReadableStream<Uint8Array>(
      {
        async pull(c) {
          await new Promise((r) => setTimeout(r, 2));
          sent++;
          c.enqueue(enc.encode(`data: ${JSON.stringify({ choices: [{ delta: { content: 'abc' } }] })}\n\n`));
        },
      },
      { highWaterMark: 0 },
    );
    const to = new WritableStream<Uint8Array>({
      write() {
        throw new Error('caller gone');
      },
    });
    let gone = 0;
    const out = await relay(from, to, (e) => e, () => gone++, 30);
    expect(gone).toBe(1);
    expect(out.usage).toBeNull();
    // Everything read was counted (a last read cut off by the time limit is not).
    expect(sent).toBeGreaterThan(1);
    expect(out.outputBytes).toBeGreaterThanOrEqual((sent - 1) * 3);
    expect(out.outputBytes).toBeLessThanOrEqual(sent * 3);
  });
});

describe('the daily free budget switch', () => {
  it('turns the daily budget off without a deploy, keeping the sign-up budget', async () => {
    const w = world();
    const boss = await w.maker('boss');
    const ada = await w.signIn('ada@example.com');
    expect((await w.call('PUT', '/v1/admin/settings', { token: ada, body: { free_daily_usd: 0 } })).status).toBe(403);
    for (const bad of [{ free_daily_usd: -1 }, { nope: 1 }, { constructor: 1 }])
      expect((await w.call('PUT', '/v1/admin/settings', { token: boss, body: bad })).status).toBe(400);
    const off = await w.call('PUT', '/v1/admin/settings', { token: boss, body: { free_daily_usd: 0 } });
    expect(await body(off)).toEqual({ free_daily_usd: 0 });

    expect(await body(await w.call('GET', '/v1/account', { token: ada }))).toMatchObject({ daily_usd: 0, left: { usd: { today: 0, starter: 0.6 } } });
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, ada)).status).toBe(200);
    expect((await row(w, 'ada@example.com')).starter_micro).toBe(STARTER - COST);
    // With the sign-up budget used, nothing more today.
    await budgets(w, 'ada@example.com', { starter: 0 });
    expect((await body(await complete(w, ada))).error.code).toBe('out_of_credits');

    // Back to the default from wrangler.toml: from the next day, $0.20 again.
    await w.call('PUT', '/v1/admin/settings', { token: boss, body: { free_daily_usd: null } });
    w.t.now += 86_400_000;
    await complete(w, ada);
    expect(await daily(w, 'ada@example.com')).toBe(DAILY - COST);
  });
});

describe('admin stats', () => {
  it('counts each day for everyone together, nothing per person', async () => {
    const w = world();
    const boss = await w.maker('boss');
    const ada = await w.signIn('ada@example.com');
    const pro = await w.signIn('pro@example.com');
    await makePro(w, 'pro@example.com');
    w.reply({ json: { choices: [], usage: USAGE } });
    // Ada: three builds (two calls in the first), Pro: one.
    for (const id of ['b1', 'b1', 'b2', 'b3']) await complete(w, ada, ask, build(id));
    await complete(w, pro, ask, build('p1'));
    await complete(w, ada); // no build id: cost counts, no build

    expect((await w.call('GET', '/v1/admin/stats', { token: ada })).status).toBe(403);
    const res = await w.call('GET', '/v1/admin/stats?days=2', { token: boss });
    expect(res.status).toBe(200);
    const s = await body(res);
    expect(s.days).toHaveLength(2);
    expect(s.days[0]).toMatchObject({
      day: '2026-12-10',
      accounts_new: 3,
      accounts_active: 2,
      free_builds: 3,
      pro_builds: 1,
      free_usd: 0.07,
      pro_usd: 0.014,
      second_build: 1,
      third_build: 1,
      explore_gets: 0,
    });
    expect(s.days[1]).toMatchObject({ day: '2026-12-09', accounts_new: 0 });
    expect(s.pro_subscribers).toBe(1);
    const text = JSON.stringify(s);
    for (const personal of ['ada', 'example.com', 'boss']) expect(text).not.toContain(personal);
  });
});
