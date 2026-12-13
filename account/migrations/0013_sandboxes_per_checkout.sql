-- One checkout may buy several sandboxes of a plan: its hold holds `quantity` × the plan's units,
-- and its one subscription makes that many sandboxes. So a hold and a subscription may each name
-- several sandboxes. SQLite can't drop a column's UNIQUE in place, so the table is made again
-- with the same rows; rentals and holds name sandboxes by id, checked at commit once every row is
-- back under the same id.
ALTER TABLE holds ADD COLUMN quantity INTEGER NOT NULL DEFAULT 1 CHECK (quantity BETWEEN 1 AND 10);

PRAGMA defer_foreign_keys = ON;
CREATE TEMP TABLE sandboxes_copy AS SELECT * FROM sandboxes;
DROP INDEX sandboxes_account;
DROP INDEX sandboxes_subscription;
DROP TABLE sandboxes;
CREATE TABLE sandboxes (
  id         TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts (id),
  hold_id    TEXT NOT NULL REFERENCES holds (id),
  plan       TEXT NOT NULL CHECK (plan IN ('starter', 'pro', 'max')),
  billing    TEXT NOT NULL CHECK (billing IN ('monthly', 'yearly')),
  units      INTEGER NOT NULL CHECK (units > 0),
  state      TEXT NOT NULL CHECK (state IN ('live', 'ended')),
  -- Sold after its hold ran out while sales were full: shown to the admin as over capacity.
  over_capacity INTEGER NOT NULL CHECK (over_capacity IN (0, 1)),
  created_at INTEGER NOT NULL,
  ended_at   INTEGER,
  subscription_id TEXT REFERENCES subscriptions (id),
  pending_plan TEXT CHECK (pending_plan IN ('starter', 'pro', 'max')),
  pending_billing TEXT CHECK (pending_billing IN ('monthly', 'yearly')),
  pending_from INTEGER,
  ended_reason TEXT CHECK (ended_reason IN ('plan_ended', 'chargeback'))
);
INSERT INTO sandboxes (id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at, ended_at,
  subscription_id, pending_plan, pending_billing, pending_from, ended_reason)
SELECT id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at, ended_at,
  subscription_id, pending_plan, pending_billing, pending_from, ended_reason FROM sandboxes_copy;
DROP TABLE sandboxes_copy;
CREATE INDEX sandboxes_account ON sandboxes (account_id, state);
CREATE INDEX sandboxes_hold ON sandboxes (hold_id);
CREATE INDEX sandboxes_subscription ON sandboxes (subscription_id);
