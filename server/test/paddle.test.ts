import { describe, expect, it } from 'vitest';

import { world, type World } from './helpers';

const body = async (r: Response) => (await r.json()) as any;
const DAY = 86_400_000;
const iso = (ms: number) => new Date(ms).toISOString();

async function sign(raw: string, ts: number, secret = 'whsec'): Promise<string> {
  const key = await crypto.subtle.importKey('raw', new TextEncoder().encode(secret), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  const sig = new Uint8Array(await crypto.subtle.sign('HMAC', key, new TextEncoder().encode(`${ts}:${raw}`)));
  return `ts=${ts};h1=${[...sig].map((b) => b.toString(16).padStart(2, '0')).join('')}`;
}

let n = 0;
async function send(w: World, event: Record<string, unknown>, o: { secret?: string; ts?: number } = {}) {
  const raw = JSON.stringify({ event_id: `evt_${++n}`, occurred_at: iso(w.t.now), ...event });
  const ts = o.ts ?? Math.floor(w.t.now / 1000);
  return w.call('POST', '/v1/paddle/webhook', { raw, headers: { 'paddle-signature': await sign(raw, ts, o.secret), 'content-type': 'application/json' } });
}

const items = [{ price: { id: 'pri_pro' }, quantity: 1 }];
const sub = (account: string, status: string, start: number, extra: Record<string, unknown> = {}) => ({
  event_type: `subscription.${status === 'active' ? 'activated' : status === 'canceled' ? 'canceled' : status === 'past_due' ? 'past_due' : 'updated'}`,
  data: { id: 'sub_1', status, customer_id: 'ctm_1', custom_data: { account_id: account }, items, current_billing_period: { starts_at: iso(start), ends_at: iso(start + 30 * DAY) }, ...extra },
});
const paid = (account: string, start: number, subscription = 'sub_1') => ({
  event_type: 'transaction.completed',
  data: { id: `txn_${start}`, status: 'completed', subscription_id: subscription, customer_id: 'ctm_1', custom_data: { account_id: account }, items, billing_period: { starts_at: iso(start), ends_at: iso(start + 30 * DAY) } },
});

async function setup(over: Parameters<typeof world>[0] = {}) {
  const w = world(over);
  const token = await w.signIn('ada@example.com');
  const id = (await w.env.DB.prepare('SELECT id FROM accounts').first<{ id: string }>())!.id;
  const me = async () => body(await w.call('GET', '/v1/account', { token }));
  const row = () => w.env.DB.prepare('SELECT * FROM accounts WHERE id = ?').bind(id).first<any>();
  return { w, token, id, me, row };
}

describe('Paddle', () => {
  it('opens a checkout for Pro tied to the account', async () => {
    const { w, token, id } = await setup();
    const res = await w.call('POST', '/v1/checkout', { token });
    expect(await body(res)).toEqual({ url: 'https://pay.test/?_ptxn=txn_1', price_id: 'pri_pro', custom_data: { account_id: id } });
    const out = w.sent.at(-1)!;
    expect(out.auth).toBe('Bearer paddle-key');
    expect(out.body).toMatchObject({ items: [{ price_id: 'pri_pro', quantity: 1 }], custom_data: { account_id: id } });
  });

  it('turns away events not signed by Paddle, or too old', async () => {
    const { w, id } = await setup();
    expect((await send(w, paid(id, w.t.now), { secret: 'wrong' })).status).toBe(401);
    expect((await send(w, paid(id, w.t.now), { ts: Math.floor(w.t.now / 1000) - 301 })).status).toBe(401);
    expect((await w.call('POST', '/v1/paddle/webhook', { raw: '{}' })).status).toBe(401);
    expect((await w.env.DB.prepare('SELECT plan FROM accounts').first<{ plan: string }>())!.plan).toBe('free');
  });

  it('runs a subscription: active, a month of builds, cancelled at the period end, then Free', async () => {
    const { w, id, me, row } = await setup();
    const start = w.t.now;
    expect((await send(w, sub(id, 'active', start))).status).toBe(200);
    expect((await send(w, paid(id, start))).status).toBe(200);
    expect(await me()).toMatchObject({
      plan: 'pro',
      pro_until: start + 30 * DAY,
      cancels_at: null,
      left: { usd: { month: 14 }, builds: { low: 30, high: 30 } },
      pro_builds: { left: 30, of: 30, best_left: 5, best_of: 5, next_model: 'openvaffel-best', period_end: start + 30 * DAY },
    });

    // Cancelled: Pro to the period's end.
    w.t.now += 10 * DAY;
    await send(w, sub(id, 'active', start, { scheduled_change: { action: 'cancel', effective_at: iso(start + 30 * DAY) } }));
    expect(await me()).toMatchObject({ plan: 'pro', cancels_at: start + 30 * DAY });

    // At the end Paddle says canceled: Free, and Pro's builds left go.
    w.t.now = start + 30 * DAY;
    await send(w, sub(id, 'canceled', start));
    expect(await me()).toMatchObject({ plan: 'free', pro_until: null, left: { usd: { month: 0 } }, pro_builds: null });
    expect((await row()).monthly_micro).toBe(0);
  });

  it('fills the month once per paid period, and again at the next, less what the last one overspent', async () => {
    const { w, id, row } = await setup();
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = ?').bind(1_000_000).run();
    // The same period paid for again (a retried or second event): no new builds.
    await send(w, paid(id, start));
    expect((await row()).monthly_micro).toBe(1_000_000);
    // The next period: a full month, the rest of the last one gone.
    w.t.now = start + 30 * DAY;
    await send(w, paid(id, start + 30 * DAY));
    const a = await row();
    expect(a.monthly_micro).toBe(14_000_000);
    expect(a.pro_until).toBe(start + 60 * DAY);
    // A month that ended overspent (a build finishing past it) pays it back from the next.
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = -200000').run();
    w.t.now = start + 60 * DAY;
    await send(w, paid(id, start + 60 * DAY));
    expect((await row()).monthly_micro).toBe(13_800_000);
    // A late or retried payment for an earlier period fills nothing.
    await send(w, { ...paid(id, start + 30 * DAY), data: { ...paid(id, start + 30 * DAY).data, id: 'txn_late' } });
    expect((await row()).monthly_micro).toBe(13_800_000);
  });

  it('carries what a period left into the next, up to PRO_CARRY_MAX_USD, and still takes back what one overspent', async () => {
    const { w, id, row } = await setup({ PRO_MONTHLY_MAX_USD: '10', PRO_CARRY_MAX_USD: '20' });
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    expect((await row()).monthly_micro).toBe(10_000_000);
    // $4 left: the next period adds its $10 to it.
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = 4000000').run();
    w.t.now = start + 30 * DAY;
    await send(w, paid(id, start + 30 * DAY));
    expect((await row()).monthly_micro).toBe(14_000_000);
    // Never more than $20 in all.
    w.t.now = start + 60 * DAY;
    await send(w, paid(id, start + 60 * DAY));
    expect((await row()).monthly_micro).toBe(20_000_000);
    w.t.now = start + 90 * DAY;
    await send(w, paid(id, start + 90 * DAY));
    expect((await row()).monthly_micro).toBe(20_000_000);
    // Overspent: the next period pays it back.
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = -200000').run();
    w.t.now = start + 120 * DAY;
    await send(w, paid(id, start + 120 * DAY));
    expect((await row()).monthly_micro).toBe(9_800_000);
  });

  it('applies an event once, and an older one not at all', async () => {
    const { w, id, me } = await setup();
    const start = w.t.now;
    await send(w, paid(id, start));
    const raw = JSON.stringify({ event_id: 'evt_same', occurred_at: iso(w.t.now), ...sub(id, 'active', start) });
    const headers = { 'paddle-signature': await sign(raw, Math.floor(w.t.now / 1000)) };
    expect(await body(await w.call('POST', '/v1/paddle/webhook', { raw, headers }))).toMatchObject({ result: 'pro (active)' });
    expect(await body(await w.call('POST', '/v1/paddle/webhook', { raw, headers }))).toMatchObject({ result: 'seen' });

    w.t.now += 1000;
    await send(w, sub(id, 'canceled', start));
    // An activation that happened before the cancellation, arriving late.
    const late = JSON.stringify({ event_id: 'evt_late', occurred_at: iso(start + 500), ...sub(id, 'active', start) });
    const res = await w.call('POST', '/v1/paddle/webhook', { raw: late, headers: { 'paddle-signature': await sign(late, Math.floor(w.t.now / 1000)) } });
    expect(await body(res)).toMatchObject({ result: 'stale' });
    expect((await me()).plan).toBe('free');
  });

  it('keeps Pro for a while when a renewal fails, without a new month', async () => {
    const { w, id, me, row } = await setup();
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = ?').bind(500_000).run();
    // The renewal fails; Paddle moves the subscription to the next period but nothing is paid.
    w.t.now = start + 30 * DAY + 1000;
    await send(w, sub(id, 'past_due', start + 30 * DAY));
    expect(await me()).toMatchObject({ plan: 'pro', past_due: true, pro_until: start + 30 * DAY, left: { usd: { month: 0.5 } } });
    // Seven days past the paid period: Free, until a payment completes.
    w.t.now = start + 37 * DAY + 1000;
    expect(await me()).toMatchObject({ plan: 'free' });
    await send(w, sub(id, 'active', start + 30 * DAY));
    await send(w, paid(id, start + 30 * DAY));
    expect(await me()).toMatchObject({ plan: 'pro', past_due: false, left: { usd: { month: 14 } } });
    expect((await row()).period_start).toBe(start + 30 * DAY);
  });

  it('gives no Pro for a renewal not paid for, whatever order Paddle sends its news in', async () => {
    const { w, id, me } = await setup();
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    // The renewal: Paddle moves the subscription on (still active) before the card is charged; then the charge fails.
    w.t.now = start + 30 * DAY;
    await send(w, sub(id, 'active', start + 30 * DAY));
    expect(await me()).toMatchObject({ plan: 'pro', pro_until: start + 30 * DAY });
    w.t.now += 1000;
    await send(w, sub(id, 'past_due', start + 30 * DAY));
    expect(await me()).toMatchObject({ plan: 'pro', past_due: true, pro_until: start + 30 * DAY });
    // Pro ends seven days past the paid period, not a month and seven days.
    w.t.now = start + 37 * DAY + 1000;
    expect(await me()).toMatchObject({ plan: 'free', pro_builds: null });
    // The retry is paid: Pro again, with a new month.
    await send(w, paid(id, start + 30 * DAY));
    expect(await me()).toMatchObject({ plan: 'pro', past_due: true, pro_until: start + 60 * DAY, pro_builds: { left: 30 } });
  });

  it('is Pro only once the first payment completes, so a new subscriber keeps Free meanwhile', async () => {
    const { w, id, me } = await setup();
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    expect(await me()).toMatchObject({ plan: 'free', pro_builds: null, left: { usd: { starter: 0.6 } } });
    await send(w, paid(id, start));
    expect(await me()).toMatchObject({ plan: 'pro', pro_until: start + 30 * DAY, pro_builds: { left: 30 } });
  });

  it('ignores other prices and other events, waits for an account it does not know, and lets go of one that is gone', async () => {
    const { w, id, me } = await setup();
    const other = paid(id, w.t.now);
    other.data.items = [{ price: { id: 'pri_other' }, quantity: 1 }];
    expect(await body(await send(w, other))).toMatchObject({ result: 'not pro (transaction.completed)' });
    expect(await body(await send(w, { event_type: 'customer.updated', data: {} }))).toMatchObject({ result: 'ignored customer.updated' });
    expect((await me()).plan).toBe('free');
    // Nothing it can match yet: 404, so Paddle retries.
    const unmatched = paid(id, w.t.now);
    unmatched.data.custom_data = null as never;
    unmatched.data.customer_id = 'ctm_unknown';
    expect((await send(w, unmatched)).status).toBe(404);
    // An account that is gone: nothing to retry for.
    const t = await w.signIn('gone@example.com');
    const gone = (await w.env.DB.prepare("SELECT id FROM accounts WHERE email = 'gone@example.com'").first<{ id: string }>())!.id;
    await w.call('DELETE', '/v1/account', { token: t });
    const late = await send(w, sub(gone, 'canceled', w.t.now));
    expect(late.status).toBe(200);
    expect(await body(late)).toMatchObject({ result: 'account gone (subscription.canceled)' });
  });

  it('applies one event delivered twice at the same moment once', async () => {
    const { w, id } = await setup();
    const raw = JSON.stringify({ event_id: 'evt_twice', occurred_at: iso(w.t.now), ...sub(id, 'active', w.t.now) });
    // The payment came first, so the subscription's news makes it Pro.
    await send(w, paid(id, w.t.now));
    await w.env.DB.prepare("DELETE FROM stats WHERE metric = 'pro_new'").run();
    await w.env.DB.prepare("UPDATE accounts SET plan = 'free'").run();
    const headers = { 'paddle-signature': await sign(raw, Math.floor(w.t.now / 1000)) };
    const results = await Promise.all([1, 2].map(async () => (await body(await w.call('POST', '/v1/paddle/webhook', { raw, headers }))).result));
    expect(results.sort()).toEqual(['pro (active)', 'seen']);
    expect(await w.env.DB.prepare("SELECT value FROM stats WHERE metric = 'pro_new'").first('value')).toBe(1);
  });

  it("can't be taken over by someone else's subscription naming the account", async () => {
    const { w, id, me, row } = await setup();
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    // Someone else pays with this account's id in custom_data (Paddle.js lets a page set it), then cancels.
    w.t.now += 60_000;
    const theirs = (status: string) => {
      const e = sub(id, status, w.t.now);
      e.data.id = 'sub_A';
      e.data.customer_id = 'ctm_A';
      return e;
    };
    expect(await body(await send(w, theirs('active')))).toMatchObject({ result: 'other subscription (the account has its own)' });
    w.t.now += 60_000;
    await send(w, theirs('canceled'));
    expect(await me()).toMatchObject({ plan: 'pro', left: { usd: { month: 14 } } });
    expect((await row()).paddle_subscription).toBe('sub_1');
  });

  it("carries on with the account's other live subscription when its own ends", async () => {
    const { w, id, me } = await setup();
    const start = w.t.now;
    await send(w, paid(id, start));
    await send(w, sub(id, 'active', start, { scheduled_change: { action: 'cancel', effective_at: iso(start + 30 * DAY) } }));
    // Bought again before the first ends: the new one takes over.
    w.t.now += DAY;
    const second = sub(id, 'active', start + DAY);
    second.data.id = 'sub_2';
    await send(w, second);
    await send(w, paid(id, start + DAY, 'sub_2'));
    // Its own (the new one) is cancelled: the first, still running, carries on with its period.
    w.t.now += 1000;
    const cancelled = sub(id, 'canceled', start + DAY);
    cancelled.data.id = 'sub_2';
    await send(w, cancelled);
    expect(await me()).toMatchObject({ plan: 'pro', pro_until: start + 30 * DAY });
  });

  it("keeps Pro when a refunded subscription's account has another one still paid for", async () => {
    const { w, id, me, row } = await setup();
    const start = w.t.now;
    await send(w, paid(id, start));
    await send(w, sub(id, 'active', start, { scheduled_change: { action: 'cancel', effective_at: iso(start + 30 * DAY) } }));
    // Bought again before the first ends: the new one takes over; its payment is then refunded in full.
    w.t.now += DAY;
    const second = sub(id, 'active', start + DAY);
    second.data.id = 'sub_2';
    await send(w, second);
    await send(w, paid(id, start + DAY, 'sub_2'));
    expect((await row()).paddle_subscription).toBe('sub_2');
    const refund = { event_type: 'adjustment.updated', data: { id: 'adj_two', action: 'refund', status: 'approved', type: 'full', transaction_id: `txn_${start + DAY}` } };
    await send(w, refund);
    // The first, still paid for, carries on to its own period's end.
    expect(await row()).toMatchObject({ plan: 'pro', pro_until: start + 30 * DAY, paddle_subscription: 'sub_1' });
    expect(await me()).toMatchObject({ plan: 'pro' });
  });

  it("keeps the account's first Paddle customer when news names another", async () => {
    const { w, id, row } = await setup();
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    expect((await row()).paddle_customer).toBe('ctm_1');
    w.t.now += 60_000;
    const other = sub(id, 'active', start);
    other.data.customer_id = 'ctm_other';
    await send(w, other);
    expect((await row()).paddle_customer).toBe('ctm_1');
  });

  it('limits how many checkouts one account opens', async () => {
    const { w, token } = await setup();
    let last = 0;
    for (let i = 0; i < 25; i++) last = (await w.call('POST', '/v1/checkout', { token })).status;
    expect(last).toBe(429);
  });

  it('counts new and cancelled subscriptions in the daily stats', async () => {
    const { w, id } = await setup();
    const boss = await w.maker('boss');
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    w.t.now += 1000;
    await send(w, sub(id, 'canceled', start));
    const s = await body(await w.call('GET', '/v1/admin/stats?days=1', { token: boss }));
    expect(s.days[0]).toMatchObject({ pro_new: 1, pro_cancelled: 1 });
    expect(s.pro_subscribers).toBe(0);
  });

  it('lets a new subscription take over, and news of the old one change nothing', async () => {
    const { w, id, me } = await setup();
    const start = w.t.now;
    await send(w, paid(id, start));
    await send(w, sub(id, 'active', start, { scheduled_change: { action: 'cancel', effective_at: iso(start + 30 * DAY) } }));
    // Bought again before the first ends.
    w.t.now += DAY;
    const second = sub(id, 'active', start + DAY);
    second.data.id = 'sub_2';
    await send(w, second);
    await send(w, paid(id, start + DAY, 'sub_2'));
    w.t.now = start + 30 * DAY;
    expect(await body(await send(w, sub(id, 'canceled', start)))).toMatchObject({ result: 'other subscription (the account has its own)' });
    expect((await me()).plan).toBe('pro');
  });

  it('brings nothing back with a payment arriving after its subscription was cancelled', async () => {
    const { w, id, me } = await setup();
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    w.t.now += 1000;
    await send(w, sub(id, 'canceled', start));
    await send(w, paid(id, start));
    expect(await me()).toMatchObject({ plan: 'free', left: { usd: { month: 0 } } });
  });

  it('ends Pro when the payment for its period is refunded or charged back in full, not for a partial or older one', async () => {
    const { w, id, me } = await setup();
    const start = w.t.now;
    const adjust = (action: string, txn: string, status = 'approved', type = 'full') => ({
      event_type: status === 'approved' ? 'adjustment.updated' : 'adjustment.created',
      data: { id: `adj_${++n}`, action, status, type, transaction_id: txn, subscription_id: 'sub_1', customer_id: 'ctm_1', items: [] },
    });
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    w.t.now = start + 30 * DAY;
    await send(w, paid(id, start + 30 * DAY));
    // The first month's payment refunded: the paid month now is the second one, so nothing changes.
    expect(await body(await send(w, adjust('refund', `txn_${start}`)))).toMatchObject({ result: 'adjustment of no newest paid period' });
    // A refund asked for but not approved, and a partial one: nothing yet.
    await send(w, adjust('refund', `txn_${start + 30 * DAY}`, 'pending_approval'));
    await send(w, adjust('refund', `txn_${start + 30 * DAY}`, 'approved', 'partial'));
    expect(await me()).toMatchObject({ plan: 'pro', pro_builds: { left: 30 } });
    // In full: Pro and its month end now, and Paddle's later news of the subscription brings neither back.
    expect(await body(await send(w, adjust('refund', `txn_${start + 30 * DAY}`)))).toMatchObject({ result: 'refund: Pro ended' });
    expect(await me()).toMatchObject({ plan: 'free', pro_builds: null, left: { usd: { month: 0 } } });
    w.t.now += 1000;
    await send(w, sub(id, 'active', start + 30 * DAY));
    expect((await me()).plan).toBe('free');
    // A later payment brings Pro back.
    w.t.now = start + 60 * DAY;
    await send(w, paid(id, start + 60 * DAY));
    expect(await me()).toMatchObject({ plan: 'pro', pro_builds: { left: 30 } });
    expect(await body(await send(w, adjust('chargeback', `txn_${start + 60 * DAY}`)))).toMatchObject({ result: 'chargeback: Pro ended' });
    expect((await me()).plan).toBe('free');
  });

  it("takes a payment's period from its subscription when the payment names none, and waits for one when neither does", async () => {
    const { w, id, me } = await setup();
    const start = w.t.now;
    const bare = (txn: string) => {
      const t = paid(id, start) as any;
      delete t.data.billing_period;
      t.data.id = txn;
      return t;
    };
    // No period anywhere yet: Paddle is asked to send it again.
    expect((await send(w, bare('txn_a'))).status).toBe(404);
    await send(w, sub(id, 'active', start));
    expect((await send(w, bare('txn_a'))).status).toBe(200);
    expect(await me()).toMatchObject({ plan: 'pro', pro_until: start + 30 * DAY, pro_builds: { left: 30 } });
  });

  it('gives a new month only for a payment of a later period, not a mid-period or second payment', async () => {
    const { w, id, row } = await setup();
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    await w.env.DB.prepare('UPDATE accounts SET monthly_micro = 1000 WHERE id = ?').bind(id).run();
    // A charge in the middle of the period (a change of plan, say), and a second payment for the same period.
    w.t.now += 10 * DAY;
    const mid = { event_type: 'transaction.completed', data: { ...paid(id, start).data, id: 'txn_mid', billing_period: { starts_at: iso(w.t.now), ends_at: iso(start + 30 * DAY) } } };
    expect(await body(await send(w, mid))).toMatchObject({ result: 'paid, not a new period' });
    const again = { ...paid(id, start), data: { ...paid(id, start).data, id: 'txn_again', details: { totals: { total: '0' } } } };
    await send(w, again);
    expect(await row()).toMatchObject({ monthly_micro: 1000, period_start: start });
    // The refund of the real payment still ends Pro.
    const refund = { event_type: 'adjustment.updated', data: { id: 'adj_x', action: 'refund', status: 'approved', type: 'full', transaction_id: `txn_${start}` } };
    expect(await body(await send(w, refund))).toMatchObject({ result: 'refund: Pro ended' });
  });

  it('takes a payment for a period started afresh that ends later, and has a renewal with no period of its own wait for its subscription', async () => {
    const { w, id, me } = await setup();
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    // The period starts afresh on day 20 (resumed, say): paid to day 50.
    w.t.now = start + 20 * DAY;
    await send(w, paid(id, start + 20 * DAY));
    w.t.now = start + 33 * DAY;
    expect(await me()).toMatchObject({ plan: 'pro', pro_until: start + 50 * DAY });
    // The renewal on day 50 names no period and comes before its subscription's news: tried again, then taken.
    w.t.now = start + 50 * DAY;
    const bare = paid(id, start + 50 * DAY) as any;
    delete bare.data.billing_period;
    expect((await send(w, bare)).status).toBe(404);
    await send(w, sub(id, 'active', start + 50 * DAY));
    expect((await send(w, bare)).status).toBe(200);
    expect(await me()).toMatchObject({ plan: 'pro', pro_until: start + 80 * DAY });
  });

  it('keeps no zero-value payment as the one a refund takes back', async () => {
    const { w, id, row } = await setup();
    const start = w.t.now;
    await send(w, sub(id, 'active', start));
    const free = { ...paid(id, start), data: { ...paid(id, start).data, details: { totals: { total: '0' } } } };
    await send(w, free);
    expect((await w.env.DB.prepare('SELECT paid_txn FROM subscriptions').first<any>()).paid_txn).toBeNull();
    expect((await row()).plan).toBe('pro');
  });

  it('counts only a refund in full, takes a chargeback without approval, and gives Pro back when a chargeback is reversed', async () => {
    const { w, id, me } = await setup();
    const start = w.t.now;
    const adjust = (action: string, type: unknown, status = 'approved') => ({
      event_type: 'adjustment.created',
      data: { id: `adj_${++n}`, action, status, type, transaction_id: `txn_${start}`, subscription_id: 'sub_1', items: [] },
    });
    await send(w, sub(id, 'active', start));
    await send(w, paid(id, start));
    // No type: not taken as a refund in full.
    await send(w, adjust('refund', undefined));
    expect((await me()).plan).toBe('pro');
    // A chargeback whatever its status, unless rejected.
    await send(w, adjust('chargeback', 'full', 'rejected'));
    expect((await me()).plan).toBe('pro');
    expect(await body(await send(w, adjust('chargeback', 'full', 'pending_approval')))).toMatchObject({ result: 'chargeback: Pro ended' });
    expect((await me()).plan).toBe('free');
    // Reversed: the period is paid for again, with its month.
    expect(await body(await send(w, adjust('chargeback_reverse', 'full')))).toMatchObject({ result: 'chargeback reversed: paid' });
    expect(await me()).toMatchObject({ plan: 'pro', pro_until: start + 30 * DAY, pro_builds: { left: 30 } });
  });

  it("never marks an account Pro, or counts it a new subscriber, before it has paid", async () => {
    const { w, id, row } = await setup();
    const boss = await w.maker('boss');
    await send(w, sub(id, 'active', w.t.now));
    expect((await row()).plan).toBe('free');
    const s = await body(await w.call('GET', '/v1/admin/stats?days=1', { token: boss }));
    expect(s.days[0].pro_new ?? 0).toBe(0);
    await send(w, paid(id, w.t.now));
    expect((await row()).plan).toBe('pro');
  });

  it('lets an account whose subscription is paused be deleted', async () => {
    const { w, token, id } = await setup();
    await send(w, paid(id, w.t.now));
    await send(w, sub(id, 'active', w.t.now));
    w.t.now += 1000;
    await send(w, { ...sub(id, 'paused', w.t.now - 1000), event_type: 'subscription.paused' });
    expect((await w.call('DELETE', '/v1/account', { token })).status).toBe(200);
  });

  it("won't delete an account while Pro is still renewing, through any of its subscriptions", async () => {
    const { w, token, id } = await setup();
    await send(w, sub(id, 'active', w.t.now));
    expect((await body(await w.call('DELETE', '/v1/account', { token }))).error.code).toBe('cancel_pro_first');
    // Its own set to cancel, but a second one bought meanwhile still renews.
    w.t.now += 1000;
    await send(w, sub(id, 'active', w.t.now, { scheduled_change: { action: 'cancel', effective_at: iso(w.t.now + 30 * DAY) } }));
    const second = sub(id, 'active', w.t.now);
    second.data.id = 'sub_2';
    w.t.now += 1000;
    await send(w, second);
    expect((await body(await w.call('DELETE', '/v1/account', { token }))).error.code).toBe('cancel_pro_first');
    w.t.now += 1000;
    const ended = sub(id, 'canceled', w.t.now);
    ended.data.id = 'sub_2';
    await send(w, ended);
    expect((await w.call('DELETE', '/v1/account', { token })).status).toBe(200);
    // Later news of its subscription, even without the account's id, is let go.
    const late = sub(id, 'canceled', w.t.now);
    late.data.custom_data = null as never;
    expect((await send(w, late)).status).toBe(200);
    // What is kept of it ties it to no one.
    expect(await w.env.DB.prepare('SELECT COUNT(*) AS n FROM subscriptions WHERE account_id IS NOT NULL OR customer IS NOT NULL').first('n')).toBe(0);
  });
});

describe("Paddle's customer portal", () => {
  const PORTAL = 'https://paddle.test/customers/ctm_1/portal-sessions';
  const portalAnswer = () => Response.json({ data: { id: 'cpls_1', urls: { general: { overview: 'https://customer-portal.paddle.test/cpl_1?token=t' } } } }, { status: 201 });

  it('opens on the account\'s own subscription, for an account Paddle knows', async () => {
    const { w, token, id } = await setup();
    await send(w, sub(id, 'active', w.t.now));
    await send(w, paid(id, w.t.now));
    w.route(PORTAL, portalAnswer);
    const res = await w.call('POST', '/v1/billing/portal', { token });
    expect(res.status).toBe(200);
    expect(await body(res)).toEqual({ url: 'https://customer-portal.paddle.test/cpl_1?token=t' });
    const out = w.sent.at(-1)!;
    expect(out.url).toBe(PORTAL);
    expect(out.auth).toBe('Bearer paddle-key');
    expect(out.body).toEqual({ subscription_ids: ['sub_1'] });
  });

  it('opens without a subscription when the account has none on record', async () => {
    const { w, token, id } = await setup();
    // Paid, but no subscription named: Paddle knows the customer only.
    await w.env.DB.prepare("UPDATE accounts SET paddle_customer = 'ctm_1' WHERE id = ?").bind(id).run();
    w.route(PORTAL, portalAnswer);
    expect((await w.call('POST', '/v1/billing/portal', { token })).status).toBe(200);
    expect(w.sent.at(-1)!.body).toEqual({});
  });

  it('is refused signed out, and for an account that never paid', async () => {
    const { w, token } = await setup();
    expect((await w.call('POST', '/v1/billing/portal')).status).toBe(401);
    const res = await w.call('POST', '/v1/billing/portal', { token });
    expect(res.status).toBe(404);
    expect((await body(res)).error.code).toBe('no_subscription');
    expect(w.sent.some((s) => s.url.includes('/portal-sessions'))).toBe(false);
  });

  it('says so when Paddle fails, or answers without a link', async () => {
    const { w, token, id } = await setup();
    await send(w, sub(id, 'active', w.t.now));
    await send(w, paid(id, w.t.now));
    w.route(PORTAL, () => new Response('{"error":{"detail":"secret"}}', { status: 500 }));
    let res = await w.call('POST', '/v1/billing/portal', { token });
    expect(res.status).toBe(502);
    expect((await body(res)).error).toMatchObject({ code: 'portal_failed', message: "Pro's billing page couldn't be opened. Try again in a moment." });
    w.route(PORTAL, () => Response.json({ data: { urls: { general: {} } } }));
    expect((await w.call('POST', '/v1/billing/portal', { token })).status).toBe(502);
    w.route(PORTAL, () => Response.json({ data: { urls: { general: { overview: 'http://not-https.test/' } } } }));
    expect((await w.call('POST', '/v1/billing/portal', { token })).status).toBe(502);
  });

  it('limits how many portal links one account asks for', async () => {
    const { w, token, id } = await setup();
    await send(w, sub(id, 'active', w.t.now));
    await send(w, paid(id, w.t.now));
    w.route(PORTAL, portalAnswer);
    let last = 0;
    for (let i = 0; i < 25; i++) last = (await w.call('POST', '/v1/billing/portal', { token })).status;
    expect(last).toBe(429);
    expect(w.sent.filter((s) => s.url === PORTAL).length).toBe(20);
  });
});
