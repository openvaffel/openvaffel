-- Hearts and reports from the Gallery's web pages, where no one is signed
-- in. `voter` is a keyed hash (HMAC with HASH_SECRET) of a random id the
-- page keeps in the browser: one heart, and one report, per browser and
-- app. Neither the id itself nor a network address is kept.

-- Kept for good (an app's count is these rows).
CREATE TABLE hearts (
  app_id TEXT NOT NULL,
  voter TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (app_id, voter)
);
-- For a reviewer taking off an app's hearts given in some time.
CREATE INDEX hearts_app_time ON hearts (app_id, created_at);

-- Each app's number of hearts, set from `hearts` with every change, so
-- reading every app's count doesn't count every heart.
CREATE TABLE heart_counts (
  app_id TEXT PRIMARY KEY,
  n INTEGER NOT NULL
);

-- A report from the web page: one per browser and app, the newest stands.
-- Kept for a year (the daily sweep). `reason` is broken, unsafe, copy or other.
CREATE TABLE web_reports (
  app_id TEXT NOT NULL,
  voter TEXT NOT NULL,
  reason TEXT NOT NULL,
  note TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  PRIMARY KEY (app_id, voter)
);
CREATE INDEX web_reports_created ON web_reports (created_at);
