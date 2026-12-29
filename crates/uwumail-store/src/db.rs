use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};

use crate::{Result, StoreError};

const MIGRATIONS: &[&str] = &[
    include_str!("migrations/0001_initial.sql"),
    include_str!("migrations/0002_jmap.sql"),
    include_str!("migrations/0003_web.sql"),
    include_str!("migrations/0004_admin.sql"),
    include_str!("migrations/0005_dkim_rotation.sql"),
    include_str!("migrations/0006_security.sql"),
    include_str!("migrations/0007_self_service.sql"),
    include_str!("migrations/0008_mta_sts_reports.sql"),
    include_str!("migrations/0009_spam.sql"),
    include_str!("migrations/0010_spam_verdicts.sql"),
    include_str!("migrations/0011_bayes.sql"),
    include_str!("migrations/0012_sender_lists.sql"),
    include_str!("migrations/0013_word_lists.sql"),
    include_str!("migrations/0014_feeds.sql"),
    include_str!("migrations/0015_imap.sql"),
    include_str!("migrations/0016_dav.sql"),
    include_str!("migrations/0017_sender_patterns.sql"),
    include_str!("migrations/0018_spam_limits.sql"),
    include_str!("migrations/0019_forward_addresses.sql"),
    include_str!("migrations/0020_send_as_domains.sql"),
    include_str!("migrations/0021_imported_app_passwords.sql"),
    include_str!("migrations/0022_import_progress.sql"),
    include_str!("migrations/0023_report_detail.sql"),
    include_str!("migrations/0024_spam_log.sql"),
    include_str!("migrations/0025_service_accounts.sql"),
    include_str!("migrations/0026_greylist_hold.sql"),
    include_str!("migrations/0027_fetch_accounts.sql"),
    include_str!("migrations/0028_webmail.sql"),
    include_str!("migrations/0029_fetch_sending.sql"),
    include_str!("migrations/0030_fetch_backlog.sql"),
    include_str!("migrations/0031_user_settings.sql"),
    include_str!("migrations/0032_jmap_calendars.sql"),
    include_str!("migrations/0033_sieve.sql"),
    include_str!("migrations/0034_jmap_contacts.sql"),
    include_str!("migrations/0035_rule_stats.sql"),
    include_str!("migrations/0036_jmap_sending.sql"),
    include_str!("migrations/0037_mailbox_acl.sql"),
    include_str!("migrations/0038_calendar_sharing_itip.sql"),
    include_str!("migrations/0039_calendar_subscriptions.sql"),
    include_str!("migrations/0040_migration_jobs.sql"),
    include_str!("migrations/0041_groups_shared_mailboxes.sql"),
    include_str!("migrations/0042_masked_addresses.sql"),
    include_str!("migrations/0043_tls_rpt.sql"),
    include_str!("migrations/0044_oauth.sql"),
    include_str!("migrations/0045_stats_alerts.sql"),
    include_str!("migrations/0046_push_subscriptions.sql"),
    include_str!("migrations/0047_masked_domains.sql"),
    include_str!("migrations/0048_logins_and_ids.sql"),
    include_str!("migrations/0049_calendar_per_user.sql"),
    include_str!("migrations/0050_calendar_drafts.sql"),
    include_str!("migrations/0051_calendar_notifications.sql"),
    include_str!("migrations/0052_calendar_event_versions.sql"),
    include_str!("migrations/0053_calendar_alerts.sql"),
    include_str!("migrations/0054_shared_states.sql"),
    include_str!("migrations/0055_profile_pictures.sql"),
    include_str!("migrations/0056_fetch_oauth.sql"),
    include_str!("migrations/0057_birthdays.sql"),
    include_str!("migrations/0058_assist.sql"),
    include_str!("migrations/0059_assist_costs.sql"),
    include_str!("migrations/0060_password_changed.sql"),
    include_str!("migrations/0061_microsoft_issues.sql"),
    include_str!("migrations/0062_bimi.sql"),
    include_str!("migrations/0063_assist_cost_details.sql"),
    include_str!("migrations/0064_assist_calibration.sql"),
    include_str!("migrations/0065_labels.sql"),
    include_str!("migrations/0066_label_limits.sql"),
    include_str!("migrations/0067_m_moves.sql"),
    include_str!("migrations/0068_signatures_domains.sql"),
    include_str!("migrations/0069_spam_greylist_retries.sql"),
    include_str!("migrations/0070_l_labels_base.sql"),
    include_str!("migrations/0071_base_label_definitions.sql"),
    include_str!("migrations/0072_l_contact_emails.sql"),
    include_str!("migrations/0073_l_label_previous_description.sql"),
    include_str!("migrations/0074_l_smtp_delivered.sql"),
    include_str!("migrations/0075_m_import_interrupted.sql"),
    include_str!("migrations/0076_m_move_skipped.sql"),
    include_str!("migrations/0077_n_ip_blocks.sql"),
    include_str!("migrations/0078_n_refused_deliveries.sql"),
    include_str!("migrations/0079_n_shared_networks.sql"),
    include_str!("migrations/0080_scim.sql"),
    include_str!("migrations/0081_verification.sql"),
    include_str!("migrations/0082_internal_only.sql"),
    include_str!("migrations/0083_outbound_abuse.sql"),
    include_str!("migrations/0084_refused_resend.sql"),
    include_str!("migrations/0085_fetch_sender_proof.sql"),
    include_str!("migrations/0086_emails_blob_index.sql"),
    include_str!("migrations/0087_change_marks.sql"),
    include_str!("migrations/0088_verification_rescanned.sql"),
    include_str!("migrations/0089_queue_lease.sql"),
    include_str!("migrations/0090_drop_duplicate_mailbox_index.sql"),
    include_str!("migrations/0091_builtin_calendars.sql"),
    include_str!("migrations/0092_shipments.sql"),
    include_str!("migrations/0093_shipment_events_forget_mail.sql"),
    include_str!("migrations/0094_shipments_reread.sql"),
    include_str!("migrations/0095_shipments_trash.sql"),
    include_str!("migrations/0096_shipments_shop_link.sql"),
    include_str!("migrations/0097_shipment_lookup.sql"),
    include_str!("migrations/0098_spamnet.sql"),
    include_str!("migrations/0099_shipments_reread_again.sql"),
    include_str!("migrations/0100_shipments_reread_status.sql"),
    include_str!("migrations/0101_spam_recheck.sql"),
    include_str!("migrations/0102_shipments_rework.sql"),
    include_str!("migrations/0103_drop_spamnet.sql"),
    include_str!("migrations/0104_prm.sql"),
    include_str!("migrations/0105_prm_last_contact.sql"),
    include_str!("migrations/0106_prm_calendars.sql"),
    include_str!("migrations/0107_honeypot.sql"),
    include_str!("migrations/0108_trap_blocks.sql"),
    include_str!("migrations/0109_mcp.sql"),
    include_str!("migrations/0110_news.sql"),
    include_str!("migrations/0111_shipments_by_account.sql"),
    include_str!("migrations/0112_system_notice.sql"),
    include_str!("migrations/0113_receipts.sql"),
    include_str!("migrations/0114_tracking_mail_inbox.sql"),
    include_str!("migrations/0115_uwudocs.sql"),
    include_str!("migrations/0116_trap_sources.sql"),
    include_str!("migrations/0117_prm_channels.sql"),
    include_str!("migrations/0118_prm_suggestions.sql"),
    include_str!("migrations/0119_space.sql"),
    include_str!("migrations/0120_space_task_alerts.sql"),
    include_str!("migrations/0121_space_journal_links.sql"),
    include_str!("migrations/0122_space_year_reviews.sql"),
    include_str!("migrations/0123_drop_prm_space_receipts.sql"),
    include_str!("migrations/0124_calendar_alert_marks.sql"),
    include_str!("migrations/0125_filing_private.sql"),
    include_str!("migrations/0126_honeypot_mails.sql"),
    include_str!("migrations/0127_feed_entries_count.sql"),
];
const MAX_IDLE_READERS: usize = 8;

pub struct Database {
    path: PathBuf,
    writer: Mutex<Connection>,
    readers: Mutex<Vec<Connection>>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Database> {
        let mut writer = Connection::open(path)?;
        writer.busy_timeout(Duration::from_secs(10))?;
        writer.execute_batch(
            "PRAGMA journal_mode = WAL;
             -- NORMAL loses the last commits in a power cut: mail the sender was told we have.
             PRAGMA synchronous = FULL;
             PRAGMA foreign_keys = ON;",
        )?;
        migrate(&mut writer)?;
        crate::contact_photos::backfill(&mut writer)?;
        crate::contact_photos::backfill_emails(&mut writer)?;
        Ok(Database { path: path.to_path_buf(), writer: Mutex::new(writer), readers: Mutex::new(Vec::new()) })
    }

    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = match self.readers.lock().expect("reader pool poisoned").pop() {
            Some(conn) => conn,
            None => self.open_reader()?,
        };
        let result = f(&conn);
        let mut readers = self.readers.lock().expect("reader pool poisoned");
        if readers.len() < MAX_IDLE_READERS {
            readers.push(conn);
        }
        result
    }

    pub fn write<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.writer.lock().map_err(|_| StoreError::Internal("writer poisoned".into()))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    fn open_reader(&self) -> Result<Connection> {
        let conn = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
        )?;
        conn.busy_timeout(Duration::from_secs(10))?;
        Ok(conn)
    }
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let current = conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? as usize;
    if current > MIGRATIONS.len() {
        return Err(StoreError::Internal(format!(
            "the database was created by a newer UwUMail server (schema {current}, this build knows {})",
            MIGRATIONS.len()
        )));
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (index + 1) as i64)?;
        tx.commit()?;
        // warn, not info: update.sh greps for this line to decide on a rollback, also with log.level = "warn".
        tracing::warn!(version = index + 1, "applied database migration");
    }
    // The version this installation started with, so the portal marks only what came with an
    // update as new. A database from before this setting was installed with an older version.
    let installed = if current == 0 { env!("CARGO_PKG_VERSION") } else { "0.0.0" };
    conn.execute("INSERT OR IGNORE INTO settings (key, value) VALUES ('installed_version', ?1)", [installed])?;
    Ok(())
}

pub fn get_setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0)).optional()?)
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn delete_setting(conn: &Connection, key: &str) -> Result<bool> {
    Ok(conn.execute("DELETE FROM settings WHERE key = ?1", [key])? > 0)
}

/// The id for a new row of `accounts`, `app_passwords` or `oauth_grants`: one above the highest
/// that table ever had. Those ids stand for a person or a credential, so they are never handed out
/// twice, and the table refuses any other (migration 0048). Call it in the transaction that inserts.
pub(crate) fn next_id(conn: &Connection, table: &str) -> Result<i64> {
    Ok(conn.query_row("SELECT value + 1 FROM id_high_water WHERE name = ?1", [table], |row| row.get(0))?)
}

/// Increments and returns the account's change sequence number.
pub fn next_modseq(conn: &Connection, account_id: i64) -> Result<i64> {
    conn.query_row("UPDATE accounts SET modseq = modseq + 1 WHERE id = ?1 RETURNING modseq", [account_id], |row| {
        row.get(0)
    })
    .optional()?
    .ok_or_else(|| StoreError::NotFound(format!("account {account_id}")))
}

pub fn record_change(
    conn: &Connection,
    account_id: i64,
    modseq: i64,
    kind: &str,
    object_id: i64,
    change: &str,
) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO changes (account_id, modseq, kind, object_id, change) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![account_id, modseq, kind, object_id, change],
    )?;
    // A mailbox's own modseq moves with every change to it or to an email in it: it is the state
    // of the mailbox for those it is shared with and its IMAP HIGHESTMODSEQ (migration 0054).
    match kind {
        "Mailbox" => {
            conn.prepare_cached("UPDATE mailboxes SET updated_modseq = max(updated_modseq, ?1) WHERE id = ?2")?
                .execute(params![modseq, object_id])?;
        }
        "Email" => {
            conn.prepare_cached(
                "UPDATE mailboxes SET updated_modseq = max(updated_modseq, ?1)
                 WHERE id IN (SELECT mailbox_id FROM email_mailboxes WHERE email_id = ?2)",
            )?
            .execute(params![modseq, object_id])?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UwUMail 0.11.0 shipped with the first 35 migrations.
    const RELEASED_0_11: usize = 35;
    /// UwUMail 0.15.0 shipped with the first 46 migrations.
    const RELEASED_0_15: usize = 46;

    fn connection() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn
    }

    fn version(conn: &Connection) -> usize {
        conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap() as usize
    }

    fn table_exists(conn: &Connection, name: &str) -> bool {
        conn.query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", [name], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
            == 1
    }

    #[test]
    fn a_fresh_database_gets_every_migration() {
        let mut conn = connection();
        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn), MIGRATIONS.len());
        assert!(table_exists(&conn, "mailbox_acl") && table_exists(&conn, "dav_shares"));
        assert!(table_exists(&conn, "groups") && table_exists(&conn, "group_members"));
        assert!(table_exists(&conn, "shared_mailbox_members") && table_exists(&conn, "masked_addresses"));
        assert!(table_exists(&conn, "tls_rpt_sessions") && table_exists(&conn, "tls_rpt_sent"));
        assert!(table_exists(&conn, "push_subscriptions"));
        assert!(table_exists(&conn, "migration_jobs"));
        assert!(table_exists(&conn, "stats_daily") && table_exists(&conn, "alerts"));
        assert!(table_exists(&conn, "oauth_grants") && table_exists(&conn, "external_identities"));
        // Running again changes nothing.
        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn), MIGRATIONS.len());
        assert_eq!(get_setting(&conn, "installed_version").unwrap().as_deref(), Some(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn dropping_prm_space_and_receipts_keeps_everything_else() {
        const BEFORE: usize = 122;
        let mut conn = connection();
        for (index, sql) in MIGRATIONS[..BEFORE].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (index + 1) as i64).unwrap();
        }
        // Calendar 1 is the person's, 2 the PRM's, 3 the PRM's with an own event in it, 4 the Space list.
        conn.execute_batch(
            r#"INSERT INTO accounts (id, login, created_at, used_bytes, modseq) VALUES (1, 'mini@example.org', 0, 150, 10),
                 (2, 'mia@example.org', 0, 0, 5);
             INSERT INTO blobs (hash, size, refs, created_at) VALUES ('kept', 100, 1, 0), ('gone', 50, 0, 0);
             INSERT INTO threads (id, account_id) VALUES (1, 1);
             INSERT INTO emails (id, account_id, thread_id, blob_hash, size, received_at, created_modseq, updated_modseq)
                 VALUES (1, 1, 1, 'kept', 100, 0, 1, 1);
             INSERT INTO dav_collections (id, account_id, kind, slug, is_default, created_at) VALUES
                 (1, 1, 'calendar', 'own', 0, 0), (2, 1, 'calendar', 'activities', 1, 0),
                 (3, 1, 'calendar', 'reminders', 0, 0), (4, 1, 'calendar', 'space', 0, 0),
                 (5, 1, 'addressbook', 'contacts', 1, 0);
             INSERT INTO dav_shares (collection_id, account_id, rights, created_at) VALUES (2, 2, 'read', 0);
             INSERT INTO dav_resources (id, collection_id, name, uid, etag, content, component, size, modified_at, change) VALUES
                 (1, 1, 'dentist.ics', 'dentist', 'e', 'BEGIN:VCALENDAR', 'VEVENT', 1, 0, 1),
                 (2, 1, 'prm-activity-y1.ics', 'prm-activity-y1', 'e', 'X-UWUMAIL-PRM:activity;y1', 'VEVENT', 1, 0, 2),
                 (3, 2, 'prm-activity-y2.ics', 'prm-activity-y2', 'e', 'X-UWUMAIL-PRM:activity;y2', 'VEVENT', 1, 0, 1),
                 (4, 3, 'party.ics', 'party', 'e', 'BEGIN:VCALENDAR', 'VEVENT', 1, 0, 1),
                 (5, 4, 'milk.ics', 'milk', 'e', 'BEGIN:VCALENDAR', 'VTODO', 1, 0, 1),
                 (6, 5, 'mia.vcf', 'mia', 'e', 'BEGIN:VCARD', 'VCARD', 1, 0, 1);
             INSERT INTO contact_emails (resource_id, collection_id, account_id, email) VALUES (6, 5, 1, 'mia@example.net');
             INSERT INTO calendar_alerts (account_id, resource_id, alert_id, fire_at, action)
                 VALUES (1, 1, 'a', 9, 'display'), (1, 5, 'a', 9, 'display');
             INSERT INTO prm_cards (account_id, resource_id, favorite) VALUES (1, 6, 1);
             INSERT INTO prm_calendars VALUES (1, 'activities', 2, 'de'), (1, 'reminders', 3, 'de');
             INSERT INTO shipments (id, account_id, carrier, title, status, status_at, created_at, updated_at)
                 VALUES (1, 1, 'dhl', 'Paket', 'inTransit', 0, 0, 0);
             INSERT INTO receipts (id, account_id, kind, amount_minor, currency, date, shipment_id, business, created_at, updated_at)
                 VALUES (1, 1, 'invoice', 1999, 'EUR', '2026-12-01', 1, 1, 0, 0);
             INSERT INTO receipt_mails (receipt_id, email_id, blob_hash, received_at, kept_size)
                 VALUES (1, 1, 'kept', 0, 0), (1, NULL, 'gone', 0, 50);
             INSERT INTO space_lists (account_id, collection_id) VALUES (1, 4);
             INSERT INTO space_journal (account_id, day, sealed, created_at, updated_at) VALUES (1, '2026-12-20', x'00', 0, 0);
             INSERT INTO space_links VALUES (1, 'sj1', 'contact', 'k6', 0);
             INSERT INTO user_settings VALUES (1, 'prm.enabled', 'true'), (1, 'space.ai', 'true'), (1, 'theme', '"dark"');
             INSERT INTO uwudocs_links (account_id, url, server_key, intake_key, token_sealed, auto_receipts)
                 VALUES (1, 'https://docs.example.org', 'k', 'i', 't', 1);
             INSERT INTO uwudocs_sent VALUES (1, 'mail', 7);"#,
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let count = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!(
            count(
                "SELECT count(*) FROM sqlite_master WHERE name LIKE 'prm%' OR name LIKE 'space%' OR name LIKE 'receipt%'
                     OR sql LIKE '%receipt_mails%' OR sql LIKE '%space_links%' OR instr(sql, 'prm_')"
            ),
            0
        );
        // The mail, the contact, the events, the parcel and the task list are still there.
        assert_eq!(count("SELECT refs FROM blobs WHERE hash = 'kept'"), 2, "the test's 1 and the mail's");
        assert_eq!(count("SELECT refs FROM blobs WHERE hash = 'gone'"), 0);
        assert_eq!(count("SELECT used_bytes FROM accounts WHERE id = 1"), 100);
        assert_eq!(count("SELECT count(*) FROM emails"), 1);
        assert_eq!(count("SELECT count(*) FROM shipments"), 1);
        assert_eq!(count("SELECT count(*) FROM contact_emails"), 1);
        let ids = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, String>(0)).unwrap();
        assert_eq!(ids("SELECT group_concat(id) FROM (SELECT id FROM dav_resources ORDER BY id)"), "1,4,5,6");
        assert_eq!(ids("SELECT group_concat(id) FROM (SELECT id FROM dav_collections ORDER BY id)"), "1,3,4,5");
        assert_eq!(count("SELECT id FROM dav_collections WHERE kind = 'calendar' AND is_default"), 1);
        assert_eq!(ids("SELECT name FROM dav_tombstones"), "prm-activity-y1.ics");
        // Whoever saw the deleted calendar hears of it.
        assert_eq!(
            count("SELECT count(*) FROM changes WHERE kind = 'Calendar' AND object_id = 2 AND change = 'destroyed'"),
            2
        );
        assert_eq!(count("SELECT count(*) FROM changes WHERE kind = 'CalendarEvent' AND change = 'destroyed'"), 3);
        assert_eq!(count("SELECT modseq FROM accounts WHERE id = 2"), 6);
        assert_eq!(count("SELECT resource_id FROM calendar_alerts"), 1);
        assert_eq!(ids("SELECT group_concat(key) FROM user_settings"), "theme");
        assert_eq!(
            ids(
                "SELECT concat_ws('|', url, server_key, intake_key, token_sealed, kind, organization_id) FROM uwudocs_links"
            ),
            "https://docs.example.org|k|i|t|uwudocs"
        );
        assert_eq!(ids("SELECT concat_ws('|', email_id, kind, part, sent_at) FROM uwudocs_sent"), "1|uwudocs|mail|7");
        assert_eq!(count("SELECT count(*) FROM pragma_foreign_key_check"), 0);
    }

    #[test]
    fn orders_only_mail_made_are_read_again_after_0_37_0() {
        const RELEASED_0_37_0: usize = 93;
        let mut conn = connection();
        for (index, sql) in MIGRATIONS[..RELEASED_0_37_0].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (index + 1) as i64).unwrap();
        }
        // 1 and 2: orders only mail made, 3 a number from mail and its carrier; 4 has a name, 5 an app's
        // event, 6's mail is gone.
        conn.execute_batch(
            "DELETE FROM shipment_rescans;
             INSERT INTO accounts (id, login, created_at, modseq) VALUES (1, 'mini@example.org', 0, 10);
             INSERT INTO blobs (hash, size, created_at) VALUES ('ab', 1, 0);
             INSERT INTO threads (id, account_id) VALUES (1, 1);
             INSERT INTO emails (id, account_id, thread_id, blob_hash, size, received_at, created_modseq, updated_modseq)
                 VALUES (1, 1, 1, 'ab', 1, 0, 0, 0), (2, 1, 1, 'ab', 1, 0, 0, 0), (3, 1, 1, 'ab', 1, 0, 0, 0),
                        (4, 1, 1, 'ab', 1, 0, 0, 0), (5, 1, 1, 'ab', 1, 0, 0, 0);
             INSERT INTO shipments (id, account_id, carrier, number, merchant, order_ref, status, status_at, title,
                                    created_at, updated_at)
                 VALUES (1, 1, 'other', NULL, 'Apple', 'W1', 'ordered', 500, NULL, 0, 0),
                        (2, 1, 'other', NULL, 'Tickets', '42', 'ordered', 900, NULL, 0, 0),
                        (3, 1, 'dhl', '00340434000000000001', NULL, NULL, 'shipped', 0, NULL, 0, 0),
                        (4, 1, 'other', NULL, 'Shop', 'A', 'ordered', 0, 'Lampe', 0, 0),
                        (5, 1, 'other', NULL, 'Shop', 'B', 'ordered', 0, NULL, 0, 0),
                        (6, 1, 'dhl', '00340434000000000002', NULL, NULL, 'shipped', 0, NULL, 0, 0);
             INSERT INTO shipment_events (shipment_id, at, status, source, email_id)
                 VALUES (1, 500, 'ordered', 'mail', 1), (2, 900, 'ordered', 'mail', 2), (3, 100, 'shipped', 'mail', 3),
                        (3, 300, 'delivered', 'carrier', NULL), (4, 100, 'ordered', 'mail', 4),
                        (5, 100, 'ordered', 'mail', 5), (5, 200, 'shipped', 'client', NULL),
                        (6, 100, 'shipped', 'mail', NULL);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM shipments ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(ids, vec![4, 5, 6]);
        let destroyed: Vec<(i64, i64)> = conn
            .prepare("SELECT modseq, object_id FROM changes WHERE kind = 'Shipment' AND change = 'destroyed' ORDER BY modseq")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(destroyed, vec![(11, 1), (12, 2), (13, 3)]);
        let modseq: i64 = conn.query_row("SELECT modseq FROM accounts WHERE id = 1", [], |row| row.get(0)).unwrap();
        assert_eq!(modseq, 13);
        let rescan: (i64, i64) = conn
            .query_row("SELECT since, after_id FROM shipment_rescans WHERE account_id = 1", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(rescan, (100, 0));
    }

    #[test]
    fn a_database_from_before_the_installed_version_counts_as_older() {
        let mut conn = connection();
        migrate(&mut conn).unwrap();
        delete_setting(&conn, "installed_version").unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(get_setting(&conn, "installed_version").unwrap().as_deref(), Some("0.0.0"));
        // An installation keeps the version it started with.
        set_setting(&conn, "installed_version", "0.20.0").unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(get_setting(&conn, "installed_version").unwrap().as_deref(), Some("0.20.0"));
    }

    #[test]
    fn a_database_of_0_11_is_upgraded_with_its_data() {
        let mut conn = connection();
        for (index, sql) in MIGRATIONS[..RELEASED_0_11].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (index + 1) as i64).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO accounts (id, login, created_at) VALUES (1, 'mini@example.org', 0), (2, 'nyu@example.org', 0);
             INSERT INTO user_settings (account_id, key, value) VALUES (1, 'undoSendSeconds', '10'),
                 (1, 'theme', '\"dark\"'), (2, 'undoSendSeconds', '99');
             INSERT INTO dav_collections (id, account_id, kind, slug, created_at) VALUES (1, 1, 'calendar', 'personal', 0);
             INSERT INTO dav_resources (collection_id, name, uid, etag, content, size, modified_at, change)
                 VALUES (1, 'a.ics', 'a', '\"e1\"', 'BEGIN:VCALENDAR', 15, 0, 1);",
        )
        .unwrap();

        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn), MIGRATIONS.len());
        // The undo window moved into the preferences, where it was a value the portal offers.
        let undo: Vec<Option<String>> = conn
            .prepare("SELECT json_extract(preferences, '$.mailUndoSend') FROM accounts ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(undo, vec![Some("10".to_owned()), None]);
        let left: i64 = conn
            .query_row("SELECT count(*) FROM user_settings WHERE key = 'undoSendSeconds'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 0);
        let theme: String =
            conn.query_row("SELECT value FROM user_settings WHERE key = 'theme'", [], |row| row.get(0)).unwrap();
        assert_eq!(theme, "\"dark\"");
        // Existing events get a Schedule-Tag, and sharing starts empty.
        let tag: String = conn.query_row("SELECT schedule_tag FROM dav_resources", [], |row| row.get(0)).unwrap();
        assert_eq!(tag, "\"e1\"");
        let shares: i64 = conn.query_row("SELECT count(*) FROM mailbox_acl", [], |row| row.get(0)).unwrap();
        assert_eq!(shares, 0);
    }

    #[test]
    fn a_domain_open_for_masked_addresses_keeps_them_for_its_own_people() {
        let mut conn = connection();
        for (index, sql) in MIGRATIONS[..RELEASED_0_15].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (index + 1) as i64).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO domains (id, name, created_at, masked_addresses) VALUES (1, 'example.org', 0, 1),
                 (2, 'example.net', 0, 0);
             INSERT INTO accounts (id, login, created_at) VALUES (1, 'leni@example.net', 0);
             INSERT INTO masked_addresses (account_id, local_part, domain_id, created_at)
                 VALUES (1, 'maple.otter482', 1, 0);",
        )
        .unwrap();

        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn), MIGRATIONS.len());
        let domains: Vec<(String, String, String)> = conn
            .prepare("SELECT name, kind, masked_mode FROM domains ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(
            domains,
            vec![
                ("example.org".to_owned(), "mail".to_owned(), "own".to_owned()),
                ("example.net".to_owned(), "mail".to_owned(), "off".to_owned())
            ]
        );
        // The old switch is gone, and the masked address Leni made there stays hers.
        let old: i64 = conn
            .query_row("SELECT count(*) FROM pragma_table_info('domains') WHERE name = 'masked_addresses'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(old, 0);
        let owner: i64 = conn.query_row("SELECT account_id FROM masked_addresses", [], |row| row.get(0)).unwrap();
        assert_eq!(owner, 1);
        let custom: Option<String> =
            conn.query_row("SELECT masked_mode FROM accounts WHERE id = 1", [], |row| row.get(0)).unwrap();
        assert_eq!(custom, None);
        assert!(table_exists(&conn, "domain_masked_domains") && table_exists(&conn, "account_masked_domains"));
    }

    #[test]
    fn ids_in_use_or_still_named_are_not_handed_out_after_upgrading_0_15() {
        let mut conn = connection();
        for (index, sql) in MIGRATIONS[..RELEASED_0_15].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (index + 1) as i64).unwrap();
        }
        // Account 7 was purged: its learned words stayed behind. App password 5 was revoked, and a
        // push subscription made with it was still waiting for the clean-up.
        conn.execute_batch(
            "INSERT INTO accounts (id, login, created_at) VALUES (1, 'mini@example.org', 0), (3, 'nyu@example.org', 0);
             INSERT INTO bayes_totals (account_id, spam, ham) VALUES (0, 1, 1), (1, 1, 1), (7, 1, 1);
             INSERT INTO bayes_tokens (account_id, token, spam, updated_at) VALUES (7, 1, 1, 0), (1, 1, 1, 0);
             INSERT INTO app_passwords (id, account_id, name, secret_hash, scopes, created_at)
                 VALUES (2, 1, 'phone', x'01', 'mail', 0);
             INSERT INTO push_subscriptions (account_id, credential, device_client_id, url, url_digest, url_shown,
                     verification_code, expires, created_at)
                 VALUES (1, 'app:5', 'phone', x'00', 'a', 'push.example.net', 'code', 0, 0),
                        (1, 'app:2', 'phone', x'00', 'b', 'push.example.net', 'code', 0, 0);
             INSERT INTO blobs (hash, size, created_at) VALUES ('ab', 1, 0);
             INSERT INTO threads (id, account_id) VALUES (1, 1);
             INSERT INTO emails (id, account_id, thread_id, blob_hash, size, received_at, created_modseq, updated_modseq)
                 VALUES (1, 1, 1, 'ab', 1, 0, 0, 0);
             INSERT INTO email_keywords (email_id, keyword) VALUES (1, '$seen'), (1, 'project-x'),
                 (1, 'a' || char(13, 10) || '* BYE x'), (1, 'two words'), (1, 'x)'), (1, 'x]'), (1, 'x\\'),
                 (1, 'ümlaut');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let high = |name: &str| -> i64 {
            conn.query_row("SELECT value FROM id_high_water WHERE name = ?1", [name], |row| row.get(0)).unwrap()
        };
        assert_eq!(high("accounts"), 7);
        assert_eq!(high("app_passwords"), 5);
        assert_eq!(high("oauth_grants"), 0);
        assert_eq!(next_id(&conn, "accounts").unwrap(), 8);
        let orphans: i64 = conn
            .query_row(
                "SELECT (SELECT count(*) FROM bayes_totals WHERE account_id = 7)
                      + (SELECT count(*) FROM bayes_tokens WHERE account_id = 7)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
        let kept: i64 = conn
            .query_row("SELECT count(*) FROM bayes_totals WHERE account_id IN (0, 1)", [], |row| row.get(0))
            .unwrap();
        assert_eq!(kept, 2, "the server's and living people's learned words stay");
        let credentials: Vec<String> = conn
            .prepare("SELECT credential FROM push_subscriptions")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(credentials, vec!["app:2".to_owned()]);
        // Keywords that are no IMAP atom go.
        let keywords: Vec<String> = conn
            .prepare("SELECT keyword FROM email_keywords ORDER BY keyword")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(keywords, vec!["$seen".to_owned(), "project-x".to_owned()]);
    }

    /// Cards with a photo from before 0055 are found by their addresses once the server started.
    #[test]
    fn existing_contact_photos_are_indexed_after_the_upgrade() {
        const RELEASED_0_16: usize = 48;
        let mut conn = connection();
        for (index, sql) in MIGRATIONS[..RELEASED_0_16].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (index + 1) as i64).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO accounts (id, login, created_at) VALUES (1, 'mini@example.org', 0);
             INSERT INTO dav_collections (id, account_id, kind, slug, created_at) VALUES (1, 1, 'addressbook', 'contacts', 0);
             INSERT INTO dav_resources (collection_id, name, uid, etag, content, component, size, modified_at, change)
                 VALUES (1, 'a.vcf', 'a', '\"e1\"', 'BEGIN:VCARD\r\nVERSION:4.0\r\nUID:a\r\nFN:Ami\r\nEMAIL:Ami@Example.org\r\nPHOTO:data:image/png;base64,iVBORw0KGgo=\r\nEND:VCARD\r\n', 'VCARD', 10, 0, 1),
                        (1, 'b.vcf', 'b', '\"e2\"', 'BEGIN:VCARD\r\nVERSION:4.0\r\nUID:b\r\nFN:Nyu\r\nEMAIL:nyu@example.org\r\nEND:VCARD\r\n', 'VCARD', 10, 0, 2);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        crate::contact_photos::backfill(&mut conn).unwrap();
        let indexed: Vec<(String, i64)> = conn
            .prepare("SELECT email, account_id FROM contact_photos")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(indexed, vec![("ami@example.org".to_owned(), 1)]);
        assert!(get_setting(&conn, "contact_photos.backfill").unwrap().is_none(), "only once");
        // Every card's addresses, for knowing a sender (0072), photo or not.
        crate::contact_photos::backfill_emails(&mut conn).unwrap();
        let mut emails: Vec<String> = conn
            .prepare("SELECT email FROM contact_emails WHERE account_id = 1")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        emails.sort();
        assert_eq!(emails, ["ami@example.org", "nyu@example.org"]);
        assert!(get_setting(&conn, "contact_emails.backfill").unwrap().is_none(), "only once");
    }

    #[test]
    fn ai_usage_of_0_19_counts_one_call_per_request() {
        const RELEASED_0_19: usize = 60;
        let mut conn = connection();
        for (index, sql) in MIGRATIONS[..RELEASED_0_19].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (index + 1) as i64).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO accounts (id, login, created_at) VALUES (1, 'mini@example.org', 0);
             INSERT INTO assist_usage (account_id, provider_id, day, feature, requests, input_tokens, output_tokens)
                 VALUES (1, 1, '2026-09-29', 'compose', 3, 1200, 900);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let row: (i64, i64, i64) = conn
            .query_row("SELECT calls, reasoning_tokens, cached_tokens FROM assist_usage", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!(row, (3, 0, 0));
    }
    #[test]
    fn filing_in_the_local_network_takes_over_the_switch_of_own_ai_providers() {
        let position = MIGRATIONS.iter().position(|sql| sql.contains("filing.allow_private")).unwrap();
        let after = |policy: Option<&str>, overlay: Option<&str>| -> Option<serde_json::Value> {
            let mut conn = connection();
            for (index, sql) in MIGRATIONS[..position].iter().enumerate() {
                conn.execute_batch(sql).unwrap();
                conn.pragma_update(None, "user_version", (index + 1) as i64).unwrap();
            }
            for (key, value) in [("assist.policy", policy), ("config.overlay", overlay)] {
                if let Some(value) = value {
                    conn.execute("INSERT INTO settings (key, value) VALUES (?1, ?2)", [key, value]).unwrap();
                }
            }
            migrate(&mut conn).unwrap();
            conn.query_row("SELECT value FROM settings WHERE key = 'config.overlay'", [], |row| row.get::<_, String>(0))
                .optional()
                .unwrap()
                .map(|value| serde_json::from_str(&value).unwrap())
        };
        let on = r#"{"allowPersonal":true,"allowPersonalPrivate":true}"#;
        let off = r#"{"allowPersonal":true,"allowPersonalPrivate":false}"#;
        let allowed = serde_json::json!({ "filing": { "allow_private": true } });
        assert_eq!(after(Some(on), None), Some(allowed));
        assert_eq!(
            after(Some(on), Some(r#"{"news":{"enabled":true}}"#)),
            Some(serde_json::json!({ "news": { "enabled": true }, "filing": { "allow_private": true } }))
        );
        let chosen = r#"{"filing":{"allow_private":false}}"#;
        assert_eq!(after(Some(on), Some(chosen)), Some(serde_json::from_str(chosen).unwrap()));
        assert_eq!(after(Some(off), None), None);
        assert_eq!(after(None, None), None);
        assert_eq!(after(Some("not json"), None), None);
    }
    #[test]
    fn identity_signatures_shared_by_a_whole_domain_become_the_domains() {
        let position = MIGRATIONS.iter().position(|sql| sql.contains("CREATE TABLE user_signatures")).unwrap();
        let mut conn = connection();
        for (index, sql) in MIGRATIONS[..position].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (index + 1) as i64).unwrap();
        }
        // Mini: both addresses of example.org with the same signature, example.net differs from
        // nothing (one address). Nyu: two addresses with different ones, one without.
        conn.execute_batch(
            "INSERT INTO accounts (id, login, created_at) VALUES (1, 'mini@example.org', 0), (2, 'nyu@example.org', 0);
             INSERT INTO identities (account_id, email, text_signature, html_signature, created_modseq, updated_modseq) VALUES
                 (1, 'mini@example.org', 'Mini', '<p>Mini</p>', 1, 1),
                 (1, 'info@Example.org', 'Mini', '<p>Mini</p>', 1, 1),
                 (1, 'mini@example.net', 'Net', '', 1, 1),
                 (2, 'nyu@example.org', 'Nyu', '', 1, 1),
                 (2, 'hi@example.org', 'Hi', '', 1, 1),
                 (2, 'nyu@example.com', '', '', 1, 1);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let domains: Vec<(i64, String, String)> = conn
            .prepare("SELECT account_id, domain, text_signature FROM user_signatures ORDER BY account_id, domain")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(
            domains,
            vec![(1, "example.net".to_owned(), "Net".to_owned()), (1, "example.org".to_owned(), "Mini".to_owned())]
        );
        let own: Vec<(String, bool)> = conn
            .prepare("SELECT email, signature_override FROM identities ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        let expected = [
            ("mini@example.org", false),
            ("info@Example.org", false),
            ("mini@example.net", false),
            ("nyu@example.org", true),
            ("hi@example.org", true),
            ("nyu@example.com", false),
        ];
        assert_eq!(own, expected.map(|(email, on)| (email.to_owned(), on)).to_vec());
    }
}
