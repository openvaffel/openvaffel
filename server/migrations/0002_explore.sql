-- Explore: who owns each listing id, what waits for review, and what the
-- public catalog lists.

-- An id belongs to the account that first submitted it, for good: removing
-- an app keeps the row, so no one else can take the id (installed copies
-- trust it) and a version number is never used twice. account_id is NULL
-- for apps imported from the catalog before the server (the catalog
-- owner's), and after their maker deletes their account.
CREATE TABLE apps (
  id TEXT PRIMARY KEY,
  account_id TEXT,
  -- The newest version ever approved (0 before the first).
  version INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL
);
CREATE INDEX apps_account ON apps (account_id);

-- What a maker sent, waiting for review or decided. Its files are in R2
-- under pending/<id>/, never served publicly.
CREATE TABLE submissions (
  id TEXT PRIMARY KEY,
  app_id TEXT NOT NULL,
  account_id TEXT NOT NULL,
  -- 'pending', 'approved', 'rejected' or 'withdrawn'.
  status TEXT NOT NULL,
  -- The listing as sent: name, tagline, description, category, licence,
  -- powers, remixed_from (JSON).
  listing TEXT NOT NULL,
  -- The permissions found in the code, or NULL when it couldn't be read
  -- (the maker's list stands then): shown to the reviewer.
  detected_powers TEXT,
  sha256 TEXT NOT NULL,
  size INTEGER NOT NULL,
  -- 'png' or 'jpg'.
  shot_ext TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  decided_at INTEGER,
  reason TEXT
);
CREATE INDEX submissions_status ON submissions (status, created_at);
CREATE INDEX submissions_account ON submissions (account_id);

-- The public catalog, in its order (the first is featured): index.json is
-- written from this table after every change.
CREATE TABLE catalog (
  id TEXT PRIMARY KEY,
  position INTEGER NOT NULL,
  -- The listing exactly as index.json shows it (JSON).
  entry TEXT NOT NULL
);

-- Who got which app, a day: one row per account, app and day.
CREATE TABLE gets (
  account_id TEXT NOT NULL,
  app_id TEXT NOT NULL,
  day TEXT NOT NULL,
  PRIMARY KEY (account_id, app_id, day)
);
CREATE INDEX gets_app ON gets (app_id);

-- Reports of a listing, one per account and app.
CREATE TABLE reports (
  app_id TEXT NOT NULL,
  account_id TEXT NOT NULL,
  reason TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (app_id, account_id)
);
