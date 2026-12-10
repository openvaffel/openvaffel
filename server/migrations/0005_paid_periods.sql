-- Pro holds only for periods paid for. A subscription's period (period_start,
-- period_end) is Paddle's word and moves on at a renewal before the renewal
-- is paid; paid_start and paid_end are the newest period a completed
-- transaction paid for, and only they extend Pro or give a new month
-- (paddle.ts). Subscriptions seen before now keep what they had: their
-- account's paid period, if it is the account's own subscription.
ALTER TABLE subscriptions ADD COLUMN paid_start INTEGER;
ALTER TABLE subscriptions ADD COLUMN paid_end INTEGER;
UPDATE subscriptions SET
  paid_start = (SELECT period_start FROM accounts WHERE accounts.paddle_subscription = subscriptions.id),
  paid_end = (SELECT pro_until FROM accounts WHERE accounts.paddle_subscription = subscriptions.id);
