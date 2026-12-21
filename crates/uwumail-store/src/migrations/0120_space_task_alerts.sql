-- Space reminders (docs/jmap-space.md#reminders): tasks already in a Space list, written by Apple
-- Reminders or Thunderbird before the server planned task alarms, are planned once now.
INSERT OR IGNORE INTO calendar_alerts_dirty (account_id, resource_id)
SELECT l.account_id, r.id FROM space_lists l JOIN dav_resources r ON r.collection_id = l.collection_id
WHERE r.component = 'VTODO';
