-- How many Creem bills of a subscription's product, as last read. NULL: not read yet.
ALTER TABLE subscriptions ADD COLUMN units INTEGER;
-- A sandbox cancelled by itself while others go on with the same subscription: when it stops.
ALTER TABLE sandboxes ADD COLUMN ends_at INTEGER;
CREATE INDEX sandboxes_ends_at ON sandboxes (ends_at) WHERE ends_at IS NOT NULL;

-- A change Creem is being asked for, written before it's asked and gone once it's known how it ended.
-- Its room counts as taken meanwhile. Whatever a lost answer or a restart leaves here is put right by
-- reading the subscription back.
CREATE TABLE subscription_changes (
  subscription_id TEXT PRIMARY KEY REFERENCES subscriptions (id) ON DELETE CASCADE,
  -- Billed before. For a plan waiting for the renewal, `product_via` (the plan in use) comes in between.
  product_from    TEXT NOT NULL,
  product_via     TEXT,
  product_to      TEXT,
  extra_units     INTEGER NOT NULL DEFAULT 0,
  -- Or one sandbox cancelled, with how many are billed after it.
  sandbox_id      TEXT REFERENCES sandboxes (id) ON DELETE CASCADE,
  units_to        INTEGER,
  created_at      INTEGER NOT NULL,
  retry_at        INTEGER NOT NULL
);
CREATE INDEX subscription_changes_retry ON subscription_changes (retry_at);
