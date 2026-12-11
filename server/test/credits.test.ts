import { describe, expect, it } from 'vitest';
import { refreshDaily, toppedUp, daysBetween } from '../src/credits';
import { world, type World } from './helpers';

const body = async (r: Response) => (await r.json()) as any;
const ask = { model: 'openvaffel', messages: [{ role: 'user', content: 'Make a tide clock' }] };
const TODAY = '2026-12-10';
const DAY = 86_400_000;

/** Credits as launched: $0.10 each, 5 a day piling up to 30 for Free, 100 a month up to 200 for Pro, no sign-up budget, and a
 *  standard tier whose holds are well above a day's budget's worth of credits (so the start rule decides). */
const CREDITS = {
  CREDIT_USD: '0.1',
  STARTER_USD: '0',
  DAILY_FREE_USD: '0.5',
  FREE_CARRY_MAX_USD: '3',
  PRO_MONTHLY_MAX_USD: '10',
  PRO_CARRY_MAX_USD: '20',
  START_MIN_USD: '0.1',
  OVERDRAFT_USD: '0.3',
  BUILD_USD: '0.5',
  BUILD_USD_BEST: '2',
  MODELS: JSON.stringify({
    // A hold: about 120 tokens in at $2, 1,000 out and 2,000 of thinking at $100 a million: just over $0.30.
    openvaffel: { model: 'mid-1', input: 2, cached_input: 2, output: 100, pro: false, reasoning_tokens: 2000 },
    'openvaffel-best': { model: 'best-1', input: 5, cached_input: 0.5, output: 20, pro: true },
  }),
};

const row = (w: World, email: string) => w.env.DB.prepare('SELECT * FROM accounts WHERE email = ?').bind(email).first<any>();
const daily = async (w: World, email: string) =>
  (await w.env.DB.prepare('SELECT day, micro FROM daily_free WHERE mailbox = (SELECT mailbox FROM accounts WHERE email = ?)').bind(email).first<{ day: string; micro: number }>());
async function setDaily(w: World, email: string, micro: number, day = TODAY) {
  const a = await row(w, email);
  await w.env.DB.prepare('INSERT INTO daily_free (mailbox, day, micro) VALUES (?1, ?2, ?3) ON CONFLICT (mailbox) DO UPDATE SET day = ?2, micro = ?3')
    .bind(a.mailbox, day, micro)
    .run();
}
const complete = (w: World, token: string, headers?: Record<string, string>) => w.call('POST', '/v1/chat/completions', { token, body: ask, headers });
const reply = (w: World, cost: number) => w.reply({ json: { choices: [], usage: { prompt_tokens: 100, completion_tokens: 100, cost } } });

describe('credits', () => {
  it('tops a budget up by what each day or period adds, no higher than what may pile up', () => {
    expect(toppedUp(200_000, 500_000, 3_000_000)).toBe(700_000);
    expect(toppedUp(2_900_000, 500_000, 3_000_000)).toBe(3_000_000);
    // Days away add up, never past the most.
    expect(toppedUp(200_000, 1_500_000, 500_000)).toBe(500_000);
    expect(toppedUp(-100_000, 500_000, 3_000_000)).toBe(400_000);
    expect(daysBetween('2026-12-08', '2026-12-10')).toBe(2);
    expect(daysBetween('2026-11-30', '2026-12-01')).toBe(1);
    expect(daysBetween('2026-12-10', '2026-12-10')).toBe(1);
  });

  it("piles up a day's credits for each day since the last, up to FREE_CARRY_MAX_USD; an overspent day takes from the next", async () => {
    const w = world(CREDITS);
    await w.signIn('ada@example.com');
    const mailbox = (await row(w, 'ada@example.com')).mailbox;
    await setDaily(w, 'ada@example.com', 200_000, '2026-12-08');
    await refreshDaily(w.env, mailbox, TODAY);
    expect(await daily(w, 'ada@example.com')).toEqual({ day: TODAY, micro: 1_200_000 });
    // Once a day only.
    await refreshDaily(w.env, mailbox, TODAY);
    expect((await daily(w, 'ada@example.com'))!.micro).toBe(1_200_000);
    await setDaily(w, 'ada@example.com', 2_900_000, '2026-12-09');
    await refreshDaily(w.env, mailbox, TODAY);
    expect((await daily(w, 'ada@example.com'))!.micro).toBe(3_000_000);
    await setDaily(w, 'ada@example.com', -100_000, '2026-12-09');
    await refreshDaily(w.env, mailbox, TODAY);
    expect((await daily(w, 'ada@example.com'))!.micro).toBe(400_000);
    // A month away: the most that piles up.
    await setDaily(w, 'ada@example.com', 0, '2026-11-01');
    await refreshDaily(w.env, mailbox, TODAY);
    expect((await daily(w, 'ada@example.com'))!.micro).toBe(3_000_000);
  });

  it('keeps the old day as it was with no carry-over set: the rest of the day before goes', async () => {
    const { FREE_CARRY_MAX_USD: _, ...rest } = CREDITS;
    const w = world(rest);
    await w.signIn('ada@example.com');
    const mailbox = (await row(w, 'ada@example.com')).mailbox;
    await setDaily(w, 'ada@example.com', 400_000, '2026-12-05');
    await refreshDaily(w.env, mailbox, TODAY);
    expect((await daily(w, 'ada@example.com'))!.micro).toBe(500_000);
    // What the account says before the first call of the day matches what that call then gives.
    const token = await w.signIn('ada@example.com');
    await setDaily(w, 'ada@example.com', 200_000, '2026-12-07');
    expect((await body(await w.call('GET', '/v1/account', { token }))).credits.left).toBe(5);
    await refreshDaily(w.env, mailbox, TODAY);
    expect((await daily(w, 'ada@example.com'))!.micro).toBe(500_000);
  });

  it('starts a new build with at least START_MIN_USD left even when its hold is more, and lets it finish into the overdraft, no further', async () => {
    const w = world(CREDITS);
    const token = await w.signIn('ada@example.com');
    // 2 credits: less than one call's hold ($0.30+), more than the 1 a build needs to start.
    await setDaily(w, 'ada@example.com', 200_000);
    reply(w, 0.05);
    expect((await complete(w, token, { 'openvaffel-build': 'b1' })).status).toBe(200);
    expect((await daily(w, 'ada@example.com'))!.micro).toBe(150_000);
    // The same build goes on past zero, while its holds stay above the overdraft.
    reply(w, 0.2);
    expect((await complete(w, token, { 'openvaffel-build': 'b1' })).status).toBe(200);
    expect((await daily(w, 'ada@example.com'))!.micro).toBe(-50_000);
    // A new build with nothing left doesn't start.
    const r = await complete(w, token, { 'openvaffel-build': 'b2' });
    expect(r.status).toBe(402);
    expect((await body(r)).error.code).toBe('out_of_credits');
    // A hold that would go below the overdraft doesn't fit, not even for a build going.
    expect((await complete(w, token, { 'openvaffel-build': 'b1' })).status).toBe(402);
    expect((await daily(w, 'ada@example.com'))!.micro).toBe(-50_000);
  });

  it('does not start a new build with less than START_MIN_USD left', async () => {
    const w = world(CREDITS);
    const token = await w.signIn('ada@example.com');
    await setDaily(w, 'ada@example.com', 90_000);
    reply(w, 0.01);
    expect((await complete(w, token, { 'openvaffel-build': 'b1' })).status).toBe(402);
    expect((await daily(w, 'ada@example.com'))!.micro).toBe(90_000);
  });

  it("starts a Pro build on at least START_MIN_USD of the month, too", async () => {
    const w = world(CREDITS);
    const token = await w.signIn('ada@example.com');
    await w.env.DB.prepare("UPDATE accounts SET plan = 'pro', pro_until = ?, period_start = ?, monthly_micro = 200000 WHERE email = 'ada@example.com'")
      .bind(w.t.now + 20 * DAY, w.t.now - 10 * DAY)
      .run();
    reply(w, 0.05);
    expect((await complete(w, token, { 'openvaffel-build': 'p1' })).status).toBe(200);
    expect((await row(w, 'ada@example.com')).monthly_micro).toBe(150_000);
  });

  it('says what is left in credits, Free and Pro, and what each call cost', async () => {
    const w = world(CREDITS);
    const token = await w.signIn('ada@example.com');
    // Not yet given today: yesterday's 1 credit and today's 5.
    await setDaily(w, 'ada@example.com', 100_000, '2026-12-09');
    let me = await body(await w.call('GET', '/v1/account', { token }));
    expect(me.credits).toEqual({
      left: 6,
      plan_left: 6,
      topup: 0,
      per: 5,
      every: 'day',
      max: 30,
      renews_at: Date.parse('2026-12-11T00:00:00Z'),
      new_app: { standard: 5, best: 20 },
      best: false,
    });
    // Old fields stay for apps from before credits.
    expect(me.left.usd.today).toBe(0.6);
    expect(me.daily_usd).toBe(0.5);
    await setDaily(w, 'ada@example.com', 433_333);
    me = await body(await w.call('GET', '/v1/account', { token }));
    expect(me.credits.left).toBe(4.3);
    await setDaily(w, 'ada@example.com', -50_000);
    me = await body(await w.call('GET', '/v1/account', { token }));
    expect(me.credits.left).toBe(0);

    const until = w.t.now + 20 * DAY;
    await w.env.DB.prepare("UPDATE accounts SET plan = 'pro', pro_until = ?, period_start = ?, monthly_micro = 8200000 WHERE email = 'ada@example.com'")
      .bind(until, w.t.now - 10 * DAY)
      .run();
    me = await body(await w.call('GET', '/v1/account', { token }));
    expect(me.credits).toMatchObject({ left: 82, plan_left: 82, per: 100, every: 'month', max: 200, renews_at: until, best: true });
    // An app from before credits: builds no more than the month makes at about $0.50 each.
    expect(me.pro_builds).toMatchObject({ left: 16, of: 20, best_left: 4, best_of: 5 });
    // All best builds used: the best model isn't what a new build gets.
    const a = await row(w, 'ada@example.com');
    for (let i = 0; i < 1000; i++) {
      await w.env.DB.prepare('INSERT INTO pro_builds (account_id, build_id, period_start, best, micro, claimed_at, last_at) VALUES (?, ?, ?, 1, 0, 0, 0)')
        .bind(a.id, `old${i}`, a.period_start)
        .run();
      if (i >= 4) break;
    }
    me = await body(await w.call('GET', '/v1/account', { token }));
    expect(me.credits.best).toBe(false);
    // With little left, a build still starts: old apps see one, never more than the month's.
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = 150000 WHERE id = ?').bind(a.id).run();
    me = await body(await w.call('GET', '/v1/account', { token }));
    expect(me.pro_builds.left).toBe(1);
    expect(me.credits.left).toBe(1.5);
    await w.env.DB.prepare('DELETE FROM pro_builds WHERE account_id = ?').bind(a.id).run();
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = 8200000 WHERE id = ?').bind(a.id).run();

    reply(w, 0.0444);
    const r = await body(await complete(w, token, { 'openvaffel-build': 'p1' }));
    expect(r.usage.openvaffel_credits).toBe(0.444);
    expect(r.usage.cost).toBeUndefined();
  });
});
