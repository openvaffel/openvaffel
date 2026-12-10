-- Signing in with Google or Apple (oauth.ts). The app opens the system
-- browser at /v1/oauth/<provider>/start with the S256 challenge of a secret
-- it keeps; the provider sends the browser back to the server; the server
-- hands the app a one-time code, which only that secret can turn into a
-- session.

-- Which provider account is which OpenVaffel account: the provider's `sub`,
-- its stable id for the person (Apple sends the email only the first time).
-- Deleted with the account.
CREATE TABLE oauth_identities (
  provider TEXT NOT NULL,
  sub TEXT NOT NULL,
  account_id TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  -- 0 when the provider's word for the email is not enough to vouch for it
  -- today (oauth.ts `vouched`): such a tie goes when someone proves the
  -- address with an email code, so whoever holds the mailbox now decides.
  trusted INTEGER NOT NULL DEFAULT 1,
  PRIMARY KEY (provider, sub)
);
CREATE INDEX oauth_identities_account ON oauth_identities (account_id);

-- A sign-in waiting at the provider, found by a hash of the state the
-- provider sends back. `app_challenge` and `app_state` are the app's;
-- `nonce` must come back in the ID token; `verifier` is the PKCE secret
-- sent to the provider with the code (Google; empty for Apple). Used once,
-- gone after 10 minutes.
CREATE TABLE oauth_flows (
  state_hash TEXT PRIMARY KEY,
  provider TEXT NOT NULL,
  app_challenge TEXT NOT NULL,
  app_state TEXT NOT NULL,
  nonce TEXT NOT NULL,
  verifier TEXT NOT NULL,
  expires_at INTEGER NOT NULL
);
CREATE INDEX oauth_flows_expiry ON oauth_flows (expires_at);

-- The one-time code the app gets back, kept only as a hash, tied to the
-- app's challenge: it becomes a session once, within 2 minutes, for the
-- app that holds the challenge's verifier.
CREATE TABLE oauth_handoffs (
  code_hash TEXT PRIMARY KEY,
  account_id TEXT NOT NULL,
  challenge TEXT NOT NULL,
  -- 1 when the account was made by this sign-in.
  created INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
);
CREATE INDEX oauth_handoffs_expiry ON oauth_handoffs (expires_at);
