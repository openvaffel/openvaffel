-- Sign-in codes, several live per email (auth.ts): each ask makes a new code
-- and never ends one someone else asked for, so no one can replace or spend
-- the code an email's owner is about to type. Each code keeps which network
-- asked for it (a keyed hash, like the rate limits'), whose wrong tries are
-- charged to its own codes; a code itself is never kept, only the random
-- seed it is made from with HASH_SECRET. Rows go once used, or once expired
-- (when next looked at, or at the daily sweep). login_codes is no longer
-- used; it goes in a later migration, once no server still reads it.
CREATE TABLE email_codes (
  email TEXT NOT NULL,
  seed TEXT NOT NULL,
  asker TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  -- Wrong tries the asking network has made since it asked for it.
  fails INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (email, seed)
);
