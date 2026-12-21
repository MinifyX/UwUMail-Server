-- Space, phase 5 (docs/jmap-space.md#year-review): an AI year review is a journal entry of its
-- own, so a day can hold its entry and reviews. `space_journal` is rebuilt without
-- UNIQUE (account_id, day); a partial index keeps one plain entry a day. `space_photos` points at
-- it, so it is set aside first and comes back unchanged: dropping the old table must not cascade.
CREATE TABLE space_photos_keep AS SELECT * FROM space_photos;
CREATE TABLE space_sequence_keep AS
    SELECT name, seq FROM sqlite_sequence WHERE name IN ('space_journal', 'space_photos');
DROP TABLE space_photos;
DROP TRIGGER space_links_journal_gone;

CREATE TABLE space_journal_new (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    day        TEXT NOT NULL,               -- YYYY-MM-DD
    private    INTEGER NOT NULL DEFAULT 0,  -- never read by the AI
    sealed     BLOB NOT NULL,               -- JSON {"text", "mood", ..., "review"}
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    review     INTEGER NOT NULL DEFAULT 0   -- 1: an AI year review, not the day's entry
);
INSERT INTO space_journal_new (id, account_id, day, private, sealed, created_at, updated_at)
    SELECT id, account_id, day, private, sealed, created_at, updated_at FROM space_journal;
DROP TABLE space_journal;
ALTER TABLE space_journal_new RENAME TO space_journal;
CREATE UNIQUE INDEX space_journal_day ON space_journal (account_id, day) WHERE review = 0;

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
INSERT INTO space_photos SELECT * FROM space_photos_keep;
DROP TABLE space_photos_keep;

-- Ids handed out before (also of rows deleted since) are never handed out again.
DELETE FROM sqlite_sequence WHERE name IN ('space_journal', 'space_photos');
INSERT INTO sqlite_sequence (name, seq) SELECT name, seq FROM space_sequence_keep;
DROP TABLE space_sequence_keep;

CREATE TRIGGER space_links_journal_gone AFTER DELETE ON space_journal
BEGIN DELETE FROM space_links WHERE item = 'sj' || OLD.id; END;

-- The year the December offer of a year review last went out, so it goes once a year.
CREATE TABLE space_year_offers (
    account_id INTEGER PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
    year       INTEGER NOT NULL
);
