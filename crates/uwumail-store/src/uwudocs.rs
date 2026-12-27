//! A person's connection to where they file documents (UwUDocs, Paperless-ngx or Papra) and what went
//! there (docs/jmap-uwudocs.md). Sending itself is in `uwumail-smtp`.

use rusqlite::{OptionalExtension, params};

use crate::{BlobHash, Result, Store, now};

/// The service a connection leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FilingKind {
    #[default]
    UwuDocs,
    Paperless,
    Papra,
}

impl FilingKind {
    pub const ALL: [FilingKind; 3] = [FilingKind::UwuDocs, FilingKind::Paperless, FilingKind::Papra];

    pub fn as_str(self) -> &'static str {
        match self {
            FilingKind::UwuDocs => "uwudocs",
            FilingKind::Paperless => "paperless",
            FilingKind::Papra => "papra",
        }
    }

    pub fn parse(text: &str) -> Option<FilingKind> {
        FilingKind::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    /// Its name, as people read it.
    pub fn name(self) -> &'static str {
        match self {
            FilingKind::UwuDocs => "UwUDocs",
            FilingKind::Paperless => "Paperless-ngx",
            FilingKind::Papra => "Papra",
        }
    }
}

/// The connection, with the token opened.
#[derive(Clone, Default)]
pub struct UwuDocsLink {
    pub kind: FilingKind,
    pub url: String,
    /// UwUDocs' keys, hex, 32 bytes each; empty for the others.
    pub server_key: String,
    pub intake_key: String,
    /// Papra's organization.
    pub organization_id: Option<String>,
    pub token: String,
    pub last_error: Option<String>,
    pub last_sent_at: Option<i64>,
}

// The token stays out of logs.
impl std::fmt::Debug for UwuDocsLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UwuDocsLink").field("kind", &self.kind).field("url", &self.url).finish()
    }
}

impl Store {
    /// Whether people's Paperless-ngx or Papra may be in the local network. Off by default.
    pub fn filing_private_allowed(&self) -> bool {
        self.inner.filing_private_allowed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The admin's switch for it (`filing.allow_private`).
    pub fn set_filing_private_allowed(&self, allowed: bool) {
        self.inner.filing_private_allowed.store(allowed, std::sync::atomic::Ordering::Relaxed);
    }

    pub async fn uwudocs_link(&self, account_id: i64) -> Result<Option<UwuDocsLink>> {
        let row = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT kind, url, server_key, intake_key, organization_id, token_sealed, last_error, last_sent_at
                         FROM uwudocs_links WHERE account_id = ?1",
                        [account_id],
                        |row| {
                            Ok(UwuDocsLink {
                                kind: FilingKind::parse(&row.get::<_, String>(0)?).unwrap_or_default(),
                                url: row.get(1)?,
                                server_key: row.get(2)?,
                                intake_key: row.get(3)?,
                                organization_id: row.get(4)?,
                                token: row.get(5)?,
                                last_error: row.get(6)?,
                                last_sent_at: row.get(7)?,
                            })
                        },
                    )
                    .optional()?)
            })
            .await?;
        let Some(mut link) = row else {
            return Ok(None);
        };
        link.token = self.unseal_secret(&link.token).await?;
        Ok(Some(link))
    }

    /// Connects (again), in place of the connection there was.
    pub async fn connect_uwudocs(&self, account_id: i64, link: UwuDocsLink) -> Result<()> {
        let sealed = self.seal_secret(&link.token).await?;
        self.write(move |tx| {
            tx.execute(
                "INSERT INTO uwudocs_links (account_id, kind, url, server_key, intake_key, organization_id, token_sealed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (account_id) DO UPDATE SET url = excluded.url, server_key = excluded.server_key,
                     intake_key = excluded.intake_key, organization_id = excluded.organization_id,
                     token_sealed = excluded.token_sealed, last_error = NULL,
                     last_sent_at = CASE WHEN kind = excluded.kind THEN last_sent_at END, kind = excluded.kind",
                params![
                    account_id,
                    link.kind.as_str(),
                    link.url,
                    link.server_key,
                    link.intake_key,
                    link.organization_id,
                    sealed
                ],
            )?;
            Ok(())
        })
        .await
    }

    /// Changes the address of a connection to UwUDocs; false when there is none. The others' tokens
    /// would go to the new address as they are, so those are connected again instead.
    pub async fn update_uwudocs(&self, account_id: i64, url: String) -> Result<bool> {
        self.write(move |tx| {
            Ok(tx.execute(
                "UPDATE uwudocs_links SET url = ?2 WHERE account_id = ?1 AND kind = 'uwudocs'",
                params![account_id, url],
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

    /// Whether a part of a mail (`mail` for all of it) went to this service already.
    pub async fn uwudocs_sent(&self, email_id: i64, kind: FilingKind, part: &str) -> Result<bool> {
        let part = part.to_owned();
        self.read(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM uwudocs_sent WHERE email_id = ?1 AND kind = ?2 AND part = ?3)",
                params![email_id, kind.as_str(), part],
                |row| row.get(0),
            )?)
        })
        .await
    }

    /// What of the account's mails went to the connected service (to any while there is none), all or of
    /// the given mails: mail id, part (`mail` for all of it), the mail's message blob and when.
    pub async fn uwudocs_filed(
        &self,
        account_id: i64,
        email_ids: Option<Vec<i64>>,
    ) -> Result<Vec<(i64, String, BlobHash, i64)>> {
        let ids = email_ids.map(|ids| serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()));
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT s.email_id, s.part, e.blob_hash, max(s.sent_at)
                 FROM uwudocs_sent s JOIN emails e ON e.id = s.email_id
                 WHERE e.account_id = ?1 AND (?2 IS NULL OR s.email_id IN (SELECT value FROM json_each(?2)))
                     AND s.kind = coalesce((SELECT kind FROM uwudocs_links WHERE account_id = ?1), s.kind)
                 GROUP BY s.email_id, s.part ORDER BY s.email_id, s.part",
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
        kind: FilingKind,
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
                        "INSERT OR REPLACE INTO uwudocs_sent (email_id, kind, part, sent_at) VALUES (?1, ?2, ?3, ?4)",
                        params![email_id, kind.as_str(), part, at],
                    )?;
                    tx.execute(
                        "UPDATE uwudocs_links SET last_sent_at = ?2, last_error = NULL WHERE account_id = ?1 AND kind = ?3",
                        params![account_id, at, kind.as_str()],
                    )?;
                }
                Err(error) => {
                    tx.execute(
                        "UPDATE uwudocs_links SET last_error = ?2 WHERE account_id = ?1 AND kind = ?3",
                        params![account_id, error, kind.as_str()],
                    )?;
                }
            }
            Ok(())
        })
        .await
    }
}
