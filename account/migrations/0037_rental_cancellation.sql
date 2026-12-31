-- A holder that can close an offer at the setup main has seen this boot key.
-- Starting another machine clears this capability along with the claim.
ALTER TABLE rentals ADD COLUMN can_cancel INTEGER NOT NULL DEFAULT 0;

-- A paid sandbox still waiting after a day gets one alert, even across remakes.
ALTER TABLE rentals ADD COLUMN join_alerted INTEGER NOT NULL DEFAULT 0;
