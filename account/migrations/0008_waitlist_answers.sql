-- What someone who joined the launch list from the website told us right after, both optional:
-- the system they use, and whether sandboxes interest them too. One row per address, made only
-- when the join added it (so a join for an address already on the list can't change its answers).
-- The answer token the join handed back is kept as a hash until it runs out, then cleared.
CREATE TABLE waitlist_answers (
  email            TEXT PRIMARY KEY,
  system           TEXT CHECK (system IN ('mac', 'windows', 'linux')),
  sandboxes        INTEGER NOT NULL DEFAULT 0 CHECK (sandboxes IN (0, 1)),
  token_hash       TEXT UNIQUE,
  token_expires_at INTEGER,
  created_at       INTEGER NOT NULL,
  answered_at      INTEGER
);
