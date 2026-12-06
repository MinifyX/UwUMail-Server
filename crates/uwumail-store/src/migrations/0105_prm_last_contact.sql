CREATE TABLE prm_mail_seen (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    email      TEXT NOT NULL,     -- lower case
    last_at    INTEGER NOT NULL,  -- unix seconds
    PRIMARY KEY (account_id, email)
) WITHOUT ROWID;

CREATE TABLE prm_event_people (
    resource_id   INTEGER NOT NULL REFERENCES dav_resources (id) ON DELETE CASCADE,
    collection_id INTEGER NOT NULL,
    email         TEXT NOT NULL,
    starts_at     INTEGER NOT NULL,
    private       INTEGER NOT NULL DEFAULT 0,  -- CLASS PRIVATE/CONFIDENTIAL
    PRIMARY KEY (resource_id, email)
) WITHOUT ROWID;
CREATE INDEX prm_event_people_email ON prm_event_people (email, starts_at);
CREATE INDEX prm_event_people_start ON prm_event_people (starts_at);

INSERT INTO settings (key, value) VALUES ('prm.backfill', 'pending')
    ON CONFLICT (key) DO UPDATE SET value = excluded.value;
CREATE INDEX contact_emails_email ON contact_emails (email);
