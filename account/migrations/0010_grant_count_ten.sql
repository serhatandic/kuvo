-- A grant may cover up to ten sandboxes, as many as an account may have live (it was three).
-- SQLite can't change a CHECK in place, so the table is made again with the same rows. Holds,
-- checkouts and subscriptions name grants by id: their references are checked at commit, once
-- every row is back under the same id.
PRAGMA defer_foreign_keys = ON;
CREATE TEMP TABLE grants_copy AS SELECT * FROM grants;
DROP INDEX grants_email;
DROP TABLE grants;
CREATE TABLE grants (
  id         TEXT PRIMARY KEY,
  email      TEXT NOT NULL,
  plan       TEXT NOT NULL CHECK (plan IN ('starter', 'pro', 'max')),
  count      INTEGER NOT NULL CHECK (count BETWEEN 1 AND 10),
  note       TEXT,
  created_at INTEGER NOT NULL,
  revoked_at INTEGER
);
INSERT INTO grants (id, email, plan, count, note, created_at, revoked_at)
  SELECT id, email, plan, count, note, created_at, revoked_at FROM grants_copy;
DROP TABLE grants_copy;
CREATE INDEX grants_email ON grants (email, revoked_at);
