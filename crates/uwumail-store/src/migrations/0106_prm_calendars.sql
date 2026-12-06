-- The auto-created "Aktivitäten" / "Erinnerungen an Personen" calendars (section 7).
CREATE TABLE prm_calendars (
    account_id    INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind          TEXT NOT NULL,  -- 'activities' | 'reminders'
    collection_id INTEGER NOT NULL UNIQUE REFERENCES dav_collections (id) ON DELETE CASCADE,
    language      TEXT NOT NULL,
    PRIMARY KEY (account_id, kind)
) WITHOUT ROWID;
