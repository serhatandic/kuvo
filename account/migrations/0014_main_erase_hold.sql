-- A rented computer can be its owner's main computer, and a newer box's signed heartbeat says
-- whether it is. While the last one says so, the erase at the end of the export window waits
-- (at most 7 more days) for main to move to another of the owner's computers. An older box never
-- says, so its rental is erased on time as before.
ALTER TABLE rentals ADD COLUMN is_main INTEGER NOT NULL DEFAULT 0;
-- When the erase was first held; the owner is mailed once about it.
ALTER TABLE rentals ADD COLUMN erase_held_at INTEGER;
ALTER TABLE rentals ADD COLUMN erase_hold_mailed INTEGER NOT NULL DEFAULT 0;
