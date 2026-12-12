//! Uploads, sending identities, submissions and vacation responses.

use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;

use crate::address::{EmailAddress, base_local_part, normalize_address};
use crate::blobs::BlobHash;
use crate::db::{next_modseq, record_change};
use crate::signatures::{SignatureContext, SignatureSource, SignatureText};
use crate::{Result, Store, StoreError, now};

/// Uploads are kept this long unless something else references their blob.
pub const UPLOAD_LIFETIME_SECS: i64 = 24 * 3600;
/// The most an account's uploads of the last [`UPLOAD_LIFETIME_SECS`] may take together, in bytes;
/// never more than its quota, when it has one. Uploads are kept a day and are not part of the
/// mailbox, so without a budget one login could fill the disk with them.
pub const UPLOAD_BUDGET_BYTES: i64 = 1024 * 1024 * 1024;
/// The most a signature of a sending identity may take, text and HTML each, in bytes. Room for a
/// small picture as a `data:` URI.
pub const IDENTITY_SIGNATURE_MAX_BYTES: usize = 256 * 1024;
/// The longest name of a sending identity, in characters.
const IDENTITY_NAME_MAX_CHARS: usize = 200;
/// Sending identities one account may create, so a change to every identity's signature stays a
/// bounded amount of work (security review 0.22 SIG-2).
pub const MAX_IDENTITIES_PER_ACCOUNT: i64 = 2000;

/// Vacation replies go to each sender at most once in this period.
const VACATION_INTERVAL_SECS: i64 = 7 * 24 * 3600;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Identity {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub reply_to: Option<Vec<EmailAddress>>,
    pub bcc: Option<Vec<EmailAddress>>,
    /// The signature it sends with, placeholders filled: its own, else its domain's (see
    /// [`crate::signatures`]).
    pub text_signature: String,
    pub html_signature: String,
    /// Its own signature, as written, when it has one.
    pub signature_override: Option<SignatureText>,
    /// Where `text_signature` and `html_signature` come from.
    pub signature_source: SignatureSource,
}

/// A change to an identity. A signature written here becomes the identity's own, unless it is the
/// effective one it already has (a mail program saving every identity as it read it).
#[derive(Debug, Clone, Default)]
pub struct IdentityUpdate {
    pub name: Option<String>,
    pub reply_to: Option<Option<Vec<EmailAddress>>>,
    pub bcc: Option<Option<Vec<EmailAddress>>>,
    pub text_signature: Option<String>,
    pub html_signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SubmissionRecord {
    pub id: i64,
    pub identity_id: i64,
    pub email_id: i64,
    pub thread_id: i64,
    /// JSON `{mailFrom, rcptTo}` as sent.
    pub envelope: String,
    pub send_at: i64,
    pub undo_status: String,
    /// Why a held message could not be sent when its time came.
    pub release_error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct VacationResponse {
    pub is_enabled: bool,
    pub from_date: Option<i64>,
    pub to_date: Option<i64>,
    pub subject: Option<String>,
    pub text_body: Option<String>,
    pub html_body: Option<String>,
}

/// An identity as stored: its own signature only when it has one, the effective one still empty.
fn identity_from_row(row: &Row<'_>) -> rusqlite::Result<Identity> {
    let addresses = |value: Option<String>| value.and_then(|v| serde_json::from_str(&v).ok());
    let own: bool = row.get(7)?;
    Ok(Identity {
        id: row.get(0)?,
        name: row.get(1)?,
        email: row.get(2)?,
        reply_to: addresses(row.get(3)?),
        bcc: addresses(row.get(4)?),
        text_signature: String::new(),
        html_signature: String::new(),
        signature_override: own.then(|| {
            SignatureText::new(row.get::<_, String>(5).unwrap_or_default(), row.get::<_, String>(6).unwrap_or_default())
        }),
        signature_source: SignatureSource::None,
    })
}

/// Fills in the effective signature of an identity read with [`identity_from_row`].
fn resolve_identity(context: &SignatureContext, identity: &mut Identity) {
    let (signature, source) = context.effective(&identity.email, identity.signature_override.as_ref());
    let filled = signature.filled(context.name_for(&identity.name), &identity.email);
    identity.text_signature = filled.text;
    identity.html_signature = filled.html;
    identity.signature_source = source;
}

const IDENTITY_COLUMNS: &str = "id, name, email, reply_to, bcc, text_signature, html_signature, signature_override";

/// Whether an account may send as `email`: its own addresses and their sub-addresses, and any address
/// of a domain an admin let it send as.
pub(crate) fn owns(conn: &rusqlite::Connection, account_id: i64, email: &str) -> Result<bool> {
    let Ok((local, domain)) = normalize_address(email) else {
        return Ok(false);
    };
    let base = base_local_part(&local).to_owned();
    let full = format!("{local}@{domain}");
    // The third case is a mailbox elsewhere that this account fetches and may answer from. It hangs
    // on the account, not on the address: two people can fetch the same provider, and neither may
    // send as the other's. Without a server to send through it is no address to send from either,
    // and neither is one that has not shown it is the account's: a successful fetch only proves the
    // login, not the address typed in next to it (security audit 2026-11 M-01).
    //
    // Then the addresses that come with a membership: a group whose members may send as it, a
    // shared mailbox the account may send for, and the account's own masked addresses that are
    // not deleted.
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM addresses a JOIN domains d ON d.id = a.domain_id
                        WHERE a.account_id = ?1 AND d.name = ?2 AND a.local_part IN (?3, ?4))
             OR EXISTS (SELECT 1 FROM send_as_domains s JOIN domains d ON d.id = s.domain_id
                        WHERE s.account_id = ?1 AND d.name = ?2)
             OR EXISTS (SELECT 1 FROM fetch_accounts f
                        WHERE f.account_id = ?1 AND f.address = ?5
                          AND f.send_enabled = 1 AND f.smtp_host <> ''
                          AND f.sender_verified_at IS NOT NULL)
             OR EXISTS (SELECT 1 FROM groups g JOIN group_members m ON m.group_id = g.id
                        JOIN domains d ON d.id = g.domain_id
                        WHERE m.account_id = ?1 AND g.members_may_send_as = 1 AND d.name = ?2
                          AND g.local_part IN (?3, ?4))
             OR EXISTS (SELECT 1 FROM shared_mailbox_members s
                        JOIN accounts acc ON acc.id = s.account_id AND acc.deleted_at IS NULL
                        JOIN addresses a ON a.account_id = s.account_id JOIN domains d ON d.id = a.domain_id
                        WHERE s.member_id = ?1 AND s.may_send = 1 AND d.name = ?2 AND a.local_part IN (?3, ?4))
             OR EXISTS (SELECT 1 FROM masked_addresses x JOIN domains d ON d.id = x.domain_id
                        WHERE x.account_id = ?1 AND d.name = ?2 AND x.local_part IN (?3, ?4)
                          AND x.state <> 'deleted')",
        params![account_id, domain, local, base, full],
        |row| row.get(0),
    )?)
}

/// Whether `size` more bytes of uploads fit the account's budget. `same` is the upload's own blob,
/// which counts once however often it is uploaded.
fn upload_fits(conn: &rusqlite::Connection, account_id: i64, same: Option<&str>, size: i64) -> Result<bool> {
    let quota: i64 = conn
        .query_row("SELECT quota_bytes FROM accounts WHERE id = ?1", [account_id], |row| row.get(0))
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("account {account_id}")))?;
    let live: i64 = conn.query_row(
        "SELECT COALESCE(SUM(b.size), 0) FROM uploads u JOIN blobs b ON b.hash = u.blob_hash
         WHERE u.account_id = ?1 AND u.created_at > ?2 AND u.blob_hash IS NOT ?3",
        params![account_id, now() - UPLOAD_LIFETIME_SECS, same],
        |row| row.get(0),
    )?;
    let budget = if quota > 0 { quota.min(UPLOAD_BUDGET_BYTES) } else { UPLOAD_BUDGET_BYTES };
    Ok(live + size <= budget)
}

impl Store {
    /// Stores uploaded bytes for an account and returns the blob id.
    /// Fails with [`StoreError::QuotaExceeded`] when it would take the account's live uploads over
    /// [`UPLOAD_BUDGET_BYTES`] or its quota (security-audit-0.16.0 PROTOCOLS-7).
    pub async fn upload(&self, account_id: i64, bytes: &[u8], media_type: &str) -> Result<BlobHash> {
        let size = bytes.len() as i64;
        // Checked before the file is written, and again where the upload is recorded. Only when it
        // does not fit is it worth hashing first: the same bytes again take no more room.
        if !self.read(move |conn| upload_fits(conn, account_id, None, size)).await? {
            let same = BlobHash::of(bytes).as_str().to_owned();
            if !self.read(move |conn| upload_fits(conn, account_id, Some(&same), size)).await? {
                return Err(StoreError::QuotaExceeded);
            }
        }
        let hash = self.put_blob(bytes).await?;
        let (key, media_type) = (hash.as_str().to_owned(), media_type.to_owned());
        self.write(move |tx| {
            if !upload_fits(tx, account_id, Some(&key), size)? {
                return Err(StoreError::QuotaExceeded);
            }
            tx.execute(
                "INSERT INTO uploads (account_id, blob_hash, media_type, created_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (account_id, blob_hash) DO UPDATE SET created_at = excluded.created_at, media_type = excluded.media_type",
                params![account_id, key, media_type, now()],
            )?;
            Ok(())
        })
        .await?;
        Ok(hash)
    }

    /// Whether an account may read a blob: one of its emails or its recent uploads uses it.
    pub async fn blob_accessible(&self, account_id: i64, hash: &BlobHash) -> Result<bool> {
        let key = hash.as_str().to_owned();
        self.read(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM emails WHERE account_id = ?1 AND blob_hash = ?2)
                     OR EXISTS (SELECT 1 FROM uploads WHERE account_id = ?1 AND blob_hash = ?2)
                     -- A receipt keeps its mail after the mail is gone (docs/jmap-receipts.md).
                     OR EXISTS (SELECT 1 FROM receipt_mails m JOIN receipts r ON r.id = m.receipt_id
                                WHERE r.account_id = ?1 AND m.blob_hash = ?2)",
                params![account_id, key],
                |row| row.get(0),
            )?)
        })
        .await
    }

    pub async fn upload_media_type(&self, account_id: i64, hash: &BlobHash) -> Result<Option<String>> {
        let key = hash.as_str().to_owned();
        self.read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT media_type FROM uploads WHERE account_id = ?1 AND blob_hash = ?2",
                    params![account_id, key],
                    |row| row.get(0),
                )
                .optional()?)
        })
        .await
    }

    /// Sending identities; an account starts with one per address.
    pub async fn identities(&self, account_id: i64) -> Result<Vec<Identity>> {
        let list = self.read(move |conn| load_identities(conn, account_id)).await?;
        if !list.is_empty() {
            return Ok(list);
        }
        let (list, modseq) = self
            .write(move |tx| {
                let existing = load_identities(tx, account_id)?;
                if !existing.is_empty() {
                    return Ok((existing, None));
                }
                let (login, name): (String, String) = tx
                    .query_row("SELECT login, display_name FROM accounts WHERE id = ?1", [account_id], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()?
                    .ok_or_else(|| StoreError::NotFound(format!("account {account_id}")))?;
                let mut stmt = tx.prepare(
                    "SELECT a.local_part || '@' || d.name FROM addresses a JOIN domains d ON d.id = a.domain_id
                     WHERE a.account_id = ?1 ORDER BY a.kind = 'primary' DESC, a.id",
                )?;
                let mut addresses = stmt
                    .query_map([account_id], |row| Ok((row.get::<_, String>(0)?, name.clone())))?
                    .collect::<Result<Vec<_>, _>>()?;
                drop(stmt);
                if addresses.is_empty() {
                    addresses.push((login, name.clone()));
                }
                // Groups and shared mailboxes it may send as come with an identity of their own.
                for (email, granted_name) in crate::identity_grants::granted_addresses(tx, account_id)? {
                    if !addresses.iter().any(|(known, _)| *known == email) {
                        let name = if granted_name.trim().is_empty() { name.clone() } else { granted_name };
                        addresses.push((email, name));
                    }
                }
                let modseq = next_modseq(tx, account_id)?;
                for (email, name) in addresses {
                    tx.execute(
                        "INSERT INTO identities (account_id, name, email, created_modseq, updated_modseq) VALUES (?1, ?2, ?3, ?4, ?4)",
                        params![account_id, name, email, modseq],
                    )?;
                    record_change(tx, account_id, modseq, "Identity", tx.last_insert_rowid(), "created")?;
                }
                Ok((load_identities(tx, account_id)?, Some(modseq)))
            })
            .await?;
        if let Some(modseq) = modseq {
            self.notify_change(account_id, modseq);
        }
        Ok(list)
    }

    pub async fn create_identity(&self, account_id: i64, name: &str, email: &str) -> Result<i64> {
        let (name, email) = (name.trim().to_owned(), email.trim().to_owned());
        let (id, modseq) = self
            .write(move |tx| {
                if !owns(tx, account_id, &email)? {
                    return Err(StoreError::Rule { code: "forbiddenFrom", message: format!("{email} is not an address of this account") });
                }
                let count: i64 =
                    tx.query_row("SELECT count(*) FROM identities WHERE account_id = ?1", [account_id], |row| row.get(0))?;
                if count >= MAX_IDENTITIES_PER_ACCOUNT {
                    return Err(StoreError::Rule {
                        code: "overQuota",
                        message: format!("an account may have at most {MAX_IDENTITIES_PER_ACCOUNT} identities"),
                    });
                }
                let modseq = next_modseq(tx, account_id)?;
                tx.execute(
                    "INSERT INTO identities (account_id, name, email, created_modseq, updated_modseq) VALUES (?1, ?2, ?3, ?4, ?4)",
                    params![account_id, name, email.to_lowercase(), modseq],
                )?;
                let id = tx.last_insert_rowid();
                record_change(tx, account_id, modseq, "Identity", id, "created")?;
                Ok((id, modseq))
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(id)
    }

    pub async fn update_identity(&self, account_id: i64, id: i64, update: IdentityUpdate) -> Result<()> {
        if update.name.as_ref().is_some_and(|name| name.trim().chars().count() > IDENTITY_NAME_MAX_CHARS) {
            return Err(StoreError::Invalid(format!("a name may have at most {IDENTITY_NAME_MAX_CHARS} characters")));
        }
        for signature in [&update.text_signature, &update.html_signature].into_iter().flatten() {
            if signature.len() > IDENTITY_SIGNATURE_MAX_BYTES {
                return Err(StoreError::Invalid(format!(
                    "a signature may take at most {IDENTITY_SIGNATURE_MAX_BYTES} bytes"
                )));
            }
        }
        let modseq = self
            .write(move |tx| {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM identities WHERE id = ?1 AND account_id = ?2)",
                    params![id, account_id],
                    |row| row.get(0),
                )?;
                if !exists {
                    return Err(StoreError::NotFound(format!("identity {id}")));
                }
                let modseq = next_modseq(tx, account_id)?;
                let json = |v: &Option<Vec<EmailAddress>>| v.as_ref().and_then(|v| serde_json::to_string(v).ok());
                if let Some(name) = &update.name {
                    tx.execute("UPDATE identities SET name = ?1 WHERE id = ?2", params![name.trim(), id])?;
                }
                if let Some(reply_to) = &update.reply_to {
                    tx.execute("UPDATE identities SET reply_to = ?1 WHERE id = ?2", params![json(reply_to), id])?;
                }
                if let Some(bcc) = &update.bcc {
                    tx.execute("UPDATE identities SET bcc = ?1 WHERE id = ?2", params![json(bcc), id])?;
                }
                if update.text_signature.is_some() || update.html_signature.is_some() {
                    let mut identity = tx.query_row(
                        &format!("SELECT {IDENTITY_COLUMNS} FROM identities WHERE id = ?1"),
                        [id],
                        identity_from_row,
                    )?;
                    if let Some(name) = &update.name {
                        identity.name = name.trim().to_owned();
                    }
                    let context = SignatureContext::load(tx, account_id)?;
                    resolve_identity(&context, &mut identity);
                    // What a mail program read and writes back unchanged stays what it was:
                    // following the domain's signature, not a copy of it.
                    let unchanged = update.text_signature.as_ref().is_none_or(|text| *text == identity.text_signature)
                        && update.html_signature.as_ref().is_none_or(|html| *html == identity.html_signature);
                    if !unchanged {
                        let (written, _) = context.effective(&identity.email, identity.signature_override.as_ref());
                        let text = update.text_signature.clone().unwrap_or(written.text);
                        let html = update.html_signature.clone().unwrap_or(written.html);
                        tx.execute(
                            "UPDATE identities SET text_signature = ?1, html_signature = ?2, signature_override = 1 WHERE id = ?3",
                            params![text, html, id],
                        )?;
                    }
                }
                tx.execute("UPDATE identities SET updated_modseq = ?1 WHERE id = ?2", params![modseq, id])?;
                record_change(tx, account_id, modseq, "Identity", id, "updated")?;
                Ok(modseq)
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    pub async fn destroy_identity(&self, account_id: i64, id: i64) -> Result<()> {
        let modseq = self
            .write(move |tx| {
                if tx.execute("DELETE FROM identities WHERE id = ?1 AND account_id = ?2", params![id, account_id])? == 0
                {
                    return Err(StoreError::NotFound(format!("identity {id}")));
                }
                let modseq = next_modseq(tx, account_id)?;
                record_change(tx, account_id, modseq, "Identity", id, "destroyed")?;
                Ok(modseq)
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    pub async fn record_submission(
        &self,
        account_id: i64,
        identity_id: i64,
        email_id: i64,
        thread_id: i64,
        envelope: String,
        queue_message_id: Option<i64>,
    ) -> Result<i64> {
        let (id, modseq) = self
            .write(move |tx| {
                let modseq = next_modseq(tx, account_id)?;
                tx.execute(
                    "INSERT INTO email_submissions (account_id, identity_id, email_id, thread_id, envelope, send_at,
                         queue_message_id, created_modseq, updated_modseq)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                    params![account_id, identity_id, email_id, thread_id, envelope, now(), queue_message_id, modseq],
                )?;
                let id = tx.last_insert_rowid();
                record_change(tx, account_id, modseq, "EmailSubmission", id, "created")?;
                Ok((id, modseq))
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(id)
    }

    /// Submissions of an account, newest first; `ids` narrows the list.
    pub async fn submissions(&self, account_id: i64, ids: Option<Vec<i64>>) -> Result<Vec<SubmissionRecord>> {
        let ids_json = ids.map(|ids| serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()));
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, identity_id, email_id, thread_id, envelope, send_at, undo_status, release_error FROM email_submissions
                 WHERE account_id = ?1 AND (?2 IS NULL OR id IN (SELECT value FROM json_each(?2)))
                 ORDER BY send_at DESC, id DESC",
            )?;
            let rows = stmt.query_map(params![account_id, ids_json], |row| {
                Ok(SubmissionRecord {
                    id: row.get(0)?,
                    identity_id: row.get(1)?,
                    email_id: row.get(2)?,
                    thread_id: row.get(3)?,
                    envelope: row.get(4)?,
                    send_at: row.get(5)?,
                    undo_status: row.get(6)?,
                    release_error: row.get(7)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    pub async fn destroy_submission(&self, account_id: i64, id: i64) -> Result<()> {
        let modseq = self
            .write(move |tx| {
                if tx.execute(
                    "DELETE FROM email_submissions WHERE id = ?1 AND account_id = ?2",
                    params![id, account_id],
                )? == 0
                {
                    return Err(StoreError::NotFound(format!("submission {id}")));
                }
                let modseq = next_modseq(tx, account_id)?;
                record_change(tx, account_id, modseq, "EmailSubmission", id, "destroyed")?;
                Ok(modseq)
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    pub async fn vacation_response(&self, account_id: i64) -> Result<VacationResponse> {
        self.read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT is_enabled, from_date, to_date, subject, text_body, html_body FROM vacation_responses WHERE account_id = ?1",
                    [account_id],
                    |row| {
                        Ok(VacationResponse {
                            is_enabled: row.get(0)?,
                            from_date: row.get(1)?,
                            to_date: row.get(2)?,
                            subject: row.get(3)?,
                            text_body: row.get(4)?,
                            html_body: row.get(5)?,
                        })
                    },
                )
                .optional()?
                .unwrap_or_default())
        })
        .await
    }

    pub async fn set_vacation_response(&self, account_id: i64, vacation: VacationResponse) -> Result<()> {
        let modseq = self
            .write(move |tx| {
                let modseq = next_modseq(tx, account_id)?;
                tx.execute(
                    "INSERT INTO vacation_responses (account_id, is_enabled, from_date, to_date, subject, text_body, html_body, updated_modseq)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT (account_id) DO UPDATE SET is_enabled = excluded.is_enabled, from_date = excluded.from_date,
                         to_date = excluded.to_date, subject = excluded.subject, text_body = excluded.text_body,
                         html_body = excluded.html_body, updated_modseq = excluded.updated_modseq",
                    params![
                        account_id,
                        vacation.is_enabled,
                        vacation.from_date,
                        vacation.to_date,
                        vacation.subject,
                        vacation.text_body,
                        vacation.html_body,
                        modseq
                    ],
                )?;
                if vacation.is_enabled {
                    // A new away period starts fresh.
                    tx.execute("DELETE FROM vacation_replies WHERE account_id = ?1", [account_id])?;
                }
                record_change(tx, account_id, modseq, "VacationResponse", 0, "updated")?;
                Ok(modseq)
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    /// The vacation response to send to `sender` now, if one is due; remembers that it was sent.
    pub async fn take_vacation_reply(&self, account_id: i64, sender: &str) -> Result<Option<VacationResponse>> {
        let vacation = self.vacation_response(account_id).await?;
        let now = now();
        let active = vacation.is_enabled
            && vacation.from_date.is_none_or(|from| from <= now)
            && vacation.to_date.is_none_or(|to| now < to);
        if !active {
            return Ok(None);
        }
        let sender = sender.trim().to_lowercase();
        let due = self
            .write(move |tx| {
                let last: Option<i64> = tx
                    .query_row(
                        "SELECT sent_at FROM vacation_replies WHERE account_id = ?1 AND sender = ?2",
                        params![account_id, sender],
                        |row| row.get(0),
                    )
                    .optional()?;
                if last.is_some_and(|sent| now - sent < VACATION_INTERVAL_SECS) {
                    return Ok(false);
                }
                tx.execute(
                    "INSERT INTO vacation_replies (account_id, sender, sent_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT (account_id, sender) DO UPDATE SET sent_at = excluded.sent_at",
                    params![account_id, sender, now],
                )?;
                Ok(true)
            })
            .await?;
        Ok(due.then_some(vacation))
    }
}

fn load_identities(conn: &rusqlite::Connection, account_id: i64) -> Result<Vec<Identity>> {
    let mut stmt =
        conn.prepare(&format!("SELECT {IDENTITY_COLUMNS} FROM identities WHERE account_id = ?1 ORDER BY id"))?;
    let rows = stmt.query_map([account_id], identity_from_row)?;
    let mut list: Vec<Identity> = rows.collect::<Result<_, _>>()?;
    if !list.is_empty() {
        let context = SignatureContext::load(conn, account_id)?;
        for identity in &mut list {
            resolve_identity(&context, identity);
        }
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::store;
    use crate::{NewAccount, Role};

    #[tokio::test]
    async fn uploads_count_against_a_budget() {
        // security-audit-0.16.0 PROTOCOLS-7 / STORE-2: uploads were kept for a day and counted
        // nowhere, so one login could fill the disk with them, quota or not.
        let (store, _dir) = store().await;
        store.create_domain("example.org").await.unwrap();
        let account = store
            .create_account(NewAccount {
                address: "mini@example.org".into(),
                display_name: "Mini".into(),
                password: None,
                role: Role::User,
                quota_bytes: 1000,
                protocols: None,
            })
            .await
            .unwrap()
            .id;
        let first = store.upload(account, &[b'a'; 600], "text/plain").await.unwrap();
        assert!(matches!(store.upload(account, &[b'b'; 600], "text/plain").await, Err(StoreError::QuotaExceeded)));
        store.upload(account, &[b'a'; 600], "text/plain").await.expect("the same upload again takes no more room");
        store.upload(account, &[b'c'; 400], "text/plain").await.expect("what is left fits");

        // Uploads older than their lifetime no longer count, whether or not they were cleaned up.
        let key = first.as_str().to_owned();
        store
            .write(move |tx| {
                tx.execute(
                    "UPDATE uploads SET created_at = ?1 WHERE blob_hash = ?2",
                    params![now() - UPLOAD_LIFETIME_SECS - 1, key],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        store.upload(account, &[b'b'; 600], "text/plain").await.expect("the old upload made room");
    }

    #[tokio::test]
    async fn identities_uploads_and_vacation() {
        let (store, _dir) = store().await;
        store.create_domain("example.org").await.unwrap();
        let account = store
            .create_account(NewAccount {
                address: "mini@example.org".into(),
                display_name: "Mini".into(),
                password: None,
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap()
            .id;
        store.add_alias("hallo@example.org", "mini@example.org").await.unwrap();

        let identities = store.identities(account).await.unwrap();
        assert_eq!(
            identities.iter().map(|i| i.email.as_str()).collect::<Vec<_>>(),
            ["mini@example.org", "hallo@example.org"]
        );
        assert_eq!(store.identities(account).await.unwrap().len(), 2);
        assert!(matches!(
            store.create_identity(account, "X", "boss@bank.example").await,
            Err(StoreError::Rule { code: "forbiddenFrom", .. })
        ));
        let extra = store.create_identity(account, "Mini Shop", "mini+shop@example.org").await.unwrap();
        store
            .update_identity(
                account,
                extra,
                IdentityUpdate { text_signature: Some("Liebe Grüße".into()), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(store.identities(account).await.unwrap()[2].text_signature, "Liebe Grüße");
        store.destroy_identity(account, extra).await.unwrap();

        let hash = store.upload(account, b"attachment", "text/plain").await.unwrap();
        assert!(store.blob_accessible(account, &hash).await.unwrap());
        assert_eq!(store.upload_media_type(account, &hash).await.unwrap().as_deref(), Some("text/plain"));
        assert!(!store.blob_accessible(account + 1, &hash).await.unwrap());

        assert!(store.take_vacation_reply(account, "nyu@x.example").await.unwrap().is_none());
        store
            .set_vacation_response(
                account,
                VacationResponse { is_enabled: true, subject: Some("Weg".into()), ..Default::default() },
            )
            .await
            .unwrap();
        assert!(store.take_vacation_reply(account, "Nyu@x.example").await.unwrap().is_some());
        assert!(store.take_vacation_reply(account, "nyu@x.example").await.unwrap().is_none());
    }
}
