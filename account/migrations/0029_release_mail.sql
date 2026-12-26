-- The one email people on the release lists get. A row is made just before Resend is asked, so a
-- crash can't forget that it was. Unsubscribing takes the address out and leaves only the count.
CREATE TABLE release_mail (
  email    TEXT PRIMARY KEY,
  -- How it ended; null while it still can be sent. unconfirmed: Resend may have sent it, never asked again.
  outcome  TEXT CHECK (outcome IN ('sent', 'refused', 'unconfirmed')),
  -- When Resend was first asked without a clear answer: its memory of the idempotency key starts here.
  asked_at INTEGER,
  next_at  INTEGER NOT NULL DEFAULT 0,
  tries    INTEGER NOT NULL DEFAULT 0,
  sent_at  INTEGER
) STRICT;

-- One row: where the sending stands. Nothing goes out before the owner sets until_at.
CREATE TABLE release_run (
  id          INTEGER PRIMARY KEY CHECK (id = 1),
  -- A digest of the emails the owner last had sent to themselves.
  tested      TEXT,
  tested_at   INTEGER,
  -- Whoever signed up before then gets it.
  until_at    INTEGER,
  started_at  INTEGER,
  finished_at INTEGER,
  paused      INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1)),
  note        TEXT,
  wait_until  INTEGER NOT NULL DEFAULT 0,
  failures    INTEGER NOT NULL DEFAULT 0,
  -- What Resend last said the whole account has used, this mail or not.
  used_day    INTEGER,
  used_month  INTEGER,
  used_at     INTEGER
) STRICT;
INSERT INTO release_run (id) VALUES (1);
