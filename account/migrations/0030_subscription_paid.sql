-- Whether a subscription was ever paid: one whose first payment failed ends as canceled too, and nothing was charged.
ALTER TABLE subscriptions ADD COLUMN paid INTEGER NOT NULL DEFAULT 0 CHECK (paid IN (0, 1));
UPDATE subscriptions SET paid = 1 WHERE status NOT IN ('trialing', 'unpaid');
