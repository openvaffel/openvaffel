-- The transaction that paid for a subscription's newest paid period
-- (paid_start, paid_end): refunded or charged back in full, the period is
-- no longer paid for and Pro ends (paddle.ts).
ALTER TABLE subscriptions ADD COLUMN paid_txn TEXT;
