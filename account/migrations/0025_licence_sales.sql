-- The work licence gets a switch of its own. Rentals keep theirs as it is, and the licence starts closed.
ALTER TABLE owner_settings ADD COLUMN licence_sales TEXT NOT NULL DEFAULT 'off' CHECK (licence_sales IN ('off', 'test', 'live'));
