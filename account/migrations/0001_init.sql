-- Kuvo Account, first schema. Times are Unix milliseconds. Plans are defined in src/plans.ts;
-- the CHECKs below keep the database to the same ids.

CREATE TABLE accounts (
  id         TEXT PRIMARY KEY,
  email      TEXT NOT NULL UNIQUE,
  created_at INTEGER NOT NULL
);
CREATE INDEX accounts_created ON accounts (created_at);

-- One row per code sent. The code itself is never stored: only an HMAC of it with the server secret.
CREATE TABLE signin_challenges (
  id              TEXT PRIMARY KEY,
  email           TEXT NOT NULL,
  code_hmac       TEXT NOT NULL,
  idempotency_key TEXT NOT NULL UNIQUE,
  created_at      INTEGER NOT NULL,
  expires_at      INTEGER NOT NULL,
  failed_attempts INTEGER NOT NULL DEFAULT 0,
  -- Set once: when the code verified, or when a newer code for the same email replaced it.
  ended_at        INTEGER,
  end_reason      TEXT CHECK (end_reason IN ('used', 'replaced'))
);
CREATE INDEX signin_challenges_email ON signin_challenges (email, created_at);

-- Only a hash of each session token is kept.
CREATE TABLE sessions (
  id           TEXT PRIMARY KEY,
  account_id   TEXT NOT NULL REFERENCES accounts (id),
  token_hash   TEXT NOT NULL UNIQUE,
  label        TEXT NOT NULL,
  created_at   INTEGER NOT NULL,
  last_used_at INTEGER NOT NULL,
  revoked_at   INTEGER
);
CREATE INDEX sessions_account ON sessions (account_id);

-- Fixed-window counters. subject is an HMAC (of an email or an IP), never the value itself.
CREATE TABLE rate_counters (
  rule         TEXT NOT NULL,
  subject      TEXT NOT NULL,
  window_start INTEGER NOT NULL,
  count        INTEGER NOT NULL,
  PRIMARY KEY (rule, subject, window_start)
);

-- Which IP (as an HMAC) made which account, for the "3+ accounts from one IP in a day" pause. Kept a day.
CREATE TABLE signup_sources (
  account_id TEXT PRIMARY KEY REFERENCES accounts (id),
  ip_hash    TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX signup_sources_ip ON signup_sources (ip_hash, created_at);

-- One row: the units for sale.
CREATE TABLE sales_settings (
  id             INTEGER PRIMARY KEY CHECK (id = 1),
  capacity_units INTEGER NOT NULL CHECK (capacity_units >= 0)
);
INSERT INTO sales_settings (id, capacity_units) VALUES (1, 0);

-- A plan's units held while its buyer pays. Open until it runs out (expires_at), is released or becomes a sandbox.
CREATE TABLE holds (
  id         TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts (id),
  plan       TEXT NOT NULL CHECK (plan IN ('starter', 'pro', 'max')),
  billing    TEXT NOT NULL CHECK (billing IN ('monthly', 'yearly')),
  units      INTEGER NOT NULL CHECK (units > 0),
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  state      TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'released', 'expired', 'sold')),
  ended_at   INTEGER
);
CREATE INDEX holds_open ON holds (state, expires_at);
CREATE INDEX holds_account ON holds (account_id, created_at);

-- A sold sandbox. Later slices add its billing and machine states; 'live' counts against capacity.
CREATE TABLE sandboxes (
  id         TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts (id),
  hold_id    TEXT NOT NULL UNIQUE REFERENCES holds (id),
  plan       TEXT NOT NULL CHECK (plan IN ('starter', 'pro', 'max')),
  billing    TEXT NOT NULL CHECK (billing IN ('monthly', 'yearly')),
  units      INTEGER NOT NULL CHECK (units > 0),
  state      TEXT NOT NULL CHECK (state IN ('live', 'ended')),
  -- Sold after its hold ran out while sales were full: shown to the admin as over capacity.
  over_capacity INTEGER NOT NULL CHECK (over_capacity IN (0, 1)),
  created_at INTEGER NOT NULL,
  ended_at   INTEGER
);
CREATE INDEX sandboxes_account ON sandboxes (account_id, state);

-- Sales stop while any pause is open. At most one open pause per automatic kind.
CREATE TABLE pauses (
  id         TEXT PRIMARY KEY,
  kind       TEXT NOT NULL CHECK (kind IN ('admin', 'signup_spike', 'checkout_spike', 'ip_spike',
                                           'boat_balance', 'boat_refused', 'boat_starts')),
  reason     TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  ended_at   INTEGER
);
CREATE UNIQUE INDEX pauses_one_open_automatic ON pauses (kind) WHERE ended_at IS NULL AND kind <> 'admin';

-- People waiting for room, in order of id. One entry per email.
CREATE TABLE waitlist (
  position    INTEGER PRIMARY KEY AUTOINCREMENT,
  email       TEXT NOT NULL UNIQUE,
  plan        TEXT NOT NULL CHECK (plan IN ('starter', 'pro', 'max')),
  created_at  INTEGER NOT NULL,
  notified_at INTEGER
);
