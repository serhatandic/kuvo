-- Single opt-in: a sign-up from the website counts at once and nothing is mailed for it, so the
-- confirmation links go. Every entry counts from now, those still waiting for their link too (they
-- keep their place); a plan asked for from the website for an address already on the waitlist,
-- never confirmed by its owner, is dropped.

DROP INDEX waitlist_confirm;
ALTER TABLE waitlist DROP COLUMN confirm_hash;
ALTER TABLE waitlist DROP COLUMN confirm_sent_at;
ALTER TABLE waitlist DROP COLUMN pending_plan;
ALTER TABLE waitlist DROP COLUMN confirmed_at;

-- Release lists: every entry is subscribed until it unsubscribes (the row goes). A column with a
-- UNIQUE constraint can't be dropped, so the table is made again with what's kept.
CREATE TABLE release_lists_new (
  email      TEXT NOT NULL,
  list       TEXT NOT NULL CHECK (list IN ('launch', 'windows', 'linux')),
  created_at INTEGER NOT NULL,
  PRIMARY KEY (email, list)
);
INSERT INTO release_lists_new (email, list, created_at) SELECT email, list, created_at FROM release_lists;
DROP TABLE release_lists;
ALTER TABLE release_lists_new RENAME TO release_lists;
