-- Tracking mail lives in INBOX/Pakete (docs/jmap-shipments.md, "Tracking mail"): the folder 0.54.0
-- made in the Archive moves into the Inbox, unless a folder of that name is there already.
UPDATE mailboxes
SET parent_id = (SELECT i.id FROM mailboxes i WHERE i.account_id = mailboxes.account_id AND i.role = 'inbox')
WHERE role = 'shipments'
  AND NOT EXISTS (SELECT 1 FROM mailboxes o
                  WHERE o.account_id = mailboxes.account_id AND o.id != mailboxes.id AND o.name = mailboxes.name
                    AND o.parent_id = (SELECT i.id FROM mailboxes i WHERE i.account_id = mailboxes.account_id AND i.role = 'inbox'));

-- Accounts whose earlier tracking mail still has to leave the Inbox, once (`Store::hide_tracking_backlog`).
CREATE TABLE shipment_mail_backlog (
    account_id INTEGER PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE
);
INSERT INTO shipment_mail_backlog (account_id) SELECT id FROM accounts;
