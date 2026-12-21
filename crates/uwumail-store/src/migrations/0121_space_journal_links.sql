-- Space, phase 3 (docs/jmap-space.md): journal photos, links and the evening review.

-- Photos of journal entries, sealed with the server key like the text. `journal_id` is NULL for a
-- photo added but not (yet) in an entry; those go after a day.
CREATE TABLE space_photos (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    journal_id INTEGER REFERENCES space_journal (id) ON DELETE CASCADE,
    media_type TEXT NOT NULL,
    size       INTEGER NOT NULL,
    sealed     BLOB NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX space_photos_account ON space_photos (account_id, journal_id);

-- Links a person made from a note, journal entry or task (`sn12`, `sj3`, `st4`) to a contact, a
-- mail, an event or a UwUDocs document, by the id the client knows. Plain, so a person's or a
-- mail's view finds its items without unsealing anything.
CREATE TABLE space_links (
    account_id  INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    item        TEXT NOT NULL,
    target_type TEXT NOT NULL,              -- 'contact' | 'email' | 'event' | 'document'
    target_id   TEXT NOT NULL,
    position    INTEGER NOT NULL,
    PRIMARY KEY (item, target_type, target_id)
);
CREATE INDEX space_links_target ON space_links (account_id, target_type, target_id);
-- An item gone, however (JMAP, CalDAV, a cascade), takes its links along.
CREATE TRIGGER space_links_note_gone AFTER DELETE ON space_notes
BEGIN DELETE FROM space_links WHERE item = 'sn' || OLD.id; END;
CREATE TRIGGER space_links_journal_gone AFTER DELETE ON space_journal
BEGIN DELETE FROM space_links WHERE item = 'sj' || OLD.id; END;
CREATE TRIGGER space_links_task_gone AFTER DELETE ON dav_resources WHEN OLD.component = 'VTODO'
BEGIN DELETE FROM space_links WHERE item = 'st' || OLD.id; END;

-- The day the evening review last went out, so it goes once a day.
CREATE TABLE space_reviews (
    account_id INTEGER PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
    day        TEXT NOT NULL
);
