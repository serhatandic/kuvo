-- Mail on its way: written down with what it tells of, sent apart from the minute's work, and gone once
-- Resend has taken it. `key` is Resend's idempotency key, so asking again after a crash or a lost answer
-- sends nothing twice. `waitlist`: whose turn on the waitlist it tells of; it goes with that entry.
CREATE TABLE outbox (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  key        TEXT NOT NULL UNIQUE,
  mail       TEXT NOT NULL,
  waitlist   INTEGER REFERENCES waitlist (position) ON DELETE CASCADE,
  created_at INTEGER NOT NULL,
  -- Not worth sending any more after this.
  until_at   INTEGER NOT NULL,
  next_at    INTEGER NOT NULL,
  tries      INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX outbox_next ON outbox (next_at);
CREATE INDEX outbox_waitlist ON outbox (waitlist);
