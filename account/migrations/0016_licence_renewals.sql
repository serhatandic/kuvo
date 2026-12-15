-- Keep the request across restarts until Creem confirms the separate licence won't renew.
CREATE TABLE pending_licence_cancellations (
  subscription_id TEXT PRIMARY KEY REFERENCES subscriptions (id) ON DELETE CASCADE
);
