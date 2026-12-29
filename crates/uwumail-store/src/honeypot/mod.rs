//! The login honeypot (docs/honeypot.md): decoy logins and bait credentials lead into a fake
//! mailbox kept in a store of its own under `<data>/honeypot/`.
//!
//! The main store keeps what the admin set up and what happened (`honeypot_*` tables). The fake
//! store is a whole [`Store`] of its own, with its own database, blobs and login limiter: nothing in
//! it can name a real account, mailbox or blob. Its only way back is a [`Weak`] to the main store,
//! used to check a login (one hash) and to write the log.

mod content;
mod password_class;
mod traps;

pub(crate) use traps::note_sent;
pub use traps::{TRAP_BLOCK_SECS, TRAP_KINDS, TrapBlock, TrapCatches, TrapKey};

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, RwLock, Weak};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::db::{next_modseq, record_change};
use crate::directory::login_key;
use crate::{
    Account, CalendarEventWrite, ContactCardWrite, DavKind, IngestRequest, Inner, MailboxRole, MailboxTarget,
    NewAccount, NewDavCollection, Result, Role, Store, StoreError, now,
};

/// The mail protocols that lead into the fake mailbox; the webmail goes through [`Store::honeypot_web_login`].
/// ManageSieve turns decoys away.
pub(crate) const PROTOCOLS: [&str; 4] = ["imap", "smtp", "jmap", "dav"];
/// How long a network that logged in to the honeypot stays away from real accounts.
pub const HONEYPOT_BLOCK_SECS: i64 = 30 * 86_400;
const MAX_TRAPS: i64 = 50;
/// What a fake account may hold; IMAP and SMTP take no bigger message from a decoy either.
pub const HONEYPOT_QUOTA_BYTES: i64 = 10 * 1024 * 1024;
const QUOTA_BYTES: i64 = HONEYPOT_QUOTA_BYTES;
const EVENTS_PER_NETWORK_HOUR: i64 = 300;
/// Log lines an IPv6 /48 gets an hour, all its /64s together.
const EVENTS_PER_WIDE_NETWORK_HOUR: i64 = 1_000;
/// Networks the log counts in memory per hour; past that, new networks are not logged until the hour turns.
const LOG_NETWORKS_COUNTED: usize = 100_000;
const EVENTS_KEPT: i64 = 50_000;
/// The newest mails a decoy tried to send are kept, each up to [`MAIL_KEPT_BYTES`]: 32 MB at most.
const MAILS_KEPT: i64 = 500;
/// Of these at most so many from one network, so no single one pushes out what others tried.
const MAILS_KEPT_PER_NETWORK: i64 = 50;
/// Sends have their own share of log lines: other lines do not use it up, and it is small enough
/// that a network or an IPv6 /48 cannot replace all kept mails within an hour.
const SENDS_PER_NETWORK_HOUR: i64 = 50;
const SENDS_PER_WIDE_NETWORK_HOUR: i64 = 100;
const MAIL_KEPT_BYTES: usize = 64 * 1024;
const MAIL_RECIPIENTS_KEPT: usize = 100;
/// How long the log and expired blocks are kept (docs/honeypot.md).
pub const HONEYPOT_RETENTION_SECS: i64 = 90 * 86_400;
/// At most this many blocks in the admin overview.
const BLOCKS_LISTED: i64 = 500;
const TEXT_MAX: usize = 300;
/// JMAP and DAV logins from one network are logged once in this time.
const LOGIN_LOG_SECS: i64 = 15 * 60;
/// The admin alert stays on this long after the last activity. Bots come by every few hours, and a
/// shorter time made each visit a mail of its own.
const ALERT_SECS: i64 = 86_400;
const SESSIONS_PER_NETWORK: usize = 5;
const SESSIONS_TOTAL: usize = 50;
const WEB_SESSIONS_PER_NETWORK: usize = 20;
const WEB_SESSIONS_TOTAL: usize = 200;
const WEB_SESSION_SECS: i64 = 86_400;
/// How many (network, login, protocol) triples the login dedupe remembers.
const LOGINS_REMEMBERED: usize = 10_000;
pub const HONEYPOT_LANGUAGES: [&str; 2] = ["de", "en"];

/// Log lines per (network, whether it is the narrow key, whether they are sends) in the current hour.
type LogCounts = HashMap<(IpAddr, bool, bool), i64>;

/// The honeypot's part of a store.
#[derive(Default)]
pub(crate) struct State {
    /// The fake store, opened at the first honeypot login (main store only).
    decoy: tokio::sync::OnceCell<Store>,
    sessions: Arc<Mutex<HashMap<IpAddr, usize>>>,
    /// Blocked networks and until when (main store only).
    blocks: RwLock<HashMap<IpAddr, i64>>,
    /// The host bait links point to; empty means the decoy's own domain.
    host: RwLock<String>,
    /// One fake mailbox filled at a time, so two logins at once do not both fill it.
    seeding: tokio::sync::Mutex<()>,
    /// Webmail sessions into the fake store: token, network and until when (main store only).
    web_sessions: Mutex<HashMap<String, (IpAddr, i64)>>,
    /// When a network last logged in to a trap over a protocol that logs in on every request.
    logins: Mutex<HashMap<(IpAddr, String, String), i64>>,
    /// Log lines this hour per network (`/64` or IPv4, `true`) and IPv6 `/48` (`false`), so a
    /// network past its cap costs no write (main store only).
    logged: Mutex<(i64, LogCounts)>,
    /// Set in the fake store only: the store it belongs to.
    pub(crate) main: Option<Weak<Inner>>,
}

/// What a portal login did with the honeypot.
#[derive(Debug)]
pub enum HoneypotWebLogin {
    /// The login names no trap: check it as usual.
    NoTrap,
    /// A trap, but the password does not fit or too many sessions are open: a wrong password.
    Refused,
    /// A session in the fake store; its cookie works nowhere else.
    Session { account: Account, token: String, csrf_token: String },
}

impl State {
    pub(crate) fn decoy_of(main: Weak<Inner>) -> State {
        State { main: Some(main), ..State::default() }
    }
}

/// What a honeypot login matched.
#[derive(Debug, Clone)]
pub(crate) struct Trap {
    login: String,
    /// The bait's password hash; `None` for a decoy, where any password goes.
    hash: Option<String>,
    language: String,
    seed: i64,
}

/// A login that went into the fake mailbox: work on `store` as `account`, and keep `session` for
/// as long as the connection lasts.
#[derive(Clone)]
pub struct Decoy {
    pub store: Store,
    pub account: Account,
    pub session: Arc<HoneypotSession>,
}

impl std::fmt::Debug for Decoy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoy").field("account", &self.account.login).finish_non_exhaustive()
    }
}

/// One open connection to the fake mailbox; dropping it frees the slot.
pub struct HoneypotSession {
    sessions: Arc<Mutex<HashMap<IpAddr, usize>>>,
    network: IpAddr,
}

impl std::fmt::Debug for HoneypotSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HoneypotSession").field("network", &self.network).finish()
    }
}

impl Drop for HoneypotSession {
    fn drop(&mut self) {
        let mut sessions = self.sessions.lock().expect("honeypot sessions poisoned");
        if let Some(count) = sessions.get_mut(&self.network) {
            *count -= 1;
            if *count == 0 {
                sessions.remove(&self.network);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HoneypotTrap {
    pub login: String,
    pub language: String,
    pub created_at: i64,
    /// A real account or address has this name (from before traps were dropped with it): the
    /// trap does nothing.
    pub hidden: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HoneypotEvent {
    pub id: i64,
    pub at: i64,
    pub ip: String,
    pub login: String,
    pub protocol: String,
    pub client: String,
    pub kind: String,
    pub detail: String,
    /// The mail of this line is kept: [`Store::honeypot_mail`].
    pub mail: bool,
}

/// A mail someone tried to send through a decoy, as text to look at.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HoneypotMail {
    /// The first [`MAIL_RECIPIENTS_KEPT`] of `recipient_count`.
    pub recipients: Vec<String>,
    pub recipient_count: i64,
    /// Bytes of the whole message.
    pub size: i64,
    /// Only the beginning was kept.
    pub cut: bool,
    pub from: String,
    pub subject: String,
    pub text: String,
    pub raw: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HoneypotBlock {
    pub network: String,
    pub ip: String,
    pub login: String,
    pub since: i64,
    pub until: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HoneypotAlert {
    pub events: i64,
    pub last_at: i64,
    pub last_ip: String,
    /// Somebody logged in with a bait's password, so wherever it was left lying has been read.
    pub bait: bool,
}

/// Cuts `text` to [`TEXT_MAX`] characters without control, direction-changing or invisible characters, so
/// whatever an attacker typed shows as the text it is.
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| harmless(*c)).take(TEXT_MAX).collect()
}

/// The same for a whole mail: uncut, with its lines and tabs.
fn clean_lines(text: &str) -> String {
    text.chars().filter(|c| matches!(c, '\n' | '\t') || harmless(*c)).collect()
}

fn harmless(c: char) -> bool {
    !c.is_control()
        && !matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

fn network_of(ip: &str) -> Option<IpAddr> {
    address_of(ip).map(crate::limiter::key)
}

/// The address in `ip`: IMAP, SMTP and ManageSieve hand over the peer with its port.
fn address_of(ip: &str) -> Option<IpAddr> {
    ip.parse::<IpAddr>().ok().or_else(|| ip.parse::<std::net::SocketAddr>().ok().map(|peer| peer.ip()))
}

/// The beginning of a message file of the fake store, and its full size.
async fn kept_part(decoy: &Store, blob: &str) -> Result<(Vec<u8>, usize)> {
    let blob = crate::BlobHash::parse(blob)?;
    let raw = decoy.blob_prefix(&blob, MAIL_KEPT_BYTES).await?;
    let size = decoy.blob_size(&blob).await?.map_or(raw.len(), |size| size as usize);
    Ok((raw, size))
}

/// Whether `login` is a real account or an address of ours: then it is never a trap.
fn taken(conn: &Connection, login: &str) -> Result<bool> {
    if conn
        .query_row("SELECT EXISTS (SELECT 1 FROM accounts WHERE login = ?1)", [login], |row| row.get::<_, bool>(0))?
    {
        return Ok(true);
    }
    let Some((local, domain)) = login.rsplit_once('@') else {
        return Ok(false);
    };
    let domain_id: Option<i64> =
        conn.query_row("SELECT id FROM domains WHERE name = ?1", [domain], |row| row.get(0)).optional()?;
    match domain_id {
        Some(id) => crate::forward_addresses::address_in_use(conn, local, id),
        None => Ok(false),
    }
}

/// Drops the decoy or bait named `login`: a real account or address takes the name now, and the
/// trap must not come back when that one is deleted later.
pub(crate) fn forget_trap(conn: &Connection, login: &str) -> Result<()> {
    conn.execute("DELETE FROM honeypot_decoys WHERE login = ?1", [login])?;
    conn.execute("DELETE FROM honeypot_baits WHERE login = ?1", [login])?;
    Ok(())
}

fn is_trap(conn: &Connection, login: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM honeypot_decoys WHERE login = ?1)
             OR EXISTS (SELECT 1 FROM honeypot_baits WHERE login = ?1)",
        [login],
        |row| row.get(0),
    )?)
}

fn random_password() -> String {
    const CHARS: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    crate::random_bytes::<16>().iter().map(|b| CHARS[*b as usize % CHARS.len()] as char).collect()
}

impl Store {
    /// The store the honeypot's log and settings live in: the main store, also when asked from
    /// the fake one.
    fn honeypot_home(&self) -> Store {
        self.inner
            .honeypot
            .main
            .as_ref()
            .and_then(Weak::upgrade)
            .map(|inner| Store { inner })
            .unwrap_or_else(|| self.clone())
    }

    /// Whether this is the fake store of the honeypot.
    pub fn is_honeypot(&self) -> bool {
        self.inner.honeypot.main.is_some()
    }

    /// The fake store, opened on first use.
    pub async fn honeypot_store(&self) -> Result<Store> {
        let home = self.honeypot_home();
        let decoy = home.inner.honeypot.decoy.get_or_try_init(|| Store::open_decoy(&home)).await?;
        Ok(decoy.clone())
    }

    /// The trap `login` names, without hashing anything. A login that is (by now) a real account
    /// or an address of ours is never one.
    pub(crate) async fn honeypot_trap(&self, login: &str) -> Result<Option<Trap>> {
        let Ok(login) = login_key(login) else {
            return Ok(None);
        };
        self.honeypot_home()
            .read(move |conn| {
                let found = conn
                    .query_row(
                        "SELECT NULL, language, seed FROM honeypot_decoys WHERE login = ?1
                         UNION ALL SELECT password_hash, language, seed FROM honeypot_baits WHERE login = ?1
                         LIMIT 1",
                        [&login],
                        |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)),
                    )
                    .optional()?;
                let Some((hash, language, seed)) = found else {
                    return Ok(None);
                };
                if taken(conn, &login)? {
                    return Ok(None);
                }
                Ok(Some(Trap { login, hash, language, seed }))
            })
            .await
    }

    /// Whether `login` leads into the honeypot. Hashes nothing: for the HTTP switch in front of
    /// JMAP and DAV.
    pub async fn is_honeypot_login(&self, login: &str) -> Result<bool> {
        Ok(self.honeypot_trap(login).await?.is_some())
    }

    /// Hashes against nothing, for a trap's login that is refused without springing it: a quicker
    /// answer than to any other wrong password would give the trap away.
    pub async fn honeypot_refuse(&self) {
        let _ = self.verify_password("", None).await;
    }

    /// Checks the password of a trap (exactly one hash, as for any other login). When it fits,
    /// blocks the network for real accounts, logs the login and hands out the fake account. Of the
    /// password only its class is logged ([`password_class`]).
    pub(crate) async fn honeypot_grant(
        &self,
        trap: Trap,
        password: &str,
        protocol: &str,
        ip: &str,
        client: &str,
    ) -> Result<Option<(Store, Account)>> {
        let home = self.honeypot_home();
        let fits = match &trap.hash {
            None => {
                home.verify_password(password, None).await?;
                true
            }
            Some(hash) => home.verify_password(password, Some(hash.clone())).await?,
        };
        if !fits {
            let class = home.password_class(password, &trap.login).await?;
            home.honeypot_log(ip, &trap.login, protocol, client, "loginFailed", class).await?;
            return Ok(None);
        }
        if home.first_login_lately(ip, &trap.login, protocol) {
            home.honeypot_block(ip, &trap.login).await?;
            let class = match trap.hash {
                Some(_) => "bait",
                None => home.password_class(password, &trap.login).await?,
            };
            home.honeypot_log(ip, &trap.login, protocol, client, "login", class).await?;
        }
        let decoy = home.honeypot_store().await?;
        let account = home.decoy_account(&decoy, &trap).await?;
        Ok(Some((decoy, account)))
    }

    async fn password_class(&self, password: &str, login: &str) -> Result<&'static str> {
        let domains = self
            .read(|conn| {
                let mut stmt = conn.prepare("SELECT name FROM domains")?;
                let names = stmt.query_map([], |row| row.get(0))?;
                Ok(names.collect::<rusqlite::Result<Vec<String>>>()?)
            })
            .await?;
        Ok(password_class::class_of(password, login, &domains))
    }

    /// Whether there is a decoy or a bait at all.
    pub async fn has_honeypot_traps(&self) -> Result<bool> {
        self.read(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM honeypot_decoys) OR EXISTS (SELECT 1 FROM honeypot_baits)",
                [],
                |row| row.get(0),
            )?)
        })
        .await
    }

    /// JMAP and DAV send the password with every request; only the first login of a while is
    /// logged (and refreshes the block), not each request. IMAP and SMTP log every connection.
    fn first_login_lately(&self, ip: &str, login: &str, protocol: &str) -> bool {
        if !matches!(protocol, "jmap" | "dav") {
            return true;
        }
        let Some(network) = network_of(ip) else {
            return true;
        };
        let at = now();
        let mut logins = self.inner.honeypot.logins.lock().expect("honeypot logins poisoned");
        if logins.len() >= LOGINS_REMEMBERED {
            logins.retain(|_, last| *last > at - LOGIN_LOG_SECS);
            if logins.len() >= LOGINS_REMEMBERED {
                logins.clear();
            }
        }
        let last = logins.insert((network, login.to_owned(), protocol.to_owned()), at);
        last.is_none_or(|last| last <= at - LOGIN_LOG_SECS)
    }

    /// A portal login with a trap's login: a session into the fake mailbox for the webmail, if
    /// the password fits. Blocks and logs like any other honeypot login, and hashes exactly once.
    pub async fn honeypot_web_login(
        &self,
        login: &str,
        password: &str,
        ip: &str,
        user_agent: &str,
    ) -> Result<HoneypotWebLogin> {
        let home = self.honeypot_home();
        let Some(trap) = home.honeypot_trap(login).await? else {
            return Ok(HoneypotWebLogin::NoTrap);
        };
        let Some(network) = network_of(ip) else {
            home.verify_password(password, None).await?;
            return Ok(HoneypotWebLogin::Refused);
        };
        let full = {
            let at = now();
            let mut sessions = home.inner.honeypot.web_sessions.lock().expect("honeypot web sessions poisoned");
            sessions.retain(|_, (_, until)| *until > at);
            let mine = sessions.values().filter(|(net, _)| *net == network).count();
            mine >= WEB_SESSIONS_PER_NETWORK || sessions.len() >= WEB_SESSIONS_TOTAL
        };
        if full {
            home.verify_password(password, None).await?;
            return Ok(HoneypotWebLogin::Refused);
        }
        let Some((decoy, account)) = home.honeypot_grant(trap, password, "web", ip, user_agent).await? else {
            return Ok(HoneypotWebLogin::Refused);
        };
        let session = decoy.create_web_session(account.id, WEB_SESSION_SECS, ip, &clean(user_agent)).await?;
        home.inner
            .honeypot
            .web_sessions
            .lock()
            .expect("honeypot web sessions poisoned")
            .insert(session.token.clone(), (network, session.expires_at));
        Ok(HoneypotWebLogin::Session { account, token: session.token, csrf_token: session.csrf_token })
    }

    /// Whether `token` is a webmail session into the fake mailbox. Kept in memory only.
    // shortcut: these sessions end with a restart (the cookie then opens nothing); persist them if attackers notice.
    pub fn is_honeypot_web_session(&self, token: &str) -> bool {
        let home = self.honeypot_home();
        let sessions = home.inner.honeypot.web_sessions.lock().expect("honeypot web sessions poisoned");
        sessions.get(token).is_some_and(|(_, until)| *until > now())
    }

    /// Ends a webmail session into the fake mailbox (logout).
    pub async fn end_honeypot_web_session(&self, token: &str) -> Result<()> {
        let home = self.honeypot_home();
        let known = home.inner.honeypot.web_sessions.lock().expect("honeypot web sessions poisoned").remove(token);
        if known.is_some() {
            home.honeypot_store().await?.delete_web_session(token).await?;
        }
        Ok(())
    }

    /// A slot for one more connection into the fake mailbox from `ip`, or `None` when its network
    /// or the whole server has as many as it may.
    pub fn honeypot_session(&self, ip: &str) -> Option<HoneypotSession> {
        let network = network_of(ip)?;
        let sessions = self.honeypot_home().inner.honeypot.sessions.clone();
        {
            let mut open = sessions.lock().expect("honeypot sessions poisoned");
            let total: usize = open.values().sum();
            let count = open.entry(network).or_default();
            if *count >= SESSIONS_PER_NETWORK || total >= SESSIONS_TOTAL {
                if *count == 0 {
                    open.remove(&network);
                }
                return None;
            }
            *count += 1;
        }
        Some(HoneypotSession { sessions, network })
    }

    async fn honeypot_block(&self, ip: &str, login: &str) -> Result<()> {
        let Some(address) = address_of(ip) else {
            return Ok(());
        };
        // Networks the admin exempted are never blocked, so testing the honeypot locks nobody out.
        // Nor are house, container or carrier networks: behind a proxy or NAT one decoy login would lock out everyone.
        if self.auth_limiter().is_exempt(address) || !crate::limiter::public(address) {
            return Ok(());
        }
        // A public address several real accounts log in from (office, carrier NAT, VPN exit): one
        // stranger there says nothing about the rest, so it is only logged.
        if self.auth_limiter().is_shared(address) {
            return self.honeypot_log(&address.to_string(), login, "", "", "notBlocked", "shared").await;
        }
        let network = crate::limiter::key(address);
        let since = now();
        let until = since + HONEYPOT_BLOCK_SECS;
        let (key, ip, login, logged) = (network.to_string(), address.to_string(), login.to_owned(), login.to_owned());
        let (new_block, ip) = self
            .write(move |tx| {
                let known: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM honeypot_blocks WHERE network = ?1 AND until > ?2)",
                    params![key, since],
                    |row| row.get(0),
                )?;
                tx.execute(
                    "INSERT INTO honeypot_blocks (network, ip, login, since, until) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (network) DO UPDATE SET until = excluded.until,
                         ip = excluded.ip, login = excluded.login,
                         since = CASE WHEN honeypot_blocks.until > excluded.since THEN honeypot_blocks.since
                                      ELSE excluded.since END",
                    params![key, ip, login, since, until],
                )?;
                Ok((!known, ip))
            })
            .await?;
        self.inner.honeypot.blocks.write().expect("honeypot blocks poisoned").insert(network, until);
        if new_block {
            self.honeypot_log(&ip, &logged, "", "", "block", "").await?;
        }
        Ok(())
    }

    /// Reads the blocks into memory (at open).
    pub(crate) async fn restore_honeypot_blocks(&self) -> Result<()> {
        let blocks = self
            .read(|conn| {
                let mut stmt = conn.prepare("SELECT network, until FROM honeypot_blocks WHERE until > ?1")?;
                let rows = stmt.query_map([now()], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?;
        let mut map = self.inner.honeypot.blocks.write().expect("honeypot blocks poisoned");
        map.clear();
        map.extend(blocks.into_iter().filter_map(|(network, until)| Some((network.parse().ok()?, until))));
        Ok(())
    }

    /// Whether real accounts are kept away from `ip` because its network logged in to the honeypot.
    pub fn is_honeypot_blocked(&self, ip: &str) -> bool {
        self.is_honeypot_blocked_at(ip, now())
    }

    pub fn is_honeypot_blocked_at(&self, ip: &str, at: i64) -> bool {
        let Some(address) = address_of(ip) else {
            return false;
        };
        // Nor are house, container, carrier or shared networks: behind a proxy or NAT one decoy login would lock out everyone.
        let limiter = self.auth_limiter();
        if limiter.is_exempt(address) || !crate::limiter::public(address) || limiter.is_shared(address) {
            return false;
        }
        let blocks = self.inner.honeypot.blocks.read().expect("honeypot blocks poisoned");
        blocks.get(&crate::limiter::key(address)).is_some_and(|until| *until > at)
    }

    /// The blocks still on at `at`, newest first, at most [`BLOCKS_LISTED`].
    pub async fn honeypot_blocks_at(&self, at: i64) -> Result<Vec<HoneypotBlock>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT network, ip, login, since, until FROM honeypot_blocks WHERE until > ?1 ORDER BY since DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map([at, BLOCKS_LISTED], |row| {
                Ok(HoneypotBlock {
                    network: row.get(0)?,
                    ip: row.get(1)?,
                    login: row.get(2)?,
                    since: row.get(3)?,
                    until: row.get(4)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    pub async fn honeypot_blocks(&self) -> Result<Vec<HoneypotBlock>> {
        self.honeypot_blocks_at(now()).await
    }

    /// Lets real accounts log in from `network` again. Returns whether it was blocked.
    /// Any address of the network will do, with or without a `/64` or `/32`.
    pub async fn unblock_honeypot(&self, network: &str) -> Result<bool> {
        let bare = network.trim().split('/').next().unwrap_or_default();
        let network =
            bare.parse::<IpAddr>().map(|ip| crate::limiter::key(ip).to_string()).unwrap_or_else(|_| network.to_owned());
        let network = network.as_str();
        let key = network.to_owned();
        let found =
            self.write(move |tx| Ok(tx.execute("DELETE FROM honeypot_blocks WHERE network = ?1", [key])? > 0)).await?;
        if let Ok(network) = network.parse::<IpAddr>() {
            self.inner.honeypot.blocks.write().expect("honeypot blocks poisoned").remove(&network);
        }
        Ok(found)
    }

    /// Writes one line of the log. Strings are cleaned and cut; a network gets at most
    /// [`EVENTS_PER_NETWORK_HOUR`] lines an hour (an IPv6 /48 [`EVENTS_PER_WIDE_NETWORK_HOUR`]), and
    /// [`SENDS_PER_NETWORK_HOUR`] sends ([`SENDS_PER_WIDE_NETWORK_HOUR`]) besides,
    /// counted in memory so a flood takes no write lock. Past [`EVENTS_KEPT`] the oldest go,
    /// except logins and blocks: a flood cannot wipe out how someone got in.
    pub async fn honeypot_log(
        &self,
        ip: &str,
        login: &str,
        protocol: &str,
        client: &str,
        kind: &str,
        detail: &str,
    ) -> Result<()> {
        self.honeypot_log_with(ip, [login, protocol, client, kind, detail], None).await
    }

    /// Logs a mail a decoy tried to send, and keeps it for the admin to read. `raw` may be only the
    /// beginning of its `size` bytes.
    pub async fn honeypot_log_mail(
        &self,
        ip: &str,
        [login, protocol, client]: [&str; 3],
        recipients: &[String],
        raw: &[u8],
        size: usize,
    ) -> Result<()> {
        let subject = mail_parser::MessageParser::new()
            .parse_headers(&raw[..raw.len().min(MAIL_KEPT_BYTES)])
            .and_then(|mail| mail.subject().map(str::to_owned))
            .unwrap_or_default();
        let detail = format!("{} recipients, {size} bytes, {subject}", recipients.len());
        let kept: Vec<String> = recipients.iter().take(MAIL_RECIPIENTS_KEPT).map(|address| clean(address)).collect();
        let mail = (
            serde_json::json!(kept).to_string(),
            recipients.len() as i64,
            size as i64,
            raw[..raw.len().min(MAIL_KEPT_BYTES)].to_vec(),
        );
        self.honeypot_log_with(ip, [login, protocol, client, "send", &detail], Some(mail)).await
    }

    async fn honeypot_log_with(
        &self,
        ip: &str,
        [login, protocol, client, kind, detail]: [&str; 5],
        mail: Option<(String, i64, i64, Vec<u8>)>,
    ) -> Result<()> {
        let home = self.honeypot_home();
        let at = now();
        if !home.may_log(address_of(ip), kind, at) {
            return Ok(());
        }
        let network = network_of(ip).map(|n| n.to_string()).unwrap_or_else(|| clean(ip));
        let ip = address_of(ip).map(|a| a.to_string()).unwrap_or_else(|| clean(ip));
        let row = [ip, network, clean(login), clean(protocol), clean(client), clean(kind), clean(detail)];
        home.write(move |tx| {
            tx.execute(
                "INSERT INTO honeypot_events (at, ip, network, login, protocol, client, kind, detail)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![at, row[0], row[1], row[2], row[3], row[4], row[5], row[6]],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "DELETE FROM honeypot_events WHERE id <= ?1 AND kind NOT IN ('login', 'block')",
                [id - EVENTS_KEPT],
            )?;
            if let Some((recipients, count, size, raw)) = mail {
                tx.execute(
                    "INSERT INTO honeypot_mails (event_id, recipients, recipient_count, size, raw)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, recipients, count, size, raw],
                )?;
                tx.execute(
                    "DELETE FROM honeypot_mails WHERE event_id IN
                         (SELECT m.event_id FROM honeypot_mails m JOIN honeypot_events e ON e.id = m.event_id
                          WHERE e.network = ?1 ORDER BY m.event_id DESC LIMIT -1 OFFSET ?2)",
                    params![row[1], MAILS_KEPT_PER_NETWORK],
                )?;
                tx.execute(
                    "DELETE FROM honeypot_mails WHERE event_id <=
                         (SELECT event_id FROM honeypot_mails ORDER BY event_id DESC LIMIT 1 OFFSET ?1)",
                    [MAILS_KEPT],
                )?;
            }
            Ok(())
        })
        .await
    }

    /// Whether this is the fake store: nothing in it is ever sent, so any address may look accepted.
    pub fn is_honeypot_fake(&self) -> bool {
        self.inner.honeypot.main.is_some()
    }

    /// Marks the held sends of `login` in the fake store as sent once their time has come, as the
    /// queue worker does for real ones.
    pub async fn honeypot_finish_held(&self, login: &str) -> Result<()> {
        let Some(decoy) = self.inner.honeypot.decoy.get() else { return Ok(()) };
        let wanted = login_key(login)?;
        let changed = decoy
            .write(move |tx| {
                let due = tx
                    .prepare(
                        "SELECT s.id, s.account_id FROM email_submissions s JOIN accounts a ON a.id = s.account_id
                         WHERE a.login = ?1 AND s.undo_status = 'pending' AND s.send_at <= ?2",
                    )?
                    .query_map(params![wanted, now()], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<(i64, i64)>>>()?;
                let mut changed = None;
                for (id, account_id) in due {
                    let modseq = next_modseq(tx, account_id)?;
                    tx.execute(
                        "UPDATE email_submissions SET undo_status = 'final', updated_modseq = ?1 WHERE id = ?2",
                        [modseq, id],
                    )?;
                    record_change(tx, account_id, modseq, "EmailSubmission", id, "updated")?;
                    changed = Some((account_id, modseq));
                }
                Ok(changed)
            })
            .await?;
        if let Some((account_id, modseq)) = changed {
            decoy.notify_change(account_id, modseq);
        }
        Ok(())
    }

    /// Logs what `login` queued over the fake JMAP, held sends included, and takes it off the fake
    /// queue. What went only to addresses inside the fake store is never queued.
    pub async fn honeypot_log_queued(&self, ip: &str, login: &str, client: &str) -> Result<()> {
        let Some(decoy) = self.inner.honeypot.decoy.get() else { return Ok(()) };
        let wanted = login_key(login)?;
        let queued: Vec<(String, String)> = decoy
            .write(move |tx| {
                let account = "(SELECT id FROM accounts WHERE login = ?1)";
                let mut found = tx
                    .prepare(&format!(
                        "SELECT blob_hash, (SELECT json_group_array(address) FROM queue_recipients WHERE message_id = m.id)
                         FROM queue_messages m WHERE account_id = {account} ORDER BY id"
                    ))?
                    .query_map([&wanted], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let held = tx
                    .prepare(&format!(
                        "SELECT held_blob, (SELECT json_group_array(value ->> 'email') FROM json_each(envelope, '$.rcptTo'))
                         FROM email_submissions WHERE account_id = {account} AND held_blob IS NOT NULL ORDER BY id"
                    ))?
                    .query_map([&wanted], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                found.extend(held);
                tx.execute(&format!("DELETE FROM queue_messages WHERE account_id = {account}"), [&wanted])?;
                tx.execute(
                    &format!(
                        "UPDATE email_submissions SET held_blob = NULL
                         WHERE account_id = {account} AND held_blob IS NOT NULL"
                    ),
                    [&wanted],
                )?;
                Ok(found)
            })
            .await?;
        for (blob, recipients) in queued {
            let recipients: Vec<String> = serde_json::from_str(&recipients).unwrap_or_default();
            // One mail that cannot be read or logged must not cost the ones after it.
            let (raw, size) = match kept_part(decoy, &blob).await {
                Ok(read) => read,
                Err(err) => {
                    tracing::warn!(%err, "reading a mail sent in the honeypot failed");
                    (Vec::new(), 0)
                }
            };
            if let Err(err) = self.honeypot_log_mail(ip, [login, "jmap", client], &recipients, &raw, size).await {
                tracing::warn!(%err, "keeping a mail sent in the honeypot failed");
            }
        }
        Ok(())
    }

    /// The mail kept with the log line `event_id`, as text: nothing in it is rendered or fetched.
    pub async fn honeypot_mail(&self, event_id: i64) -> Result<Option<HoneypotMail>> {
        let row: Option<(String, i64, i64, Vec<u8>)> = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT recipients, recipient_count, size, raw FROM honeypot_mails WHERE event_id = ?1",
                        [event_id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?)
            })
            .await?;
        let Some((recipients, recipient_count, size, raw)) = row else { return Ok(None) };
        // Over the MIME limits it stays unread; the source below still shows it.
        let mail = crate::mime_limits::parse_message(&raw);
        let mail = mail.as_ref();
        let from = mail.and_then(|mail| mail.from()).and_then(|from| from.first());
        Ok(Some(HoneypotMail {
            recipients: serde_json::from_str(&recipients).unwrap_or_default(),
            recipient_count,
            size,
            cut: size > raw.len() as i64,
            from: from
                .map(|from| match (from.name(), from.address().unwrap_or_default()) {
                    (Some(name), address) => clean(&format!("{name} <{address}>")),
                    (None, address) => clean(address),
                })
                .unwrap_or_default(),
            subject: clean(mail.and_then(|mail| mail.subject()).unwrap_or_default()),
            text: clean_lines(&mail.and_then(|mail| mail.body_text(0)).unwrap_or_default()),
            raw: clean_lines(&String::from_utf8_lossy(&raw)),
        }))
    }

    /// Counts one log line for the network of `address` this hour; false once it or its /48 is
    /// over the cap. Logins and blocks count only against their own network: the decoy session
    /// caps and one block per network already bound them, and a neighbour must not crowd them out.
    fn may_log(&self, address: Option<IpAddr>, kind: &str, at: i64) -> bool {
        let address = address.unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
        let hour = at / 3600;
        let mut logged = self.inner.honeypot.logged.lock().expect("honeypot log counts poisoned");
        if logged.0 != hour {
            *logged = (hour, HashMap::new());
        }
        let counts = &mut logged.1;
        let evidence = matches!(kind, "login" | "block");
        let send = kind == "send";
        let (narrow_cap, wide_cap) = if send {
            (SENDS_PER_NETWORK_HOUR, SENDS_PER_WIDE_NETWORK_HOUR)
        } else {
            (EVENTS_PER_NETWORK_HOUR, EVENTS_PER_WIDE_NETWORK_HOUR)
        };
        let mut keys = vec![((crate::limiter::key(address), true, send), narrow_cap)];
        if let Some(wide) = crate::limiter::wide_key(address).filter(|_| !evidence) {
            keys.push(((wide, false, send), wide_cap));
        }
        let fits = keys.iter().all(|(key, cap)| match counts.get(key) {
            Some(count) => count < cap,
            None => evidence || counts.len() < LOG_NETWORKS_COUNTED,
        });
        if fits {
            for (key, _) in keys {
                *counts.entry(key).or_default() += 1;
            }
        }
        fits
    }

    /// Forgets honeypot data past its time: log lines older than [`HONEYPOT_RETENTION_SECS`] and
    /// blocks that ran out. Then cleans the fake store, if open: nothing in it is ever sent, so its
    /// queue and held sends go, and with them the message files nothing refers to any more.
    pub async fn prune_honeypot(&self) -> Result<usize> {
        let at = now();
        let removed = self
            .write(move |tx| {
                let events = tx.execute("DELETE FROM honeypot_events WHERE at < ?1", [at - HONEYPOT_RETENTION_SECS])?;
                Ok(events + tx.execute("DELETE FROM honeypot_blocks WHERE until <= ?1", [at])?)
            })
            .await?;
        // Read again rather than only trimmed, so `uwumail-server honeypot unblock` reaches a running server too.
        // shortcut: a block written during this re-read may drop out of memory until the next round; a notify channel would close that.
        self.restore_honeypot_blocks().await?;
        if let Some(decoy) = self.inner.honeypot.decoy.get() {
            decoy
                .write(|tx| {
                    tx.execute("DELETE FROM queue_messages", [])?;
                    tx.execute("UPDATE email_submissions SET held_blob = NULL WHERE held_blob IS NOT NULL", [])?;
                    Ok(())
                })
                .await?;
            decoy.collect_garbage(3600).await?;
        }
        Ok(removed)
    }

    /// The log, newest first, of one IP or network and/or one login.
    pub async fn honeypot_events(
        &self,
        ip: Option<String>,
        login: Option<String>,
        limit: i64,
    ) -> Result<Vec<HoneypotEvent>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, at, ip, login, protocol, client, kind, detail,
                        EXISTS (SELECT 1 FROM honeypot_mails WHERE event_id = honeypot_events.id)
                 FROM honeypot_events
                 WHERE (?1 IS NULL OR ip = ?1 OR network = ?1) AND (?2 IS NULL OR login = ?2)
                 ORDER BY id DESC LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![ip, login, limit.clamp(1, 1000)], |row| {
                Ok(HoneypotEvent {
                    id: row.get(0)?,
                    at: row.get(1)?,
                    ip: row.get(2)?,
                    login: row.get(3)?,
                    protocol: row.get(4)?,
                    client: row.get(5)?,
                    kind: row.get(6)?,
                    detail: row.get(7)?,
                    mail: row.get(8)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    /// Something happened in the honeypot in the last [`ALERT_SECS`] before `at`.
    pub async fn honeypot_alert(&self, at: i64) -> Result<Option<HoneypotAlert>> {
        self.read(move |conn| {
            Ok(conn.query_row(
                "SELECT count(*), max(at), (SELECT ip FROM honeypot_events WHERE at > ?1 ORDER BY id DESC LIMIT 1),
                        EXISTS (SELECT 1 FROM honeypot_events WHERE at > ?1 AND kind = 'login'
                            AND login IN (SELECT login FROM honeypot_baits))
                     FROM honeypot_events WHERE at > ?1",
                [at - ALERT_SECS],
                |row| {
                    Ok(row.get::<_, Option<i64>>(1)?.map(|last_at| HoneypotAlert {
                        events: row.get(0).unwrap_or_default(),
                        last_at,
                        last_ip: row.get::<_, Option<String>>(2).ok().flatten().unwrap_or_default(),
                        bait: row.get(3).unwrap_or_default(),
                    }))
                },
            )?)
        })
        .await
    }

    pub async fn honeypot_decoys(&self) -> Result<Vec<HoneypotTrap>> {
        self.honeypot_traps("honeypot_decoys").await
    }

    pub async fn honeypot_baits(&self) -> Result<Vec<HoneypotTrap>> {
        self.honeypot_traps("honeypot_baits").await
    }

    async fn honeypot_traps(&self, table: &'static str) -> Result<Vec<HoneypotTrap>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(&format!("SELECT login, language, created_at FROM {table} ORDER BY login"))?;
            let rows = stmt.query_map([], |row| {
                Ok(HoneypotTrap { login: row.get(0)?, language: row.get(1)?, created_at: row.get(2)?, hidden: false })
            })?;
            let mut traps = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            for trap in &mut traps {
                trap.hidden = taken(conn, &trap.login)?;
            }
            Ok(traps)
        })
        .await
    }

    /// Adds a decoy: an address nobody has here, any password logs in.
    pub async fn add_honeypot_decoy(&self, login: &str, language: &str) -> Result<HoneypotTrap> {
        self.add_honeypot_trap(login, language, None).await
    }

    /// Adds bait credentials for `login` and returns them with the password, which is shown only
    /// this once.
    pub async fn add_honeypot_bait(&self, login: &str, language: &str) -> Result<(HoneypotTrap, String)> {
        let password = random_password();
        let hash = {
            let password = password.clone();
            self.check_passwords(move || crate::password::hash(&password)).await??
        };
        Ok((self.add_honeypot_trap(login, language, Some(hash)).await?, password))
    }

    async fn add_honeypot_trap(&self, login: &str, language: &str, hash: Option<String>) -> Result<HoneypotTrap> {
        if login.contains('*') {
            return Err(StoreError::Invalid("a trap is one exact address".into()));
        }
        let login = login_key(login)?;
        if !HONEYPOT_LANGUAGES.contains(&language) {
            return Err(StoreError::Invalid(format!("unknown language '{language}'")));
        }
        let language = language.to_owned();
        self.write(move |tx| {
            if taken(tx, &login)? {
                return Err(StoreError::Conflict(format!("{login} is a real account or address")));
            }
            if is_trap(tx, &login)? {
                return Err(StoreError::Conflict(format!("{login} is a trap already")));
            }
            let table = if hash.is_some() { "honeypot_baits" } else { "honeypot_decoys" };
            let count: i64 = tx.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0))?;
            if count >= MAX_TRAPS {
                return Err(StoreError::Invalid(format!("at most {MAX_TRAPS}")));
            }
            let seed = i64::from_le_bytes(crate::random_bytes::<8>());
            let created_at = now();
            match &hash {
                None => tx.execute(
                    "INSERT INTO honeypot_decoys (login, language, seed, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![login, language, seed, created_at],
                )?,
                Some(hash) => tx.execute(
                    "INSERT INTO honeypot_baits (login, password_hash, language, seed, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![login, hash, language, seed, created_at],
                )?,
            };
            Ok(HoneypotTrap { login, language, created_at, hidden: false })
        })
        .await
    }

    pub async fn delete_honeypot_decoy(&self, login: &str) -> Result<bool> {
        self.delete_honeypot_trap("honeypot_decoys", login).await
    }

    pub async fn delete_honeypot_bait(&self, login: &str) -> Result<bool> {
        self.delete_honeypot_trap("honeypot_baits", login).await
    }

    async fn delete_honeypot_trap(&self, table: &'static str, login: &str) -> Result<bool> {
        let login = login_key(login).unwrap_or_else(|_| login.to_owned());
        self.write(move |tx| Ok(tx.execute(&format!("DELETE FROM {table} WHERE login = ?1"), [login])? > 0)).await
    }

    /// `admin@` and `test@` of each of our domains, where nobody has them and they are no trap
    /// yet. Not `info@` or `webmaster@`: real senders write there, and a mistype would block them.
    pub async fn honeypot_suggestions(&self) -> Result<Vec<String>> {
        self.read(|conn| {
            let mut stmt = conn.prepare("SELECT name FROM domains WHERE kind = 'mail' ORDER BY name")?;
            let domains = stmt.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let mut free = Vec::new();
            for domain in domains {
                for local in ["admin", "test"] {
                    let login = format!("{local}@{domain}");
                    if !taken(conn, &login)? && !is_trap(conn, &login)? {
                        free.push(login);
                    }
                }
            }
            Ok(free)
        })
        .await
    }

    /// Sets the host bait links point to (the server's name).
    pub fn set_honeypot_link_host(&self, host: &str) {
        *self.inner.honeypot.host.write().expect("honeypot host poisoned") = host.to_owned();
    }

    /// Logs that someone opened bait link `token`. Returns whether it was one.
    pub async fn honeypot_link_opened(&self, token: &str, ip: &str, user_agent: &str) -> Result<bool> {
        if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(false);
        }
        let key = token.to_owned();
        let login: Option<String> = self
            .read(move |conn| {
                Ok(conn
                    .query_row("SELECT login FROM honeypot_links WHERE token = ?1", [key], |row| row.get(0))
                    .optional()?)
            })
            .await?;
        let Some(login) = login else {
            return Ok(false);
        };
        self.honeypot_log(ip, &login, "http", user_agent, "link", "").await?;
        Ok(true)
    }

    /// The fake account of `trap` in `decoy`, made and filled at its first login.
    async fn decoy_account(&self, decoy: &Store, trap: &Trap) -> Result<Account> {
        let _filling = self.inner.honeypot.seeding.lock().await;
        if let Some(account) = decoy.account(&trap.login).await? {
            return Ok(account);
        }
        let domain = trap.login.rsplit_once('@').map(|(_, d)| d.to_owned()).unwrap_or_default();
        match decoy.create_domain(&domain).await {
            Ok(_) | Err(StoreError::Conflict(_)) => {}
            Err(err) => return Err(err),
        }
        let tokens: Vec<String> = (0..2).map(|_| hex::encode(crate::random_bytes::<16>())).collect();
        {
            let (tokens, login) = (tokens.clone(), trap.login.clone());
            self.write(move |tx| {
                for token in tokens {
                    tx.execute(
                        "INSERT INTO honeypot_links (token, login, created_at) VALUES (?1, ?2, ?3)",
                        params![token, login, now()],
                    )?;
                }
                Ok(())
            })
            .await?;
        }
        let host = self.inner.honeypot.host.read().expect("honeypot host poisoned").clone();
        let host = if host.is_empty() { domain } else { host };
        let links: Vec<String> = tokens.iter().map(|token| format!("https://{host}/l/{token}")).collect();
        let content = content::generate(&trap.login, &trap.language, trap.seed as u64, now(), &links);

        let account = decoy
            .create_account(NewAccount {
                address: trap.login.clone(),
                display_name: content.display_name.clone(),
                password: None,
                role: Role::User,
                quota_bytes: QUOTA_BYTES,
                protocols: None,
            })
            .await?;
        for mail in content.mails {
            let role = if mail.sent { MailboxRole::Sent } else { MailboxRole::Inbox };
            decoy
                .ingest(IngestRequest {
                    account_id: account.id,
                    raw: mail.raw,
                    mailboxes: vec![MailboxTarget::Role(role)],
                    keywords: if mail.seen { vec!["$seen".into()] } else { vec![] },
                    received_at: Some(mail.received_at),
                })
                .await?;
        }
        let books = decoy
            .dav_collections(account.id, DavKind::Addressbook, NewDavCollection::default_address_book("Contacts"))
            .await?;
        if let Some(book) = books.first() {
            for (uid, content) in content.cards {
                decoy
                    .put_contact_card(
                        account.id,
                        ContactCardWrite { id: None, address_book_id: book.id, content, uid, if_etag: None },
                    )
                    .await?;
            }
        }
        let calendars = decoy
            .dav_collections(account.id, DavKind::Calendar, NewDavCollection::default_calendar("Calendar"))
            .await?;
        if let Some(calendar) = calendars.first() {
            for (uid, content, starts_at, ends_at) in content.events {
                decoy
                    .put_calendar_event(
                        account.id,
                        CalendarEventWrite {
                            id: None,
                            calendar_id: calendar.id,
                            content,
                            uid,
                            starts_at: Some(starts_at),
                            ends_at: Some(ends_at),
                            if_etag: None,
                            keep_schedule_tag: false,
                            draft: None,
                            author: crate::Author::Account,
                        },
                    )
                    .await?;
            }
        }
        Ok(account)
    }

    /// The fake store under `<data>/honeypot/`. Its account ids follow the real ones with a small
    /// random gap, so an id gives the fake account away no more than a real one; they are in a
    /// database of their own, so they never meet.
    async fn open_decoy(main: &Store) -> Result<Store> {
        let decoy =
            Store::build(main.data_dir().join("honeypot"), State::decoy_of(Arc::downgrade(&main.inner))).await?;
        let real: i64 = main
            .read(|conn| {
                Ok(conn.query_row("SELECT value FROM id_high_water WHERE name = 'accounts'", [], |row| row.get(0))?)
            })
            .await?;
        let first = real + 1 + i64::from(crate::random_bytes::<1>()[0] % 50);
        decoy
            .write(move |tx| {
                tx.execute("UPDATE id_high_water SET value = max(value, ?1) WHERE name = 'accounts'", [first])?;
                Ok(())
            })
            .await?;
        Ok(decoy)
    }

    /// The fake store's own login check: only traps, checked by the main store.
    pub(crate) async fn decoy_login(
        &self,
        login: &str,
        password: &str,
        protocol: &str,
        ip: &str,
        client: &str,
    ) -> Result<Option<Account>> {
        let home = self.honeypot_home();
        let trap = if PROTOCOLS.contains(&protocol) { home.honeypot_trap(login).await? } else { None };
        let Some(trap) = trap else {
            home.verify_password(password, None).await?;
            return Ok(None);
        };
        Ok(home.honeypot_grant(trap, password, protocol, ip, client).await?.map(|(_, account)| account))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppScope, MailAuth};

    const REAL_PASSWORD: &str = "Seifenblase-Wanderweg-17";
    const ATTACKER: &str = "203.0.113.9";

    async fn server() -> (tempfile::TempDir, Store, Account) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        store.create_domain("example.org").await.unwrap();
        let leni = store
            .create_account(NewAccount {
                address: "leni@example.org".into(),
                display_name: "Leni".into(),
                password: Some(REAL_PASSWORD.into()),
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap();
        store
            .ingest(IngestRequest {
                account_id: leni.id,
                raw: b"From: a@example.com\r\nTo: leni@example.org\r\nSubject: echt\r\n\r\nhallo\r\n".to_vec(),
                mailboxes: vec![MailboxTarget::Role(MailboxRole::Inbox)],
                keywords: vec![],
                received_at: None,
            })
            .await
            .unwrap();
        (dir, store, leni)
    }

    async fn login(store: &Store, login: &str, password: &str, protocol: &str, ip: &str) -> MailAuth {
        store.authenticate_mail(login, password, AppScope::Mail, protocol, ip).await.unwrap()
    }

    #[tokio::test]
    async fn keeps_what_a_decoy_tried_to_send_cut_cleaned_and_only_the_newest() {
        let (_dir, store, _) = server().await;
        store.add_honeypot_decoy("admin@example.org", "en").await.unwrap();
        let MailAuth::Decoy(decoy) = login(&store, "admin@example.org", "x", "imap", ATTACKER).await else {
            panic!("a decoy");
        };

        // Over the fake JMAP: what it queued is logged once, with the mail.
        let raw = "From: Boss <boss@example.com>\r\nSubject: Rechnung\r\n\r\nzahl\u{202E}en\r\nbitte\r\n";
        let to = |address: &str| crate::NewQueueRecipient { address: address.into(), notify_flags: 0, orcpt: None };
        let queue = vec![to("a@example.net"), to("b@example.net")];
        decoy
            .store
            .enqueue("admin@example.org", queue, raw.as_bytes(), Some(decoy.account.id), None, 3600)
            .await
            .unwrap();
        store.honeypot_log_queued(ATTACKER, "admin@example.org", "curl").await.unwrap();
        store.honeypot_log_queued(ATTACKER, "admin@example.org", "curl").await.unwrap();
        let events = store.honeypot_events(None, None, 100).await.unwrap();
        let sent: Vec<_> = events.iter().filter(|event| event.kind == "send").collect();
        assert_eq!(sent.len(), 1, "{events:?}");
        assert!(sent[0].mail && sent[0].protocol == "jmap" && sent[0].detail.ends_with("Rechnung"), "{sent:?}");
        assert!(events.iter().filter(|event| event.kind != "send").all(|event| !event.mail));
        let mail = store.honeypot_mail(sent[0].id).await.unwrap().unwrap();
        assert_eq!(mail.recipients, ["a@example.net", "b@example.net"]);
        assert_eq!((mail.from.as_str(), mail.subject.as_str()), ("Boss <boss@example.com>", "Rechnung"));
        assert_eq!((mail.text.trim_end(), mail.cut), ("zahlen\nbitte", false));

        // A big one keeps its beginning, and past the cap the oldest mail goes while its line stays.
        let first = sent[0].id;
        let big = format!("Subject: big\r\n\r\n{}", "x".repeat(MAIL_KEPT_BYTES));
        let many = vec!["c@example.net".to_owned(); MAIL_RECIPIENTS_KEPT + 1];
        store
            .honeypot_log_mail(ATTACKER, ["admin@example.org", "smtp", ""], &many, big.as_bytes(), big.len())
            .await
            .unwrap();
        let newest = store.honeypot_events(None, None, 1).await.unwrap().remove(0).id;
        let mail = store.honeypot_mail(newest).await.unwrap().unwrap();
        assert!(mail.cut && mail.raw.len() <= MAIL_KEPT_BYTES && mail.size == big.len() as i64);
        assert_eq!((mail.recipients.len(), mail.recipient_count), (MAIL_RECIPIENTS_KEPT, many.len() as i64));
        store
            .write(|tx| {
                for id in 0..MAILS_KEPT {
                    tx.execute(
                        "INSERT INTO honeypot_events (id, at, ip, network, kind) VALUES (?1, 1, '', '', 'send')",
                        [10_000 + id],
                    )?;
                    tx.execute("INSERT INTO honeypot_mails VALUES (?1, '[]', 0, 0, x'')", [10_000 + id])?;
                }
                Ok(())
            })
            .await
            .unwrap();
        store
            .honeypot_log_mail(ATTACKER, ["admin@example.org", "smtp", ""], &many, b"Subject: last\r\n\r\n", 17)
            .await
            .unwrap();
        assert!(store.honeypot_mail(first).await.unwrap().is_none());
        let events = store.honeypot_events(None, None, 1000).await.unwrap();
        assert_eq!(events.iter().filter(|event| event.mail).count() as i64, MAILS_KEPT);
        assert!(events.iter().any(|event| event.id == first && !event.mail));
    }

    #[tokio::test]
    async fn held_sends_look_sent_once_they_are_due() {
        let (_dir, store, _) = server().await;
        store.add_honeypot_decoy("admin@example.org", "en").await.unwrap();
        let MailAuth::Decoy(decoy) = login(&store, "admin@example.org", "x", "imap", ATTACKER).await else {
            panic!("a decoy");
        };
        let fake = decoy.store;
        for send_at in [now() - 1, now() + 600] {
            let insert = "INSERT INTO email_submissions (account_id, identity_id, email_id, thread_id, envelope, send_at,
                                                         undo_status, created_modseq, updated_modseq)
                          SELECT id, 1, 1, 1, '{}', ?1, 'pending', 1, 1 FROM accounts WHERE login = 'admin@example.org'";
            assert_eq!(fake.write(move |tx| Ok(tx.execute(insert, [send_at])?)).await.unwrap(), 1);
        }
        store.honeypot_finish_held("admin@example.org").await.unwrap();
        let left = "SELECT group_concat(undo_status) FROM (SELECT undo_status FROM email_submissions ORDER BY send_at)";
        let left: String = fake.read(move |conn| Ok(conn.query_row(left, [], |row| row.get(0))?)).await.unwrap();
        assert_eq!(left, "final,pending");
    }

    #[tokio::test]
    async fn one_network_neither_loses_its_sends_to_other_lines_nor_pushes_out_the_mail_of_others() {
        let (_dir, store, _) = server().await;
        let send = async |ip: &str| {
            let who = ["admin@example.org", "smtp", ""];
            store.honeypot_log_mail(ip, who, &[], b"Subject: x\r\n\r\n", 14).await.unwrap();
        };
        let kept = async |ip: &str| {
            let events = store.honeypot_events(Some(ip.into()), None, 1000).await.unwrap();
            (
                events.iter().filter(|event| event.mail).count() as i64,
                events.iter().filter(|e| e.kind == "send").count() as i64,
            )
        };
        send("198.51.100.1").await;
        for _ in 0..EVENTS_PER_NETWORK_HOUR {
            store.honeypot_log(ATTACKER, "x@example.org", "imap", "", "command", "NOOP").await.unwrap();
        }
        for _ in 0..SENDS_PER_NETWORK_HOUR + 5 {
            send(ATTACKER).await;
        }
        assert_eq!(kept(ATTACKER).await, (MAILS_KEPT_PER_NETWORK, SENDS_PER_NETWORK_HOUR));
        // The next hour: its own oldest go, not those of others.
        store.inner.honeypot.logged.lock().unwrap().1.clear();
        send(ATTACKER).await;
        assert_eq!(kept(ATTACKER).await, (MAILS_KEPT_PER_NETWORK, SENDS_PER_NETWORK_HOUR + 1));
        assert_eq!(kept("198.51.100.1").await, (1, 1));
    }

    async fn inbox_count(store: &Store, account_id: i64) -> i64 {
        let boxes = store.mailboxes(account_id).await.unwrap();
        boxes.iter().find(|b| b.role == Some(MailboxRole::Inbox)).map(|b| b.total_emails).unwrap_or_default()
    }

    #[test]
    fn clean_drops_controls_and_direction_marks() {
        assert_eq!(clean("a\u{1b}[31mb\u{202E}c\r\nd\u{200B}\u{061C}e"), "a[31mbcde");
        assert_eq!(clean(&"x".repeat(1000)).len(), TEXT_MAX);
    }

    #[tokio::test]
    async fn a_decoy_login_sees_fake_mail_and_blocks_the_network_for_real_accounts_only() {
        let (_dir, store, leni) = server().await;
        assert!(
            matches!(store.add_honeypot_decoy("leni@example.org", "de").await, Err(StoreError::Conflict(_))),
            "a real account is never a trap"
        );
        store.add_honeypot_decoy("admin@example.org", "de").await.unwrap();
        assert!(matches!(login(&store, "admin@example.org", "x", "managesieve", ATTACKER).await, MailAuth::Denied(_)));

        let MailAuth::Decoy(decoy) = login(&store, "Admin@Example.org", "irgendwas", "imap", ATTACKER).await else {
            panic!("a decoy takes any password");
        };
        assert!(decoy.account.id > leni.id && decoy.account.id < leni.id + 60, "no giveaway id");
        assert!(decoy.store.is_honeypot());
        assert!(inbox_count(&decoy.store, decoy.account.id).await > 0, "the fake mailbox has mail");
        assert!(decoy.store.account("leni@example.org").await.unwrap().is_none(), "no real account in the fake store");
        assert!(matches!(
            decoy
                .store
                .authenticate_mail("leni@example.org", REAL_PASSWORD, AppScope::Mail, "imap", ATTACKER)
                .await
                .unwrap(),
            MailAuth::Denied(_)
        ));
        assert_eq!(inbox_count(&store, leni.id).await, 1, "the real mailbox is untouched");

        // The attacker's address is blocked for Leni, other networks are not, and the trap still works.
        assert!(matches!(
            login(&store, "leni@example.org", REAL_PASSWORD, "imap", ATTACKER).await,
            MailAuth::Denied(_)
        ));
        assert!(matches!(
            login(&store, "leni@example.org", REAL_PASSWORD, "imap", "198.51.100.1").await,
            MailAuth::Ok { .. }
        ));
        assert!(matches!(login(&store, "admin@example.org", "y", "jmap", ATTACKER).await, MailAuth::Decoy(_)));
        assert!(store.is_honeypot_blocked_at(ATTACKER, now() + HONEYPOT_BLOCK_SECS - 60));
        assert!(store.is_honeypot_blocked(&format!("{ATTACKER}:40000")), "IMAP and SMTP hand over the port too");
        assert!(!store.is_honeypot_blocked_at(ATTACKER, now() + HONEYPOT_BLOCK_SECS + 60), "the block runs out");

        let blocks = store.honeypot_blocks().await.unwrap();
        assert_eq!(blocks.len(), 1);
        assert!(store.unblock_honeypot(&blocks[0].network).await.unwrap());
        assert!(matches!(
            login(&store, "leni@example.org", REAL_PASSWORD, "imap", ATTACKER).await,
            MailAuth::Ok { .. }
        ));

        let kinds: Vec<String> =
            store.honeypot_events(Some(ATTACKER.into()), None, 50).await.unwrap().into_iter().map(|e| e.kind).collect();
        assert_eq!(kinds, ["login", "login", "block"]);

        // An account made later with the decoy's name makes the decoy inert.
        store
            .create_account(NewAccount {
                address: "admin@example.org".into(),
                display_name: "Admin".into(),
                password: Some(REAL_PASSWORD.into()),
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap();
        assert!(matches!(
            login(&store, "admin@example.org", "irgendwas", "imap", "192.0.2.1").await,
            MailAuth::Denied(_)
        ));
    }

    #[tokio::test]
    async fn a_bait_takes_only_its_password_and_links_raise_the_alarm() {
        let (_dir, store, _) = server().await;
        let (bait, password) = store.add_honeypot_bait("backup@example.org", "en").await.unwrap();
        assert!(matches!(login(&store, &bait.login, "wrong-password", "smtp", ATTACKER).await, MailAuth::Denied(_)));
        assert!(store.honeypot_blocks().await.unwrap().is_empty(), "a wrong password blocks nothing");
        assert!(!store.honeypot_alert(now()).await.unwrap().unwrap().bait, "a wrong password is no leak");
        assert!(matches!(login(&store, &bait.login, &password, "smtp", ATTACKER).await, MailAuth::Decoy(_)));
        assert!(store.honeypot_alert(now()).await.unwrap().unwrap().bait);

        assert!(!store.honeypot_link_opened("00", ATTACKER, "curl").await.unwrap());
        let token: String = store
            .read(|conn| Ok(conn.query_row("SELECT token FROM honeypot_links LIMIT 1", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert!(store.honeypot_link_opened(&token, "192.0.2.7", "Mozilla\u{202E}").await.unwrap());
        let alert = store.honeypot_alert(now()).await.unwrap().unwrap();
        assert_eq!(alert.last_ip, "192.0.2.7");
        assert!(store.honeypot_alert(now() + ALERT_SECS + 1).await.unwrap().is_none());
        let last = &store.honeypot_events(None, None, 1).await.unwrap()[0];
        assert_eq!((last.kind.as_str(), last.client.as_str()), ("link", "Mozilla"));
    }

    #[tokio::test]
    async fn a_login_line_names_the_program_and_the_kind_of_password_but_never_the_password() {
        let (_dir, store, _) = server().await;
        assert!(!store.has_honeypot_traps().await.unwrap());
        store.add_honeypot_decoy("admin@example.org", "en").await.unwrap();
        assert!(store.has_honeypot_traps().await.unwrap());
        let (bait, right) = store.add_honeypot_bait("backup@example.org", "en").await.unwrap();
        let agent = "Mail\u{202E}er\r\n/1.0";
        let tries = [
            ("admin@example.org", "Admin1!", "common"),
            ("admin@example.org", "Example-Büro", "domain"),
            ("admin@example.org", REAL_PASSWORD, "other"),
            (bait.login.as_str(), REAL_PASSWORD, "other"),
            (bait.login.as_str(), right.as_str(), "bait"),
        ];
        for (name, password, class) in tries {
            store.authenticate_mail_with(name, password, AppScope::Mail, "imap", ATTACKER, agent).await.unwrap();
            let events = store.honeypot_events(None, None, 1).await.unwrap();
            assert_eq!((events[0].detail.as_str(), events[0].client.as_str()), (class, "Mailer/1.0"), "{events:?}");
        }
        let lines = store.honeypot_events(None, None, 100).await.unwrap();
        let lines = serde_json::to_string(&lines).unwrap();
        assert!(!lines.contains("Seifenblase") && !lines.contains(&right), "{lines}");

        // The fake store's own check, as behind JMAP and DAV, and the webmail's.
        let fake = store.honeypot_store().await.unwrap();
        fake.authenticate_mail_with("admin@example.org", "x", AppScope::Dav, "dav", ATTACKER, "DAVx5").await.unwrap();
        store.honeypot_web_login("admin@example.org", "x", ATTACKER, "Firefox").await.unwrap();
        let events = store.honeypot_events(None, None, 2).await.unwrap();
        assert_eq!((events[1].client.as_str(), events[0].client.as_str()), ("DAVx5", "Firefox"));
    }

    #[tokio::test]
    async fn sessions_and_log_lines_are_capped_per_network() {
        let (_dir, store, _) = server().await;
        let held: Vec<_> = (0..SESSIONS_PER_NETWORK).map(|_| store.honeypot_session(ATTACKER).unwrap()).collect();
        assert!(store.honeypot_session(ATTACKER).is_none());
        assert!(store.honeypot_session("198.51.100.1").is_some());
        drop(held);
        assert!(store.honeypot_session(ATTACKER).is_some());

        for _ in 0..EVENTS_PER_NETWORK_HOUR + 5 {
            store.honeypot_log(ATTACKER, "x@example.org", "imap", "", "command", "NOOP").await.unwrap();
        }
        let events = store.honeypot_events(Some(ATTACKER.into()), None, 1000).await.unwrap();
        assert_eq!(events.len() as i64, EVENTS_PER_NETWORK_HOUR);
    }

    #[tokio::test]
    async fn a_48_is_capped_as_a_whole_and_logins_outlive_a_flood() {
        let (_dir, store, _) = server().await;
        store.honeypot_log(ATTACKER, "admin@example.org", "imap", "", "login", "").await.unwrap();
        // Many /64s of one /48 together get no more than the /48's share.
        for n in 0..EVENTS_PER_WIDE_NETWORK_HOUR + 20 {
            let ip = format!("2001:db8:1:{:x}::1", n % 600);
            store.honeypot_log(&ip, "x@example.org", "http", "", "link", "").await.unwrap();
        }
        let wide: i64 = store
            .read(|conn| {
                Ok(conn.query_row("SELECT count(*) FROM honeypot_events WHERE kind = 'link'", [], |r| r.get(0))?)
            })
            .await
            .unwrap();
        assert_eq!(wide, EVENTS_PER_WIDE_NETWORK_HOUR);
        // A login from another /64 of the full /48 is still written.
        store.honeypot_log("2001:db8:1:ffff::1", "admin@example.org", "imap", "", "login", "").await.unwrap();
        assert_eq!(store.honeypot_events(Some("2001:db8:1:ffff::1".into()), None, 10).await.unwrap().len(), 1);
        // Count eviction spares the login; age does not.
        store
            .write(|tx| {
                tx.execute(
                    "INSERT INTO honeypot_events (id, at, ip, network, login, protocol, client, kind, detail)
                     VALUES (?1, 0, '', '', '', '', '', 'command', '')",
                    [EVENTS_KEPT * 4],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        store.honeypot_log("198.51.100.1", "x@example.org", "imap", "", "command", "NOOP").await.unwrap();
        let kinds: Vec<String> =
            store.honeypot_events(None, None, 1000).await.unwrap().into_iter().map(|e| e.kind).collect();
        assert_eq!(kinds, ["command", "command", "login", "login"], "the flood went, the logins stayed");
        store
            .write(|tx| Ok(tx.execute("UPDATE honeypot_events SET at = at - ?1", [HONEYPOT_RETENTION_SECS + 1])?))
            .await
            .unwrap();
        assert!(store.prune_honeypot().await.unwrap() > 0);
        assert!(store.honeypot_events(None, None, 1000).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_fake_store_keeps_no_queue_and_no_unused_files() {
        let (_dir, store, _) = server().await;
        store.add_honeypot_decoy("admin@example.org", "en").await.unwrap();
        let MailAuth::Decoy(decoy) = login(&store, "admin@example.org", "x", "imap", ATTACKER).await else {
            panic!("a decoy login");
        };
        let raw = b"From: admin@example.org\r\nTo: a@example.com\r\nSubject: x\r\n\r\nhi\r\n";
        let recipient = crate::NewQueueRecipient { address: "a@example.com".into(), notify_flags: 0, orcpt: None };
        decoy
            .store
            .enqueue("admin@example.org", vec![recipient], raw, Some(decoy.account.id), None, 3600)
            .await
            .unwrap();
        // Old enough for the garbage collection.
        decoy.store.write(|tx| Ok(tx.execute("UPDATE blobs SET created_at = 0", [])?)).await.unwrap();
        store.prune_honeypot().await.unwrap();
        assert!(decoy.store.queue_entries().await.unwrap().is_empty());
        let unused: i64 = decoy
            .store
            .read(|conn| Ok(conn.query_row("SELECT count(*) FROM blobs WHERE refs <= 0", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(unused, 0);
    }

    #[tokio::test]
    async fn expired_blocks_go_and_only_admin_and_test_are_suggested() {
        let (_dir, store, _) = server().await;
        store.add_honeypot_decoy("admin@example.org", "en").await.unwrap();
        login(&store, "admin@example.org", "x", "imap", ATTACKER).await;
        store.write(|tx| Ok(tx.execute("UPDATE honeypot_blocks SET until = 1", [])?)).await.unwrap();
        store.restore_honeypot_blocks().await.unwrap();
        store.prune_honeypot().await.unwrap();
        let rows: i64 = store
            .read(|conn| Ok(conn.query_row("SELECT count(*) FROM honeypot_blocks", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(rows, 0);
        assert!(store.inner.honeypot.blocks.read().unwrap().is_empty());
        assert_eq!(store.honeypot_suggestions().await.unwrap(), ["test@example.org"]);
    }

    #[tokio::test]
    async fn a_shared_address_is_logged_but_not_blocked() {
        let (_dir, store, _) = server().await;
        store.add_honeypot_decoy("admin@example.org", "en").await.unwrap();
        let ip: IpAddr = ATTACKER.parse().unwrap();
        store.auth_limiter().record_success(ip, "leni@example.org");
        store.auth_limiter().record_success(ip, "kai@example.org");
        assert!(matches!(login(&store, "admin@example.org", "x", "imap", ATTACKER).await, MailAuth::Decoy(_)));
        assert!(store.honeypot_blocks().await.unwrap().is_empty());
        assert!(!store.is_honeypot_blocked(ATTACKER));
        let kinds: Vec<String> =
            store.honeypot_events(Some(ATTACKER.into()), None, 10).await.unwrap().into_iter().map(|e| e.kind).collect();
        assert_eq!(kinds, ["login", "notBlocked"]);
    }

    #[tokio::test]
    async fn a_real_address_with_a_trap_s_name_drops_the_trap() {
        let (_dir, store, _) = server().await;
        store.add_honeypot_decoy("admin@example.org", "en").await.unwrap();
        store.add_alias("admin@example.org", "leni@example.org").await.unwrap();
        assert!(store.honeypot_decoys().await.unwrap().is_empty(), "the alias took the name for good");
        // A trap from before that rule shows as hidden while the name is taken.
        store
            .write(|tx| {
                tx.execute("INSERT INTO honeypot_baits (login, password_hash, seed, created_at) VALUES ('admin@example.org', 'x', 1, 0)", [])?;
                Ok(())
            })
            .await
            .unwrap();
        assert!(store.honeypot_baits().await.unwrap()[0].hidden);
    }
}
