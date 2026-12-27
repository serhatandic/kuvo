-- Only active paid-through dates from earlier builds are trustworthy.
-- Read the rest back from transactions before granting more work.
UPDATE subscriptions SET period_end=NULL, checked_at=0
WHERE kind='sandbox' AND grant_id IS NULL AND status<>'active';

-- No old order or timestamp proves that export was ever available.
UPDATE rentals SET ended_at=NULL, erase_requested=0, reminder_day=-1,
  erase_held_at=NULL, erase_hold_mailed=0, retry_at=0,
  phase=CASE WHEN phase IN ('deleting','export') THEN 'sleeping' ELSE phase END
WHERE deleted_at IS NULL AND (ended_at IS NOT NULL OR erase_requested=1 OR phase IN ('deleting','export'));

-- Only unresolved checks. At most one of each kind per rental.
CREATE TABLE rental_checks (
  sandbox_id TEXT NOT NULL REFERENCES rentals(sandbox_id) ON DELETE CASCADE,
  task TEXT NOT NULL CHECK(task IN ('disk','refund')),
  reason TEXT NOT NULL, since INTEGER NOT NULL, next_at INTEGER NOT NULL,
  attempts INTEGER NOT NULL, alerted INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (sandbox_id,task)
);
