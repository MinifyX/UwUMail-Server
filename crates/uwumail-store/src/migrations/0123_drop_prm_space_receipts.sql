-- The PRM, Space and the receipts are gone: their tables, what they generated, their settings and
-- their open work go with them. Contacts, events of one's own, shipments and mails stay, and so
-- does the CalDAV list "Space": it is an ordinary task list now.

-- ---------------------------------------------------------------------------------------------
-- Receipts. First what they hold elsewhere: the space of mails kept after their deletion (counted
-- in used_bytes) and the blob references, which the delete trigger of receipt_mails gives back.
DROP TRIGGER receipt_mails_release;
DROP TRIGGER receipts_release;
UPDATE accounts SET used_bytes = max(0, used_bytes - (
    SELECT coalesce(sum(m.kept_size), 0) FROM receipt_mails m JOIN receipts r ON r.id = m.receipt_id
    WHERE r.account_id = accounts.id AND m.email_id IS NULL))
WHERE id IN (SELECT account_id FROM receipts);
DELETE FROM receipt_mails;
DROP TABLE receipt_documents;
DROP TABLE receipt_mails;
DROP TABLE receipts;
DROP TABLE receipt_merchants;
DELETE FROM shipment_ignored WHERE kind = 'receiptEmail';
ALTER TABLE uwudocs_links DROP COLUMN auto_receipts;

-- Paperless-ngx and Papra take filed mail too (docs/jmap-uwudocs.md): what the connection leads to,
-- and where each part went. The keys are empty for these two, `organization_id` is Papra's.
ALTER TABLE uwudocs_links ADD COLUMN kind TEXT NOT NULL DEFAULT 'uwudocs';
ALTER TABLE uwudocs_links ADD COLUMN organization_id TEXT;
CREATE TABLE uwudocs_sent_new (
    email_id INTEGER NOT NULL REFERENCES emails (id) ON DELETE CASCADE,
    kind     TEXT NOT NULL,
    part     TEXT NOT NULL,
    sent_at  INTEGER NOT NULL,
    PRIMARY KEY (email_id, kind, part)
);
INSERT INTO uwudocs_sent_new (email_id, kind, part, sent_at) SELECT email_id, 'uwudocs', part, sent_at FROM uwudocs_sent;
DROP TABLE uwudocs_sent;
ALTER TABLE uwudocs_sent_new RENAME TO uwudocs_sent;

-- ---------------------------------------------------------------------------------------------
-- The events the PRM wrote, in its own calendars or in one the person chose, and its calendars
-- unless someone put events of their own into them. Apps hear of it as of any other deletion.
CREATE TEMP TABLE prm_gone_events AS
    SELECT id, collection_id, name FROM dav_resources
    WHERE name LIKE 'prm-%' AND content LIKE '%X-UWUMAIL-PRM%';
CREATE TEMP TABLE prm_gone_calendars AS
    SELECT p.collection_id AS id, c.account_id FROM prm_calendars p JOIN dav_collections c ON c.id = p.collection_id
    WHERE NOT EXISTS (SELECT 1 FROM dav_resources r WHERE r.collection_id = p.collection_id
                      AND r.id NOT IN (SELECT id FROM prm_gone_events));
-- Everyone who sees one of them.
CREATE TEMP TABLE prm_audience AS
    SELECT c.id AS collection_id, c.account_id FROM dav_collections c
    WHERE c.id IN (SELECT collection_id FROM prm_gone_events UNION SELECT id FROM prm_gone_calendars)
    UNION
    SELECT s.collection_id, s.account_id FROM dav_shares s
    WHERE s.collection_id IN (SELECT collection_id FROM prm_gone_events UNION SELECT id FROM prm_gone_calendars);

UPDATE accounts SET modseq = modseq + 1 WHERE id IN (SELECT account_id FROM prm_audience);
INSERT OR IGNORE INTO changes (account_id, modseq, kind, object_id, change)
    SELECT a.account_id, x.modseq, 'CalendarEvent', e.id, 'destroyed'
    FROM prm_gone_events e JOIN prm_audience a ON a.collection_id = e.collection_id
    JOIN accounts x ON x.id = a.account_id;
INSERT OR IGNORE INTO changes (account_id, modseq, kind, object_id, change)
    SELECT a.account_id, x.modseq, 'Calendar', c.id, 'destroyed'
    FROM prm_gone_calendars c JOIN prm_audience a ON a.collection_id = c.id
    JOIN accounts x ON x.id = a.account_id;
-- The earlier versions of the deleted events are not kept, so none are complete before this.
UPDATE calendar_event_versions_since
    SET modseq = (SELECT modseq FROM accounts WHERE id = calendar_event_versions_since.account_id)
    WHERE account_id IN (SELECT account_id FROM prm_audience);

UPDATE dav_collections SET change = change + 1 WHERE id IN (SELECT collection_id FROM prm_gone_events);
INSERT OR REPLACE INTO dav_tombstones (collection_id, name, change)
    SELECT e.collection_id, e.name, c.change FROM prm_gone_events e JOIN dav_collections c ON c.id = e.collection_id;
DELETE FROM dav_resources WHERE id IN (SELECT id FROM prm_gone_events);
DELETE FROM dav_collections WHERE id IN (SELECT id FROM prm_gone_calendars);
-- Who lost the default calendar gets the next one, like after deleting it.
UPDATE dav_collections SET is_default = 1 WHERE id IN (
    SELECT (SELECT c.id FROM dav_collections c WHERE c.account_id = g.account_id AND c.kind = 'calendar'
                AND NOT EXISTS (SELECT 1 FROM calendar_subscriptions s WHERE s.collection_id = c.id)
                AND NOT EXISTS (SELECT 1 FROM birthday_calendars b WHERE b.collection_id = c.id)
                AND NOT EXISTS (SELECT 1 FROM builtin_calendars h WHERE h.collection_id = c.id)
            ORDER BY c.sort_order, c.id LIMIT 1)
    FROM (SELECT DISTINCT account_id FROM prm_gone_calendars) g
    WHERE NOT EXISTS (SELECT 1 FROM dav_collections d
                      WHERE d.account_id = g.account_id AND d.kind = 'calendar' AND d.is_default));
INSERT OR IGNORE INTO changes (account_id, modseq, kind, object_id, change)
    SELECT a.id, a.modseq, 'Calendar', c.id, 'updated' FROM dav_collections c JOIN accounts a ON a.id = c.account_id
    WHERE c.kind = 'calendar' AND c.is_default AND a.id IN (SELECT account_id FROM prm_gone_calendars);
DROP TABLE prm_audience;
DROP TABLE prm_gone_calendars;
DROP TABLE prm_gone_events;

-- The PRM's own tables, children first. The index contact_emails_email of 0105 stays: the
-- honeypot asks for an address across accounts with it.
DROP TABLE prm_entry_contacts;
DROP TABLE prm_entries;
DROP TABLE prm_cards;
DROP TABLE prm_mail_seen;
DROP TABLE prm_event_people;
DROP TABLE prm_calendars;
DROP TABLE prm_suggestions;
DROP TABLE prm_photo_people;
DROP TABLE prm_photo_sources;
DROP TABLE prm_signals;
DROP TRIGGER prm_messages_fts_delete;
DROP TABLE prm_messages_fts;
DROP TABLE prm_messages;
DROP TABLE prm_conversations;
DROP TABLE prm_handles;
DROP TABLE prm_channels;

-- ---------------------------------------------------------------------------------------------
-- Space. Its tasks stay in their CalDAV list, only their reminders of Space go.
DROP TRIGGER space_links_task_gone;
DROP TABLE space_links;
DROP TABLE space_photos;
DROP TABLE space_journal;
DROP TABLE space_notes;
DROP TABLE space_lists;
DROP TABLE space_reviews;
DROP TABLE space_year_offers;
DELETE FROM calendar_alerts WHERE resource_id IN (SELECT id FROM dav_resources WHERE component = 'VTODO');
DELETE FROM calendar_alerts_dirty WHERE resource_id IN (SELECT id FROM dav_resources WHERE component = 'VTODO');

-- ---------------------------------------------------------------------------------------------
-- Settings, changes and open work of all three.
DELETE FROM settings WHERE key LIKE 'prm.%' OR key LIKE 'space.%';
DELETE FROM user_settings WHERE key LIKE 'prm.%' OR key LIKE 'space.%';
DELETE FROM mcp_approval WHERE kind = 'prmDelete';
DELETE FROM changes WHERE kind IN ('ContactEntry', 'PrmChannel', 'PrmHandle', 'PrmMessage', 'PrmPhotoPerson',
    'PrmPhotoSource', 'PrmSuggestion', 'Receipt', 'Space', 'SpaceNote', 'SpaceTask', 'Journal');
