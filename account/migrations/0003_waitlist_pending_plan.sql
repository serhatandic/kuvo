-- A plan asked for from the website for an address already on the waitlist: it replaces the entry's
-- plan only once the link mailed to that address is opened, so nobody can change someone else's.
ALTER TABLE waitlist ADD COLUMN pending_plan TEXT CHECK (pending_plan IN ('starter', 'pro', 'max'));
