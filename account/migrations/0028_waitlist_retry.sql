-- A mail that couldn't be sent is tried again later and later: how often it failed, and not before when.
ALTER TABLE waitlist ADD COLUMN failures INTEGER NOT NULL DEFAULT 0;
ALTER TABLE waitlist ADD COLUMN retry_at INTEGER;
