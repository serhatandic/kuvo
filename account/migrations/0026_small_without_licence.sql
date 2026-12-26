-- Small no longer includes the work licence. One bought with it keeps it while it runs on that plan, also when it ended
-- and its same subscription brings it back (a new purchase of it clears this).
ALTER TABLE sandboxes ADD COLUMN licence_kept INTEGER NOT NULL DEFAULT 0 CHECK (licence_kept IN (0, 1));
UPDATE sandboxes SET licence_kept = 1 WHERE plan = 'starter';
