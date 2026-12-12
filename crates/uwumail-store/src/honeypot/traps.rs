//! What spam traps caught (docs/honeypot.md, part A): a block list with expiry, filled by every
//! catch and read by the spam filter. Senders somebody here knows are never put on it, and never
//! matched against it.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;

use crate::{Result, Store, StoreError};

/// How long one catch keeps an entry; every new catch starts it over.
pub const TRAP_BLOCK_SECS: i64 = 30 * 86_400;
/// Entries one catch adds at most, links included: a message with a thousand links adds a few.
const KEYS_PER_CATCH: usize = 12;
const VALUE_MAX: usize = 200;

pub const TRAP_KINDS: [&str; 5] = ["network", "domain", "address", "link", "digest"];

/// One thing a trap caught.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrapKey {
    pub kind: &'static str,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrapBlock {
    pub kind: String,
    pub value: String,
    pub trap: String,
    pub hits: i64,
    pub since: i64,
    pub until: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrapCatches {
    pub trap: String,
    pub hits: i64,
    pub last_at: i64,
}

/// Whether anybody here has `address` in an address book or has written to it.
fn known(conn: &Connection, senders: &[String]) -> rusqlite::Result<bool> {
    for sender in senders {
        let sender = sender.trim().to_lowercase();
        if sender.is_empty() {
            continue;
        }
        let known: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM contact_emails WHERE email = ?1)
                 OR EXISTS (SELECT 1 FROM sent_recipients WHERE address = ?1)",
            [&sender],
            |row| row.get(0),
        )?;
        if known {
            return Ok(true);
        }
    }
    Ok(false)
}

fn usable(keys: Vec<TrapKey>) -> Vec<TrapKey> {
    let mut keys: Vec<TrapKey> = keys
        .into_iter()
        .filter(|key| TRAP_KINDS.contains(&key.kind) && !key.value.is_empty() && key.value.len() <= VALUE_MAX)
        .collect();
    keys.dedup();
    keys.truncate(KEYS_PER_CATCH);
    keys
}

pub(crate) fn note_sent(tx: &Transaction<'_>, addresses: &[String], at: i64) -> rusqlite::Result<()> {
    for address in addresses {
        tx.execute(
            "INSERT INTO sent_recipients (address, last_at) VALUES (lower(?1), ?2)
             ON CONFLICT (address) DO UPDATE SET last_at = excluded.last_at",
            params![address, at],
        )?;
    }
    Ok(())
}

impl Store {
    /// Notes what `trap` caught at `at`. Returns false, and notes nothing, when one of `senders`
    /// (only a `From` its domain signed for: the rest is anybody's to forge) is somebody's contact
    /// or correspondent: then the message is not learned from either.
    pub async fn note_trap_catch(&self, trap: &str, senders: Vec<String>, keys: Vec<TrapKey>, at: i64) -> Result<bool> {
        let (trap, keys) = (trap.to_lowercase(), usable(keys));
        self.write(move |tx| {
            if known(tx, &senders)? {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO trap_catches (trap, hits, last_at) VALUES (?1, 1, ?2)
                 ON CONFLICT (trap) DO UPDATE SET hits = hits + 1, last_at = excluded.last_at",
                params![trap, at],
            )?;
            for key in keys {
                tx.execute(
                    "INSERT INTO trap_blocks (kind, value, trap, hits, since, until) VALUES (?1, ?2, ?3, 1, ?4, ?5)
                     ON CONFLICT (kind, value) DO UPDATE SET hits = hits + 1, trap = excluded.trap,
                         until = max(until, excluded.until)",
                    params![key.kind, key.value, trap, at, at + TRAP_BLOCK_SECS],
                )?;
            }
            Ok(true)
        })
        .await
    }

    /// The first of `keys` a trap caught and that has not run out at `at`; nothing for a sender
    /// somebody here knows.
    pub async fn trap_listed(&self, senders: Vec<String>, keys: Vec<TrapKey>, at: i64) -> Result<Option<TrapKey>> {
        let keys = usable(keys);
        if keys.is_empty() {
            return Ok(None);
        }
        self.read(move |conn| {
            let mut found = None;
            for key in keys {
                let listed = conn
                    .query_row(
                        // Links and texts anybody can paste into one mail: only a repeat catch counts.
                        "SELECT 1 FROM trap_blocks WHERE kind = ?1 AND value = ?2 AND until > ?3
                           AND (hits >= 2 OR kind NOT IN ('link', 'digest'))",
                        params![key.kind, key.value, at],
                        |_| Ok(()),
                    )
                    .optional()?;
                if listed.is_some() {
                    found = Some(key);
                    break;
                }
            }
            if found.is_some() && known(conn, &senders)? {
                return Ok(None);
            }
            Ok(found)
        })
        .await
    }

    /// The entries that have not run out at `at`, newest first.
    pub async fn trap_blocks(&self, at: i64) -> Result<Vec<TrapBlock>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT kind, value, trap, hits, since, until FROM trap_blocks WHERE until > ?1
                 ORDER BY until DESC LIMIT 1000",
            )?;
            let rows = stmt.query_map([at], |row| {
                Ok(TrapBlock {
                    kind: row.get(0)?,
                    value: row.get(1)?,
                    trap: row.get(2)?,
                    hits: row.get(3)?,
                    since: row.get(4)?,
                    until: row.get(5)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    pub async fn trap_catches(&self) -> Result<Vec<TrapCatches>> {
        self.read(|conn| {
            let mut stmt = conn.prepare("SELECT trap, hits, last_at FROM trap_catches ORDER BY trap")?;
            let rows = stmt
                .query_map([], |row| Ok(TrapCatches { trap: row.get(0)?, hits: row.get(1)?, last_at: row.get(2)? }))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    pub async fn delete_trap_block(&self, kind: &str, value: &str) -> Result<bool> {
        if !TRAP_KINDS.contains(&kind) {
            return Err(StoreError::Invalid("unknown kind".into()));
        }
        let (kind, value) = (kind.to_owned(), value.to_owned());
        self.write(move |tx| {
            Ok(tx.execute("DELETE FROM trap_blocks WHERE kind = ?1 AND value = ?2", params![kind, value])? > 0)
        })
        .await
    }

    /// Drops entries that ran out.
    pub async fn prune_trap_blocks(&self) -> Result<usize> {
        let at = crate::now();
        self.write(move |tx| Ok(tx.execute("DELETE FROM trap_blocks WHERE until <= ?1", [at])?)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(kind: &'static str, value: &str) -> TrapKey {
        TrapKey { kind, value: value.into() }
    }

    #[tokio::test]
    async fn a_catch_blocks_for_thirty_days_and_never_a_known_sender() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let at = 1_000_000;
        let spammer = vec!["bulk@spam.test".to_owned()];
        let keys = vec![key("network", "203.0.113.0/24"), key("domain", "spam.test")];
        assert!(store.note_trap_catch("trap@example.org", spammer.clone(), keys.clone(), at).await.unwrap());

        let listed = store.trap_listed(vec![], vec![key("domain", "spam.test")], at + 60).await.unwrap();
        assert_eq!(listed, Some(key("domain", "spam.test")));
        assert_eq!(store.trap_listed(vec![], keys.clone(), at + TRAP_BLOCK_SECS).await.unwrap(), None, "runs out");

        // A second catch later starts the 30 days over.
        store.note_trap_catch("trap@example.org", spammer, keys.clone(), at + 86_400).await.unwrap();
        assert!(store.trap_listed(vec![], keys.clone(), at + TRAP_BLOCK_SECS).await.unwrap().is_some());
        let blocks = store.trap_blocks(at).await.unwrap();
        assert_eq!(blocks.len(), 2);
        assert!(blocks.iter().all(|block| block.hits == 2));
        assert_eq!(store.trap_catches().await.unwrap()[0].hits, 2);

        // Somebody here wrote to this address: never noted, never matched.
        let friend = "friend@spam.test".to_owned();
        store
            .write({
                let friend = friend.clone();
                move |tx| Ok(note_sent(tx, &[friend], at)?)
            })
            .await
            .unwrap();
        assert!(!store.note_trap_catch("trap@example.org", vec![friend.clone()], keys.clone(), at).await.unwrap());
        assert_eq!(store.trap_listed(vec![friend], keys.clone(), at + 60).await.unwrap(), None);

        assert!(store.delete_trap_block("domain", "spam.test").await.unwrap());
        assert_eq!(store.trap_listed(vec![], vec![key("domain", "spam.test")], at + 60).await.unwrap(), None);
        assert!(store.delete_trap_block("nonsense", "x").await.is_err());
    }
}
