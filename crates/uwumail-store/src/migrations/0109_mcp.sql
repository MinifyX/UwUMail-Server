-- AI assistants over MCP (docs/mcp.md).

-- The two switches per account: the person's own (off at first) and the admin's (on at first).
CREATE TABLE mcp_account (
    account_id    INTEGER PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
    enabled       INTEGER NOT NULL DEFAULT 0,
    admin_blocked INTEGER NOT NULL DEFAULT 0,
    changed_at    INTEGER NOT NULL
);

-- A connection: one assistant with its token, scopes, folders and shared mailboxes. A token
-- connection is an app password underneath (`app_password_id`), with the `mcp` use only.
CREATE TABLE mcp_connection (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id      INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    kind            TEXT NOT NULL CHECK (kind IN ('token', 'oauth')),
    app_password_id INTEGER REFERENCES app_passwords (id) ON DELETE CASCADE,
    scopes          TEXT NOT NULL,
    -- JSON: {"hidden": [mailbox ids of the own account that the assistant does not see]}.
    folders         TEXT NOT NULL DEFAULT '{}',
    -- JSON: {"<owner account id>": "same" | "read" | "off"}; a shared mailbox not named is "same".
    shared          TEXT NOT NULL DEFAULT '{}',
    created_at      INTEGER NOT NULL,
    last_used_at    INTEGER,
    -- The client's own name as it said in `initialize`, shown as its own claim.
    client_name     TEXT
);
CREATE INDEX mcp_connection_account ON mcp_connection (account_id);
CREATE UNIQUE INDEX mcp_connection_app_password ON mcp_connection (app_password_id);

-- Every tool call: never subjects, text or search words.
CREATE TABLE mcp_activity (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    connection_id INTEGER NOT NULL,
    connection    TEXT NOT NULL,
    session       TEXT NOT NULL,
    at            INTEGER NOT NULL,
    tool          TEXT NOT NULL,
    -- JSON array of the ids the call touched.
    ids           TEXT NOT NULL DEFAULT '[]',
    result        TEXT NOT NULL,
    locked        INTEGER NOT NULL DEFAULT 0,
    -- JSON: what undoing it takes, for changing calls that can be undone.
    undo          TEXT,
    undone_at     INTEGER,
    -- Why undoing left something alone.
    undo_note     TEXT
);
CREATE INDEX mcp_activity_account ON mcp_activity (account_id, at DESC);
CREATE INDEX mcp_activity_at ON mcp_activity (at);

-- Actions waiting for the person's yes in UwUMail.
CREATE TABLE mcp_approval (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    connection_id INTEGER NOT NULL,
    connection    TEXT NOT NULL,
    kind          TEXT NOT NULL,
    status        TEXT NOT NULL DEFAULT 'pending'
                  CHECK (status IN ('pending', 'approved', 'declined', 'expired', 'changed', 'failed')),
    -- JSON: what the person is shown.
    details       TEXT NOT NULL,
    -- JSON: the JMAP method calls that run on a yes, and what they are bound to.
    action        TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    decided_at    INTEGER,
    -- The activity entry of the call that asked.
    activity_id   INTEGER,
    -- What happened when it ran: an error code, or null.
    outcome       TEXT
);
CREATE INDEX mcp_approval_account ON mcp_approval (account_id, status, created_at DESC);

-- Drafts an assistant wrote, for the "Written by" note.
CREATE TABLE mcp_draft (
    email_id      INTEGER PRIMARY KEY REFERENCES emails (id) ON DELETE CASCADE,
    account_id    INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    connection_id INTEGER NOT NULL,
    connection    TEXT NOT NULL,
    created_at    INTEGER NOT NULL
);

-- Addresses a person wrote to themselves (not through MCP) and received authenticated mail from.
-- Known means both.
CREATE TABLE known_address (
    account_id  INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    address     TEXT NOT NULL,
    written_at  INTEGER,
    received_at INTEGER,
    PRIMARY KEY (account_id, address)
) WITHOUT ROWID;

-- Filled once from the mail there is: what the person sent. Authenticated mail received is looked
-- up for these addresses by the server after the start (`Store::fill_known_addresses`).
INSERT OR IGNORE INTO known_address (account_id, address, written_at)
SELECT s.account_id, lower(json_extract(j.value, '$.email')), MAX(s.received_at)
FROM (SELECT e.account_id, e.received_at, e.to_addr AS list FROM emails e
          JOIN email_mailboxes em ON em.email_id = e.id
          JOIN mailboxes m ON m.id = em.mailbox_id AND m.role = 'sent'
      UNION ALL SELECT e.account_id, e.received_at, e.cc_addr FROM emails e
          JOIN email_mailboxes em ON em.email_id = e.id
          JOIN mailboxes m ON m.id = em.mailbox_id AND m.role = 'sent'
      UNION ALL SELECT e.account_id, e.received_at, e.bcc_addr FROM emails e
          JOIN email_mailboxes em ON em.email_id = e.id
          JOIN mailboxes m ON m.id = em.mailbox_id AND m.role = 'sent') s,
     json_each(CASE WHEN json_valid(s.list) THEN s.list ELSE '[]' END) j
WHERE json_extract(j.value, '$.email') IS NOT NULL
GROUP BY 1, 2;
