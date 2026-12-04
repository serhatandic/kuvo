ALTER TABLE holds ADD COLUMN rental_setup TEXT;

-- Provider mapping is separate from billing. Never discard the mapping on a failed start.
CREATE TABLE rentals (
  sandbox_id TEXT PRIMARY KEY REFERENCES sandboxes(id),
  machine_id TEXT UNIQUE,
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
  deleted_at INTEGER
);
