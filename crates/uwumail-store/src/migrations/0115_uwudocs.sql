-- A person's connection to their UwUDocs (docs/jmap-uwudocs.md): from the pairing code, the keys as
-- hex, the intake token sealed with `Store::seal_secret`. It can only add files to UwUDocs.
CREATE TABLE uwudocs_links (
    account_id    INTEGER PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
    url           TEXT NOT NULL,
    server_key    TEXT NOT NULL,
    intake_key    TEXT NOT NULL,
    token_sealed  TEXT NOT NULL,
    auto_receipts INTEGER NOT NULL DEFAULT 0,
    last_error    TEXT,
    last_sent_at  INTEGER
);

-- What went to UwUDocs, so receipts are not filed twice: `part` is `mail` for the whole message or
-- the part of its attachment. Goes with the mail.
CREATE TABLE uwudocs_sent (
    email_id INTEGER NOT NULL REFERENCES emails (id) ON DELETE CASCADE,
    part     TEXT NOT NULL,
    sent_at  INTEGER NOT NULL,
    PRIMARY KEY (email_id, part)
);
