-- An empty database and an upgraded one both start closed. A test opening cannot
-- become a public opening just because the payment environment changes.
CREATE TABLE owner_settings (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  new_rentals TEXT NOT NULL DEFAULT 'off' CHECK (new_rentals IN ('off', 'test', 'live')),
  feedback_since INTEGER NOT NULL
) STRICT;
