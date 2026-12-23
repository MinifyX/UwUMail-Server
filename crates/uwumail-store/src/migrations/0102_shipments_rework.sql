-- 0.40.0: cards a person put together (the merged one keeps its row, number and events and is
-- shown inside the other), and what a person said is no parcel (docs/jmap-shipments.md).
ALTER TABLE shipments ADD COLUMN merged_into INTEGER REFERENCES shipments (id) ON DELETE CASCADE;
CREATE INDEX shipments_by_parent ON shipments (merged_into) WHERE merged_into IS NOT NULL;

-- `kind`: number, order, email (of a card the person deleted; these go after 90 days) or sender
-- (an address whose mail never makes a card, until the person takes it back). Later also
-- learned (an address taught as parcel mail, „Als Paket erkennen“); like sender it never expires.
CREATE TABLE shipment_ignored (
    id         INTEGER PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind       TEXT NOT NULL,
    value      TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (account_id, kind, value)
);

-- The detection reads mail differently now (one way for rules and model, check digits, no food
-- or downloads): cards only mail made are read again, as in 0100. Here the model's count as mail's.
CREATE TEMP TABLE shipments_reread AS
    SELECT s.id, s.account_id, row_number() OVER (PARTITION BY s.account_id ORDER BY s.id) AS n,
           (SELECT min(e.at) FROM shipment_events e WHERE e.shipment_id = s.id) AS first_at
    FROM shipments s
    WHERE s.title IS NULL AND s.hidden = 0
      AND NOT EXISTS (SELECT 1 FROM shipment_events e
                      WHERE e.shipment_id = s.id AND e.source NOT IN ('mail', 'ai', 'carrier'))
      -- Only cards whose every mail is still there to read again, outside Junk.
      AND NOT EXISTS (SELECT 1 FROM shipment_events e
                      WHERE e.shipment_id = s.id AND e.source IN ('mail', 'ai')
                        AND (e.email_id IS NULL
                             OR NOT EXISTS (SELECT 1 FROM emails m WHERE m.id = e.email_id)
                             OR EXISTS (SELECT 1 FROM email_mailboxes em JOIN mailboxes b ON b.id = em.mailbox_id
                                        WHERE em.email_id = e.email_id AND b.role = 'junk')));

-- Apps that synced them learn they are gone (as `destroy` does, one modseq each).
INSERT OR IGNORE INTO changes (account_id, modseq, kind, object_id, change)
    SELECT r.account_id, a.modseq + r.n, 'Shipment', r.id, 'destroyed'
    FROM shipments_reread r JOIN accounts a ON a.id = r.account_id;
UPDATE accounts SET modseq = modseq + (SELECT count(*) FROM shipments_reread r WHERE r.account_id = accounts.id)
    WHERE id IN (SELECT account_id FROM shipments_reread);

DELETE FROM shipments WHERE id IN (SELECT id FROM shipments_reread);

-- Everyone's last 30 days are read again, also where no card went: the rules find more now. Where
-- an older card went, from its first mail on (90 days at most), so no open parcel is lost.
INSERT INTO shipment_rescans (account_id, since, started_at)
    SELECT a.id,
           min(CAST(strftime('%s', 'now') AS INTEGER) - 30 * 86400,
               max(CAST(strftime('%s', 'now') AS INTEGER) - 90 * 86400,
                   coalesce((SELECT min(r.first_at) FROM shipments_reread r WHERE r.account_id = a.id),
                            CAST(strftime('%s', 'now') AS INTEGER)))),
           CAST(strftime('%s', 'now') AS INTEGER)
    FROM accounts a WHERE a.deleted_at IS NULL
    ON CONFLICT (account_id) DO UPDATE SET since = min(since, excluded.since), after_id = 0;
DROP TABLE shipments_reread;
