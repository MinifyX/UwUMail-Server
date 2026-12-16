-- PRM 2, part 2: photo libraries, suggestions and where the AI left off
-- (docs/plans/prm-channels.md §8–§10). Private to the account, like the other PRM tables.
CREATE TABLE prm_photo_sources (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind       TEXT NOT NULL,              -- 'immich' | 'photoprism' | 'synology'
    name       TEXT NOT NULL,
    base_url   TEXT NOT NULL,
    username   TEXT,                       -- Synology only
    secret     BLOB NOT NULL,              -- sealed like the passwords of fetched mailboxes
    channel_id INTEGER NOT NULL REFERENCES prm_channels (id) ON DELETE CASCADE,
    status     TEXT NOT NULL DEFAULT 'new', -- 'new' | 'ok' | 'error'
    detail     TEXT,
    synced_at  INTEGER,                    -- the last successful sync
    created_at INTEGER NOT NULL
);
CREATE INDEX prm_photo_sources_account ON prm_photo_sources (account_id);

CREATE TABLE prm_photo_people (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    source_id   INTEGER NOT NULL REFERENCES prm_photo_sources (id) ON DELETE CASCADE,
    person_ref  TEXT NOT NULL,
    name        TEXT,
    resource_id INTEGER REFERENCES dav_resources (id) ON DELETE SET NULL,
    ignored     INTEGER NOT NULL DEFAULT 0,
    synced_day  TEXT,                       -- newest day already turned into signals
    UNIQUE (source_id, person_ref)
);
CREATE INDEX prm_photo_people_card ON prm_photo_people (resource_id) WHERE resource_id IS NOT NULL;

CREATE TABLE prm_suggestions (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind        TEXT NOT NULL,
    resource_id INTEGER REFERENCES dav_resources (id) ON DELETE CASCADE,
    key         TEXT NOT NULL,              -- the same kind + card + key is never proposed twice
    payload     TEXT NOT NULL,              -- JSON
    source      TEXT NOT NULL,              -- 'rule' | 'ai'
    state       TEXT NOT NULL DEFAULT 'open', -- open | accepted | dismissed | never | expired
    expires_at  INTEGER,
    created_at  INTEGER NOT NULL,
    decided_at  INTEGER
);
CREATE UNIQUE INDEX prm_suggestions_key ON prm_suggestions (account_id, kind, ifnull(resource_id, 0), key);
CREATE INDEX prm_suggestions_open ON prm_suggestions (account_id, state, created_at);

-- The newest message the chats AI has read, per conversation (§9.3: only new text).
ALTER TABLE prm_conversations ADD COLUMN ai_seen INTEGER NOT NULL DEFAULT 0;
