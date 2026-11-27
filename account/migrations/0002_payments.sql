-- Payments through Creem, the work licence, per-IP flags instead of spike pauses, the dispute pause
-- and a double opt-in waitlist.

-- An account's Creem customer, and the block a chargeback puts on buying again.
ALTER TABLE accounts ADD COLUMN creem_customer_id TEXT;
ALTER TABLE accounts ADD COLUMN blocked_at INTEGER;
ALTER TABLE accounts ADD COLUMN blocked_reason TEXT;

-- Sign-up IPs fed the old "accounts from one IP" pause; checkouts' IPs (below) do that job now.
DROP TABLE signup_sources;

-- Every Creem checkout the service created. request_id is what Creem echoes back: the hold's id for
-- a sandbox, a lco_ id for a licence. ip_hash (an HMAC) feeds the per-IP rule; kept like the row.
CREATE TABLE checkouts (
  request_id        TEXT PRIMARY KEY,
  creem_checkout_id TEXT NOT NULL UNIQUE,
  account_id        TEXT NOT NULL REFERENCES accounts (id),
  kind              TEXT NOT NULL CHECK (kind IN ('sandbox', 'licence')),
  hold_id           TEXT UNIQUE REFERENCES holds (id),
  plan              TEXT CHECK (plan IN ('starter', 'pro', 'max')),
  billing           TEXT NOT NULL CHECK (billing IN ('monthly', 'yearly')),
  ip_hash           TEXT NOT NULL,
  created_at        INTEGER NOT NULL,
  CHECK ((kind = 'sandbox') = (hold_id IS NOT NULL AND plan IS NOT NULL))
);
CREATE INDEX checkouts_created ON checkouts (created_at);
CREATE INDEX checkouts_ip ON checkouts (ip_hash, created_at);
CREATE INDEX checkouts_account ON checkouts (account_id, created_at);

-- Creem subscriptions, as last read back from Creem's API (never from a webhook's body alone).
CREATE TABLE subscriptions (
  id         TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts (id),
  request_id TEXT NOT NULL UNIQUE REFERENCES checkouts (request_id),
  kind       TEXT NOT NULL CHECK (kind IN ('sandbox', 'licence')),
  -- The Creem product billed now; for a sandbox it can run ahead of the plan it runs (a downgrade).
  product_id TEXT NOT NULL,
  status     TEXT NOT NULL CHECK (status IN ('active', 'trialing', 'past_due', 'unpaid', 'paused',
                                             'scheduled_cancel', 'canceled')),
  period_start INTEGER,
  period_end   INTEGER,
  -- When Creem was last asked; the minute job asks again after a period ends without word.
  checked_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX subscriptions_account ON subscriptions (account_id, kind);
CREATE INDEX subscriptions_period ON subscriptions (period_end);

-- A sandbox's subscription, and a plan change waiting for the next renewal (downgrades and
-- monthly↔yearly): it takes effect with the first period starting at or after pending_from.
ALTER TABLE sandboxes ADD COLUMN subscription_id TEXT REFERENCES subscriptions (id);
ALTER TABLE sandboxes ADD COLUMN pending_plan TEXT CHECK (pending_plan IN ('starter', 'pro', 'max'));
ALTER TABLE sandboxes ADD COLUMN pending_billing TEXT CHECK (pending_billing IN ('monthly', 'yearly'));
ALTER TABLE sandboxes ADD COLUMN pending_from INTEGER;
ALTER TABLE sandboxes ADD COLUMN ended_reason TEXT CHECK (ended_reason IN ('plan_ended', 'chargeback'));
CREATE UNIQUE INDEX sandboxes_subscription ON sandboxes (subscription_id);

-- Creem webhook events already acted on: a repeat (Creem retries keep the id) is ignored.
CREATE TABLE webhook_events (
  id          TEXT PRIMARY KEY,
  event_type  TEXT NOT NULL,
  received_at INTEGER NOT NULL
);

-- Chargebacks and disputes: each blocks its account; enough in 24 hours pause new sales.
CREATE TABLE disputes (
  id              TEXT PRIMARY KEY,
  account_id      TEXT NOT NULL REFERENCES accounts (id),
  subscription_id TEXT NOT NULL,
  created_at      INTEGER NOT NULL
);
CREATE INDEX disputes_created ON disputes (created_at);

-- IPs (as HMACs) and accounts whose holds are refused: the per-IP rule sets them for a day; the admin can end one.
CREATE TABLE flags (
  id           TEXT PRIMARY KEY,
  subject_kind TEXT NOT NULL CHECK (subject_kind IN ('ip', 'account')),
  subject      TEXT NOT NULL,
  reason       TEXT NOT NULL,
  created_at   INTEGER NOT NULL,
  expires_at   INTEGER NOT NULL,
  ended_at     INTEGER
);
CREATE INDEX flags_subject ON flags (subject_kind, subject, expires_at);

-- The admin's alerts: when each was last seen and last mailed (at most once an hour while it lasts).
CREATE TABLE alerts (
  kind      TEXT PRIMARY KEY CHECK (kind IN ('volume_spike', 'disputes')),
  summary   TEXT NOT NULL,
  seen_at   INTEGER NOT NULL,
  mailed_at INTEGER
);

-- Spikes no longer pause sales; disputes do. Pauses of the old spike kinds are dropped with them.
CREATE TABLE pauses_new (
  id         TEXT PRIMARY KEY,
  kind       TEXT NOT NULL CHECK (kind IN ('admin', 'disputes', 'boat_balance', 'boat_refused', 'boat_starts')),
  reason     TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  ended_at   INTEGER
);
INSERT INTO pauses_new SELECT * FROM pauses WHERE kind IN ('admin', 'boat_balance', 'boat_refused', 'boat_starts');
DROP TABLE pauses;
ALTER TABLE pauses_new RENAME TO pauses;
CREATE UNIQUE INDEX pauses_one_open_automatic ON pauses (kind) WHERE ended_at IS NULL AND kind <> 'admin';

-- Double opt-in: an entry counts once the link mailed to it is opened. Only the link's hash is kept.
-- Entries from before this asked for nothing more, so they count as confirmed.
ALTER TABLE waitlist ADD COLUMN confirm_hash TEXT;
ALTER TABLE waitlist ADD COLUMN confirm_sent_at INTEGER;
ALTER TABLE waitlist ADD COLUMN confirmed_at INTEGER;
UPDATE waitlist SET confirmed_at = created_at;
CREATE UNIQUE INDEX waitlist_confirm ON waitlist (confirm_hash);
