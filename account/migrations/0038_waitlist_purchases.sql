-- A sale ends the wait that preceded it. A paid order can still be awaiting
-- delivery, and older sold holds can have lost their paid-through date in 0035.
-- As in salesByDay, date a purchase by its subscription. The hold can end
-- much later on delivery, after the buyer has joined again.
-- Both email columns use the same trimmed, lowercase address. Deleting the
-- entry also cancels its queued offer through outbox.waitlist.
DELETE FROM waitlist
WHERE EXISTS (
  SELECT 1 FROM accounts a
  JOIN subscriptions s ON s.account_id = a.id
  JOIN holds h ON h.id = s.request_id
  WHERE a.email = waitlist.email AND s.kind = 'sandbox' AND s.grant_id IS NULL
    AND (h.state = 'sold' OR s.period_end IS NOT NULL)
    AND waitlist.created_at <= s.created_at
);
