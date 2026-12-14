-- Receipts read from payment and invoice mail (docs/jmap-receipts.md). `date` is `YYYY-MM-DD` in the
-- person's time zone; `order_keys` holds the order number's comparable forms (` A B `, upper case,
-- letters and digits, each part of a number with `/` too) for joining receipts.
CREATE TABLE receipts (
    id              INTEGER PRIMARY KEY,
    account_id      INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind            TEXT NOT NULL,
    amount_minor    INTEGER NOT NULL,
    currency        TEXT NOT NULL,
    payee           TEXT,
    payee_address   TEXT,
    provider        TEXT,
    method          TEXT,
    transaction_id  TEXT,
    order_ref       TEXT,
    order_keys      TEXT,
    invoice_ref     TEXT,
    -- The registrable domain of the first mail's From: a remembered payee is one of this sender.
    sender_domain   TEXT,
    date            TEXT NOT NULL,
    business        INTEGER NOT NULL DEFAULT 0,
    shipment_id     INTEGER REFERENCES shipments (id) ON DELETE SET NULL,
    -- The person linked or unlinked the shipment: joining by rules leaves it alone.
    shipment_manual INTEGER NOT NULL DEFAULT 0,
    trashed_at      INTEGER,
    purge_after     INTEGER,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    created_modseq  INTEGER NOT NULL DEFAULT 0,
    updated_modseq  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX receipts_by_account ON receipts (account_id, date);
CREATE INDEX receipts_by_shipment ON receipts (shipment_id) WHERE shipment_id IS NOT NULL;
CREATE INDEX receipts_by_transaction ON receipts (account_id, transaction_id) WHERE transaction_id IS NOT NULL;
CREATE INDEX receipts_to_purge ON receipts (purge_after) WHERE purge_after IS NOT NULL;

-- A receipt's mails. A business receipt keeps the message blob while it lives, also when the mail
-- goes (`email_id` is then null); any other receipt lets the mail go with it (`receipt_mails_release`),
-- so kept messages never get past the quota. Its PDF documents are parts of it. `kept_size` is what
-- the account's quota still counts for a kept message whose mail is gone.
CREATE TABLE receipt_mails (
    id          INTEGER PRIMARY KEY,
    receipt_id  INTEGER NOT NULL REFERENCES receipts (id) ON DELETE CASCADE,
    email_id    INTEGER REFERENCES emails (id) ON DELETE SET NULL,
    blob_hash   TEXT NOT NULL REFERENCES blobs (hash),
    subject     TEXT,
    received_at INTEGER NOT NULL,
    kept_size   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX receipt_mails_by_receipt ON receipt_mails (receipt_id);
CREATE UNIQUE INDEX receipt_mails_by_email ON receipt_mails (email_id) WHERE email_id IS NOT NULL;
-- Downloads ask whether a receipt keeps a blob.
CREATE INDEX receipt_mails_by_blob ON receipt_mails (blob_hash);

CREATE TRIGGER receipt_mails_blob_ref AFTER INSERT ON receipt_mails
BEGIN
    UPDATE blobs SET refs = refs + 1 WHERE hash = NEW.blob_hash;
END;

CREATE TRIGGER receipt_mails_blob_unref AFTER DELETE ON receipt_mails
BEGIN
    UPDATE blobs SET refs = refs - 1 WHERE hash = OLD.blob_hash;
END;

-- The PDF attachments of a receipt's mails: MIME part `part` of the message blob `blob_hash`
-- (kept by `receipt_mails`).
CREATE TABLE receipt_documents (
    id         INTEGER PRIMARY KEY,
    receipt_id INTEGER NOT NULL REFERENCES receipts (id) ON DELETE CASCADE,
    email_id   INTEGER REFERENCES emails (id) ON DELETE SET NULL,
    blob_hash  TEXT NOT NULL,
    part       INTEGER NOT NULL,
    name       TEXT,
    type       TEXT NOT NULL,
    size       INTEGER NOT NULL,
    UNIQUE (receipt_id, blob_hash, part)
);
CREATE INDEX receipt_documents_by_email ON receipt_documents (email_id) WHERE email_id IS NOT NULL;

-- A mail is deleted: a receipt that is not business lets go of it and its PDFs (before the foreign
-- key sets `email_id` to null). Its documents stay while another copy of the same message is there.
-- A business receipt keeps the message, and the quota keeps counting it: deleting the mail frees
-- nothing (security-audit-0.52.0 RC-1); the size is given back when the receipt lets it go.
CREATE TRIGGER receipt_mails_release BEFORE DELETE ON emails
BEGIN
    UPDATE receipt_mails SET kept_size = OLD.size
     WHERE email_id = OLD.id AND receipt_id IN (SELECT id FROM receipts WHERE business = 1);
    UPDATE accounts SET used_bytes = used_bytes + OLD.size
     WHERE id = OLD.account_id
       AND EXISTS (SELECT 1 FROM receipt_mails m JOIN receipts r ON r.id = m.receipt_id
                   WHERE m.email_id = OLD.id AND r.business = 1);
    DELETE FROM receipt_documents
     WHERE blob_hash = OLD.blob_hash
       AND receipt_id IN (SELECT m.receipt_id FROM receipt_mails m JOIN receipts r ON r.id = m.receipt_id
                          WHERE m.email_id = OLD.id AND r.business = 0)
       AND NOT EXISTS (SELECT 1 FROM receipt_mails o
                       WHERE o.receipt_id = receipt_documents.receipt_id AND o.blob_hash = OLD.blob_hash
                         AND o.email_id IS NOT NULL AND o.email_id != OLD.id);
    DELETE FROM receipt_mails
     WHERE email_id = OLD.id AND receipt_id IN (SELECT id FROM receipts WHERE business = 0);
END;

-- A receipt is no longer business: the messages of mail already deleted go, as they would have.
CREATE TRIGGER receipts_release AFTER UPDATE OF business ON receipts WHEN OLD.business = 1 AND NEW.business = 0
BEGIN
    UPDATE accounts SET used_bytes = max(0, used_bytes - (SELECT coalesce(sum(kept_size), 0) FROM receipt_mails
                                                          WHERE receipt_id = NEW.id AND email_id IS NULL))
     WHERE id = NEW.account_id;
    DELETE FROM receipt_documents
     WHERE receipt_id = NEW.id
       AND NOT EXISTS (SELECT 1 FROM receipt_mails o
                       WHERE o.receipt_id = NEW.id AND o.blob_hash = receipt_documents.blob_hash
                         AND o.email_id IS NOT NULL);
    DELETE FROM receipt_mails WHERE receipt_id = NEW.id AND email_id IS NULL;
END;

-- Payees whose new receipts are business by themselves („für Händler merken“).
CREATE TABLE receipt_merchants (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    merchant   TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, merchant)
);

-- The last 30 days are read again for receipts (the look back for parcels reads both), for accounts
-- with shipments on (`shipments` not `off` in the preferences, as `shipments::enabled`).
INSERT INTO shipment_rescans (account_id, since, started_at)
    SELECT id, CAST(strftime('%s', 'now') AS INTEGER) - 30 * 86400, CAST(strftime('%s', 'now') AS INTEGER)
    FROM accounts
    WHERE deleted_at IS NULL
      AND coalesce(CASE WHEN json_valid(preferences) THEN json_extract(preferences, '$.shipments') END, '') != 'off'
    ON CONFLICT (account_id) DO UPDATE SET since = min(since, excluded.since), after_id = 0;
