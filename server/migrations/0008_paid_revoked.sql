-- A subscription's newest paid period refunded or charged back in full
-- (1), so it gives no Pro; a chargeback reversed gives it back (0). Its
-- period and transaction are kept for that.
ALTER TABLE subscriptions ADD COLUMN paid_revoked INTEGER NOT NULL DEFAULT 0;
