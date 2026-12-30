-- Before the first live sale all existing Creem records belong to the test
-- store, including unoffered checkouts and licences (neither has offered_in).
-- A grant never needs a store. Every subscription has one immutable checkout.
ALTER TABLE checkouts ADD COLUMN creem_mode TEXT CHECK (creem_mode IN ('test','live'));
UPDATE checkouts SET creem_mode='test' WHERE grant_id IS NULL;
ALTER TABLE accounts RENAME COLUMN creem_customer_id TO creem_test_customer_id;
ALTER TABLE accounts ADD COLUMN creem_live_customer_id TEXT;

-- A delivery id is unique within its store. Preserve the old receipts.
CREATE TABLE store_events (
  creem_mode TEXT NOT NULL CHECK (creem_mode IN ('test','live')),
  id TEXT NOT NULL,
  event_type TEXT NOT NULL,
  received_at INTEGER NOT NULL,
  PRIMARY KEY (creem_mode, id)
) WITHOUT ROWID;
INSERT INTO store_events SELECT 'test', id, event_type, received_at FROM webhook_events;
DROP TABLE webhook_events;
ALTER TABLE store_events RENAME TO webhook_events;

-- Remember the last settings of each store to catch a partial switch. Never
-- persist the secret or key. No customer data lives here.
CREATE TABLE creem_stores (
  mode TEXT PRIMARY KEY CHECK (mode IN ('test','live')),
  products TEXT NOT NULL,
  webhook_hash TEXT
) STRICT;
