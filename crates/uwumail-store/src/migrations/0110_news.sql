-- News: feeds fetched by the server, read in every app (docs/news.md). Admin settings live in the
-- config (`[news]`), the retention per person in the preferences (`newsRetentionDays`).

-- One row per feed address, shared by everyone subscribed: fetched once for all of them.
CREATE TABLE news_feed (
    id            INTEGER PRIMARY KEY,
    url           TEXT NOT NULL UNIQUE,
    title         TEXT,
    site_url      TEXT,
    icon_url      TEXT,
    etag          TEXT,
    last_modified TEXT,
    -- RSS <ttl> of the last parse, for answers that come as 304.
    ttl_minutes   INTEGER,
    next_fetch_at INTEGER NOT NULL DEFAULT 0,
    last_fetch_at INTEGER,
    last_error    TEXT,
    -- Errors in a row; 0 after a good answer.
    failures      INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL
);
CREATE INDEX news_feed_due ON news_feed (next_fetch_at);

-- One article of one feed, shared like the feed. `guid` is the parser's key (GUID, link or hash).
-- `content` is the feed's HTML and `fulltext` the article page's, both as they came: they are
-- cleaned like mail on the way out. `text` is the plain text of either, for filter rules.
-- Or a newsletter (`email_id`, `source_id`): one mail of one person, shown as the mail itself.
CREATE TABLE news_item (
    id           INTEGER PRIMARY KEY,
    feed_id      INTEGER REFERENCES news_feed (id) ON DELETE CASCADE,
    source_id    INTEGER REFERENCES news_source (id) ON DELETE CASCADE,
    email_id     INTEGER REFERENCES emails (id) ON DELETE CASCADE,
    guid         TEXT NOT NULL,
    title        TEXT NOT NULL,
    link         TEXT,
    author       TEXT,
    published_at INTEGER,
    summary      TEXT NOT NULL DEFAULT '',
    content      TEXT NOT NULL DEFAULT '',
    fulltext     TEXT,
    text         TEXT NOT NULL DEFAULT '',
    image_url    TEXT,
    created_at   INTEGER NOT NULL,
    -- The last fresh answer of the feed that still listed it.
    seen_at      INTEGER NOT NULL,
    UNIQUE (feed_id, guid),
    CHECK ((feed_id IS NULL) = (email_id IS NOT NULL AND source_id IS NOT NULL))
);
CREATE INDEX news_item_by_date ON news_item (feed_id, coalesce(published_at, created_at));
CREATE INDEX news_item_by_source ON news_item (source_id) WHERE source_id IS NOT NULL;
CREATE UNIQUE INDEX news_item_email ON news_item (email_id) WHERE email_id IS NOT NULL;

-- A person's subscription: a feed, or (`mail`) a rule on mail that goes to the Newsletter mailbox.
CREATE TABLE news_source (
    id          INTEGER PRIMARY KEY,
    account_id  INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind        TEXT NOT NULL CHECK (kind IN ('feed', 'mail')),
    feed_id     INTEGER REFERENCES news_feed (id) ON DELETE CASCADE,
    -- For `mail`: JSON of the rule, {"type": "sender" | "domain" | "listId", "value": ...}.
    mail_rule   TEXT,
    title       TEXT,
    notify      INTEGER NOT NULL DEFAULT 0,
    fulltext    INTEGER NOT NULL DEFAULT 0,
    position    INTEGER NOT NULL DEFAULT 0,
    folder      TEXT,
    -- Set at the first fetch after subscribing: what was there then is never announced.
    primed      INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL,
    CHECK ((kind = 'feed') = (feed_id IS NOT NULL)),
    CHECK ((kind = 'mail') = (mail_rule IS NOT NULL))
);
CREATE UNIQUE INDEX news_source_feed ON news_source (account_id, feed_id) WHERE feed_id IS NOT NULL;
CREATE UNIQUE INDEX news_source_mail ON news_source (account_id, mail_rule) WHERE mail_rule IS NOT NULL;
CREATE INDEX news_source_by_feed ON news_source (feed_id);

-- A person's collection: items of some sources (or all, `source_ids` null) that pass the rules.
-- Worked out when asked, never stored per item.
CREATE TABLE news_collection (
    id          INTEGER PRIMARY KEY,
    account_id  INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    symbol      TEXT,
    color       TEXT,
    -- JSON array of news_source ids, or null for all.
    source_ids  TEXT,
    -- JSON: {"any": [...], "all": [...], "exclude": [...], "searchIn": "title" | "titleAndContent"}.
    rules       TEXT NOT NULL DEFAULT '{}',
    notify      INTEGER NOT NULL DEFAULT 0,
    position    INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL
);
CREATE INDEX news_collection_account ON news_collection (account_id);

-- Read and starred, per person and item. No row: unread, not starred.
CREATE TABLE news_item_state (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    item_id    INTEGER NOT NULL REFERENCES news_item (id) ON DELETE CASCADE,
    read       INTEGER NOT NULL DEFAULT 0,
    starred_at INTEGER,
    PRIMARY KEY (account_id, item_id)
) WITHOUT ROWID;
CREATE INDEX news_item_state_item ON news_item_state (item_id);
CREATE INDEX news_item_state_starred ON news_item_state (item_id) WHERE starred_at IS NOT NULL;

-- Items already announced to a person, so none is announced twice.
CREATE TABLE news_notified (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    item_id    INTEGER NOT NULL REFERENCES news_item (id) ON DELETE CASCADE,
    PRIMARY KEY (account_id, item_id)
) WITHOUT ROWID;
CREATE INDEX news_notified_item ON news_notified (item_id);

-- Search over title, summary and text; rowid = news_item.id, like email_fts.
CREATE VIRTUAL TABLE news_fts USING fts5(
    title,
    summary,
    body,
    content = '',
    contentless_delete = 1,
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER news_item_fts_delete AFTER DELETE ON news_item
BEGIN
    DELETE FROM news_fts WHERE rowid = OLD.id;
END;
