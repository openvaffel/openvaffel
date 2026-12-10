import { describe, expect, it } from 'vitest';
import type { Account } from '../src/auth';
import { claimBuild } from '../src/credits';
import { sweep } from '../src/limits';
import { BUILD_LIMIT, PRO_BUSY, PRO_USED, TOO_LARGE_FOR_BUILD, proBudgetUsed } from '../src/proxy';
import { world, type World } from './helpers';

// Pro counts builds: 30 a paid period, the first 5 on the best tier when
// asked for, each build under its tier's cost ceiling, all of them under the
// month's cost backstop (credits.ts).

const body = async (r: Response) => (await r.json()) as any;
const DAY = 86_400_000;
const ask = { model: 'openvaffel', messages: [{ role: 'user', content: 'Make a tide clock' }] };
const best = { ...ask, model: 'openvaffel-best' };
// 10,000 input and 1,000 output tokens: $0.014 on the standard tier ($1 and $4 a million), $0.07 on the best ($5 and $20).
const USAGE = { prompt_tokens: 10_000, completion_tokens: 1_000 };
const COST = 14_000;
const BEST_COST = 70_000;
// The month's cost backstop in most tests: so large it never binds ($1,000).
const MONTH = 1_000_000_000;
/** Past the time a build counts as going after its last call (BUILD_RESERVE_MINUTES). */
const IDLE = 21 * 60_000;
const FLOOR = -300_000;

const row = (w: World, email = 'ada@example.com') => w.env.DB.prepare('SELECT * FROM accounts WHERE email = ?').bind(email).first<any>();
/** Pro, in a paid period that began ten days ago, with `month` left of its cost backstop. */
async function pro(w: World, email = 'ada@example.com', month = MONTH) {
  await w.env.DB.prepare("UPDATE accounts SET plan = 'pro', pro_until = ?, period_start = ?, monthly_micro = ? WHERE email = ?")
    .bind(w.t.now + 20 * DAY, w.t.now - 10 * DAY, month, email)
    .run();
}
const complete = (w: World, token: string, b: unknown = ask, id?: string) =>
  w.call('POST', '/v1/chat/completions', { token, body: b, headers: id ? { 'openvaffel-build': id } : undefined });
const me = async (w: World, token: string) => body(await w.call('GET', '/v1/account', { token }));
const claims = async (w: World) =>
  (await w.env.DB.prepare('SELECT build_id, best, micro FROM pro_builds ORDER BY claimed_at, build_id').all<{ build_id: string; best: number; micro: number }>()).results;
/** The provider model of the last call sent. */
const lastModel = (w: World) => w.sent.at(-1)!.body.model;

async function setup(over = {}) {
  const w = world(over);
  const token = await w.signIn('ada@example.com');
  await pro(w);
  w.reply({ json: { choices: [], usage: USAGE } });
  return { w, token };
}

describe("Pro's builds", () => {
  it('claims one build per build id; its other calls are part of it', async () => {
    const { w, token } = await setup();
    for (let i = 0; i < 3; i++) expect((await complete(w, token, ask, 'b1')).status).toBe(200);
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 29, best_left: 5 });
    expect((await complete(w, token, ask, 'b2')).status).toBe(200);
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 28, best_left: 5 });
    // A call with no build id is a build of its own.
    await complete(w, token);
    await complete(w, token);
    expect((await me(w, token)).pro_builds.left).toBe(26);
    // An answer from the cost backstop, not the free budgets.
    expect((await row(w)).monthly_micro).toBe(MONTH - 6 * COST);
    expect((await row(w)).starter_micro).toBe(600_000);
  });

  it('gives 30 builds a period, then refuses new ones with a message to show; a build already claimed goes on', async () => {
    const { w, token } = await setup();
    for (let i = 1; i <= 30; i++) expect((await complete(w, token, ask, `b${i}`)).status).toBe(200);
    const no = await complete(w, token, ask, 'b31');
    expect(no.status).toBe(402);
    expect((await body(no)).error).toMatchObject({ code: 'out_of_credits', message: PRO_USED });
    expect((await complete(w, token, ask, 'b30')).status).toBe(200);
    expect((await claims(w)).length).toBe(30);
    // Pro doesn't fall back on the free budgets it still has.
    expect((await row(w)).starter_micro).toBe(600_000);
    expect((await me(w, token)).left.builds).toEqual({ low: 0, high: 0 });
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 0, best_left: 0, next_model: null });
  });

  it('runs the first 5 builds asking for the best tier on it, and later ones on the standard tier', async () => {
    const { w, token } = await setup();
    // A build asking for the standard tier leaves the best ones be.
    expect((await complete(w, token, ask, 's1')).status).toBe(200);
    expect(lastModel(w)).toBe('mid-1');
    for (let i = 1; i <= 5; i++) {
      expect((await complete(w, token, best, `b${i}`)).status).toBe(200);
      expect(lastModel(w)).toBe('best-1');
    }
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 24, best_left: 0, next_model: 'openvaffel' });
    const sixth = await complete(w, token, best, 'b6');
    expect(sixth.status).toBe(200);
    expect(lastModel(w)).toBe('mid-1');
    // The answer names the tier that answered.
    expect((await body(sixth)).model).toBe('openvaffel');
    // Each build keeps its tier: a best one still answers on it, a standard one can't ask its way up.
    await complete(w, token, best, 'b1');
    expect(lastModel(w)).toBe('best-1');
    await complete(w, token, best, 's1');
    expect(lastModel(w)).toBe('mid-1');
    expect((await claims(w)).filter((c) => c.best === 1).map((c) => c.build_id)).toEqual(['b1', 'b2', 'b3', 'b4', 'b5']);
    // Metered at the tier that answered.
    expect((await row(w)).monthly_micro).toBe(MONTH - 6 * BEST_COST - 3 * COST);
    // The best tier stays listed for Pro, so an app that asks for it keeps working.
    expect((await body(await w.call('GET', '/v1/models', { token }))).data.map((m: any) => m.id)).toEqual(['openvaffel', 'openvaffel-best']);
  });

  it('never claims more than 30 builds, or more than 5 best ones, however many calls come at once', async () => {
    const { w } = await setup();
    const a = (await row(w)) as Account;
    const got = await Promise.all(Array.from({ length: 45 }, (_, i) => claimBuild(w.env, a, `c${i}`, true, w.t.now)));
    expect(got.filter((c) => c.ok)).toHaveLength(30);
    expect(got.filter((c) => c.ok && c.best)).toHaveLength(5);
    expect(got.filter((c) => c.ok && c.fresh)).toHaveLength(30);
    expect(await claims(w)).toHaveLength(30);
    // The same build claimed again at once: one claim.
    await w.env.DB.prepare('DELETE FROM pro_builds').run();
    const same = await Promise.all(Array.from({ length: 10 }, () => claimBuild(w.env, a, 'one', true, w.t.now)));
    expect(same.every((c) => c.ok && c.best)).toBe(true);
    expect(same.filter((c) => c.ok && c.fresh)).toHaveLength(1);
    expect(await claims(w)).toHaveLength(1);
  });

  it('claims at most the builds left through the endpoint too, with calls at once', async () => {
    const { w, token } = await setup({ CALLS_AT_ONCE: '50', PRO_BUILDS: '3', PRO_BEST_BUILDS: '1' });
    const res = await Promise.all(Array.from({ length: 8 }, (_, i) => complete(w, token, best, `b${i}`)));
    expect(res.filter((r) => r.status === 200)).toHaveLength(3);
    expect(res.filter((r) => r.status === 402)).toHaveLength(5);
    expect((await claims(w)).filter((c) => c.best === 1)).toHaveLength(1);
  });

  it('stops a build once it reaches its ceiling, with no overdraft, and lets a new one start', async () => {
    // $0.03 a build: each call holds about $0.0041 and costs $0.014. A call
    // starts while the build has anything left, so the third (with $0.002
    // left) runs and takes it past; the fourth can't.
    const { w, token } = await setup({ BUILD_MAX_USD_STANDARD: '0.03' });
    for (let i = 0; i < 3; i++) expect((await complete(w, token, ask, 'b1')).status).toBe(200);
    expect((await claims(w))[0]!.micro).toBe(30_000 - 3 * COST);
    const no = await complete(w, token, ask, 'b1');
    expect(no.status).toBe(402);
    expect((await body(no)).error).toMatchObject({ code: 'build_limit', message: BUILD_LIMIT });
    expect((await claims(w))[0]!.micro).toBe(30_000 - 3 * COST);
    // The month was never held for the refused call.
    expect((await row(w)).monthly_micro).toBe(MONTH - 3 * COST);
    expect((await complete(w, token, ask, 'b2')).status).toBe(200);
    expect((await me(w, token)).pro_builds.left).toBe(28);
  });

  it("gives the build back what a call held when Pro's month can't hold it", async () => {
    const { w, token } = await setup();
    expect((await complete(w, token, ask, 'b1')).status).toBe(200);
    const before = (await claims(w))[0]!.micro;
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = ?').bind(FLOOR).run();
    expect((await body(await complete(w, token, ask, 'b1'))).error.code).toBe('pro_budget_used');
    expect((await claims(w))[0]!.micro).toBe(before);
  });

  it('turns away a call too large for a build without spending a build', async () => {
    const { w, token } = await setup({ BUILD_MAX_USD_STANDARD: '0.001' });
    const no = await complete(w, token, ask, 'b1');
    expect(no.status).toBe(413);
    expect((await body(no)).error).toMatchObject({ code: 'too_large', message: TOO_LARGE_FOR_BUILD });
    expect(await claims(w)).toHaveLength(0);
    expect((await me(w, token)).pro_builds.left).toBe(30);
  });

  it("gives best builds only while the month's backstop has room for a best build's reserve, then standard ones, so the 30 hold", async () => {
    const { w, token } = await setup();
    // Room for one best build's reserve ($3.50), and a little more.
    await pro(w, 'ada@example.com', 3_500_000 + 50_000);
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 30, best_left: 5, next_model: 'openvaffel-best' });
    expect((await complete(w, token, best, 'b1')).status).toBe(200);
    expect(lastModel(w)).toBe('best-1');
    // $0.07 spent: no room for another best build. The builds left are counted, not hidden while b1 goes.
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 29, best_left: 0, next_model: 'openvaffel' });
    // While b1 goes, what it may still need is kept for it: a new build is told to try again in a few minutes, and isn't claimed.
    const wait = await complete(w, token, best, 'b2');
    expect(wait.status).toBe(429);
    expect((await body(wait)).error).toMatchObject({ code: 'pro_busy', message: PRO_BUSY });
    expect(await claims(w)).toHaveLength(1);
    // Once it has been idle, a new build runs on the standard tier.
    w.t.now += IDLE;
    expect((await complete(w, token, best, 'b2')).status).toBe(200);
    expect(lastModel(w)).toBe('mid-1');
    // The build already on the best tier stays on it.
    await complete(w, token, best, 'b1');
    expect(lastModel(w)).toBe('best-1');
    expect((await claims(w)).map((c) => [c.build_id, c.best])).toEqual([['b1', 1], ['b2', 0]]);
    w.t.now += IDLE;
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 28, best_left: 0 });
  });

  it("draws the backstop lines exactly at a build's reserve", async () => {
    const { w, token } = await setup();
    // Each build idle before the next, so only the month's own money counts.
    const at = async (month: number, b: unknown, id: string) => {
      w.t.now += IDLE;
      await w.env.DB.prepare('UPDATE accounts SET monthly_micro = ?').bind(month).run();
      return complete(w, token, b, id);
    };
    expect((await at(3_500_000, best, 'b1')).status).toBe(200);
    expect(lastModel(w)).toBe('best-1');
    expect((await at(3_499_999, best, 'b2')).status).toBe(200);
    expect(lastModel(w)).toBe('mid-1');
    // Asking for the standard tier between the lines: a standard build, the best ones untouched.
    w.t.now += IDLE;
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = 3000000').run();
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 28, best_left: 0 });
    expect((await at(3_000_000, ask, 's1')).status).toBe(200);
    expect(lastModel(w)).toBe('mid-1');
    expect((await at(250_000, ask, 's2')).status).toBe(200);
    const no = await at(249_999, ask, 's3');
    expect(no.status).toBe(402);
    expect((await body(no)).error.code).toBe('pro_budget_used');
    expect((await claims(w)).map((c) => [c.build_id, c.best])).toEqual([['b1', 1], ['b2', 0], ['s1', 0], ['s2', 0]]);
    w.t.now += IDLE;
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = 3500000').run();
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 26, best_left: 4, next_model: 'openvaffel-best' });
  });

  it("refuses a new build only when the backstop has no room for a standard build's reserve, saying so; one going finishes into the overdraft", async () => {
    const { w, token } = await setup();
    // Room for one standard build's reserve ($0.25), and a little more.
    await pro(w, 'ada@example.com', 250_000 + 1_000);
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 30, best_left: 0, next_model: 'openvaffel' });
    expect((await complete(w, token, ask, 'b1')).status).toBe(200);
    // $0.014 spent: no room for a standard build's reserve, even once b1 is idle. A new build is refused (and not claimed); the summary says so.
    w.t.now += IDLE;
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 0, best_left: 0, next_model: null });
    expect((await me(w, token)).left.builds).toEqual({ low: 0, high: 0 });
    const no = await complete(w, token, ask, 'b2');
    expect(no.status).toBe(402);
    // pro_until is 20 days from 2026-12-10.
    expect((await body(no)).error).toEqual({ code: 'pro_budget_used', message: proBudgetUsed('December 30'), type: expect.any(String) });
    expect(proBudgetUsed('December 30')).toBe("This month's Pro budget is used up. Builds come back on December 30.");
    expect((await claims(w)).map((c) => c.build_id)).toEqual(['b1']);
    // b1 goes on; calls costing far more than was held take the month to the floor, no further.
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = 1000').run();
    expect((await complete(w, token, ask, 'b1')).status).toBe(200);
    w.reply({ json: { choices: [], usage: { prompt_tokens: 0, completion_tokens: 100_000 } } }); // $0.40
    await complete(w, token, ask, 'b1');
    expect((await row(w)).monthly_micro).toBe(FLOOR);
    expect((await body(await complete(w, token, ask, 'b1'))).error.code).toBe('pro_budget_used');
  });

  it("says when builds come back only while Pro renews and that day is ahead", async () => {
    const { w, token } = await setup();
    await pro(w, 'ada@example.com', 0);
    expect((await body(await complete(w, token, ask, 'a'))).error.message).toBe(proBudgetUsed('December 30'));
    await w.env.DB.prepare('UPDATE accounts SET cancels_at = pro_until').run();
    expect((await body(await complete(w, token, ask, 'b'))).error.message).toBe(proBudgetUsed(null));
    // In the grace after the period's end, with Pro not set to end: no date gone by.
    await w.env.DB.prepare('UPDATE accounts SET cancels_at = NULL, pro_until = ?').bind(w.t.now - 1000).run();
    expect((await body(await complete(w, token, ask, 'c'))).error.message).toBe("This month's Pro budget is used up.");
  });

  it("counts a build as going from the end of its last call, and shows the month less what builds going are kept", async () => {
    const { w, token } = await setup();
    await pro(w, 'ada@example.com', 11_000_000);
    // A call of b1 that runs 15 minutes (each stream event moves the clock 5).
    w.reply({ events: [{ choices: [{ delta: { content: 'x' } }] }, { choices: [], usage: USAGE }], stepMs: 5 * 60_000 });
    const res = await complete(w, token, { ...best, stream: true }, 'b1');
    await res.text();
    await w.settled();
    // $11 less the $0.07 spent and the $3.43 kept for b1 (its $3.50 reserve less what it spent): $7.50 for new builds.
    expect((await me(w, token)).left.usd.month).toBe(7.5);
    // 15 minutes after the call began, but only 30 seconds after it ended: still going.
    w.t.now += 30_000;
    expect((await me(w, token)).left.usd.month).toBe(7.5);
    expect((await me(w, token)).pro_builds).toMatchObject({ best_left: 4, next_model: 'openvaffel-best' });
    w.t.now += IDLE;
    expect((await me(w, token)).left.usd.month).toBe((11_000_000 - BEST_COST) / 1e6);
  });

  it('runs five best builds back to back at what one really costs, then standard ones', async () => {
    const { w, token } = await setup();
    await pro(w, 'ada@example.com', 14_000_000);
    // A best build: ten calls a minute ($0.193 each, $1.93 in all, about what one costs), the next build right after.
    w.reply({ json: { choices: [], usage: { prompt_tokens: 0, completion_tokens: 9_650 } } });
    for (const id of ['b1', 'b2', 'b3', 'b4', 'b5']) {
      expect((await me(w, token)).pro_builds.next_model).toBe('openvaffel-best');
      for (let i = 0; i < 10; i++) {
        expect((await complete(w, token, best, id)).status).toBe(200);
        expect(lastModel(w)).toBe('best-1');
        w.t.now += 6_000;
      }
    }
    expect((await claims(w)).map((c) => c.best)).toEqual([1, 1, 1, 1, 1]);
    // $14 less $9.65: the 25 standard builds still fit.
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 25, best_left: 0, next_model: 'openvaffel' });
    w.reply({ json: { choices: [], usage: USAGE } });
    for (let i = 0; i < 25; i++) {
      expect((await complete(w, token, ask, `s${i}`)).status).toBe(200);
      w.t.now += 6_000;
    }
    expect((await body(await complete(w, token, ask, 'one-more'))).error.code).toBe('out_of_credits');
  });

  it("never lets Pro's builds together spend past the month's backstop", async () => {
    const { w, token } = await setup();
    await pro(w, 'ada@example.com', 14_000_000);
    // Each call costs $1 on the best tier, far past its hold.
    w.reply({ json: { choices: [], usage: { prompt_tokens: 0, completion_tokens: 50_000 } } });
    let refused = 0;
    for (let i = 0; i < 40; i++) {
      const r = await complete(w, token, best, `b${i % 6}`);
      if (r.status !== 200) refused++;
      w.t.now += 60_000;
    }
    expect(refused).toBeGreaterThan(0);
    // What was spent: the $14 and at most the overdraft.
    expect((await row(w)).monthly_micro).toBeGreaterThanOrEqual(FLOOR);
  });

  it("gives a best build's reserve to only one of two claims at once when the month has room for one", async () => {
    const { w } = await setup();
    await pro(w, 'ada@example.com', 3_800_000);
    const a = (await row(w)) as Account;
    const got = await Promise.all([claimBuild(w.env, a, 'x', true, w.t.now), claimBuild(w.env, a, 'y', true, w.t.now)]);
    expect(got.filter((c) => c.ok && c.best)).toHaveLength(1);
    // The other: $0.30 free is room for a standard build's reserve.
    expect(got.filter((c) => c.ok && !c.best)).toHaveLength(1);
    // And the third, with $0.05 left free, none for now: the month itself isn't used up.
    expect(await claimBuild(w.env, a, 'z', true, w.t.now)).toEqual({ ok: false, why: 'busy' });
  });

  it('gives one best build through the endpoint to two calls at once, the other standard', async () => {
    const { w, token } = await setup({ CALLS_AT_ONCE: '50' });
    await pro(w, 'ada@example.com', 6_700_000);
    const res = await Promise.all([complete(w, token, best, 'x'), complete(w, token, best, 'y')]);
    expect(res.map((r) => r.status)).toEqual([200, 200]);
    expect(w.sent.filter((c) => c.url.endsWith('/chat/completions')).map((c) => c.body.model).sort()).toEqual(['best-1', 'mid-1']);
  });

  it("doesn't spend a build whose first call the provider failed", async () => {
    const { w, token } = await setup();
    w.reply({ status: 500 });
    expect((await complete(w, token, best, 'b1')).status).toBe(502);
    expect(await claims(w)).toHaveLength(0);
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 30, best_left: 5 });
    // A later call of a build already going doesn't give the build back.
    w.reply({ json: { choices: [], usage: USAGE } });
    await complete(w, token, best, 'b2');
    w.reply({ status: 500 });
    await complete(w, token, best, 'b2');
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 29, best_left: 4 });
  });

  it('gives no builds before the first payment', async () => {
    const { w, token } = await setup();
    await w.env.DB.prepare('UPDATE accounts SET period_start = NULL').run();
    expect((await body(await complete(w, token, ask, 'b1'))).error).toMatchObject({ code: 'out_of_credits', message: PRO_USED });
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 0, best_left: 0, next_model: null });
  });

  it("still answers what the first app reads: the plan and about how many builds, now the builds left", async () => {
    const { w, token } = await setup();
    await complete(w, token, best, 'b1');
    const a = await me(w, token);
    expect(a).toMatchObject({ email: 'ada@example.com', plan: 'pro', past_due: false, left: { builds: { low: 29, high: 29 } } });
    expect(Number.isInteger(a.left.builds.low) && Number.isInteger(a.left.builds.high)).toBe(true);
    // The month less b1's spend and what is kept for it while it goes ($3.50 in all).
    expect(a.left.usd).toEqual({ month: (MONTH - 3_500_000) / 1e6, today: 0, starter: 0, total: (MONTH - 3_500_000) / 1e6 });
    expect(a.pro_builds).toEqual({ left: 29, of: 30, best_left: 4, best_of: 5, next_model: 'openvaffel-best', period_end: a.pro_until });
    // Free: as before, no Pro builds.
    const bob = await w.signIn('bob@example.com');
    expect(await me(w, bob)).toMatchObject({ plan: 'free', pro_builds: null, left: { builds: { low: 3, high: 4 } } });
  });

  it("starts a new period with all its builds; the sweep clears the last period's once a day has passed", async () => {
    const { w, token } = await setup();
    for (let i = 1; i <= 6; i++) await complete(w, token, best, `b${i}`);
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 24, best_left: 0 });
    // A new paid period (paddle.ts moves period_start).
    await w.env.DB.prepare('UPDATE accounts SET period_start = ?').bind(w.t.now).run();
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 30, best_left: 5 });
    // A build id from the last period is a build of this one: claimed afresh, its tier as a new build's.
    await complete(w, token, best, 'b5');
    expect(lastModel(w)).toBe('best-1');
    expect((await me(w, token)).pro_builds).toMatchObject({ left: 29, best_left: 4 });
    await complete(w, token, best, 'n1');
    expect(lastModel(w)).toBe('best-1');
    await sweep(w.env, w.t.now, 365 * DAY);
    expect(await claims(w)).toHaveLength(7);
    await sweep(w.env, w.t.now + DAY, 365 * DAY);
    expect((await claims(w)).map((c) => c.build_id)).toEqual(['b5', 'n1']);
  });

  it("goes with the account when it's deleted", async () => {
    const w = world();
    const token = await w.signIn('ada@example.com');
    const id = (await row(w)).id;
    await w.env.DB.prepare("INSERT INTO pro_builds (account_id, build_id, period_start, best, micro, claimed_at, last_at) VALUES (?, 'b1', 0, 1, 0, 0, 0)").bind(id).run();
    expect((await w.call('DELETE', '/v1/account', { token })).status).toBe(200);
    expect(await claims(w)).toHaveLength(0);
  });
});
