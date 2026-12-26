-- The network a hold was asked from, kept with it from its start: its checkout is only written once Creem has answered.
ALTER TABLE holds ADD COLUMN ip_hash TEXT;
CREATE INDEX holds_ip ON holds (ip_hash, created_at);
-- The payment mode its checkout was given to the buyer in, while the rentals switch let them buy: paid late, it still gets
-- its sandbox with the switch off. NULL: never given out, a grant's, or from before this.
ALTER TABLE holds ADD COLUMN offered_in TEXT CHECK (offered_in IN ('test', 'live'));
