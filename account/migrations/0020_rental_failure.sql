-- A rental that can't be made stops trying (phase 'failed') and says why, until the service
-- restarts: `failure` is the reason's code ('refused': its provider refused to make it in a way a
-- retry won't change; 'machine_failed': its machines kept failing before they joined), and
-- `failure_detail` what the provider answered (its HTTP status and error code, never its body).
-- `making_since`: when the current try to make it began (its sale, or a restart's retry), from
-- which the owner is told it's taking longer than it should. NULL: from the sandbox's creation.
ALTER TABLE rentals ADD COLUMN failure TEXT CHECK (failure IN ('refused', 'machine_failed'));
ALTER TABLE rentals ADD COLUMN failure_detail TEXT;
ALTER TABLE rentals ADD COLUMN failed_at INTEGER;
ALTER TABLE rentals ADD COLUMN making_since INTEGER;

-- A provider pause opened for a cause a later check can see has passed (its limits couldn't be
-- read) ends by itself once it has; one without a cause waits for the admin, as before. One already
-- open because boat's limits couldn't be checked gets that cause: unreadable for want of a key's
-- scope, it isn't boat refusing to make machines, and the next check ends it.
ALTER TABLE provider_pauses ADD COLUMN cause TEXT;
UPDATE provider_pauses SET cause = 'limits_unreadable'
  WHERE ended_at IS NULL AND kind <> 'admin' AND reason LIKE 'Boat limits could not be checked%';

-- A provider's key that can't make a call the service uses (a missing scope) is the admin's alert,
-- never a pause.
CREATE TABLE alerts_new (
  kind      TEXT PRIMARY KEY CHECK (kind IN ('volume_spike', 'disputes', 'provider_scope')),
  summary   TEXT NOT NULL,
  seen_at   INTEGER NOT NULL,
  mailed_at INTEGER
);
INSERT INTO alerts_new (kind, summary, seen_at, mailed_at) SELECT kind, summary, seen_at, mailed_at FROM alerts;
DROP TABLE alerts;
ALTER TABLE alerts_new RENAME TO alerts;
