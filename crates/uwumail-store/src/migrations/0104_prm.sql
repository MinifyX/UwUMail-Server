-- Per-account private data about a card (docs/plans/prm.md section 4). Never in the vCard.
CREATE TABLE prm_cards (
    account_id          INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    resource_id         INTEGER NOT NULL REFERENCES dav_resources (id) ON DELETE CASCADE,
    favorite            INTEGER NOT NULL DEFAULT 0,
    archived            INTEGER NOT NULL DEFAULT 0,
    tags                TEXT,      -- JSON array of strings (uwuTags) or NULL = []
    stay_days           INTEGER,
    stay_since          TEXT,
    how_met             TEXT,      -- JSON HowMet or NULL
    food                TEXT,
    last_contact        TEXT,      -- YYYY-MM-DD, materialised (section 6)
    last_contact_source TEXT,
    stay_due            TEXT,      -- YYYY-MM-DD or NULL
    PRIMARY KEY (account_id, resource_id)
) WITHOUT ROWID;
CREATE INDEX prm_cards_resource ON prm_cards (resource_id);
CREATE INDEX prm_cards_due ON prm_cards (stay_due) WHERE stay_due IS NOT NULL;

-- ContactEntry (section 5). Kind-specific fields live in `data` (JSON).
CREATE TABLE prm_entries (
    id                   INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id           INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind                 TEXT NOT NULL,
    date                 TEXT,
    data                 TEXT NOT NULL,
    pair_id              INTEGER,
    calendar_resource_id INTEGER REFERENCES dav_resources (id) ON DELETE SET NULL,
    created_at           INTEGER NOT NULL,
    updated_at           INTEGER NOT NULL
);
CREATE INDEX prm_entries_account ON prm_entries (account_id, kind);

CREATE TABLE prm_entry_contacts (
    entry_id    INTEGER NOT NULL REFERENCES prm_entries (id) ON DELETE CASCADE,
    resource_id INTEGER NOT NULL REFERENCES dav_resources (id) ON DELETE CASCADE,
    account_id  INTEGER NOT NULL,
    PRIMARY KEY (entry_id, resource_id)
); -- with rowid: it keeps the order of contactIds
CREATE INDEX prm_entry_contacts_card ON prm_entry_contacts (resource_id);
