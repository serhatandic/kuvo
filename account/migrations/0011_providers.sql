-- Rented computers can come from more than one provider. Every hold and rental names its own;
-- everything made before this came from boat. A machine id is unique within its provider, and
-- only among rentals not yet deleted (a provider may hand a machine out again once wiped).
-- A provider's alarms pause only that provider, not every sale: they move to provider_pauses.
-- A rental row written without a provider (a sale placed while rentals were off) is boat's.

ALTER TABLE holds ADD COLUMN provider TEXT;
UPDATE holds SET provider = 'boat';

CREATE TABLE rentals_new (
  sandbox_id TEXT PRIMARY KEY REFERENCES sandboxes(id),
  provider TEXT NOT NULL DEFAULT 'boat',
  machine_id TEXT,
  create_body TEXT,
  create_started INTEGER NOT NULL DEFAULT 0,
  claim_hash TEXT,
  claim_until INTEGER,
  guest_key TEXT UNIQUE,
  guest_nonce INTEGER NOT NULL DEFAULT 0,
  joined_at INTEGER,
  setup_id TEXT,
  invitation TEXT,
  invitation_until INTEGER,
  phase TEXT NOT NULL DEFAULT 'getting_ready',
  stopped_at INTEGER,
  demand INTEGER NOT NULL DEFAULT 0,
  demand_revision INTEGER NOT NULL DEFAULT 0,
  last_wake_poll INTEGER NOT NULL DEFAULT 0,
  ready_to_stop INTEGER NOT NULL DEFAULT 0,
  heart_at INTEGER,
  deadline INTEGER,
  deadline_revision INTEGER NOT NULL DEFAULT 0,
  refreshed INTEGER NOT NULL DEFAULT 0,
  retry_at INTEGER NOT NULL DEFAULT 0,
  ended_at INTEGER,
  reminder_day INTEGER NOT NULL DEFAULT -1,
  erase_requested INTEGER NOT NULL DEFAULT 0,
  deleted_at INTEGER,
  deadline_wake_revision INTEGER NOT NULL DEFAULT -1
);
INSERT INTO rentals_new (sandbox_id, provider, machine_id, create_body, create_started, claim_hash, claim_until,
  guest_key, guest_nonce, joined_at, setup_id, invitation, invitation_until, phase, stopped_at, demand,
  demand_revision, last_wake_poll, ready_to_stop, heart_at, deadline, deadline_revision, refreshed, retry_at,
  ended_at, reminder_day, erase_requested, deleted_at, deadline_wake_revision)
SELECT sandbox_id, 'boat', machine_id, create_body, create_started, claim_hash, claim_until,
  guest_key, guest_nonce, joined_at, setup_id, invitation, invitation_until, phase, stopped_at, demand,
  demand_revision, last_wake_poll, ready_to_stop, heart_at, deadline, deadline_revision, refreshed, retry_at,
  ended_at, reminder_day, erase_requested, deleted_at, deadline_wake_revision
FROM rentals;
DROP TABLE rentals;
ALTER TABLE rentals_new RENAME TO rentals;
CREATE UNIQUE INDEX rentals_machine ON rentals (provider, machine_id) WHERE deleted_at IS NULL;

CREATE TABLE provider_pauses (
  id         TEXT PRIMARY KEY,
  provider   TEXT NOT NULL,
  kind       TEXT NOT NULL CHECK (kind IN ('admin', 'balance', 'refused', 'rate_limit', 'pool_empty', 'unreachable')),
  reason     TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  ended_at   INTEGER
);
CREATE UNIQUE INDEX provider_pauses_one_open_automatic ON provider_pauses (provider, kind) WHERE ended_at IS NULL AND kind <> 'admin';

-- boat's alarms, open or ended, under the same ids.
INSERT INTO provider_pauses (id, provider, kind, reason, started_at, ended_at)
SELECT id, 'boat', CASE kind WHEN 'boat_balance' THEN 'balance' WHEN 'boat_refused' THEN 'refused' ELSE 'rate_limit' END,
  reason, started_at, ended_at
FROM pauses WHERE kind IN ('boat_balance', 'boat_refused', 'boat_starts');
DELETE FROM pauses WHERE kind IN ('boat_balance', 'boat_refused', 'boat_starts');
