-- What a decoy login tried to send (docs/honeypot.md), next to its line in the log.
CREATE TABLE honeypot_mails (
    event_id        INTEGER PRIMARY KEY REFERENCES honeypot_events (id) ON DELETE CASCADE,
    recipients      TEXT NOT NULL,    -- JSON array of the first ones
    recipient_count INTEGER NOT NULL,
    size            INTEGER NOT NULL, -- of the whole message; `raw` holds its beginning
    raw             BLOB NOT NULL
);
