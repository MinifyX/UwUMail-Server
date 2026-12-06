-- Spam traps keep what they catch away for a while (docs/honeypot.md): the sending network, the
-- sender's domain (only the exact address at big freemail providers), the link domains and a digest
-- of the text. Each hit runs 30 days from the last catch.
CREATE TABLE trap_blocks (
    kind  TEXT NOT NULL CHECK (kind IN ('network', 'domain', 'address', 'link', 'digest')),
    value TEXT NOT NULL,
    trap  TEXT NOT NULL,
    hits  INTEGER NOT NULL DEFAULT 1,
    since INTEGER NOT NULL,
    until INTEGER NOT NULL,
    PRIMARY KEY (kind, value)
) WITHOUT ROWID;
CREATE INDEX trap_blocks_until ON trap_blocks (until);

-- How much each trap caught.
CREATE TABLE trap_catches (
    trap    TEXT PRIMARY KEY,
    hits    INTEGER NOT NULL,
    last_at INTEGER NOT NULL
) WITHOUT ROWID;

-- Every address somebody here sent mail to, so a trap never blocks a correspondent.
CREATE TABLE sent_recipients (
    address TEXT PRIMARY KEY,
    last_at INTEGER NOT NULL
) WITHOUT ROWID;
INSERT OR IGNORE INTO sent_recipients (address, last_at)
SELECT lower(json_extract(j.value, '$.email')), MAX(s.received_at)
FROM (SELECT e.received_at, e.to_addr AS list FROM emails e
          JOIN email_mailboxes em ON em.email_id = e.id
          JOIN mailboxes m ON m.id = em.mailbox_id AND m.role = 'sent'
      UNION ALL SELECT e.received_at, e.cc_addr FROM emails e
          JOIN email_mailboxes em ON em.email_id = e.id
          JOIN mailboxes m ON m.id = em.mailbox_id AND m.role = 'sent'
      UNION ALL SELECT e.received_at, e.bcc_addr FROM emails e
          JOIN email_mailboxes em ON em.email_id = e.id
          JOIN mailboxes m ON m.id = em.mailbox_id AND m.role = 'sent') s,
     json_each(CASE WHEN json_valid(s.list) THEN s.list ELSE '[]' END) j
WHERE json_extract(j.value, '$.email') IS NOT NULL
GROUP BY 1;

-- "Is this sender in anybody's address book" without an account.
CREATE INDEX contact_emails_email ON contact_emails (email);
