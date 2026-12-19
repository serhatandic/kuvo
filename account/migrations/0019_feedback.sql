-- Private content exists only while awaiting mail delivery.
CREATE TABLE feedback (
  id TEXT PRIMARY KEY,
  body TEXT NOT NULL,
  reply_email TEXT,
  attempts INTEGER NOT NULL DEFAULT 0,
  next_attempt INTEGER NOT NULL,
  expires INTEGER NOT NULL
) STRICT;
CREATE INDEX feedback_due ON feedback(next_attempt);

-- Opaque duplicate suppression only, independent of the message and contact details.
CREATE TABLE feedback_receipts (id TEXT PRIMARY KEY, expires INTEGER NOT NULL) STRICT;
CREATE INDEX feedback_receipts_expiry ON feedback_receipts(expires);
