-- Whether this server wrote the message itself and put it into the mailbox (security notices,
-- admin alerts, reminders, bounces): the apps show the UwUMail icon as its sender. Only the
-- server's own delivery of such a notice sets it; nothing in the message (a header, a sender
-- name, postmaster@) can, so mail from outside or stored over IMAP/JMAP never gets the icon.
ALTER TABLE emails ADD COLUMN system_notice INTEGER NOT NULL DEFAULT 0;
