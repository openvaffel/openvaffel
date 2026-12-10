// Paying for Pro through Paddle (the merchant of record: it charges, files
// the VAT and refunds). The app asks for a checkout tied to the account
// (`custom_data.account_id`); Paddle's signed events then say who is Pro
// until when:
//
// - subscription.created / activated / updated / past_due / canceled carry
//   the subscription's status and period: Pro holds while it is active or
//   trialing, to the period's end.
// - transaction.completed is a payment, the first or a renewal: it ties the
//   account to its customer and subscription and, for a new period, fills
//   Pro's month (PRO_MONTHLY_USD of model cost; what the last month
//   overspent is taken from it). Budgets come with payments.
// - past_due (a renewal failed, Paddle retries the card): Pro keeps what it
//   has for PAST_DUE_GRACE past the paid period's end (the best model, no
//   free cap, any builds left), but gets no new month until a payment
//   completes; Paddle then sends canceled or a completed transaction.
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
import { monthlyBudget } from './credits';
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
  if (result.startsWith('no account')) await unclaim();
  return result;
}

interface Subscription {
  id: string;
  account_id: string | null;
  status: string;
  period_start: number | null;
  period_end: number | null;
  cancels_at: number | null;
}

const LIVE = ['active', 'trialing', 'past_due'];
const isLive = (s: Subscription | null): boolean => !!s && LIVE.includes(s.status);

async function apply(env: Env, event: PaddleEvent, now: number): Promise<string> {
  const db = env.DB;
  const type = String(event.event_type ?? '');
  const data = event.data ?? {};
  const isSub = type.startsWith('subscription.');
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
    // A payment: its period is paid for. (Its subscription's events may come after it.)
    await db
      .prepare(
        `INSERT INTO subscriptions (id, account_id, customer, status, period_start, period_end) VALUES (?1, ?2, ?3, 'active', ?4, ?5)
         ON CONFLICT (id) DO UPDATE SET period_start = MAX(COALESCE(period_start, 0), COALESCE(?4, 0)), period_end = MAX(COALESCE(period_end, 0), COALESCE(?5, 0))`,
      )
      .bind(subId, a.id, customer, starts, ends)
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
    .prepare('UPDATE accounts SET paddle_subscription = ?, paddle_customer = COALESCE(?, paddle_customer), paddle_status = ?, cancels_at = ? WHERE id = ?')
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
  const steps = [link, ...became('pro')];
  // Active or trialing: Pro to its period's end. Past due: the paid period
  // stands, and a period not paid for doesn't extend Pro.
  // Carrying on with another subscription (this one ended): Pro to that one's end, not the ended one's.
  if (s !== sub) steps.push(db.prepare("UPDATE accounts SET plan = 'pro', pro_until = ? WHERE id = ?").bind(s.period_end, a.id));
  else if (s.status !== 'past_due' || paid)
    steps.push(db.prepare("UPDATE accounts SET plan = 'pro', pro_until = MAX(COALESCE(pro_until, 0), COALESCE(?, 0)) WHERE id = ?").bind(s.period_end, a.id));
  else steps.push(db.prepare("UPDATE accounts SET plan = 'pro' WHERE id = ?").bind(a.id));
  // A new paid period (a payment, or the subscription carrying on after
  // another ended): a new month, less what the last one overspent.
  if ((paid || s !== sub) && s.period_start !== null)
    steps.push(
      db
        .prepare('UPDATE accounts SET period_start = ?, monthly_micro = MIN(monthly_micro, 0) + ? WHERE id = ? AND (period_start IS NULL OR period_start < ?)')
        .bind(s.period_start, monthlyBudget(env), a.id, s.period_start),
    );
  await db.batch(steps);
  return paid ? 'paid' : `pro (${s.status})`;
}
