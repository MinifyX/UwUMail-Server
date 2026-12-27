-- A mark counts the changes, so that one made while the alerts are being worked out is not taken
-- for done, and keeps when it was set, so that an alert due before the worker's next turn still
-- goes off. 0 is a mark from before.
ALTER TABLE calendar_alerts_dirty ADD COLUMN changed INTEGER NOT NULL DEFAULT 0;
ALTER TABLE calendar_alerts_dirty ADD COLUMN marked_at INTEGER NOT NULL DEFAULT 0;
