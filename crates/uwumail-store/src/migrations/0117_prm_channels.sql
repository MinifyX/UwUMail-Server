-- PRM 2: channels, handles, conversations, messages and signals (docs/plans/prm-channels.md §3).
-- Everything here is private to the account, like the PRM 1 tables.
CREATE TABLE prm_channels (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id        INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind              TEXT NOT NULL,          -- 'custom' or a built-in: mail, calendar, call, manual
    name              TEXT NOT NULL,
    icon              TEXT NOT NULL,
    color             TEXT,                   -- '#rrggbb' or NULL
    link_template     TEXT,
    bridge_token_hash BLOB UNIQUE,
    bridge_name       TEXT,
    bridge_seen_at    INTEGER,
    bridge_status     TEXT,
    bridge_detail     TEXT,
    store_text        INTEGER NOT NULL DEFAULT 1,
    day               TEXT,                   -- UTC day of day_count (§13 daily limit)
    day_count         INTEGER NOT NULL DEFAULT 0,
    created_at        INTEGER NOT NULL
);
CREATE INDEX prm_channels_account ON prm_channels (account_id);
CREATE UNIQUE INDEX prm_channels_builtin ON prm_channels (account_id, kind) WHERE kind <> 'custom';

CREATE TABLE prm_handles (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id   INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    channel_id   INTEGER NOT NULL REFERENCES prm_channels (id) ON DELETE CASCADE,
    value        TEXT NOT NULL,
    value_norm   TEXT NOT NULL,
    display_name TEXT,
    phone        TEXT,                        -- as the bridge sent it, E.164 where it parsed
    resource_id  INTEGER REFERENCES dav_resources (id) ON DELETE SET NULL,
    first_seen   INTEGER NOT NULL,
    last_seen    INTEGER NOT NULL,
    ignored      INTEGER NOT NULL DEFAULT 0,
    UNIQUE (channel_id, value_norm)
);
CREATE INDEX prm_handles_account ON prm_handles (account_id, resource_id);
CREATE INDEX prm_handles_card ON prm_handles (resource_id) WHERE resource_id IS NOT NULL;

CREATE TABLE prm_conversations (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id       INTEGER NOT NULL REFERENCES prm_channels (id) ON DELETE CASCADE,
    conversation_ref TEXT NOT NULL,
    handle_id        INTEGER NOT NULL REFERENCES prm_handles (id) ON DELETE CASCADE,
    last_at          INTEGER NOT NULL,
    UNIQUE (channel_id, conversation_ref)
);
CREATE INDEX prm_conversations_handle ON prm_conversations (handle_id);

CREATE TABLE prm_messages (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id  INTEGER NOT NULL REFERENCES prm_conversations (id) ON DELETE CASCADE,
    external_id      TEXT NOT NULL,
    kind             TEXT NOT NULL DEFAULT 'message',   -- 'message' | 'call'
    direction        TEXT NOT NULL,                     -- 'in' | 'out'
    sent_at          INTEGER NOT NULL,
    text             TEXT,
    attachments      TEXT,                              -- JSON array, metadata only
    duration_seconds INTEGER,
    edited_at        INTEGER,
    deleted          INTEGER NOT NULL DEFAULT 0,
    UNIQUE (conversation_id, external_id)
);
CREATE INDEX prm_messages_sent ON prm_messages (conversation_id, sent_at);

-- Search inside a profile only; rowid = prm_messages.id.
CREATE VIRTUAL TABLE prm_messages_fts USING fts5(
    text,
    content = '',
    contentless_delete = 1,
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER prm_messages_fts_delete AFTER DELETE ON prm_messages
BEGIN
    DELETE FROM prm_messages_fts WHERE rowid = OLD.id;
END;

-- "Contact with card C on day D via channel K, direction in/out", deduplicated with a count.
CREATE TABLE prm_signals (
    account_id  INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    resource_id INTEGER NOT NULL REFERENCES dav_resources (id) ON DELETE CASCADE,
    day         TEXT NOT NULL,                -- YYYY-MM-DD, the account's time zone
    channel_id  INTEGER NOT NULL REFERENCES prm_channels (id) ON DELETE CASCADE,
    direction   TEXT NOT NULL,
    count       INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (account_id, resource_id, day, channel_id, direction)
) WITHOUT ROWID;
CREATE INDEX prm_signals_card ON prm_signals (resource_id);
CREATE INDEX prm_signals_channel ON prm_signals (channel_id);

-- PRM is off by default (§11.1); whoever already uses it keeps it.
INSERT INTO user_settings (account_id, key, value)
SELECT a.id, 'prm.enabled', 'true' FROM accounts a
WHERE EXISTS (SELECT 1 FROM prm_entries e WHERE e.account_id = a.id)
   OR EXISTS (SELECT 1 FROM prm_cards c WHERE c.account_id = a.id AND (c.favorite OR c.archived
       OR c.tags IS NOT NULL OR c.stay_days IS NOT NULL OR c.how_met IS NOT NULL OR c.food IS NOT NULL))
ON CONFLICT (account_id, key) DO NOTHING;
