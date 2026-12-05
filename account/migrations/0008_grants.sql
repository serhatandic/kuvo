-- Sandboxes given by the admin with no payment (the owner's own, for testing): each grant lets
-- one email's account take `count` sandboxes of a plan through the normal rent flow, skipping
-- Creem. They count against capacity like a sale and run the same lifecycle; revoking one ends
-- them like a plan that ended (export window, then deletion).
CREATE TABLE grants (
  id         TEXT PRIMARY KEY,
  email      TEXT NOT NULL,
  plan       TEXT NOT NULL CHECK (plan IN ('starter', 'pro', 'max')),
  count      INTEGER NOT NULL CHECK (count BETWEEN 1 AND 3),
  note       TEXT,
  created_at INTEGER NOT NULL,
  revoked_at INTEGER
);
CREATE INDEX grants_email ON grants (email, revoked_at);

-- A granted sandbox still has a hold, a checkout row and a subscription, so every query that
-- follows a paid one follows it too; these mark them as the grant's, never Creem's.
ALTER TABLE holds ADD COLUMN grant_id TEXT REFERENCES grants (id);
ALTER TABLE checkouts ADD COLUMN grant_id TEXT REFERENCES grants (id);
ALTER TABLE subscriptions ADD COLUMN grant_id TEXT REFERENCES grants (id);
CREATE INDEX subscriptions_grant ON subscriptions (grant_id) WHERE grant_id IS NOT NULL;
