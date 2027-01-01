-- NULL means any size. Replace only the column so positions, the sequence and
-- the outbox's ON DELETE CASCADE link to every queued offer stay intact.
ALTER TABLE waitlist ADD COLUMN choice TEXT CHECK (choice IN ('starter', 'pro', 'max'));
UPDATE waitlist SET choice = plan;
ALTER TABLE waitlist DROP COLUMN plan;
ALTER TABLE waitlist RENAME COLUMN choice TO plan;
