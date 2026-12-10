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
// Each event is applied once (paddle_events), and a subscription event older
// than the newest one applied changes nothing.

import type { Account } from './auth';
import { monthlyBudget } from './credits';
import type { Deps, Env } from './env';
import { bumpStatement } from './stats';
import { dayOf, hex, same } from './util';

/** The plans. Free needs only an account; Pro is a monthly subscription. */
export const PLANS = {
  free: { label: 'Free', subscription: false },
  pro: { label: 'OpenVaffel Pro', subscription: true },
} as const;
export type Plan = keyof typeof PLANS;

const DAY_MS = 24 * 3600_000;
/** Pro holds this long past its period's end while the renewal comes in. */
export const RENEWAL_GRACE = 2 * DAY_MS;
/** And this long while Paddle retries a failed renewal. */
export const PAST_DUE_GRACE = 7 * DAY_MS;

export function isPro(a: Account, now: number): boolean {
  const grace = a.paddle_status === 'past_due' ? PAST_DUE_GRACE : RENEWAL_GRACE;
  return a.plan === 'pro' && (a.pro_until ?? 0) + grace > now;
}

const enc = new TextEncoder();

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
  const key = await crypto.subtle.importKey('raw', enc.encode(secret), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  const want = hex(await crypto.subtle.sign('HMAC', key, enc.encode(`${ts}:${raw}`)));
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
  if (await env.DB.prepare('SELECT 1 FROM paddle_events WHERE id = ?').bind(id).first()) return 'seen';
  const result = await apply(env, event, now);
  // Marked seen only once applied: one that found no account is tried again
  // (Paddle retries), in case the account's row comes later.
  if (!result.startsWith('no account')) await env.DB.prepare('INSERT INTO paddle_events (id, at) VALUES (?, ?) ON CONFLICT (id) DO NOTHING').bind(id, now).run();
  return result;
}

async function apply(env: Env, event: PaddleEvent, now: number): Promise<string> {
  const db = env.DB;
  const type = String(event.event_type ?? '');
  const data = event.data ?? {};
  const isSub = type.startsWith('subscription.');
  if (!isSub && type !== 'transaction.completed') return `ignored ${type}`;
  // Only Pro's price counts: anything else bought is not ours to act on.
  const items = Array.isArray(data.items) ? data.items : [];
  if (!items.some((i) => (i?.price?.id ?? i?.price_id) === env.PADDLE_PRO_PRICE_ID && env.PADDLE_PRO_PRICE_ID)) return `not pro (${type})`;

  const subscription = isSub ? str(data.id) : str(data.subscription_id);
  const customer = str(data.customer_id);
  const accountId = str(data.custom_data?.account_id);
  const find = (sql: string, v: string | null) => (v ? db.prepare(sql).bind(v).first<Account>() : Promise.resolve(null));
  const a =
    (await find('SELECT * FROM accounts WHERE id = ?', accountId)) ??
    (await find('SELECT * FROM accounts WHERE paddle_subscription = ?', subscription)) ??
    (await find('SELECT * FROM accounts WHERE paddle_customer = ?', customer));
  if (!a) return `no account for ${type}`;

  const period = data.current_billing_period ?? data.billing_period ?? null;
  const starts = ms(period?.starts_at);
  const ends = ms(period?.ends_at);
  // The day's counts: a subscription becoming Pro, or going back to Free.
  const became = (to: 'pro' | 'free') =>
    (to === 'pro') !== (a.plan === 'pro') ? [bumpStatement(env, dayOf(now), to === 'pro' ? 'pro_new' : 'pro_cancelled')] : [];
  const link = db
    .prepare('UPDATE accounts SET paddle_customer = COALESCE(?, paddle_customer), paddle_subscription = COALESCE(?, paddle_subscription) WHERE id = ?')
    .bind(customer, subscription, a.id);

  if (type === 'transaction.completed') {
    // A payment arriving after its subscription was cancelled brings nothing back.
    const cancelled = a.paddle_status === 'canceled' && subscription !== null && subscription === a.paddle_subscription;
    if (!subscription || starts === null || ends === null || cancelled) {
      await link.run();
      return 'paid, no period';
    }
    // A paid period: Pro to its end, and a new month of builds once per period.
    await db.batch([
      link,
      ...became('pro'),
      db.prepare("UPDATE accounts SET plan = 'pro', pro_until = MAX(COALESCE(pro_until, 0), ?) WHERE id = ?").bind(ends, a.id),
      db.prepare('UPDATE accounts SET period_start = ?, monthly_micro = MIN(monthly_micro, 0) + ? WHERE id = ? AND (period_start IS NULL OR period_start < ?)').bind(
        starts,
        monthlyBudget(env),
        a.id,
        starts,
      ),
    ]);
    return 'paid';
  }

  const occurred = ms(event.occurred_at) ?? now;
  if (occurred < a.paddle_seen) return 'stale';
  const status = str(data.status) ?? '';
  // One subscription at a time: an active one takes over the account (a new
  // purchase after cancelling), any other news of an older one changes nothing.
  const live = status === 'active' || status === 'trialing';
  if (a.paddle_subscription && subscription !== a.paddle_subscription && !live) return 'other subscription';
  const cancels = data.scheduled_change?.action === 'cancel' ? ms(data.scheduled_change.effective_at) : null;
  const seen = db.prepare('UPDATE accounts SET paddle_seen = ?, paddle_status = ? WHERE id = ?').bind(occurred, status, a.id);
  if (status === 'active' || status === 'trialing') {
    await db.batch([
      link,
      seen,
      ...became('pro'),
      db.prepare("UPDATE accounts SET plan = 'pro', pro_until = COALESCE(?, pro_until), cancels_at = ? WHERE id = ?").bind(ends, cancels, a.id),
    ]);
    return `pro (${status})`;
  }
  if (status === 'past_due') {
    // The paid period stands; a period not paid for doesn't extend Pro.
    await db.batch([link, seen, ...became('pro'), db.prepare("UPDATE accounts SET plan = 'pro', cancels_at = ? WHERE id = ?").bind(cancels, a.id)]);
    return 'pro (past_due)';
  }
  // Canceled or paused: Free now, and Pro's builds left go.
  await db.batch([
    link,
    seen,
    ...became('free'),
    db.prepare("UPDATE accounts SET plan = 'free', pro_until = NULL, cancels_at = NULL, monthly_micro = 0, period_start = NULL WHERE id = ?").bind(a.id),
  ]);
  return `free (${status})`;
}
