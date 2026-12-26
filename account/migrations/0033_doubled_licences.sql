-- An open licence checkout is given out again instead of a second one that could be paid too.
ALTER TABLE checkouts ADD COLUMN url TEXT;
-- A work licence paid for while the account already had one: ended at Creem and refunded in full.
CREATE TABLE doubled_licences (
  subscription_id TEXT PRIMARY KEY REFERENCES subscriptions (id) ON DELETE CASCADE,
  -- 'check' until Creem has said that the other one goes on; if it doesn't, this one is kept.
  refund          TEXT NOT NULL DEFAULT 'check' CHECK (refund IN ('check', 'due', 'done', 'nothing')),
  -- As a rental's (0007): the payments chosen, and when each was asked for.
  refund_payments TEXT,
  refund_tries    INTEGER NOT NULL DEFAULT 0,
  refund_retry_at INTEGER NOT NULL DEFAULT 0,
  created_at      INTEGER NOT NULL
);
