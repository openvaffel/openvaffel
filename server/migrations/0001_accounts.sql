-- OpenVaffel accounts: an email, a profile, credits for OpenVaffel's own
-- model, and the apps a maker publishes to Explore. Nothing from anyone's
-- apps or prompts is kept here. Times are milliseconds since 1970 (UTC).

CREATE TABLE accounts (
  id TEXT PRIMARY KEY,
  email TEXT NOT NULL UNIQUE,
  -- A keyed hash of the mailbox the email reaches (no +tag, no Gmail dots):
  -- the sign-up and daily free budgets are per mailbox, not per account.
  mailbox TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  -- Chosen once; lowercase a-z, 0-9 and _ (profile.ts). NULL until chosen.
  handle TEXT UNIQUE,
  name TEXT,
  -- What is left to spend on OpenVaffel's model, in millionths of a dollar
  -- of model cost (credits.ts). Each may go a little below zero after a call,
  -- or by the overdraft that lets a started build finish.
  -- Given once per mailbox at sign-up, kept until used. (Today's free
  -- budget is per mailbox too: daily_free.)
  starter_micro INTEGER NOT NULL DEFAULT 0,
  -- Pro's for the paid period starting at period_start (ms).
  monthly_micro INTEGER NOT NULL DEFAULT 0,
  period_start INTEGER,
  -- 'free' or 'pro' (paddle.ts PLANS). Pro holds while pro_until (ms, the
  -- paid period's end) is ahead, with a little grace for the renewal.
  plan TEXT NOT NULL DEFAULT 'free',
  pro_until INTEGER,
  -- When a cancelled subscription stops (ms), while it still runs.
  cancels_at INTEGER,
  paddle_customer TEXT,
  paddle_subscription TEXT,
  -- Paddle's word for the subscription: active, trialing, past_due, paused, canceled.
  paddle_status TEXT,
  -- The newest subscription event applied (ms), so an older one arriving
  -- late can't undo it.
  paddle_seen INTEGER NOT NULL DEFAULT 0,
  -- For the daily numbers (stats.ts), never shown per person: the builds
  -- made (counted by the app's build id), the last one's id, and the last
  -- UTC day the model was used.
  builds_made INTEGER NOT NULL DEFAULT 0,
  last_build TEXT,
  -- When that build's first call came (ms): a build counts as going for BUILD_MINUTES after.
  last_build_at INTEGER,
  last_active_day TEXT
);

-- Only a hash of each session token is kept: a copied table signs no one in.
CREATE TABLE sessions (
  token_hash TEXT PRIMARY KEY,
  account_id TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  last_seen INTEGER NOT NULL
);
CREATE INDEX sessions_account ON sessions (account_id);

-- Mailboxes (accounts.mailbox) that have had the sign-up budget. Kept after
-- an account is deleted, so deleting and coming back doesn't give it again.
CREATE TABLE starter_given (
  mailbox TEXT PRIMARY KEY
);

-- Today's free budget, per mailbox (accounts.mailbox), in millionths of a
-- dollar: given on the first call of a UTC day once the sign-up budget is
-- used, the rest of the day before gone, what it overspent carried. A row
-- is deleted a day after its day unless it still owes (below zero).
CREATE TABLE daily_free (
  mailbox TEXT PRIMARY KEY,
  day TEXT NOT NULL,
  micro INTEGER NOT NULL
);

-- Calls to the model still running, per account, for the limit on calls at
-- once. A row is deleted when its call ends; one older than a call can run
-- doesn't count and is swept.
CREATE TABLE calls (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL,
  started_at INTEGER NOT NULL
);
CREATE INDEX calls_account ON calls (account_id, started_at);

-- Handles of deleted accounts: never given to anyone again (one may be an
-- admin's, and makers are known by them).
CREATE TABLE retired_handles (
  handle TEXT PRIMARY KEY
);

-- One live code per email. The code is made from a random seed and
-- HASH_SECRET, so asking again mails the same code (no one can replace a
-- code someone else is about to type); only the seed is kept, which is no
-- use without the secret. `fails` counts the tries at it. Deleted once
-- used, spent, or expired (on the next sign-in for the email, or by the
-- daily sweep).
CREATE TABLE login_codes (
  email TEXT PRIMARY KEY,
  seed TEXT NOT NULL,
  expires_at INTEGER NOT NULL,
  fails INTEGER NOT NULL DEFAULT 0
);

-- Counters for the rate limits, one per key and window. Keys that name a
-- network address hold it only as a keyed hash; every row is deleted once
-- its window is over.
CREATE TABLE rate_hits (
  key TEXT NOT NULL,
  window INTEGER NOT NULL,
  n INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  PRIMARY KEY (key, window)
);
CREATE INDEX rate_hits_expiry ON rate_hits (expires_at);

-- What the model cost a UTC day, in millionths of a dollar, per scope:
-- 'free' is what free credits spent, for the daily free cap.
CREATE TABLE spend (
  scope TEXT NOT NULL,
  day TEXT NOT NULL,
  micro_usd INTEGER NOT NULL,
  PRIMARY KEY (scope, day)
);

-- Paddle events already applied: a retried one is applied once.
CREATE TABLE paddle_events (
  id TEXT PRIMARY KEY,
  at INTEGER NOT NULL
);
-- Every Pro subscription seen, per account: its status and paid period, so
-- one can't take over or end another (paddle.ts).
CREATE TABLE subscriptions (
  id TEXT PRIMARY KEY,
  -- NULL (and customer too) once the account is deleted: kept so a late
  -- event for it is answered 200, not retried for days.
  account_id TEXT,
  customer TEXT,
  status TEXT NOT NULL,
  period_start INTEGER,
  period_end INTEGER,
  cancels_at INTEGER,
  -- The newest event applied for it (ms): an older one changes nothing.
  seen INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX subscriptions_account ON subscriptions (account_id);
CREATE INDEX accounts_customer ON accounts (paddle_customer);
CREATE INDEX accounts_subscription ON accounts (paddle_subscription);

-- Counters the server keeps for itself: `index` is bumped on every write
-- of index.json, so a writer can tell a newer one has started (catalog.ts).
CREATE TABLE counters (
  name TEXT PRIMARY KEY,
  value INTEGER NOT NULL
);

-- Settings changed without a deploy (settings.ts); a missing row means the
-- value in wrangler.toml.
CREATE TABLE settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

-- Daily numbers for everyone together, never per person (stats.ts).
CREATE TABLE stats (
  day TEXT NOT NULL,
  metric TEXT NOT NULL,
  value INTEGER NOT NULL,
  PRIMARY KEY (day, metric)
);
