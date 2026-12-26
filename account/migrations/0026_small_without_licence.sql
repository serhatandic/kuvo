-- Small no longer includes the work licence. One already running was bought with it, and keeps it while it runs on that plan.
ALTER TABLE sandboxes ADD COLUMN licence_kept INTEGER NOT NULL DEFAULT 0 CHECK (licence_kept IN (0, 1));
UPDATE sandboxes SET licence_kept = 1 WHERE plan = 'starter' AND state = 'live';
