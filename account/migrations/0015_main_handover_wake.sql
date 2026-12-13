-- A rental whose plan ended while it was its owner's main computer, and that's still kept (in its
-- export window, or with its erase held), may be started once, only for long enough to hand main to
-- one of the owner's own computers. Until when that start lasts, and when the last one was asked.
ALTER TABLE rentals ADD COLUMN handover_until INTEGER;
ALTER TABLE rentals ADD COLUMN handover_asked_at INTEGER;
