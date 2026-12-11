// Paying for Pro through Paddle (the merchant of record: it charges, files
// the VAT and refunds). The app asks for a checkout tied to the account
// (`custom_data.account_id`); Paddle's signed events then say who is Pro
// until when:
//
// - subscription.created / activated / updated / past_due / canceled carry
//   the subscription's status and period: Pro holds while it is active or
//   trialing, to the end of the newest period paid for. A period Paddle has
//   moved on to but no payment has completed for extends nothing.
// - transaction.completed is a payment, the first or a renewal: it ties the
//   account to its customer and subscription, marks its billing period paid
//   (subscriptions.paid_start, paid_end), extends Pro to that period's end
//   and, for a new period, gives Pro's builds for it (PRO_BUILDS, counted
//   per period in pro_builds) and fills the month's cost backstop
//   (PRO_MONTHLY_MAX_USD; what the last month overspent is taken from it).
//   Pro and its builds come only with payments.
// - past_due (a renewal failed, Paddle retries the card): Pro keeps what it
//   has for PAST_DUE_GRACE past the paid period's end (the best model, no
//   free cap, any builds left), but gets no new month until a payment
//   completes; Paddle then sends canceled or a completed transaction.
// - adjustment.created / updated: a refund (once approved) or a chargeback,
//   in full, of the transaction that paid for the subscription's newest
//   period: that period is no longer paid for, so Pro and its month end now
//   (the subscription itself goes on, or ends, as Paddle says). A partial
//   refund, or one of an older period, changes nothing.
// - canceled: back to Free at once (Paddle sends it when a cancellation
//   takes effect, at the period's end); Pro's builds left go.
//
// An account has one subscription at a time (accounts.paddle_subscription),
// and every subscription seen is kept with its status and paid period
// (subscriptions). Another one can't take over while the account's own is
// live and not set to cancel, so a checkout someone else opens with the
// account's id can neither change nor end the Pro it paid for. When the
// account's own ends and another of its subscriptions is live, that one
// carries on, with its period.
//
// Each event is applied once (paddle_events, claimed before it is applied),
// and an event about a subscription older than the newest one applied to it
// changes nothing. An event naming an account that no longer exists is
// answered 200 (there is nothing to retry for); one that matches nothing
// yet gets 404, so Paddle tries it again.

import type { Account } from './auth';
import { monthlyBudget, proCarryMax } from './credits';
import type { Deps, Env } from './env';
import { bumpStatement } from './stats';
import { DAY_MS, dayOf, hmac, same } from './util';

/** The plans. Free needs only an account; Pro is a monthly subscription. */
const PLANS = {
  free: { label: 'Free', subscription: false },
  pro: { label: 'OpenVaffel Pro', subscription: true },
} as const;
export type Plan = keyof typeof PLANS;

/** Pro holds this long past its period's end while the renewal comes in. */
export const RENEWAL_GRACE = 2 * DAY_MS;
/** And this long while Paddle retries a failed renewal. */
export const PAST_DUE_GRACE = 7 * DAY_MS;

export function isPro(a: Account, now: number): boolean {
  const grace = a.paddle_status === 'past_due' ? PAST_DUE_GRACE : RENEWAL_GRACE;
  return a.plan === 'pro' && (a.pro_until ?? 0) + grace > now;
}

/** How old a signed event may be, in seconds, before it's turned away. */
const TOLERANCE_S = 300;

/**
 * Whether `raw` came from Paddle: the `Paddle-Signature` header is
 * `ts=<unix>;h1=<hex>` (more than one h1 while a secret rotates), and h1 is
 * HMAC-SHA256 of `<ts>:<raw body>` with the notification destination's secret.
 */
export async function verifySignature(secret: string, header: string | null, raw: string, nowS: number): Promise<boolean> {
  if (!header || !secret) return false;
  let ts = '';
  const sigs: string[] = [];
  for (const part of header.split(';')) {
    const [k, v] = part.split('=', 2);
    if (k === 'ts') ts = v ?? '';
    if (k === 'h1' && v) sigs.push(v);
  }
  if (!/^\d+$/.test(ts) || Math.abs(nowS - Number(ts)) > TOLERANCE_S || !sigs.length) return false;
  const want = await hmac(secret, `${ts}:${raw}`);
  return sigs.some((s) => same(s, want));
}

/**
 * A Paddle checkout for Pro, tied to the account. Returns its address, and
 * what Paddle.js needs to open the same checkout itself.
 */
export async function checkout(env: Env, deps: Deps, a: Account) {
  const custom_data = { account_id: a.id };
  const body: Record<string, unknown> = {
    items: [{ price_id: env.PADDLE_PRO_PRICE_ID, quantity: 1 }],
    custom_data,
    checkout: { url: env.PADDLE_CHECKOUT_URL || null },
  };
  if (a.paddle_customer) body.customer_id = a.paddle_customer;
  const res = await deps.fetch(`${env.PADDLE_API_URL}/transactions`, {
    method: 'POST',
    headers: { authorization: `Bearer ${env.PADDLE_API_KEY}`, 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  const answer = (await res.json().catch(() => null)) as { data?: { checkout?: { url?: unknown } } } | null;
  const url = answer?.data?.checkout?.url;
  if (!res.ok || typeof url !== 'string') throw new Error(`paddle checkout ${res.status}`);
  return { url, price_id: env.PADDLE_PRO_PRICE_ID, custom_data };
}

/**
 * Paddle's customer portal for the account: a link, good for a short while,
 * where the person can cancel Pro, change the card or see invoices. Opened
 * on the account's own subscription when one is known.
 */
export async function portal(env: Env, deps: Deps, a: Account): Promise<{ url: string }> {
  if (!a.paddle_customer) throw new Error('paddle portal: no customer');
  const body: Record<string, unknown> = {};
  if (a.paddle_subscription) body.subscription_ids = [a.paddle_subscription];
  const res = await deps.fetch(`${env.PADDLE_API_URL}/customers/${encodeURIComponent(a.paddle_customer)}/portal-sessions`, {
    method: 'POST',
    headers: { authorization: `Bearer ${env.PADDLE_API_KEY}`, 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  const answer = (await res.json().catch(() => null)) as { data?: { urls?: { general?: { overview?: unknown } } } } | null;
  const url = answer?.data?.urls?.general?.overview;
  if (!res.ok || typeof url !== 'string' || !url.startsWith('https://')) throw new Error(`paddle portal ${res.status}`);
  return { url };
}

interface Period {
  starts_at?: unknown;
  ends_at?: unknown;
}
export interface PaddleEvent {
  event_id?: unknown;
  event_type?: unknown;
  occurred_at?: unknown;
  data?: {
    id?: unknown;
    status?: unknown;
    customer_id?: unknown;
    subscription_id?: unknown;
    custom_data?: { account_id?: unknown } | null;
    items?: { price?: { id?: unknown } | null; price_id?: unknown }[];
    current_billing_period?: Period | null;
    billing_period?: Period | null;
    scheduled_change?: { action?: unknown; effective_at?: unknown } | null;
    /** An adjustment's: what it does (refund, chargeback, ...), how much (full or partial), and of which transaction. */
    action?: unknown;
    type?: unknown;
    transaction_id?: unknown;
    /** A transaction's totals (amounts as strings of the smallest unit). */
    details?: { totals?: { total?: unknown } | null } | null;
  };
}

const ms = (t: unknown) => (typeof t === 'string' && !Number.isNaN(Date.parse(t)) ? Date.parse(t) : null);
const str = (v: unknown) => (typeof v === 'string' && v ? v : null);

/** Apply one verified event, once. Returns what happened, for the log. */
export async function applyEvent(env: Env, event: PaddleEvent, now: number): Promise<string> {
  const id = str(event.event_id);
  if (!id) return 'no event id';
  // Claimed first, in one statement: the same event arriving twice at once is applied once.
  const claimed = await env.DB.prepare('INSERT INTO paddle_events (id, at) VALUES (?, ?) ON CONFLICT (id) DO NOTHING').bind(id, now).run();
  if (claimed.meta.changes !== 1) return 'seen';
  const unclaim = () => env.DB.prepare('DELETE FROM paddle_events WHERE id = ?').bind(id).run();
  let result: string;
  try {
    result = await apply(env, event, now);
  } catch (e) {
    await unclaim();
    throw e;
  }
  // One that found no account is tried again (Paddle retries), in case the account's row comes later.
  if (result.startsWith('no account') || result.startsWith('no period')) await unclaim();
  return result;
}

interface Subscription {
  id: string;
  account_id: string | null;
  status: string;
  period_start: number | null;
  period_end: number | null;
  cancels_at: number | null;
  /** The newest period a completed transaction paid for, and that transaction. */
  paid_start: number | null;
  paid_end: number | null;
  paid_txn: string | null;
  /** 1 once that period's payment was refunded or charged back in full. */
  paid_revoked: number;
}

const LIVE = ['active', 'trialing', 'past_due'];
const isLive = (s: Subscription | null): boolean => !!s && LIVE.includes(s.status);

async function apply(env: Env, event: PaddleEvent, now: number): Promise<string> {
  const db = env.DB;
  const type = String(event.event_type ?? '');
  const data = event.data ?? {};
  const isSub = type.startsWith('subscription.');
  if (type === 'adjustment.created' || type === 'adjustment.updated') return reverse(env, data, now);
  if (!isSub && type !== 'transaction.completed') return `ignored ${type}`;
  // Only Pro's price counts: anything else bought is not ours to act on.
  const items = Array.isArray(data.items) ? data.items : [];
  if (!items.some((i) => (i?.price?.id ?? i?.price_id) === env.PADDLE_PRO_PRICE_ID && env.PADDLE_PRO_PRICE_ID)) return `not pro (${type})`;

  const subId = isSub ? str(data.id) : str(data.subscription_id);
  const customer = str(data.customer_id);
  const named = str(data.custom_data?.account_id);
  const subOf = (id: string | null) => (id ? db.prepare('SELECT * FROM subscriptions WHERE id = ?').bind(id).first<Subscription>() : Promise.resolve(null));
  const known = await subOf(subId);
  const find = (sql: string, v: string | null) => (v ? db.prepare(sql).bind(v).first<Account>() : Promise.resolve(null));
  // A subscription stays with the account it first came for (and one whose account was deleted, with none).
  if (known && known.account_id === null) return `account gone (${type})`;
  const a =
    (await find('SELECT * FROM accounts WHERE id = ?', known?.account_id ?? null)) ??
    (await find('SELECT * FROM accounts WHERE id = ?', named)) ??
    (await find('SELECT * FROM accounts WHERE paddle_customer = ?', customer));
  if (!a) return named || known ? `account gone (${type})` : `no account for ${type}`;
  if (!subId) {
    await db.prepare('UPDATE accounts SET paddle_customer = COALESCE(paddle_customer, ?) WHERE id = ?').bind(customer, a.id).run();
    return 'paid, no subscription';
  }

  const period = data.current_billing_period ?? data.billing_period ?? null;
  const starts = ms(period?.starts_at);
  const ends = ms(period?.ends_at);

  if (isSub) {
    // This subscription's own record, unless the event is older than the newest applied to it.
    const occurred = ms(event.occurred_at) ?? now;
    const cancels = data.scheduled_change?.action === 'cancel' ? ms(data.scheduled_change.effective_at) : null;
    const status = str(data.status) ?? '';
    const saved = await db
      .prepare(
        `INSERT INTO subscriptions (id, account_id, customer, status, period_start, period_end, cancels_at, seen) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (id) DO UPDATE SET status = ?4, period_start = COALESCE(?5, period_start), period_end = COALESCE(?6, period_end), cancels_at = ?7, seen = ?8
         WHERE subscriptions.seen <= ?8`,
      )
      .bind(subId, a.id, customer, status, starts, ends, cancels, occurred)
      .run();
    if (saved.meta.changes !== 1) return 'stale';
  } else {
    // A payment: the period it paid for is its billing period, or, if it
    // names none, the subscription's current one. (Its subscription's events
    // may come after it: with neither, Paddle tries it again later.)
    const paidStart = starts ?? known?.period_start ?? null;
    const paidEnd = ends ?? known?.period_end ?? null;
    if (paidStart === null || paidEnd === null) {
      console.error('paddle: a completed payment with no billing period, and none known for its subscription');
      return `no period for ${type}`;
    }
    // Only a payment for a period ending after the one last paid for is a
    // new paid period (a renewal, or a period started afresh): a mid-period
    // charge, or a second payment for the same period, gives no new month and
    // changes nothing. A payment that named no period, taken as one already
    // paid for, is more likely a renewal whose subscription news hasn't come
    // yet: Paddle tries it again later.
    if (known?.paid_end && paidEnd <= known.paid_end) {
      if (starts === null || ends === null) {
        console.error('paddle: a completed payment with no billing period, for a period already paid for');
        return `no period for ${type} yet`;
      }
      return 'paid, not a new period';
    }
    // A payment of nothing keeps no transaction to refund.
    const total = data.details?.totals?.total;
    const txn = total === '0' || total === 0 ? null : str(data.id);
    await db
      .prepare(
        `INSERT INTO subscriptions (id, account_id, customer, status, period_start, period_end, paid_start, paid_end, paid_txn) VALUES (?1, ?2, ?3, 'active', ?4, ?5, ?4, ?5, ?6)
         ON CONFLICT (id) DO UPDATE SET period_start = MAX(COALESCE(period_start, 0), ?4), period_end = MAX(COALESCE(period_end, 0), ?5),
           paid_start = ?4, paid_end = ?5, paid_txn = ?6, paid_revoked = 0
         WHERE COALESCE(subscriptions.paid_end, 0) < ?5`,
      )
      .bind(subId, a.id, customer, paidStart, paidEnd, txn)
      .run();
  }
  const sub = (await subOf(subId))!;

  // Whose news is this? The account's own subscription's, or one that may take over.
  const own = await subOf(a.paddle_subscription);
  if (a.paddle_subscription && a.paddle_subscription !== subId) {
    if (own && isLive(own) && !own.cancels_at) return 'other subscription (the account has its own)';
    if (!isLive(sub)) return 'other subscription';
  }
  if (!isSub && sub.status === 'canceled') return 'paid, subscription cancelled';
  return follow(env, a, sub, customer, !isSub, now);
}

/**
 * A refund or chargeback: if it takes back, in full, the payment for the
 * newest period of the subscription an account follows, that period is no
 * longer paid for, and Pro ends now. A refund counts once Paddle approves it.
 */
async function reverse(env: Env, data: NonNullable<PaddleEvent['data']>, now: number): Promise<string> {
  const db = env.DB;
  const action = str(data.action);
  const status = str(data.status);
  const txn = str(data.transaction_id);
  const paidBy = (revoked: number) =>
    txn ? db.prepare('SELECT * FROM subscriptions WHERE paid_txn = ? AND paid_revoked = ?').bind(txn, revoked).first<Subscription>() : Promise.resolve(null);
  // A refund counts once approved; a chargeback is the bank's and needs no approval, unless Paddle says it was rejected or reversed.
  const counts = action === 'refund' ? status === 'approved' : status !== 'rejected' && status !== 'reversed';
  if (action === 'chargeback_reverse') {
    if (!counts) return `adjustment not approved (${status ?? 'no status'})`;
    // The chargeback was reversed: the period is paid for again.
    const sub = await paidBy(1);
    if (!sub) return 'adjustment of no charged-back period';
    await db.prepare('UPDATE subscriptions SET paid_revoked = 0 WHERE id = ?').bind(sub.id).run();
    const a = sub.account_id ? await db.prepare('SELECT * FROM accounts WHERE id = ? AND paddle_subscription = ?').bind(sub.account_id, sub.id).first<Account>() : null;
    if (!a || !isLive(sub)) return 'chargeback reversed';
    return `chargeback reversed: ${await follow(env, a, { ...sub, paid_revoked: 0 }, null, true, now)}`;
  }
  if (action !== 'refund' && action !== 'chargeback') return `adjustment ignored (${action ?? 'no action'})`;
  if (!counts) return `adjustment not approved (${status ?? 'no status'})`;
  if (data.type !== 'full') return `adjustment not in full (${str(data.type) ?? 'no type'})`;
  const sub = await paidBy(0);
  if (!sub) return 'adjustment of no newest paid period';
  const steps = [db.prepare('UPDATE subscriptions SET paid_revoked = 1 WHERE id = ?').bind(sub.id)];
  if (sub.account_id) {
    const a = await db.prepare('SELECT * FROM accounts WHERE id = ? AND paddle_subscription = ?').bind(sub.account_id, sub.id).first<Account>();
    if (a) {
      // Another subscription of the account still paid for carries on.
      const other = await db
        .prepare(`SELECT * FROM subscriptions WHERE account_id = ? AND id != ? AND status IN ('active', 'trialing', 'past_due') AND paid_revoked = 0 ORDER BY period_end DESC LIMIT 1`)
        .bind(a.id, sub.id)
        .first<Subscription>();
      if (other) {
        await db.batch(steps);
        // From that one's own paid end, not the refunded period's.
        await db.prepare('UPDATE accounts SET pro_until = NULL WHERE id = ?').bind(a.id).run();
        return `${action}: ${await follow(env, { ...a, pro_until: null }, other, null, false, now)}`;
      }
      if (a.plan === 'pro') steps.push(bumpStatement(env, dayOf(now), 'pro_cancelled'));
      steps.push(db.prepare("UPDATE accounts SET plan = 'free', pro_until = NULL, monthly_micro = 0, period_start = NULL WHERE id = ?").bind(a.id));
    }
  }
  await db.batch(steps);
  return `${action}: Pro ended`;
}

/** The account as `sub` says (its own subscription from now on); if `sub`
 *  has ended, another live subscription of the account carries on, else Free. */
async function follow(env: Env, a: Account, sub: Subscription, customer: string | null, paid: boolean, now: number): Promise<string> {
  const db = env.DB;
  let s = sub;
  if (!isLive(s)) {
    const other = await db
      .prepare(`SELECT * FROM subscriptions WHERE account_id = ? AND id != ? AND status IN ('active', 'trialing', 'past_due') ORDER BY period_end DESC LIMIT 1`)
      .bind(a.id, s.id)
      .first<Subscription>();
    if (other) s = other;
  }
  // The day's counts: a subscription becoming Pro, or going back to Free.
  const became = (to: 'pro' | 'free') =>
    (to === 'pro') !== (a.plan === 'pro') ? [bumpStatement(env, dayOf(now), to === 'pro' ? 'pro_new' : 'pro_cancelled')] : [];
  const link = db
    .prepare('UPDATE accounts SET paddle_subscription = ?, paddle_customer = COALESCE(paddle_customer, ?), paddle_status = ?, cancels_at = ? WHERE id = ?')
    .bind(s.id, customer, s.status, s.cancels_at, a.id);

  if (!isLive(s)) {
    // Canceled or paused, and nothing else running: Free now, and Pro's budget left goes.
    await db.batch([
      link,
      ...became('free'),
      db.prepare("UPDATE accounts SET plan = 'free', pro_until = NULL, cancels_at = NULL, monthly_micro = 0, period_start = NULL WHERE id = ?").bind(a.id),
    ]);
    return `free (${s.status})`;
  }
  // Live (active, trialing or past due): Pro to the end of the newest period
  // paid for (and not refunded), never a period only Paddle's status speaks
  // of (a renewal not paid yet, or failed). Carrying on with another
  // subscription (this one ended): Pro to that one's paid end, not the
  // ended one's. Pro only if that end, with its grace, is still ahead.
  const paidEnd = s.paid_revoked ? null : s.paid_end;
  const until = s !== sub ? (paidEnd ?? 0) : Math.max(a.pro_until ?? 0, paidEnd ?? 0);
  const grace = s.status === 'past_due' ? PAST_DUE_GRACE : RENEWAL_GRACE;
  if (!(until > 0 && until + grace > now)) {
    await db.batch([link, ...became('free'), db.prepare("UPDATE accounts SET plan = 'free', pro_until = ? WHERE id = ?").bind(until || null, a.id)]);
    return `not paid for (${s.status})`;
  }
  const steps = [link, ...became('pro'), db.prepare("UPDATE accounts SET plan = 'pro', pro_until = ? WHERE id = ?").bind(until, a.id)];
  // A new paid period: a new month, less what the last one overspent; what
  // it left piles up to PRO_CARRY_MAX_USD (with none set, it goes). Its
  // builds start from none claimed (they are counted per period_start).
  if (s.paid_start && !s.paid_revoked)
    steps.push(
      db
        .prepare('UPDATE accounts SET period_start = ?1, monthly_micro = MIN(monthly_micro + ?2, MAX(?5, ?2)) WHERE id = ?3 AND (period_start IS NULL OR period_start < ?4)')
        .bind(s.paid_start, monthlyBudget(env), a.id, s.paid_start, proCarryMax(env)),
    );
  await db.batch(steps);
  return paid ? 'paid' : `pro (${s.status})`;
}
