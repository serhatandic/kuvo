-- What a waiting mail tells of (JSON, outbox.ts): looked at again just before it's sent, and the mail is
-- dropped if it's no longer so. NULL: it stays true.
ALTER TABLE outbox ADD COLUMN about TEXT;
-- Until when a sandbox being cancelled by itself runs, as its owner was told when they asked.
ALTER TABLE subscription_changes ADD COLUMN ends_at INTEGER;
