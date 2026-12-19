-- A paid rental that can't be made is refunded through Creem, once (refunds.ts). `refund`: 'due'
-- (owed, being asked for), 'done' (Creem confirmed every payment refunded), 'nothing' (nothing it
-- paid could be refunded), 'manual' (its subscription bills other sandboxes too, and Creem refunds
-- only whole payments: the admin refunds its share by hand). NULL: none owed (a grant, or it never
-- failed). `refund_payments`: the payments chosen the first time it's asked, as JSON
-- ({"<transaction id>": {"askedAt": <ms> | null}}), so that a retry or a restart refunds only
-- those, and asks Creem for each at most once while it's pending.
ALTER TABLE rentals ADD COLUMN refund TEXT CHECK (refund IN ('due', 'done', 'nothing', 'manual'));
ALTER TABLE rentals ADD COLUMN refund_payments TEXT;
ALTER TABLE rentals ADD COLUMN refund_retry_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE rentals ADD COLUMN refund_tries INTEGER NOT NULL DEFAULT 0;
ALTER TABLE rentals ADD COLUMN refunded_at INTEGER;

-- A refund Creem wouldn't make, or that's taking too long, is the admin's alert, and so is a
-- provider paused automatically (as for a call it refused in a way a retry won't change).
CREATE TABLE alerts_new (
  kind      TEXT PRIMARY KEY CHECK (kind IN ('volume_spike', 'disputes', 'provider_scope', 'provider_paused', 'refund_failed')),
  summary   TEXT NOT NULL,
  seen_at   INTEGER NOT NULL,
  mailed_at INTEGER
);
INSERT INTO alerts_new (kind, summary, seen_at, mailed_at) SELECT kind, summary, seen_at, mailed_at FROM alerts;
DROP TABLE alerts;
ALTER TABLE alerts_new RENAME TO alerts;
