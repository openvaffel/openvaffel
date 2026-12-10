-- Pro's builds: a paid period gives PRO_BUILDS builds (30), the first
-- PRO_BEST_BUILDS (5) of them on the best tier if asked for (credits.ts).
-- A build is the app's `OpenVaffel-Build` id: its first call claims a row,
-- the rest of its calls belong to it. Counts are taken per paid period
-- (accounts.period_start), so a new period starts from none claimed.
CREATE TABLE pro_builds (
  account_id TEXT NOT NULL,
  build_id TEXT NOT NULL,
  -- The paid period it was claimed in (accounts.period_start, ms).
  period_start INTEGER NOT NULL,
  -- 1 if it runs on the best tier, 0 on the standard one; fixed at the claim.
  best INTEGER NOT NULL,
  -- What the build may still cost, in millionths of a dollar: its tier's
  -- ceiling (BUILD_MAX_USD_BEST or _STANDARD) at the claim, less what its
  -- calls hold and spend. A call starts only if this can hold all of it.
  micro INTEGER NOT NULL,
  claimed_at INTEGER NOT NULL,
  -- Its last call's start (ms). Until it has been idle BUILD_MINUTES, what
  -- it may still cost (micro) is kept free in Pro's month for it, so new
  -- builds can't take what a build already going may need.
  last_at INTEGER NOT NULL,
  PRIMARY KEY (account_id, build_id)
);
CREATE INDEX pro_builds_period ON pro_builds (account_id, period_start, best);

-- Pro's month becomes a cost backstop of PRO_MONTHLY_MAX_USD ($14) instead
-- of an $8 budget: an account in a paid period now gets the difference, so
-- what it already spent this period doesn't stop its builds.
UPDATE accounts SET monthly_micro = monthly_micro + 6000000 WHERE plan = 'pro' AND period_start IS NOT NULL;
