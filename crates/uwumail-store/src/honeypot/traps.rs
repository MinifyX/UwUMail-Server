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
/// Keys of one message looked up at most: far more than a catch adds, so filler links in front do
/// not push a listed one out.
const KEYS_PER_MATCH: usize = 200;
/// Times one sending network teaches the spam filter through a trap per day.
const LEARN_PER_NETWORK_DAY: i64 = 3;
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

/// Whether anybody here has an address at `domain` in an address book or has written to one.
fn known_domain(conn: &Connection, domain: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM contact_emails WHERE substr(email, -length(?1) - 1) = '@' || ?1)
             OR EXISTS (SELECT 1 FROM sent_recipients WHERE substr(address, -length(?1) - 1) = '@' || ?1)",
        [domain.to_lowercase()],
        |row| row.get(0),
    )
}

fn usable(keys: Vec<TrapKey>, max: usize) -> Vec<TrapKey> {
    let mut usable: Vec<TrapKey> = Vec::new();
    for key in keys {
        if usable.len() < max
            && TRAP_KINDS.contains(&key.kind)
            && !key.value.is_empty()
            && key.value.len() <= VALUE_MAX
            && !usable.contains(&key)
        {
            usable.push(key);
        }
    }
    usable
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
    /// Notes what `traps` caught in one message from `network` (the sending /24 or /64, empty when
    /// unknown) at `at`. Returns whether to learn the message as spam: false, and nothing noted, when
    /// one of `senders` (only a `From` its domain signed for: the rest is anybody's to forge) is
    /// somebody's contact or correspondent; false too once `network` taught the filter a few times
    /// today.
    pub async fn note_trap_catch(
        &self,
        traps: Vec<String>,
        senders: Vec<String>,
        keys: Vec<TrapKey>,
        network: String,
        at: i64,
    ) -> Result<bool> {
        let keys = usable(keys, KEYS_PER_CATCH);
        self.write(move |tx| {
            if known(tx, &senders)? {
                return Ok(false);
            }
            for trap in &traps {
                tx.execute(
                    "INSERT INTO trap_catches (trap, hits, last_at) VALUES (lower(?1), 1, ?2)
                     ON CONFLICT (trap) DO UPDATE SET hits = hits + 1, last_at = excluded.last_at",
                    params![trap, at],
                )?;
            }
            let trap = traps.first().map(|trap| trap.to_lowercase()).unwrap_or_default();
            let day = at.div_euclid(86_400);
            for key in keys {
                // Somebody here knows people at this domain: a trap signed up there must not list it.
                if key.kind == "domain" && known_domain(tx, &key.value)? {
                    continue;
                }
                tx.execute(
                    "INSERT INTO trap_blocks (kind, value, trap, hits, since, until) VALUES (?1, ?2, ?3, 1, ?4, ?5)
                     ON CONFLICT (kind, value) DO UPDATE SET hits = hits + 1, trap = excluded.trap,
                         until = max(until, excluded.until)",
                    params![key.kind, key.value, trap, at, at + TRAP_BLOCK_SECS],
                )?;
                if !network.is_empty() {
                    // Two rows are all trap_listed needs; a sender domain counts once per day, so a
                    // shop's sign-up mails from two pool networks on one day do not list it.
                    tx.execute(
                        "INSERT OR IGNORE INTO trap_block_sources (kind, value, network, day)
                         SELECT ?1, ?2, ?3, ?4
                         WHERE (SELECT count(*) FROM trap_block_sources WHERE kind = ?1 AND value = ?2) < 2
                           AND NOT (?1 = 'domain' AND EXISTS (SELECT 1 FROM trap_block_sources
                                    WHERE kind = ?1 AND value = ?2 AND day = ?4))",
                        params![key.kind, key.value, network, day],
                    )?;
                }
            }
            let count: i64 = tx.query_row(
                "INSERT INTO trap_learned (network, day, count) VALUES (?1, ?2, 1)
                 ON CONFLICT (network) DO UPDATE SET
                     count = CASE WHEN day = excluded.day THEN count + 1 ELSE 1 END, day = excluded.day
                 RETURNING count",
                params![network, day],
                |row| row.get(0),
            )?;
            Ok(count <= LEARN_PER_NETWORK_DAY)
        })
        .await
    }

    /// The first of `keys` a trap caught and that has not run out at `at`; nothing for a sender
    /// somebody here knows.
    pub async fn trap_listed(&self, senders: Vec<String>, keys: Vec<TrapKey>, at: i64) -> Result<Option<TrapKey>> {
        let keys = usable(keys, KEYS_PER_MATCH);
        if keys.is_empty() {
            return Ok(None);
        }
        self.read(move |conn| {
            let mut found = None;
            for key in keys {
                let listed = conn
                    .query_row(
                        // Links, texts and signed sender domains anybody can put into a mail or a
                        // sign-up form: they only count once two different networks were caught.
                        "SELECT 1 FROM trap_blocks b WHERE kind = ?1 AND value = ?2 AND until > ?3
                           AND (kind NOT IN ('link', 'digest', 'domain')
                                OR (SELECT count(*) FROM trap_block_sources s
                                    WHERE s.kind = b.kind AND s.value = b.value) >= 2)",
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
            tx.execute("DELETE FROM trap_block_sources WHERE kind = ?1 AND value = ?2", params![kind, value])?;
            Ok(tx.execute("DELETE FROM trap_blocks WHERE kind = ?1 AND value = ?2", params![kind, value])? > 0)
        })
        .await
    }

    /// Drops entries that ran out.
    pub async fn prune_trap_blocks(&self) -> Result<usize> {
        let at = crate::now();
        self.write(move |tx| {
            let pruned = tx.execute("DELETE FROM trap_blocks WHERE until <= ?1", [at])?;
            tx.execute(
                "DELETE FROM trap_block_sources WHERE NOT EXISTS (SELECT 1 FROM trap_blocks b
                     WHERE b.kind = trap_block_sources.kind AND b.value = trap_block_sources.value)",
                [],
            )?;
            tx.execute("DELETE FROM trap_learned WHERE day < ?1", [at.div_euclid(86_400)])?;
            Ok(pruned)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(kind: &'static str, value: &str) -> TrapKey {
        TrapKey { kind, value: value.into() }
    }

    fn traps() -> Vec<String> {
        vec!["trap@example.org".to_owned()]
    }

    fn net(n: u8) -> String {
        format!("203.0.113.{n}/32")
    }

    #[tokio::test]
    async fn a_catch_blocks_for_thirty_days_and_never_a_known_sender() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let at = 1_000_000;
        let spammer = vec!["bulk@spam.test".to_owned()];
        let keys = vec![key("network", "203.0.113.0/24"), key("address", "bulk@spam.test")];
        assert!(store.note_trap_catch(traps(), spammer.clone(), keys.clone(), net(1), at).await.unwrap());

        let listed = store.trap_listed(vec![], vec![key("address", "bulk@spam.test")], at + 60).await.unwrap();
        assert_eq!(listed, Some(key("address", "bulk@spam.test")));
        assert_eq!(store.trap_listed(vec![], keys.clone(), at + TRAP_BLOCK_SECS).await.unwrap(), None, "runs out");

        // A second catch later starts the 30 days over.
        store.note_trap_catch(traps(), spammer, keys.clone(), net(1), at + 86_400).await.unwrap();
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
        assert!(!store.note_trap_catch(traps(), vec![friend.clone()], keys.clone(), net(1), at).await.unwrap());
        assert_eq!(store.trap_listed(vec![friend], keys.clone(), at + 60).await.unwrap(), None);

        assert!(store.delete_trap_block("address", "bulk@spam.test").await.unwrap());
        assert_eq!(store.trap_listed(vec![], vec![key("address", "bulk@spam.test")], at + 60).await.unwrap(), None);
        assert!(store.delete_trap_block("nonsense", "x").await.is_err());
    }

    #[tokio::test]
    async fn links_digests_and_domains_need_catches_from_two_networks() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let at = 1_000_000;
        let shared = vec![key("link", "shop.example.com"), key("digest", "abc"), key("domain", "shop.example.com")];
        // One message to two traps, then a second one from the same network: still one source.
        let two = vec!["trap@example.org".to_owned(), "trap2@example.org".to_owned()];
        store.note_trap_catch(two, vec![], shared.clone(), net(1), at).await.unwrap();
        store.note_trap_catch(traps(), vec![], shared.clone(), net(1), at + 1).await.unwrap();
        for one in &shared {
            assert_eq!(store.trap_listed(vec![], vec![one.clone()], at + 60).await.unwrap(), None, "{one:?}");
        }
        assert_eq!(store.trap_catches().await.unwrap().len(), 2, "each trap still counts its catch");

        store.note_trap_catch(traps(), vec![], shared.clone(), net(2), at + 2).await.unwrap();
        store.note_trap_catch(traps(), vec![], shared.clone(), net(3), at + 3).await.unwrap();
        for one in &shared[..2] {
            assert!(store.trap_listed(vec![], vec![one.clone()], at + 60).await.unwrap().is_some(), "{one:?}");
        }
        // A shop's mails from its pool's networks on one day: the domain also needs a second day.
        let domain = vec![shared[2].clone()];
        assert_eq!(store.trap_listed(vec![], domain.clone(), at + 60).await.unwrap(), None);
        store.note_trap_catch(traps(), vec![], domain.clone(), net(2), at + 86_400).await.unwrap();
        assert!(store.trap_listed(vec![], domain.clone(), at + 86_400).await.unwrap().is_some());
        // Only two sources are kept per entry, however many networks send.
        let sources: i64 = store
            .read(|conn| Ok(conn.query_row("SELECT count(*) FROM trap_block_sources", [], |row| row.get(0))?))
            .await
            .unwrap();
        assert_eq!(sources, 6);
        // Filler links in front do not push a listed key out of the lookup.
        let mut filler: Vec<TrapKey> = (0..50).map(|n| key("link", &format!("filler{n}.example.net"))).collect();
        filler.push(key("digest", "abc"));
        assert_eq!(store.trap_listed(vec![], filler, at + 60).await.unwrap(), Some(key("digest", "abc")));
    }

    #[tokio::test]
    async fn a_domain_somebody_here_writes_to_is_never_listed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let at = 1_000_000;
        store.write(move |tx| Ok(note_sent(tx, &["Orders@Shop.example.com".to_owned()], at)?)).await.unwrap();
        let shop = vec![key("domain", "shop.example.com")];
        store.note_trap_catch(traps(), vec![], shop.clone(), net(1), at).await.unwrap();
        store.note_trap_catch(traps(), vec![], shop.clone(), net(2), at + 86_400).await.unwrap();
        assert_eq!(store.trap_listed(vec![], shop, at + 86_400).await.unwrap(), None);
        assert!(store.trap_blocks(at).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_network_teaches_the_filter_a_few_times_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let at = 1_000_000;
        let learned = |at| store.note_trap_catch(traps(), vec![], vec![], net(1), at);
        for n in 0..LEARN_PER_NETWORK_DAY {
            assert!(learned(at + n).await.unwrap());
        }
        assert!(!learned(at + 10).await.unwrap());
        assert!(store.note_trap_catch(traps(), vec![], vec![], net(2), at).await.unwrap(), "another network");
        assert!(learned(at + 86_400).await.unwrap(), "the next day");
    }
}
