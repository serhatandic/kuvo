-- A hold may name an ended sandbox still in its export window: once paid (or granted), that same
-- sandbox comes back, with its machine and data, instead of a new one.
ALTER TABLE holds ADD COLUMN resumes TEXT REFERENCES sandboxes (id);
