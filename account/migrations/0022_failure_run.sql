-- Paid rentals that couldn't be made, for two different accounts within a day, pause every
-- provider until the admin ends it (pauses.ts, checkFailureRun): the 'failures' kind.
CREATE TABLE provider_pauses_new (
  id         TEXT PRIMARY KEY,
  provider   TEXT NOT NULL,
  kind       TEXT NOT NULL CHECK (kind IN ('admin', 'balance', 'refused', 'rate_limit', 'pool_empty', 'unreachable', 'failures')),
  reason     TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  ended_at   INTEGER,
  cause      TEXT
);
INSERT INTO provider_pauses_new (id, provider, kind, reason, started_at, ended_at, cause)
  SELECT id, provider, kind, reason, started_at, ended_at, cause FROM provider_pauses;
DROP TABLE provider_pauses;
ALTER TABLE provider_pauses_new RENAME TO provider_pauses;
CREATE UNIQUE INDEX provider_pauses_one_open_automatic ON provider_pauses (provider, kind) WHERE ended_at IS NULL AND kind <> 'admin';
