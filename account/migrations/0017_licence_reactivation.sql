-- Resuming a separate licence in the portal takes precedence over automatic cancellation.
ALTER TABLE subscriptions ADD COLUMN licence_reactivated INTEGER NOT NULL DEFAULT 0
  CHECK (licence_reactivated IN (0, 1));
