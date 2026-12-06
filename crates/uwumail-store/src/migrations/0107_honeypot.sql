-- The honeypot (docs/honeypot.md): decoy logins and bait credentials lead into a fake mailbox kept
-- in its own store under <data>/honeypot/. This database only keeps what the admin set up and what
-- happened, never anything of the fake mailboxes themselves.

-- Addresses nobody has here; any password logs in.
CREATE TABLE honeypot_decoys (
    login      TEXT PRIMARY KEY,
    language   TEXT NOT NULL DEFAULT 'en',
    seed       INTEGER NOT NULL,
    created_at INTEGER NOT NULL
) WITHOUT ROWID;

-- Login and password made up by the portal, left lying around; only that password logs in.
CREATE TABLE honeypot_baits (
    login         TEXT PRIMARY KEY,
    password_hash TEXT NOT NULL,
    language      TEXT NOT NULL DEFAULT 'en',
    seed          INTEGER NOT NULL,
    created_at    INTEGER NOT NULL
) WITHOUT ROWID;

-- Everything done inside: logins, commands, sending, links opened. Strings are cut and cleaned
-- before they land here.
CREATE TABLE honeypot_events (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    at       INTEGER NOT NULL,
    ip       TEXT NOT NULL,
    network  TEXT NOT NULL,
    login    TEXT NOT NULL DEFAULT '',
    protocol TEXT NOT NULL DEFAULT '',
    client   TEXT NOT NULL DEFAULT '',
    kind     TEXT NOT NULL,
    detail   TEXT NOT NULL DEFAULT ''
);
CREATE INDEX honeypot_events_network ON honeypot_events (network, at);
CREATE INDEX honeypot_events_at ON honeypot_events (at);

-- Networks that logged in to the honeypot: kept away from real accounts until `until`.
CREATE TABLE honeypot_blocks (
    network TEXT PRIMARY KEY,
    ip      TEXT NOT NULL,
    login   TEXT NOT NULL,
    since   INTEGER NOT NULL,
    until   INTEGER NOT NULL
) WITHOUT ROWID;

-- Bait links in the fake mail: https://<host>/l/<token>.
CREATE TABLE honeypot_links (
    token      TEXT PRIMARY KEY,
    login      TEXT NOT NULL,
    created_at INTEGER NOT NULL
) WITHOUT ROWID;
