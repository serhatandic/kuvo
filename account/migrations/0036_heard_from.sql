-- "How did you hear about Kuvo?", asked once after an account's first purchase: one total for each
-- answer and what was bought. No account, no purchase and no time, and no rowid, which would keep
-- the order they came in.
CREATE TABLE heard_from (
  answer  TEXT NOT NULL,
  -- What was typed under "somewhere else", normalised; empty for the answers to pick from.
  words   TEXT NOT NULL,
  product TEXT NOT NULL CHECK (product IN ('starter', 'pro', 'max', 'licence')),
  count   INTEGER NOT NULL CHECK (count > 0),
  PRIMARY KEY (answer, words, product)
) WITHOUT ROWID;

-- The purchase keeps only that its answer was counted, never which one it was.
ALTER TABLE checkouts ADD COLUMN heard INTEGER NOT NULL DEFAULT 0 CHECK (heard IN (0, 1));
