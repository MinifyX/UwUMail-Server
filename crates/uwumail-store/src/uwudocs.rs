//! A person's connection to their UwUDocs and what went there (docs/jmap-uwudocs.md). Sending
//! itself is in the `uwudocs-link` crate.

use rusqlite::{OptionalExtension, params};

use crate::{BlobHash, Result, Store, now};

/// The connection, with the intake token opened.
#[derive(Clone)]
pub struct UwuDocsLink {
    pub url: String,
    /// Hex, 32 bytes each.
    pub server_key: String,
    pub intake_key: String,
    pub token: String,
    pub auto_receipts: bool,
    pub last_error: Option<String>,
    pub last_sent_at: Option<i64>,
}

// The token stays out of logs.
impl std::fmt::Debug for UwuDocsLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UwuDocsLink").field("url", &self.url).field("auto_receipts", &self.auto_receipts).finish()
    }
}

impl Store {
    pub async fn uwudocs_link(&self, account_id: i64) -> Result<Option<UwuDocsLink>> {
        type Row = (String, String, String, String, bool, Option<String>, Option<i64>);
        let row: Option<Row> = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT url, server_key, intake_key, token_sealed, auto_receipts, last_error, last_sent_at
                         FROM uwudocs_links WHERE account_id = ?1",
                        [account_id],
                        |row| {
                            Ok((
                                row.get(0)?,
                                row.get(1)?,
                                row.get(2)?,
                                row.get(3)?,
                                row.get(4)?,
                                row.get(5)?,
                                row.get(6)?,
                            ))
                        },
                    )
                    .optional()?)
            })
            .await?;
        let Some((url, server_key, intake_key, sealed, auto_receipts, last_error, last_sent_at)) = row else {
            return Ok(None);
        };
        let token = self.unseal_secret(&sealed).await?;
        Ok(Some(UwuDocsLink { url, server_key, intake_key, token, auto_receipts, last_error, last_sent_at }))
    }

    /// Connects (again) from a pairing code; whether receipts go there by themselves is kept.
    pub async fn connect_uwudocs(
        &self,
        account_id: i64,
        url: String,
        server_key: String,
        intake_key: String,
        token: &str,
    ) -> Result<()> {
        let sealed = self.seal_secret(token).await?;
        self.write(move |tx| {
            tx.execute(
                "INSERT INTO uwudocs_links (account_id, url, server_key, intake_key, token_sealed)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (account_id) DO UPDATE SET url = excluded.url, server_key = excluded.server_key,
                     intake_key = excluded.intake_key, token_sealed = excluded.token_sealed, last_error = NULL",
                params![account_id, url, server_key, intake_key, sealed],
            )?;
            Ok(())
        })
        .await
    }

    /// Changes the address or the switch of a connection; false when there is none.
    pub async fn update_uwudocs(
        &self,
        account_id: i64,
        url: Option<String>,
        auto_receipts: Option<bool>,
    ) -> Result<bool> {
        self.write(move |tx| {
            Ok(tx.execute(
                "UPDATE uwudocs_links SET url = coalesce(?2, url), auto_receipts = coalesce(?3, auto_receipts)
                 WHERE account_id = ?1",
                params![account_id, url, auto_receipts],
            )? > 0)
        })
        .await
    }

    pub async fn disconnect_uwudocs(&self, account_id: i64) -> Result<()> {
        self.write(move |tx| {
            tx.execute("DELETE FROM uwudocs_links WHERE account_id = ?1", [account_id])?;
            Ok(())
        })
        .await
    }

    /// Whether a part of a mail (`mail` for all of it) went to UwUDocs already.
    pub async fn uwudocs_sent(&self, email_id: i64, part: &str) -> Result<bool> {
        let part = part.to_owned();
        self.read(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM uwudocs_sent WHERE email_id = ?1 AND part = ?2)",
                params![email_id, part],
                |row| row.get(0),
            )?)
        })
        .await
    }

    /// What of the account's mails went to UwUDocs, all or of the given mails: mail id, part (`mail`
    /// for all of it), the mail's message blob and when.
    pub async fn uwudocs_filed(
        &self,
        account_id: i64,
        email_ids: Option<Vec<i64>>,
    ) -> Result<Vec<(i64, String, BlobHash, i64)>> {
        let ids = email_ids.map(|ids| serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()));
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT s.email_id, s.part, e.blob_hash, s.sent_at FROM uwudocs_sent s JOIN emails e ON e.id = s.email_id
                 WHERE e.account_id = ?1 AND (?2 IS NULL OR s.email_id IN (SELECT value FROM json_each(?2)))
                 ORDER BY s.email_id, s.part",
            )?;
            let rows = stmt.query_map(params![account_id, ids], |row| {
                Ok((row.get(0)?, row.get(1)?, BlobHash(row.get(2)?), row.get(3)?))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    /// Notes how filing went: a part sent, or the error to show (`Err`).
    pub async fn note_uwudocs(
        &self,
        account_id: i64,
        email_id: i64,
        part: &str,
        result: std::result::Result<(), String>,
    ) -> Result<()> {
        let part = part.to_owned();
        self.write(move |tx| {
            let at = now();
            match result {
                Ok(()) => {
                    tx.execute(
                        "INSERT OR REPLACE INTO uwudocs_sent (email_id, part, sent_at) VALUES (?1, ?2, ?3)",
                        params![email_id, part, at],
                    )?;
                    tx.execute(
                        "UPDATE uwudocs_links SET last_sent_at = ?2, last_error = NULL WHERE account_id = ?1",
                        params![account_id, at],
                    )?;
                }
                Err(error) => {
                    tx.execute(
                        "UPDATE uwudocs_links SET last_error = ?2 WHERE account_id = ?1",
                        params![account_id, error],
                    )?;
                }
            }
            Ok(())
        })
        .await
    }

    /// The PDF documents a receipt keeps of a mail: their part and name.
    pub async fn receipt_documents_of_email(&self, email_id: i64) -> Result<Vec<(i64, Option<String>)>> {
        self.read(move |conn| {
            let mut stmt =
                conn.prepare("SELECT DISTINCT part, name FROM receipt_documents WHERE email_id = ?1 ORDER BY part")?;
            let rows = stmt.query_map([email_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }
}
