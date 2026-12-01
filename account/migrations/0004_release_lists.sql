-- Release lists: people who asked for one mail when Kuvo (launch), or its Windows or Linux app, is
-- out. Apart from the sandbox waitlist: no plan, no place in line, never mailed when room opens.
-- A website join counts once the mailed link is opened (confirmed_at); one address can be on each list.
CREATE TABLE release_lists (
  email           TEXT NOT NULL,
  list            TEXT NOT NULL CHECK (list IN ('launch', 'windows', 'linux')),
  created_at      INTEGER NOT NULL,
  confirmed_at    INTEGER,
  confirm_hash    TEXT UNIQUE,
  confirm_sent_at INTEGER,
  PRIMARY KEY (email, list)
);
