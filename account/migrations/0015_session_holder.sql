-- Older sessions have no setup. The holder is a digest of the computer key.
ALTER TABLE sessions ADD COLUMN setup_id TEXT;
ALTER TABLE sessions ADD COLUMN holder TEXT;
CREATE UNIQUE INDEX sessions_active_setup ON sessions(setup_id) WHERE revoked_at IS NULL;
