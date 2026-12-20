-- Space (docs/jmap-space.md): quick notes, notes and one journal entry per day, private to the
-- account. What people wrote is sealed with the server key (like the passwords of fetched
-- mailboxes); only what lists and sorts need stays readable. Tasks are VTODOs in a calendar.
CREATE TABLE space_notes (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    state      TEXT NOT NULL,               -- 'inbox' | 'note'
    pinned     INTEGER NOT NULL DEFAULT 0,
    source_id  INTEGER REFERENCES space_notes (id) ON DELETE SET NULL, -- the note an AI result came from
    sealed     BLOB NOT NULL,               -- JSON {"text", "tags"}
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX space_notes_account ON space_notes (account_id, state);

CREATE TABLE space_journal (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    day        TEXT NOT NULL,               -- YYYY-MM-DD
    private    INTEGER NOT NULL DEFAULT 0,  -- never read by the AI
    sealed     BLOB NOT NULL,               -- JSON {"text"}; later also mood, photos, prompt
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (account_id, day)
);

-- The account's task list "Space": a normal CalDAV calendar of VTODOs, made on first use.
CREATE TABLE space_lists (
    account_id    INTEGER PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
    collection_id INTEGER NOT NULL UNIQUE REFERENCES dav_collections (id) ON DELETE CASCADE
);
