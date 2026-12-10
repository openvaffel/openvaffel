import { describe, expect, it } from 'vitest';
import { aboutBuilds } from '../src/account';
import { FREE_CAP, FREE_USED, PRO_ONLY, PRO_USED, relay } from '../src/proxy';
import { ENV, world, type World } from './helpers';

const body = async (r: Response) => (await r.json()) as any;
const ask = { model: 'openvaffel', messages: [{ role: 'user', content: 'Make a tide clock' }] };
// 10,000 input and 1,000 output tokens on the standard model ($1 and $4 a million): $0.014.
const USAGE = { prompt_tokens: 10_000, completion_tokens: 1_000 };
const COST = 14_000;
const DAILY = 200_000;
const STARTER = 600_000;
const MONTH = 8_000_000;

const row = (w: World, email: string) => w.env.DB.prepare('SELECT * FROM accounts WHERE email = ?').bind(email).first<any>();
const makePro = (w: World, email: string, month = MONTH) =>
  w.env.DB.prepare("UPDATE accounts SET plan = 'pro', pro_until = ?, monthly_micro = ? WHERE email = ?").bind(w.t.now + 20 * 86_400_000, month, email).run();
const complete = (w: World, token: string, b: unknown = ask, headers?: Record<string, string>) => w.call('POST', '/v1/chat/completions', { token, body: b, headers });
const build = (id: string) => ({ 'openvaffel-build': id });
/** The hold for a request: its bytes / 3 tokens of input at $1, and 1,000 of output at $4. */
const holdOf = (b: unknown) => Math.ceil(new TextEncoder().encode(JSON.stringify(b)).length / 3) + 1000 * 4;

describe('the model endpoint', () => {
  it('needs a session', async () => {
    const w = world();
    const res = await complete(w, '');
    expect(res.status).toBe(401);
    expect((await body(res)).error.code).toBe('signed_out');
    expect(w.sent).toHaveLength(0);
  });

  it("passes on only what it should, with the server's model and key, and none of the provider's own", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.reply({ json: { id: 'x', choices: [{ message: { content: 'ok' } }], usage: USAGE } });
    const res = await complete(w, token, { ...ask, model: 'gpt-anything', n: 5, store: true, service_tier: 'priority', max_tokens: 99_999, temperature: 0.2 });
    expect(res.status).toBe(200);
    expect(res.headers.get('x-provider-secret')).toBeNull();
    const out = w.sent.at(-1)!;
    expect(out.url).toBe('https://provider.test/v1/chat/completions');
    expect(out.auth).toBe('Bearer sk-provider-secret');
    expect(out.body).toEqual({ model: 'mid-1', messages: ask.messages, temperature: 0.2, max_tokens: 1000 });
    expect(JSON.stringify(await body(res))).not.toContain('sk-provider-secret');

    w.reply({ events: [{ choices: [], usage: USAGE }] });
    await (await complete(w, token, { ...ask, stream: true, max_completion_tokens: 10 })).text();
    expect(w.sent.at(-1)!.body).toMatchObject({ stream: true, stream_options: { include_usage: true }, max_completion_tokens: 10 });
    expect(w.sent.at(-1)!.body.max_tokens).toBeUndefined();
    await w.settled();
  });

  it("meters a call by its tokens, from today's budget first", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, token)).status).toBe(200);
    const a = await row(w, 'ada@example.com');
    expect(a.daily_micro).toBe(DAILY - COST);
    expect(a.starter_micro).toBe(STARTER);
    expect((await w.env.DB.prepare("SELECT micro_usd FROM spend WHERE scope = 'free'").first<{ micro_usd: number }>())!.micro_usd).toBe(COST);
    // Cached input is cheaper: 10,000 × $0.10 + 1,000 × $4.
    w.reply({ json: { choices: [], usage: { ...USAGE, prompt_tokens_details: { cached_tokens: 10_000 } } } });
    await complete(w, token);
    expect((await row(w, 'ada@example.com')).daily_micro).toBe(DAILY - COST - 5_000);
  });

  it('shows budgets in dollars and as about how many builds', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    expect((await body(await w.call('GET', '/v1/account', { token }))).left).toEqual({
      usd: { month: 0, today: 0.2, starter: 0.6, total: 0.8 },
      builds: { low: 4, high: 5 },
    });
    // Pro's $8 at $0.18 a build: about 40-50.
    expect(aboutBuilds(ENV, MONTH)).toEqual({ low: 40, high: 50 });
    expect(aboutBuilds(ENV, 0)).toEqual({ low: 0, high: 0 });
  });

  it("refills today's budget each UTC day, never carrying the rest over", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.reply({ json: { choices: [], usage: USAGE } });
    await complete(w, token);
    w.t.now += 86_400_000;
    await complete(w, token);
    expect((await row(w, 'ada@example.com')).daily_micro).toBe(DAILY - COST);
    // Once today's is spent, the sign-up budget pays; tomorrow, today's again.
    w.reply({ json: { choices: [], usage: { prompt_tokens: DAILY, completion_tokens: 0 } } });
    await complete(w, token);
    w.reply({ json: { choices: [], usage: USAGE } });
    await complete(w, token);
    let a = await row(w, 'ada@example.com');
    const overspent = a.daily_micro;
    expect(overspent).toBe(-COST);
    expect(a.starter_micro).toBe(STARTER - COST);
    w.t.now += 86_400_000;
    await complete(w, token);
    a = await row(w, 'ada@example.com');
    // What yesterday overspent comes off today's.
    expect(a.daily_micro).toBe(DAILY + overspent - COST);
    expect(a.starter_micro).toBe(STARTER - COST);
  });

  it('refuses a new build with a message to show when the budgets are used up', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    await w.env.DB.prepare("UPDATE accounts SET starter_micro = 0, daily_micro = 0, daily_day = '2026-12-10'").run();
    const res = await complete(w, token);
    expect(res.status).toBe(402);
    expect((await body(res)).error).toMatchObject({ code: 'out_of_credits', message: FREE_USED });
    expect(w.sent).toHaveLength(1); // only the sign-in mail
    await makePro(w, 'ada@example.com', 0);
    expect((await body(await complete(w, token))).error).toMatchObject({ code: 'out_of_credits', message: PRO_USED });
  });

  it('lets a build that has started finish past its budget, within the overdraft, then refuses new ones', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    await w.env.DB.prepare("UPDATE accounts SET starter_micro = 0, daily_micro = 20000, daily_day = '2026-12-10'").run();
    w.reply({ json: { choices: [], usage: USAGE } });
    // The build starts with a little left, and its next calls go on past zero.
    for (let i = 0; i < 3; i++) expect((await complete(w, token, ask, build('b1'))).status).toBe(200);
    expect((await row(w, 'ada@example.com')).daily_micro).toBe(20_000 - 3 * COST);
    // A new build, or a call with no build id, is refused.
    expect((await body(await complete(w, token, ask, build('b2')))).error.code).toBe('out_of_credits');
    expect((await body(await complete(w, token))).error.code).toBe('out_of_credits');
    // The build going reaches the overdraft's end ($0.30 below zero) and stops there.
    w.reply({ json: { choices: [], usage: { prompt_tokens: 0, completion_tokens: 80_000 } } }); // $0.32
    expect((await complete(w, token, ask, build('b1'))).status).toBe(200);
    expect((await body(await complete(w, token, ask, build('b1')))).error.code).toBe('out_of_credits');
    // Tomorrow the overdraft comes off the new day's budget.
    const owed = (await row(w, 'ada@example.com')).daily_micro;
    expect(owed).toBe(20_000 - 3 * COST - 320_000);
    w.t.now += 86_400_000;
    w.reply({ json: { choices: [], usage: { prompt_tokens: 0, completion_tokens: 0 } } });
    expect((await body(await complete(w, token, ask, build('b3')))).error.code).toBe('out_of_credits');
    expect((await row(w, 'ada@example.com')).daily_micro).toBe(DAILY + owed);
  });

  it("counts a build as going only for an hour after its first call, so a changed app can't call everything one build", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    await w.env.DB.prepare("UPDATE accounts SET starter_micro = 0, daily_micro = 20000, daily_day = '2026-12-10'").run();
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, token, ask, build('b1'))).status).toBe(200);
    expect((await complete(w, token, ask, build('b1'))).status).toBe(200); // past zero, going
    w.t.now += 61 * 60_000;
    expect((await body(await complete(w, token, ask, build('b1')))).error.code).toBe('out_of_credits');
  });

  it('gives back what a call held across UTC midnight but did not spend, up to a full day', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.t.now = Date.parse('2026-12-10T23:59:50Z');
    // Little left today, so the call's hold takes it below zero; it then costs only $0.00014.
    await w.env.DB.prepare("UPDATE accounts SET starter_micro = 0, daily_micro = 1000, daily_day = '2026-12-10'").run();
    w.reply({ events: [{ choices: [{ delta: { content: 'x' } }] }, { choices: [], usage: { prompt_tokens: 100, completion_tokens: 10 } }] });
    const res = await complete(w, token, { ...ask, stream: true });
    // The next day's first call refills today's while the stream's hold is still taken.
    w.t.now = Date.parse('2026-12-11T00:00:05Z');
    const { refreshDaily } = await import('../src/credits');
    await refreshDaily(w.env, (await row(w, 'ada@example.com')).id, '2026-12-11');
    expect((await row(w, 'ada@example.com')).daily_micro).toBeLessThan(DAILY);
    await res.text();
    await w.settled();
    // What the hold took below zero comes back; the new day is a full one.
    expect((await row(w, 'ada@example.com')).daily_micro).toBe(DAILY);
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
    expect((await row(w, 'bob@example.com')).daily_micro).toBe(DAILY);
    // Ada's build goes on; Pro is never stopped.
    expect((await complete(w, ada, ask, build('a1'))).status).toBe(200);
    expect((await complete(w, pro)).status).toBe(200);
    expect((await row(w, 'pro@example.com')).monthly_micro).toBe(MONTH - COST);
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

  it('streams the answer through and charges by the usage at its end', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.reply({ events: [{ choices: [{ delta: { content: 'Hel' } }] }, { choices: [{ delta: { content: 'lo' } }] }, { choices: [], usage: USAGE }] });
    const res = await complete(w, token, { ...ask, stream: true });
    expect(res.headers.get('content-type')).toContain('text/event-stream');
    const text = await res.text();
    expect(text).toContain('"Hel"');
    expect(text).toContain('[DONE]');
    await w.settled();
    expect((await row(w, 'ada@example.com')).daily_micro).toBe(DAILY - COST);
  });

  it('charges a stream the caller left for the tokens it used', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    const events = [...Array.from({ length: 5 }, () => ({ choices: [{ delta: { content: 'x'.repeat(30) } }] })), { choices: [], usage: USAGE }];
    w.reply({ events });
    const res = await complete(w, token, { ...ask, stream: true });
    const reader = res.body!.getReader();
    await reader.read();
    await reader.cancel();
    await w.settled();
    // The rest was read without the caller, for its usage report: exactly what it cost.
    expect((await row(w, 'ada@example.com')).daily_micro).toBe(DAILY - COST);
  });

  it('charges a stream cut off before its usage for the input and the output that came', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    w.reply({ events: [{ choices: [{ delta: { content: 'x'.repeat(30) } }] }, { choices: [{ delta: { tool_calls: [{ function: { arguments: 'y'.repeat(30) } }] } }] }], breaks: true });
    const streamed = { ...ask, stream: true };
    await (await complete(w, token, streamed)).text().catch(() => '');
    await w.settled();
    // Input: bytes / 3 tokens at $1; output: 60 bytes / 3 = 20 tokens at $4.
    const input = Math.ceil(new TextEncoder().encode(JSON.stringify(streamed)).length / 3);
    const used = DAILY - (await row(w, 'ada@example.com')).daily_micro;
    expect(used).toBe(input + 20 * 4);
    expect(used).toBeLessThan(holdOf(streamed));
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
    expect((await row(w, 'ada@example.com')).daily_micro).toBe(DAILY);
    expect((await w.env.DB.prepare("SELECT micro_usd FROM spend WHERE scope = 'free'").first<{ micro_usd: number }>())!.micro_usd).toBe(0);
  });

  it('refuses requests that are not chat requests, or carry audio or files', async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    expect((await complete(w, token, { model: 'openvaffel' })).status).toBe(400);
    expect((await w.call('POST', '/v1/chat/completions', { token, raw: 'not json', headers: { 'content-type': 'application/json' } })).status).toBe(400);
    expect((await w.call('POST', '/v1/chat/completions', { token, raw: 'x'.repeat(4 * 1024 * 1024 + 1) })).status).toBe(413);
    const audio = { ...ask, messages: [{ role: 'user', content: [{ type: 'input_audio', input_audio: { data: 'AA', format: 'wav' } }] }] };
    expect((await complete(w, token, audio)).status).toBe(400);
    w.reply({ json: { choices: [], usage: USAGE } });
    const picture = { ...ask, messages: [{ role: 'user', content: [{ type: 'text', text: 'this' }, { type: 'image_url', image_url: { url: 'data:image/png;base64,AA' } }] }] };
    expect((await complete(w, token, picture)).status).toBe(200);
  });
});

describe('relaying a stream', () => {
  it('stops reading a stream the caller left once the drain time is up, counting the output that came', async () => {
    const enc = new TextEncoder();
    let sent = 0;
    // A provider that never ends and never reports usage.
    const from = new ReadableStream<Uint8Array>({
      async pull(c) {
        await new Promise((r) => setTimeout(r, 2));
        sent++;
        c.enqueue(enc.encode(`data: ${JSON.stringify({ choices: [{ delta: { content: 'abc' } }] })}\n\n`));
      },
    }, { highWaterMark: 0 });
    const to = new WritableStream<Uint8Array>({
      write() {
        throw new Error('caller gone');
      },
    });
    const out = await relay(from, to, 30);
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

    expect((await body(await w.call('GET', '/v1/account', { token: ada }))).left.usd).toMatchObject({ today: 0, starter: 0.6 });
    w.reply({ json: { choices: [], usage: USAGE } });
    expect((await complete(w, ada)).status).toBe(200);
    const a = await row(w, 'ada@example.com');
    expect(a.daily_micro).toBe(0);
    expect(a.starter_micro).toBe(STARTER - COST);

    // Back to the default from wrangler.toml: from the next day, $0.20 again.
    await w.call('PUT', '/v1/admin/settings', { token: boss, body: { free_daily_usd: null } });
    w.t.now += 86_400_000;
    await complete(w, ada);
    expect((await row(w, 'ada@example.com')).daily_micro).toBe(DAILY - COST);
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
