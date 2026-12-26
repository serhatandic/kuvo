-- Old challenges keep working and still count toward the inbox limit.
-- A keyed digest scoped to this recipient, deleted with the challenge after a day.
ALTER TABLE signin_challenges ADD COLUMN network_hmac TEXT;
