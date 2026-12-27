-- An old past_due row holds the invoice end, which can be a month after
-- the last paid period. No work on that date alone. Recheck at once.
UPDATE subscriptions SET period_end=NULL, checked_at=0,
  paid=CASE WHEN request_id IN (SELECT id FROM holds WHERE state='sold') THEN paid ELSE 0 END
WHERE kind='sandbox' AND grant_id IS NULL AND status='past_due';

-- An earlier service could backdate the whole export window or start
-- deleting while still waiting for a renewal date. Re-offer the window
-- on surviving disks. Never undo chargebacks or resurrect deleted disks.
UPDATE rentals SET ended_at=NULL, erase_requested=0, reminder_day=-1,
  erase_held_at=NULL, erase_hold_mailed=0, retry_at=0,
  phase=CASE WHEN phase IN ('deleting','export') THEN 'sleeping' ELSE phase END
WHERE deleted_at IS NULL AND ended_at IS NOT NULL AND EXISTS (
  SELECT 1 FROM sandboxes s JOIN subscriptions sub ON sub.id=s.subscription_id
  WHERE s.id=rentals.sandbox_id AND COALESCE(s.ended_reason, '')<>'chargeback' AND sub.grant_id IS NULL
    AND (rentals.ended_at < s.ended_at OR (s.ends_at IS NULL AND (
      (s.state='live' AND sub.status IN ('past_due','active','scheduled_cancel')) OR
      (sub.status='scheduled_cancel' AND sub.period_end IS NULL)
    )))
);

-- A scheduled cancellation without an end date did not end the plan.
UPDATE sandboxes SET state='live', ended_at=NULL, ended_reason=NULL
WHERE state='ended' AND ended_reason='plan_ended' AND ends_at IS NULL
  AND subscription_id IN (SELECT id FROM subscriptions WHERE status='scheduled_cancel' AND period_end IS NULL AND grant_id IS NULL)
  AND id IN (SELECT sandbox_id FROM rentals WHERE deleted_at IS NULL AND erase_requested=0);
