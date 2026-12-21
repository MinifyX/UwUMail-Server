//! Fetch accounts: mailboxes at other providers that this server empties into someone's mailbox.
//!
//! What is kept here is the settings, where each folder stands and what came before. The fetching
//! itself is in the server crate, and what happens to a fetched message is the same thing that
//! happens to a message another server hands in: it goes through the spam filter and lands in the
//! inbox or in Junk.
//!
//! The provider's password has to be sent to the provider, so unlike our own passwords it cannot be
//! hashed. It is sealed with AES-256-GCM under a key of this server. The key sits in the settings
//! table of the same database, so this keeps the password out of an extract, a log line or a glance
//! at the table -- it is not a defence against somebody who holds the whole database.

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::address::normalize_address;
use crate::db::{get_setting, set_setting};
use crate::{BlobHash, Result, Store, StoreError, now, random_bytes};

/// How many mailboxes one person may have this server empty for them.
pub const MAX_FETCH_ACCOUNTS: usize = 10;
/// Asking a provider more often than this is neither polite nor useful.
pub const MIN_FETCH_INTERVAL_SECS: i64 = 60;
pub const MAX_FETCH_INTERVAL_SECS: i64 = 6 * 3600;
pub const DEFAULT_FETCH_INTERVAL_SECS: i64 = 300;
/// A message that the server keeps asking to bring later is stepped over after this, so one
/// message can never block a folder for good.
pub const FETCH_HOLD_LIMIT_SECS: i64 = 24 * 3600;
/// How long a fetched message is remembered by name, so a provider that renumbers its folders does
/// not deliver everything a second time.
pub const FETCH_SEEN_SECS: i64 = 30 * 24 * 3600;
/// How long a fetched address waits before its proof code is mailed to it again, by any row.
const SENDER_PROOF_RESEND_SECS: i64 = 24 * 3600;
/// How many proof codes one account may have mailed a day, whatever addresses it names.
const SENDER_PROOFS_PER_ACCOUNT: u32 = 10;
/// Where the key for sealing provider passwords is kept.
const SECRET_KEY: &str = "fetch.secret_key";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FetchSecurity {
    /// TLS from the first byte, port 993.
    Tls,
    /// A plain connection that is upgraded with STARTTLS, port 143.
    Starttls,
}

impl FetchSecurity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::Starttls => "starttls",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tls" => Some(Self::Tls),
            "starttls" => Some(Self::Starttls),
            _ => None,
        }
    }
}

/// How the provider's outgoing server is reached. Never unencrypted: this sends a password across
/// the internet, not across a machine room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SendSecurity {
    /// A plain connection upgraded with STARTTLS, usually port 587.
    Starttls,
    /// TLS from the first byte, usually port 465.
    Tls,
}

impl SendSecurity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starttls => "starttls",
            Self::Tls => "tls",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "starttls" => Some(Self::Starttls),
            "tls" => Some(Self::Tls),
            _ => None,
        }
    }
}

/// How this server logs in at the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FetchAuth {
    /// The provider's password (or an app password), sent with LOGIN and AUTH PLAIN.
    Password,
    /// An OAuth grant at Microsoft (Outlook.com, Hotmail, Microsoft 365), sent as SASL XOAUTH2.
    Microsoft,
    /// An OAuth grant at Google, sent as SASL XOAUTH2.
    Google,
}

impl FetchAuth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Microsoft => "microsoft",
            Self::Google => "google",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "password" => Some(Self::Password),
            "microsoft" => Some(Self::Microsoft),
            "google" => Some(Self::Google),
            _ => None,
        }
    }

    pub fn is_oauth(self) -> bool {
        self != Self::Password
    }
}

/// What an OAuth provider handed out: the access token that logs in now, and the refresh token that
/// makes the next one.
#[derive(Clone, PartialEq, Eq)]
pub struct FetchTokens {
    pub access_token: String,
    /// Unix time the access token stops working.
    pub expires_at: i64,
    pub refresh_token: String,
}

impl std::fmt::Debug for FetchTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never into a log line.
        f.debug_struct("FetchTokens").field("expires_at", &self.expires_at).finish_non_exhaustive()
    }
}

/// A grant at a provider, for a new fetched mailbox or one that switches to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchGrant {
    pub provider: FetchAuth,
    pub tokens: FetchTokens,
}

/// The OAuth state of one fetched mailbox, unsealed, for the one who renews its tokens.
#[derive(Clone, PartialEq, Eq)]
pub struct FetchOAuth {
    pub provider: FetchAuth,
    pub refresh_token: Option<String>,
    pub access_token: Option<String>,
    pub expires_at: Option<i64>,
    /// The provider ended the grant; only a new sign-in helps.
    pub expired: bool,
    /// Not before this is the token endpoint asked again.
    pub retry_at: Option<i64>,
    pub failures: i64,
}

impl std::fmt::Debug for FetchOAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchOAuth")
            .field("provider", &self.provider)
            .field("expires_at", &self.expires_at)
            .field("expired", &self.expired)
            .field("retry_at", &self.retry_at)
            .field("failures", &self.failures)
            .finish_non_exhaustive()
    }
}

/// Where a fetched address sends its mail, and with which login.
#[derive(Clone, PartialEq, Eq)]
pub struct FetchSender {
    pub account_id: i64,
    /// The fetched mailbox, whose OAuth grant logs in when `auth` is not a password.
    pub fetch_id: i64,
    pub address: String,
    pub host: String,
    pub port: u16,
    pub security: SendSecurity,
    pub username: String,
    /// Empty for a mailbox that logs in with OAuth.
    pub password: String,
    pub auth: FetchAuth,
}

impl std::fmt::Debug for FetchSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The password never into a log line.
        f.debug_struct("FetchSender")
            .field("account_id", &self.account_id)
            .field("fetch_id", &self.fetch_id)
            .field("address", &self.address)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &self.username)
            .field("auth", &self.auth)
            .finish_non_exhaustive()
    }
}

/// What happens to a message at the provider once this server has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AfterFetch {
    /// Marked as read and left where it is. Nothing is lost if a run goes wrong.
    MarkRead,
    /// Deleted there. Good for a mailbox one only keeps because a service insists on it.
    Delete,
}

impl AfterFetch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MarkRead => "mark_read",
            Self::Delete => "delete",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "mark_read" => Some(Self::MarkRead),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAccount {
    pub id: i64,
    pub account_id: i64,
    pub address: String,
    pub host: String,
    pub port: u16,
    pub security: FetchSecurity,
    pub username: String,
    pub after_fetch: AfterFetch,
    pub fetch_junk: bool,
    pub interval_secs: i64,
    pub enabled: bool,
    pub auth_serv_id: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_security: SendSecurity,
    pub send_enabled: bool,
    /// Whether the address has shown it is the owner's: a message with a secret code was mailed to
    /// it and turned up in this fetched mailbox. Until then sending as it stays off, whatever
    /// `send_enabled` says (security audit 2026-11 M-01).
    pub sender_verified: bool,
    pub created_at: i64,
    pub last_run_at: Option<i64>,
    pub last_ok_at: Option<i64>,
    pub last_error: String,
    pub last_fetched: i64,
    pub total_fetched: i64,
    /// When the mail that was already there was asked for, while it is still being brought over.
    pub backlog_at: Option<i64>,
    /// A password, or a sign-in at Microsoft or Google.
    pub auth: FetchAuth,
    /// The provider ended the OAuth grant: the person has to sign in again.
    pub login_expired: bool,
    /// The provider takes no passwords any more (Microsoft's "Basic authentication is disabled"):
    /// only signing in with OAuth helps.
    pub password_refused: bool,
}

/// A code to mail to a fetched address, to see whether it turns up in the fetched mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderProof {
    pub account_id: i64,
    pub address: String,
    pub code: String,
}

#[derive(Clone)]
pub struct NewFetchAccount {
    pub account_id: i64,
    pub address: String,
    pub host: String,
    pub port: u16,
    pub security: FetchSecurity,
    pub username: String,
    pub password: String,
    pub after_fetch: AfterFetch,
    pub fetch_junk: bool,
    pub interval_secs: i64,
    pub auth_serv_id: String,
}

impl std::fmt::Debug for NewFetchAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The password never into a log line.
        f.debug_struct("NewFetchAccount")
            .field("account_id", &self.account_id)
            .field("address", &self.address)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &self.username)
            .field("after_fetch", &self.after_fetch)
            .field("fetch_junk", &self.fetch_junk)
            .field("interval_secs", &self.interval_secs)
            .field("auth_serv_id", &self.auth_serv_id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Default)]
pub struct FetchAccountUpdate {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub security: Option<FetchSecurity>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub after_fetch: Option<AfterFetch>,
    pub fetch_junk: Option<bool>,
    pub interval_secs: Option<i64>,
    pub enabled: Option<bool>,
    pub auth_serv_id: Option<String>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<u16>,
    pub smtp_security: Option<SendSecurity>,
    pub send_enabled: Option<bool>,
    /// Switches the mailbox to logging in with this grant, and forgets the password. A new password
    /// on a mailbox that logs in with OAuth switches it back.
    pub oauth: Option<FetchGrant>,
}

impl std::fmt::Debug for FetchAccountUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The password never into a log line.
        f.debug_struct("FetchAccountUpdate")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &self.username)
            .field("after_fetch", &self.after_fetch)
            .field("fetch_junk", &self.fetch_junk)
            .field("interval_secs", &self.interval_secs)
            .field("enabled", &self.enabled)
            .field("auth_serv_id", &self.auth_serv_id)
            .field("smtp_host", &self.smtp_host)
            .field("smtp_port", &self.smtp_port)
            .field("smtp_security", &self.smtp_security)
            .field("send_enabled", &self.send_enabled)
            .field("oauth", &self.oauth)
            .finish_non_exhaustive()
    }
}

/// Where a message a move brings stands here; see [`Store::known_message`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownMessage {
    /// The folder's mailbox here holds it already.
    InMailbox,
    /// This email has the same bytes, in other mailboxes only.
    Elsewhere(i64),
    /// Not here yet.
    New,
}

/// Where one folder of a fetch account stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FetchFolder {
    pub uid_validity: i64,
    pub last_uid: i64,
    /// A message the server asked us to bring later; the folder waits at it.
    pub held_uid: Option<i64>,
    pub held_since: Option<i64>,
    /// Which request for the mail that was already there this folder is working on.
    pub backlog_at: Option<i64>,
    /// The next UID of that mail to look at.
    pub backlog_next: i64,
    /// The last UID that belongs to it; `None` once the folder is through, or never started.
    pub backlog_until: Option<i64>,
}

impl FetchFolder {
    /// Whether a held message has been waiting so long that it should be stepped over.
    pub fn hold_expired(&self, at: i64) -> bool {
        self.held_since.is_some_and(|since| at - since > FETCH_HOLD_LIMIT_SECS)
    }
}

const COLUMNS: &str = "id, account_id, address, host, port, security, username, after_fetch, fetch_junk, \
                       interval_secs, enabled, auth_serv_id, smtp_host, smtp_port, smtp_security, send_enabled, \
                       created_at, last_run_at, last_ok_at, last_error, last_fetched, total_fetched, backlog_at, \
                       auth, oauth_expired, password_refused, sender_verified_at IS NOT NULL";

fn from_row(row: &Row<'_>) -> rusqlite::Result<FetchAccount> {
    let security: String = row.get(5)?;
    let after: String = row.get(7)?;
    let sending: String = row.get(14)?;
    let auth: String = row.get(23)?;
    Ok(FetchAccount {
        id: row.get(0)?,
        account_id: row.get(1)?,
        address: row.get(2)?,
        host: row.get(3)?,
        port: row.get::<_, i64>(4)? as u16,
        security: FetchSecurity::parse(&security).unwrap_or(FetchSecurity::Tls),
        username: row.get(6)?,
        after_fetch: AfterFetch::parse(&after).unwrap_or(AfterFetch::MarkRead),
        fetch_junk: row.get(8)?,
        interval_secs: row.get(9)?,
        enabled: row.get(10)?,
        auth_serv_id: row.get(11)?,
        smtp_host: row.get(12)?,
        smtp_port: row.get::<_, i64>(13)? as u16,
        smtp_security: SendSecurity::parse(&sending).unwrap_or(SendSecurity::Starttls),
        send_enabled: row.get(15)?,
        created_at: row.get(16)?,
        last_run_at: row.get(17)?,
        last_ok_at: row.get(18)?,
        last_error: row.get(19)?,
        last_fetched: row.get(20)?,
        total_fetched: row.get(21)?,
        backlog_at: row.get(22)?,
        auth: FetchAuth::parse(&auth).unwrap_or(FetchAuth::Password),
        login_expired: row.get(24)?,
        password_refused: row.get(25)?,
        sender_verified: row.get(26)?,
    })
}

/// The key that seals provider passwords, made on first use.
fn secret_key(conn: &Connection) -> Result<[u8; 32]> {
    if let Some(value) = get_setting(conn, SECRET_KEY)?
        && let Ok(bytes) = hex::decode(value)
        && let Ok(key) = <[u8; 32]>::try_from(bytes)
    {
        return Ok(key);
    }
    let key = random_bytes::<32>();
    set_setting(conn, SECRET_KEY, &hex::encode(key))?;
    Ok(key)
}

fn cipher(key: &[u8; 32]) -> Result<LessSafeKey> {
    let unbound = UnboundKey::new(&AES_256_GCM, key)
        .map_err(|_| StoreError::Internal("the server's sealing key is unusable".into()))?;
    Ok(LessSafeKey::new(unbound))
}

/// The server's sealing key, ready for [`seal_with`] and [`unseal_with`] over many rows.
pub(crate) fn sealer(conn: &Connection) -> Result<LessSafeKey> {
    cipher(&secret_key(conn)?)
}

/// The sealing key if there is one yet; never makes it, so it works on a read-only connection.
pub(crate) fn existing_sealer(conn: &Connection) -> Result<Option<LessSafeKey>> {
    match get_setting(conn, SECRET_KEY)?.and_then(|value| <[u8; 32]>::try_from(hex::decode(value).ok()?).ok()) {
        Some(key) => Ok(Some(cipher(&key)?)),
        None => Ok(None),
    }
}

/// Seals a password: a fresh nonce, then the sealed bytes behind it.
pub(crate) fn seal(conn: &Connection, password: &str) -> Result<Vec<u8>> {
    seal_with(&sealer(conn)?, password, b"")
}

/// `aad` binds the sealed bytes to where they belong; the same is needed to unseal.
pub(crate) fn seal_with(key: &LessSafeKey, plain: &str, aad: &[u8]) -> Result<Vec<u8>> {
    seal_bytes(key, plain.as_bytes(), aad)
}

/// [`seal_with`] for bytes that need not be text (Space photos).
pub(crate) fn seal_bytes(key: &LessSafeKey, plain: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let nonce = random_bytes::<NONCE_LEN>();
    let mut sealed = plain.to_vec();
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut sealed)
        .map_err(|_| StoreError::Internal("sealing failed".into()))?;
    let mut out = nonce.to_vec();
    out.append(&mut sealed);
    Ok(out)
}

pub(crate) fn unseal(conn: &Connection, sealed: &[u8]) -> Result<String> {
    unseal_with(&sealer(conn)?, sealed, b"")
}

pub(crate) fn unseal_with(key: &LessSafeKey, sealed: &[u8], aad: &[u8]) -> Result<String> {
    String::from_utf8(unseal_bytes(key, sealed, aad)?)
        .map_err(|_| StoreError::Internal("a sealed value is not text".into()))
}

pub(crate) fn unseal_bytes(key: &LessSafeKey, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    if sealed.len() <= NONCE_LEN {
        return Err(StoreError::Internal("a sealed value is too short to be one".into()));
    }
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&sealed[..NONCE_LEN]);
    let mut buffer = sealed[NONCE_LEN..].to_vec();
    let plain = key
        .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut buffer)
        .map_err(|_| StoreError::Internal("a sealed value could not be read".into()))?;
    Ok(plain.to_vec())
}

/// Keeps a provider's error message short enough for a table and a page.
/// The setting that remembers when a fetched address was last mailed its proof code.
fn sender_proof_limit_key(address: &str) -> String {
    format!("sender-proof:{}", address.to_lowercase())
}

/// The setting that counts the proof codes an account had mailed today: "<since> <count>".
fn sender_proof_account_key(account_id: i64) -> String {
    format!("sender-proof-account:{account_id}")
}

fn shorten(value: &str, max: usize) -> String {
    let value = value.trim();
    match value.char_indices().nth(max) {
        Some((cut, _)) => format!("{}...", &value[..cut]),
        None => value.to_owned(),
    }
}

fn check_interval(secs: i64) -> Result<i64> {
    if !(MIN_FETCH_INTERVAL_SECS..=MAX_FETCH_INTERVAL_SECS).contains(&secs) {
        return Err(StoreError::Invalid(format!(
            "fetch every {MIN_FETCH_INTERVAL_SECS} to {MAX_FETCH_INTERVAL_SECS} seconds"
        )));
    }
    Ok(secs)
}

pub(crate) fn check_host(host: &str) -> Result<String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') || host.contains(char::is_whitespace) {
        return Err(StoreError::Invalid(format!("'{host}' is not a server name")));
    }
    // An IP literal must be public. A name is re-checked when the connection is made, so it cannot
    // resolve to a private address either.
    if let Ok(ip) = host.parse::<std::net::IpAddr>()
        && !crate::is_public_ip(ip)
    {
        return Err(StoreError::Invalid(format!("'{host}' is not a public address")));
    }
    Ok(host)
}

/// A grant has to be for a provider, with a refresh token to keep it going.
fn check_grant(grant: &FetchGrant) -> Result<()> {
    if !grant.provider.is_oauth() {
        return Err(StoreError::Invalid("an OAuth grant needs a provider".into()));
    }
    if grant.tokens.refresh_token.is_empty() || grant.tokens.access_token.is_empty() {
        return Err(StoreError::Invalid("the provider handed out no tokens to keep".into()));
    }
    Ok(())
}

/// Puts a grant on a row, sealed, and starts it afresh: not expired, no failures behind it.
fn set_grant(tx: &Connection, account_id: i64, id: i64, grant: &FetchGrant) -> Result<()> {
    let refresh = seal(tx, &grant.tokens.refresh_token)?;
    let access = seal(tx, &grant.tokens.access_token)?;
    tx.execute(
        "UPDATE fetch_accounts
         SET auth = ?2, oauth_refresh = ?3, oauth_access = ?4, oauth_expires_at = ?5, oauth_expired = 0,
             oauth_retry_at = NULL, oauth_failures = 0, password_refused = 0, last_run_at = NULL
         WHERE id = ?1 AND account_id = ?6",
        params![id, grant.provider.as_str(), refresh, access, grant.tokens.expires_at, account_id],
    )?;
    Ok(())
}

/// The user name a provider is asked for: trimmed, not empty, and without control characters, which
/// would end the line of a `LOGIN` or add fields to a SASL XOAUTH2 string.
fn check_username(username: &str) -> Result<String> {
    let username = username.trim();
    if username.is_empty() {
        return Err(StoreError::Invalid("the provider needs a user name".into()));
    }
    if username.chars().any(char::is_control) {
        return Err(StoreError::Invalid("the user name has a control character".into()));
    }
    Ok(username.to_owned())
}

impl Store {
    /// Seals a secret of the server's settings (a provider's client secret, a directory's bind
    /// password) with the same key as provider passwords, as hex for a JSON text.
    pub async fn seal_secret(&self, plain: &str) -> Result<String> {
        let plain = plain.to_owned();
        self.write(move |tx| Ok(hex::encode(seal(tx, &plain)?))).await
    }

    /// Opens what [`Store::seal_secret`] sealed.
    pub async fn unseal_secret(&self, sealed: &str) -> Result<String> {
        let sealed =
            hex::decode(sealed.trim()).map_err(|_| StoreError::Internal("a sealed setting is not hex".into()))?;
        self.read(move |conn| unseal(conn, &sealed)).await
    }

    /// The fetch accounts of one person, or of everyone.
    pub async fn fetch_accounts(&self, account_id: Option<i64>) -> Result<Vec<FetchAccount>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM fetch_accounts
                 WHERE ?1 IS NULL OR account_id = ?1 ORDER BY address"
            ))?;
            let rows = stmt.query_map(params![account_id], from_row)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    /// One fetched mailbox of this person. Every single-row function takes whose it is and asks for
    /// both, so a row id from a URL can never reach somebody else's mailbox -- not even through a
    /// caller that forgot to check.
    pub async fn fetch_account(&self, account_id: i64, id: i64) -> Result<Option<FetchAccount>> {
        self.read(move |conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {COLUMNS} FROM fetch_accounts WHERE id = ?1 AND account_id = ?2"),
                    params![id, account_id],
                    from_row,
                )
                .optional()?)
        })
        .await
    }

    /// The accounts whose turn it is, oldest run first. A run that failed waits the same interval.
    pub async fn fetch_accounts_due(&self) -> Result<Vec<FetchAccount>> {
        let at = now();
        self.read(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM fetch_accounts
                 WHERE enabled = 1 AND oauth_expired = 0
                   -- A provider that refused passwords is only asked again when somebody asks by hand.
                   AND (password_refused = 0 OR last_run_at IS NULL)
                   AND account_id IN (SELECT id FROM accounts WHERE deleted_at IS NULL)
                   AND (last_run_at IS NULL OR last_run_at + interval_secs <= ?1)
                 ORDER BY last_run_at IS NOT NULL, last_run_at"
            ))?;
            let rows = stmt.query_map(params![at], from_row)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    /// The password to send to the provider. It opens a mailbox somewhere else, so this one asks
    /// whose it is even more than the others do.
    pub async fn fetch_password(&self, account_id: i64, id: i64) -> Result<Option<String>> {
        self.read(move |conn| {
            let sealed: Option<Vec<u8>> = conn
                .query_row(
                    "SELECT password FROM fetch_accounts WHERE id = ?1 AND account_id = ?2",
                    params![id, account_id],
                    |row| row.get(0),
                )
                .optional()?;
            sealed.map(|sealed| unseal(conn, &sealed)).transpose()
        })
        .await
    }

    pub async fn create_fetch_account(&self, new: NewFetchAccount) -> Result<FetchAccount> {
        self.create_fetch_account_with(new, None).await
    }

    /// A new fetched mailbox that logs in with an OAuth grant instead of a password, when `grant`
    /// is given; its password is then left empty.
    pub async fn create_fetch_account_with(
        &self,
        new: NewFetchAccount,
        grant: Option<FetchGrant>,
    ) -> Result<FetchAccount> {
        let (local, domain) = normalize_address(&new.address)
            .map_err(|_| StoreError::Invalid(format!("'{}' is not a valid email address", new.address)))?;
        let address = format!("{local}@{domain}");
        // A fetched mailbox is one somewhere else. Refuse an address of a domain hosted here: it
        // would let an account register (and, once send is on, send as) a local address it does not
        // own -- the admin's, or another person's -- signed with this server's own key.
        if self.is_local_domain(&domain).await? {
            return Err(StoreError::Invalid(
                "this address is hosted on this server; a fetched mailbox is for a mailbox elsewhere".into(),
            ));
        }
        let host = check_host(&new.host)?;
        let interval = check_interval(new.interval_secs)?;
        let username = check_username(&new.username)?;
        if let Some(grant) = &grant {
            check_grant(grant)?;
        } else if new.password.is_empty() {
            return Err(StoreError::Invalid("the provider needs a password".into()));
        }
        let at = now();
        self.write(move |tx| {
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM fetch_accounts WHERE account_id = ?1",
                params![new.account_id],
                |row| row.get(0),
            )?;
            if count as usize >= MAX_FETCH_ACCOUNTS {
                return Err(StoreError::Invalid(format!("at most {MAX_FETCH_ACCOUNTS} fetched mailboxes")));
            }
            let taken: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM fetch_accounts WHERE account_id = ?1 AND address = ?2)",
                params![new.account_id, address],
                |row| row.get(0),
            )?;
            if taken {
                return Err(StoreError::Invalid(format!("{address} is already fetched")));
            }
            let sealed = seal(tx, if grant.is_some() { "" } else { &new.password })?;
            tx.execute(
                "INSERT INTO fetch_accounts
                     (account_id, address, host, port, security, username, password, after_fetch, fetch_junk,
                      interval_secs, auth_serv_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    new.account_id,
                    address,
                    host,
                    new.port as i64,
                    new.security.as_str(),
                    username,
                    sealed,
                    new.after_fetch.as_str(),
                    new.fetch_junk,
                    interval,
                    new.auth_serv_id.trim().to_ascii_lowercase(),
                    at,
                ],
            )?;
            let id = tx.last_insert_rowid();
            if let Some(grant) = &grant {
                set_grant(tx, new.account_id, id, grant)?;
            }
            Ok(tx.query_row(&format!("SELECT {COLUMNS} FROM fetch_accounts WHERE id = ?1"), params![id], from_row)?)
        })
        .await
    }

    /// Changes what was given and leaves the rest. A new password replaces the old one; the state of
    /// the folders stays, because the mailbox is the same one.
    pub async fn update_fetch_account(
        &self,
        account_id: i64,
        id: i64,
        update: FetchAccountUpdate,
    ) -> Result<FetchAccount> {
        let host = update.host.as_deref().map(check_host).transpose()?;
        let smtp_host = update.smtp_host.as_deref().map(check_host).transpose()?;
        let interval = update.interval_secs.map(check_interval).transpose()?;
        self.write(move |tx| {
            type Current = (String, String, i64, String, String, String, i64, String);
            let current: Option<Current> = tx
                .query_row(
                    "SELECT auth, host, port, security, username, smtp_host, smtp_port, smtp_security
                     FROM fetch_accounts WHERE id = ?1 AND account_id = ?2",
                    params![id, account_id],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                            row.get(7)?,
                        ))
                    },
                )
                .optional()?;
            let Some((auth, now_host, now_port, now_security, now_user, now_smtp, now_smtp_port, now_smtp_security)) =
                current
            else {
                return Err(StoreError::NotFound(format!("fetched mailbox {id}")));
            };
            // A grant opens the provider's own servers only: its access token goes nowhere else. So a
            // mailbox signed in at Microsoft or Google keeps the servers and the user name its sign-in
            // set, unless the same change signs in anew or goes back to a password (OAUTH-01 of the
            // 0.18.0 audit). Sending the same values again, as a form does, is no change.
            let moves_servers = host.as_ref().is_some_and(|host| *host != now_host)
                || update.port.is_some_and(|port| i64::from(port) != now_port)
                || update.security.is_some_and(|security| security.as_str() != now_security)
                || update.username.as_ref().is_some_and(|user| user.trim() != now_user)
                || smtp_host.as_ref().is_some_and(|host| *host != now_smtp)
                || update.smtp_port.is_some_and(|port| i64::from(port) != now_smtp_port)
                || update.smtp_security.is_some_and(|security| security.as_str() != now_smtp_security);
            if auth != "password" && moves_servers && update.oauth.is_none() && update.password.is_none() {
                return Err(StoreError::Invalid(
                    "a mailbox signed in at its provider keeps that provider's servers; sign in again or use a password to change them"
                        .into(),
                ));
            }
            // Every statement below asks for both, so a wrong owner changes nothing even if the
            // check above were ever removed.
            let set = |column: &str, value: &dyn rusqlite::ToSql| -> Result<()> {
                tx.execute(
                    &format!("UPDATE fetch_accounts SET {column} = ?1 WHERE id = ?2 AND account_id = ?3"),
                    params![value, id, account_id],
                )?;
                Ok(())
            };
            if let Some(host) = host {
                set("host", &host)?;
            }
            if let Some(port) = update.port {
                set("port", &(port as i64))?;
            }
            if let Some(security) = update.security {
                set("security", &security.as_str())?;
            }
            if let Some(username) = &update.username {
                set("username", &check_username(username)?)?;
            }
            if let Some(grant) = &update.oauth {
                check_grant(grant)?;
                set_grant(tx, account_id, id, grant)?;
                let sealed = seal(tx, "")?;
                set("password", &sealed)?;
            } else if let Some(password) = &update.password {
                if password.is_empty() {
                    return Err(StoreError::Invalid("the provider needs a password".into()));
                }
                let sealed = seal(tx, password)?;
                set("password", &sealed)?;
                // A password again: whatever grant there was is forgotten.
                tx.execute(
                    "UPDATE fetch_accounts
                     SET auth = 'password', oauth_refresh = NULL, oauth_access = NULL, oauth_expires_at = NULL,
                         oauth_expired = 0, oauth_retry_at = NULL, oauth_failures = 0, password_refused = 0
                     WHERE id = ?1 AND account_id = ?2",
                    params![id, account_id],
                )?;
            }
            if let Some(after) = update.after_fetch {
                set("after_fetch", &after.as_str())?;
            }
            if let Some(junk) = update.fetch_junk {
                set("fetch_junk", &junk)?;
            }
            if let Some(interval) = interval {
                set("interval_secs", &interval)?;
            }
            if let Some(enabled) = update.enabled {
                set("enabled", &enabled)?;
                // Switching it back on should not wait for the interval to pass.
                if enabled {
                    set("last_run_at", &None::<i64>)?;
                }
            }
            if let Some(name) = &update.auth_serv_id {
                set("auth_serv_id", &name.trim().to_ascii_lowercase())?;
            }
            if let Some(host) = smtp_host {
                set("smtp_host", &host)?;
            }
            if let Some(port) = update.smtp_port {
                set("smtp_port", &(port as i64))?;
            }
            if let Some(security) = update.smtp_security {
                set("smtp_security", &security.as_str())?;
            }
            if let Some(send) = update.send_enabled {
                // Sending needs somewhere to send to: a server name is what makes the difference
                // between an address that can answer and one that only claims it can. And it needs
                // proof that this account can read the mailbox -- one successful fetch -- so that a
                // row alone can never grant the right to send as an address nobody has opened.
                let (host, last_ok_at): (String, Option<i64>) = tx.query_row(
                    "SELECT smtp_host, last_ok_at FROM fetch_accounts WHERE id = ?1",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                if send && host.trim().is_empty() {
                    return Err(StoreError::Invalid(
                        "sending from this address needs the provider's outgoing server".into(),
                    ));
                }
                // A provider's server is outside by definition: nothing for an internal-only account.
                let internal_only: bool =
                    tx.query_row("SELECT internal_only FROM accounts WHERE id = ?1", [account_id], |row| row.get(0))?;
                if send && internal_only {
                    return Err(StoreError::Rule {
                        code: "internalOnly",
                        message: "this account may only send to addresses on this server".into(),
                    });
                }
                if send && last_ok_at.is_none() {
                    return Err(StoreError::Invalid(
                        "sending from this address needs one successful fetch first, to prove the mailbox is yours"
                            .into(),
                    ));
                }
                set("send_enabled", &send)?;
                // Switched on for an address that has not shown it is the owner's: the next run
                // comes at once, and it mails the address its code.
                let unproven: bool = tx.query_row(
                    "SELECT sender_verified_at IS NULL FROM fetch_accounts WHERE id = ?1",
                    params![id],
                    |row| row.get(0),
                )?;
                if send && unproven {
                    set("last_run_at", &None::<i64>)?;
                }
            }
            Ok(tx.query_row(
                &format!("SELECT {COLUMNS} FROM fetch_accounts WHERE id = ?1 AND account_id = ?2"),
                params![id, account_id],
                from_row,
            )?)
        })
        .await
    }

    /// The code to mail to a fetched address that may send but has not shown it is its owner's, when
    /// one is due: never for a verified address or one that may not send, and at most once a day
    /// for the same address, whichever rows or accounts name it, so a stranger's address is not
    /// flooded. The code stays the same until it is used, so a message that comes late still
    /// counts. The send is claimed here; [`Store::release_sender_proof`] gives it back when the
    /// message could not be queued.
    pub async fn fetch_sender_proof_due(&self, id: i64) -> Result<Option<SenderProof>> {
        let at = now();
        self.write(move |tx| {
            let row = tx
                .query_row(
                    "SELECT f.account_id, f.address, f.sender_proof, f.sender_proof_sent_at
                     FROM fetch_accounts f JOIN accounts a ON a.id = f.account_id
                     WHERE f.id = ?1 AND f.send_enabled = 1 AND f.smtp_host <> '' AND f.sender_verified_at IS NULL
                       -- The proof leaves from postmaster outside every sending limit, so only an
                       -- account that may send at all gets one (R29-01).
                       AND a.deleted_at IS NULL AND a.disabled = 0 AND a.smtp_enabled = 1 AND a.internal_only = 0
                       AND NOT EXISTS (SELECT 1 FROM send_suspensions s WHERE s.account_id = a.id AND s.until > ?2)",
                    params![id, at],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, Option<i64>>(3)?,
                        ))
                    },
                )
                .optional()?;
            let Some((account_id, address, code, sent_at)) = row else { return Ok(None) };
            if sent_at.is_some_and(|sent| at - sent < SENDER_PROOF_RESEND_SECS) {
                return Ok(None);
            }
            // Kept in the settings and not on the row, so neither a second row nor deleting and
            // adding the mailbox again sends the address another one the same day.
            let limit = sender_proof_limit_key(&address);
            let last = crate::db::get_setting(tx, &limit)?.and_then(|value| value.parse::<i64>().ok());
            if last.is_some_and(|sent| at - sent < SENDER_PROOF_RESEND_SECS) {
                return Ok(None);
            }
            // And an account cannot name new addresses all day: rows can be deleted and added again,
            // the account's own count stays (R29-01).
            let per_account = sender_proof_account_key(account_id);
            let (since, count) = crate::db::get_setting(tx, &per_account)?
                .and_then(|value| {
                    let (since, count) = value.split_once(' ')?;
                    Some((since.parse::<i64>().ok()?, count.parse::<u32>().ok()?))
                })
                .filter(|(since, _)| at - since < SENDER_PROOF_RESEND_SECS)
                .unwrap_or((at, 0));
            if count >= SENDER_PROOFS_PER_ACCOUNT {
                return Ok(None);
            }
            crate::db::set_setting(tx, &per_account, &format!("{since} {}", count + 1))?;
            crate::db::set_setting(tx, &limit, &at.to_string())?;
            // The marks of a day ago are not needed any more (R29-02).
            tx.execute(
                "DELETE FROM settings WHERE key LIKE 'sender-proof%' AND CAST(value AS INTEGER) <= ?1",
                params![at - SENDER_PROOF_RESEND_SECS],
            )?;
            let code = code.unwrap_or_else(|| hex::encode(random_bytes::<16>()));
            tx.execute(
                "UPDATE fetch_accounts SET sender_proof = ?2, sender_proof_sent_at = ?3 WHERE id = ?1",
                params![id, code, at],
            )?;
            Ok(Some(SenderProof { account_id, address, code }))
        })
        .await
    }

    /// Gives back a send claimed by [`Store::fetch_sender_proof_due`] whose message never made it into
    /// the queue, so the next run tries again instead of a day later.
    pub async fn release_sender_proof(&self, id: i64, address: String) -> Result<()> {
        self.write(move |tx| {
            tx.execute("UPDATE fetch_accounts SET sender_proof_sent_at = NULL WHERE id = ?1", params![id])?;
            crate::db::delete_setting(tx, &sender_proof_limit_key(&address))?;
            Ok(())
        })
        .await
    }

    /// The code that is out for a fetched address, while it is not verified.
    pub async fn fetch_sender_proof(&self, id: i64) -> Result<Option<String>> {
        self.read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT sender_proof FROM fetch_accounts WHERE id = ?1 AND sender_verified_at IS NULL",
                    params![id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten())
        })
        .await
    }

    /// Takes a fetched address as its owner's: the message with `code` arrived in the fetched
    /// mailbox. Only the code that is out for this row counts. Whether it did.
    pub async fn confirm_fetch_sender(&self, id: i64, code: String) -> Result<bool> {
        let at = now();
        self.write(move |tx| {
            let changed = tx.execute(
                "UPDATE fetch_accounts SET sender_verified_at = ?3, sender_proof = NULL
                 WHERE id = ?1 AND sender_proof = ?2 AND sender_verified_at IS NULL",
                params![id, code, at],
            )?;
            Ok(changed == 1)
        })
        .await
    }

    pub async fn delete_fetch_account(&self, account_id: i64, id: i64) -> Result<()> {
        self.write(move |tx| {
            let gone =
                tx.execute("DELETE FROM fetch_accounts WHERE id = ?1 AND account_id = ?2", params![id, account_id])?;
            if gone == 0 {
                return Err(StoreError::NotFound(format!("fetched mailbox {id}")));
            }
            Ok(())
        })
        .await
    }

    /// How a run went: what it brought, and what went wrong if anything did.
    pub async fn note_fetch_run(&self, id: i64, fetched: i64, error: Option<String>) -> Result<()> {
        let at = now();
        self.write(move |tx| {
            match &error {
                None => tx.execute(
                    "UPDATE fetch_accounts
                     SET last_run_at = ?2, last_ok_at = ?2, last_error = '', last_fetched = ?3, password_refused = 0,
                         total_fetched = total_fetched + ?3
                     WHERE id = ?1",
                    params![id, at, fetched],
                )?,
                Some(error) => tx.execute(
                    "UPDATE fetch_accounts
                     SET last_run_at = ?2, last_error = ?3, last_fetched = ?4,
                         total_fetched = total_fetched + ?4
                     WHERE id = ?1",
                    params![id, at, shorten(error, 500), fetched],
                )?,
            };
            Ok(())
        })
        .await
    }

    /// Where mail from this address has to leave, when it is a fetched address that may send.
    ///
    /// A reply from a free mail address only holds up if it goes out through that provider: its
    /// DMARC policy is what makes the address worth anything, and our server is not in it. Asked
    /// once per delivery attempt, by the sending account and the envelope sender together: the
    /// route hangs on the account, not on the address alone, so two people who fetch the same
    /// provider can never leave through each other's server. Mail with no account (bounces, system
    /// mail) has no fetched sender.
    pub async fn fetch_sender(&self, account_id: i64, address: &str) -> Result<Option<FetchSender>> {
        let Ok((local, domain)) = normalize_address(address) else {
            return Ok(None);
        };
        let address = format!("{local}@{domain}");
        self.read(move |conn| {
            let found = conn
                .query_row(
                    "SELECT account_id, address, smtp_host, smtp_port, smtp_security, username, password, id, auth
                     FROM fetch_accounts
                     WHERE account_id = ?2 AND address = ?1 AND send_enabled = 1 AND smtp_host <> ''
                       AND sender_verified_at IS NOT NULL",
                    params![address, account_id],
                    |row| {
                        let security: String = row.get(4)?;
                        let sealed: Vec<u8> = row.get(6)?;
                        let auth: String = row.get(8)?;
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, i64>(3)? as u16,
                            SendSecurity::parse(&security).unwrap_or(SendSecurity::Starttls),
                            row.get::<_, String>(5)?,
                            sealed,
                            row.get::<_, i64>(7)?,
                            FetchAuth::parse(&auth).unwrap_or(FetchAuth::Password),
                        ))
                    },
                )
                .optional()?;
            let Some((account_id, address, host, port, security, username, sealed, fetch_id, auth)) = found else {
                return Ok(None);
            };
            Ok(Some(FetchSender {
                account_id,
                fetch_id,
                address,
                host,
                port,
                security,
                username,
                password: unseal(conn, &sealed)?,
                auth,
            }))
        })
        .await
    }

    /// The OAuth grant of a fetched mailbox, unsealed. Only for renewing its tokens and logging in.
    pub async fn fetch_oauth(&self, account_id: i64, id: i64) -> Result<Option<FetchOAuth>> {
        self.read(move |conn| {
            type Row = (String, Option<Vec<u8>>, Option<Vec<u8>>, Option<i64>, bool, Option<i64>, i64);
            let found: Option<Row> = conn
                .query_row(
                    "SELECT auth, oauth_refresh, oauth_access, oauth_expires_at, oauth_expired, oauth_retry_at,
                            oauth_failures
                     FROM fetch_accounts WHERE id = ?1 AND account_id = ?2",
                    params![id, account_id],
                    |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?))
                    },
                )
                .optional()?;
            let Some((auth, refresh, access, expires_at, expired, retry_at, failures)) = found else {
                return Ok(None);
            };
            Ok(Some(FetchOAuth {
                provider: FetchAuth::parse(&auth).unwrap_or(FetchAuth::Password),
                refresh_token: refresh.map(|sealed| unseal(conn, &sealed)).transpose()?,
                access_token: access.map(|sealed| unseal(conn, &sealed)).transpose()?,
                expires_at,
                expired,
                retry_at,
                failures,
            }))
        })
        .await
    }

    /// Keeps what the token endpoint handed out. A refresh token only when a new one came: providers
    /// that rotate them send one every time, the others never do, and the old one stays good.
    pub async fn store_fetch_tokens(
        &self,
        id: i64,
        access_token: String,
        expires_at: i64,
        refresh_token: Option<String>,
    ) -> Result<()> {
        self.write(move |tx| {
            let access = seal(tx, &access_token)?;
            tx.execute(
                "UPDATE fetch_accounts
                 SET oauth_access = ?2, oauth_expires_at = ?3, oauth_expired = 0, oauth_retry_at = NULL,
                     oauth_failures = 0
                 WHERE id = ?1 AND auth <> 'password'",
                params![id, access, expires_at],
            )?;
            if let Some(refresh) = refresh_token.filter(|token| !token.is_empty()) {
                let sealed = seal(tx, &refresh)?;
                tx.execute(
                    "UPDATE fetch_accounts SET oauth_refresh = ?2 WHERE id = ?1 AND auth <> 'password'",
                    params![id, sealed],
                )?;
            }
            Ok(())
        })
        .await
    }

    /// Forgets the access token, for one the provider refused although it had not run out: the
    /// next login makes a new one.
    pub async fn forget_fetch_access_token(&self, id: i64) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "UPDATE fetch_accounts SET oauth_access = NULL, oauth_expires_at = NULL WHERE id = ?1",
                params![id],
            )?;
            Ok(())
        })
        .await
    }

    /// The token endpoint did not help. `ended` is a provider that said the grant is over: the
    /// mailbox then waits for a new sign-in and says so. Otherwise the next attempt waits until
    /// `retry_at`. Answers whether the grant ended just now, so the person is told once, not on every
    /// run.
    pub async fn note_fetch_token_failure(&self, id: i64, ended: bool, retry_at: i64) -> Result<bool> {
        self.write(move |tx| {
            if ended {
                let changed = tx.execute(
                    "UPDATE fetch_accounts
                     SET oauth_expired = 1, oauth_access = NULL, oauth_expires_at = NULL, oauth_retry_at = NULL
                     WHERE id = ?1 AND oauth_expired = 0",
                    params![id],
                )?;
                return Ok(changed > 0);
            }
            tx.execute(
                "UPDATE fetch_accounts SET oauth_retry_at = ?2, oauth_failures = oauth_failures + 1 WHERE id = ?1",
                params![id, retry_at],
            )?;
            Ok(false)
        })
        .await
    }

    /// The provider said it takes no passwords any more. Runs stop until the mailbox signs in with
    /// OAuth instead; answers whether this is news, so the person is told once.
    pub async fn note_fetch_password_refused(&self, id: i64) -> Result<bool> {
        self.write(move |tx| {
            let changed = tx.execute(
                "UPDATE fetch_accounts SET password_refused = 1 WHERE id = ?1 AND auth = 'password' AND password_refused = 0",
                params![id],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    /// Lets the next run start at once, whatever the interval says.
    pub async fn fetch_account_due_now(&self, account_id: i64, id: i64) -> Result<()> {
        self.write(move |tx| {
            let changed = tx.execute(
                "UPDATE fetch_accounts SET last_run_at = NULL WHERE id = ?1 AND account_id = ?2",
                params![id, account_id],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(format!("fetched mailbox {id}")));
            }
            Ok(())
        })
        .await
    }

    /// Asks for the mail that was already in this mailbox, and for it to start right away. The
    /// runs work through it next to the new mail until it is all here; asking again while it runs
    /// starts it over, and what already arrived is recognised and not brought twice.
    pub async fn request_fetch_backlog(&self, account_id: i64, id: i64) -> Result<()> {
        let at = now();
        self.write(move |tx| {
            let changed = tx.execute(
                "UPDATE fetch_accounts SET backlog_at = ?3, last_run_at = NULL WHERE id = ?1 AND account_id = ?2",
                params![id, account_id, at],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(format!("fetched mailbox {id}")));
            }
            Ok(())
        })
        .await
    }

    /// Marks the mail that was already there as brought -- but only the request that was worked on:
    /// one that came in meanwhile stays, and the next run starts it.
    pub async fn finish_fetch_backlog(&self, id: i64, at: i64) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "UPDATE fetch_accounts SET backlog_at = NULL WHERE id = ?1 AND backlog_at = ?2",
                params![id, at],
            )?;
            Ok(())
        })
        .await
    }

    /// Whether a message is already in somebody's mailbox: by its Message-ID where it has one, by
    /// its bytes where it has none. For mail that was already at a provider, which may have come
    /// here by any way at all -- fetched long ago, imported, or sent here directly as well.
    pub async fn holds_message(&self, account_id: i64, message_id: Option<String>, blob: BlobHash) -> Result<bool> {
        let message_id = message_id
            .map(|id| id.trim().trim_start_matches('<').trim_end_matches('>').to_owned())
            .filter(|id| !id.is_empty());
        self.read(move |conn| {
            let found: bool = match message_id {
                Some(message_id) => conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM emails WHERE account_id = ?1 AND message_id = ?2)",
                    params![account_id, message_id],
                    |row| row.get(0),
                )?,
                None => conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM emails WHERE account_id = ?1 AND blob_hash = ?2)",
                    params![account_id, blob.as_str()],
                    |row| row.get(0),
                )?,
            };
            Ok(found)
        })
        .await
    }

    /// Where a message a move brings stands in the mailbox here, for one folder's mailbox
    /// (`mailbox_id`). With a Message-ID, the emails under it are looked at; without one, the
    /// emails with the same bytes. One of them in that mailbox already: [`KnownMessage::InMailbox`]
    /// (a round again, or mail that came here directly while the MX records changed). Else one with
    /// the same bytes elsewhere: [`KnownMessage::Elsewhere`], the old provider shows it in several
    /// folders (Gmail's labels) and it goes into this one as well. Else it is new, also when
    /// another message carries the same Message-ID.
    pub async fn known_message(
        &self,
        account_id: i64,
        mailbox_id: i64,
        message_id: Option<String>,
        blob: BlobHash,
    ) -> Result<KnownMessage> {
        let message_id = message_id
            .map(|id| id.trim().trim_start_matches('<').trim_end_matches('>').to_owned())
            .filter(|id| !id.is_empty());
        self.read(move |conn| {
            let (column, value) = match message_id {
                Some(message_id) => ("message_id", message_id),
                None => ("blob_hash", blob.as_str().to_owned()),
            };
            let mut stmt = conn.prepare(&format!(
                "SELECT e.id, e.blob_hash = ?3,
                        EXISTS (SELECT 1 FROM email_mailboxes m WHERE m.email_id = e.id AND m.mailbox_id = ?4)
                 FROM emails e WHERE e.account_id = ?1 AND e.{column} = ?2 ORDER BY e.id"
            ))?;
            let rows = stmt.query_map(params![account_id, value, blob.as_str(), mailbox_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?, row.get::<_, bool>(2)?))
            })?;
            let mut same_bytes = None;
            for row in rows {
                let (id, same, in_mailbox) = row?;
                if in_mailbox {
                    return Ok(KnownMessage::InMailbox);
                }
                if same && same_bytes.is_none() {
                    same_bytes = Some(id);
                }
            }
            Ok(same_bytes.map_or(KnownMessage::New, KnownMessage::Elsewhere))
        })
        .await
    }

    pub async fn fetch_folder(&self, fetch_id: i64, folder: String) -> Result<Option<FetchFolder>> {
        self.read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT uid_validity, last_uid, held_uid, held_since, backlog_at, backlog_next, backlog_until
                     FROM fetch_state WHERE fetch_id = ?1 AND folder = ?2",
                    params![fetch_id, folder],
                    |row| {
                        Ok(FetchFolder {
                            uid_validity: row.get(0)?,
                            last_uid: row.get(1)?,
                            held_uid: row.get(2)?,
                            held_since: row.get(3)?,
                            backlog_at: row.get(4)?,
                            backlog_next: row.get(5)?,
                            backlog_until: row.get(6)?,
                        })
                    },
                )
                .optional()?)
        })
        .await
    }

    /// Remembers how far a folder was read. A folder that was renumbered starts over.
    pub async fn set_fetch_folder(&self, fetch_id: i64, folder: String, state: FetchFolder) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "INSERT INTO fetch_state (fetch_id, folder, uid_validity, last_uid, held_uid, held_since,
                                          backlog_at, backlog_next, backlog_until)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT (fetch_id, folder) DO UPDATE SET
                     uid_validity = excluded.uid_validity,
                     last_uid = excluded.last_uid,
                     held_uid = excluded.held_uid,
                     held_since = excluded.held_since,
                     backlog_at = excluded.backlog_at,
                     backlog_next = excluded.backlog_next,
                     backlog_until = excluded.backlog_until",
                params![
                    fetch_id,
                    folder,
                    state.uid_validity,
                    state.last_uid,
                    state.held_uid,
                    state.held_since,
                    state.backlog_at,
                    state.backlog_next,
                    state.backlog_until
                ],
            )?;
            Ok(())
        })
        .await
    }

    /// Remembers a message and says whether this mailbox brought it before. One step, so two runs
    /// at once cannot both decide that a message is new.
    /// Whether this mailbox has already brought a message with this key, without recording anything.
    /// The worker asks this before delivering, and only records it as seen once it was really taken.
    pub async fn is_fetch_seen(&self, fetch_id: i64, key: String) -> Result<bool> {
        self.read(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM fetch_seen WHERE fetch_id = ?1 AND key = ?2)",
                params![fetch_id, key],
                |row| row.get(0),
            )?)
        })
        .await
    }

    pub async fn mark_fetch_seen(&self, fetch_id: i64, key: String) -> Result<bool> {
        let at = now();
        self.write(move |tx| {
            let added = tx.execute(
                "INSERT INTO fetch_seen (fetch_id, key, seen_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (fetch_id, key) DO NOTHING",
                params![fetch_id, key, at],
            )?;
            Ok(added == 0)
        })
        .await
    }

    /// Forgets the names of messages nobody will offer again.
    pub async fn prune_fetch_seen(&self) -> Result<usize> {
        let before = now() - FETCH_SEEN_SECS;
        self.write(move |tx| Ok(tx.execute("DELETE FROM fetch_seen WHERE seen_at < ?1", params![before])?)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewAccount, Role};

    #[test]
    fn debug_leaves_the_passwords_out() {
        let new = NewFetchAccount {
            account_id: 1,
            address: "leni@example.net".into(),
            host: "imap.example.net".into(),
            port: 993,
            security: FetchSecurity::Tls,
            username: "leni".into(),
            password: "hunter2-plaintext".into(),
            after_fetch: AfterFetch::MarkRead,
            fetch_junk: false,
            interval_secs: 300,
            auth_serv_id: "mail.example.org".into(),
        };
        let update = FetchAccountUpdate { password: Some("hunter2-plaintext".into()), ..Default::default() };
        let sender = FetchSender {
            account_id: 1,
            fetch_id: 2,
            address: "leni@example.net".into(),
            host: "smtp.example.net".into(),
            port: 465,
            security: SendSecurity::Tls,
            username: "leni".into(),
            password: "hunter2-plaintext".into(),
            auth: FetchAuth::Password,
        };
        for shown in [format!("{new:?}"), format!("{update:?}"), format!("{sender:?}")] {
            assert!(!shown.contains("hunter2-plaintext"), "{shown}");
        }
        assert!(format!("{new:?}").contains("imap.example.net"));
    }

    /// A store with one person in it, who is about to have mail fetched for them.
    async fn store_with_person() -> (Store, tempfile::TempDir, i64) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        store.create_domain("uwu.test").await.unwrap();
        let account = NewAccount {
            address: "mini@uwu.test".into(),
            display_name: String::new(),
            password: None,
            role: Role::User,
            quota_bytes: 0,
            protocols: None,
        };
        let id = store.create_account(account).await.unwrap().id;
        (store, dir, id)
    }

    fn new_account(account_id: i64) -> NewFetchAccount {
        NewFetchAccount {
            account_id,
            address: "Mini@Example.COM".into(),
            host: "imap.example.com".into(),
            port: 993,
            security: FetchSecurity::Tls,
            username: "mini@example.com".into(),
            password: "secret-at-the-provider".into(),
            after_fetch: AfterFetch::MarkRead,
            fetch_junk: true,
            interval_secs: DEFAULT_FETCH_INTERVAL_SECS,
            auth_serv_id: String::new(),
        }
    }

    fn grant(provider: FetchAuth) -> FetchGrant {
        FetchGrant {
            provider,
            tokens: FetchTokens {
                access_token: "access".into(),
                expires_at: now() + 3600,
                refresh_token: "refresh".into(),
            },
        }
    }

    /// OAUTH-01 of the 0.18.0 audit: the access token of a grant goes to the provider's servers
    /// only, so a signed-in mailbox cannot be pointed at other ones.
    #[tokio::test]
    async fn a_signed_in_mailbox_keeps_its_providers_servers() {
        let (store, _dir, account_id) = store_with_person().await;
        let mut new = new_account(account_id);
        new.host = "outlook.office365.com".into();
        let fetched = store.create_fetch_account_with(new, Some(grant(FetchAuth::Microsoft))).await.unwrap();
        let moves = [
            FetchAccountUpdate { host: Some("imap.example.net".into()), ..Default::default() },
            FetchAccountUpdate { port: Some(143), ..Default::default() },
            FetchAccountUpdate { username: Some("someone@example.net".into()), ..Default::default() },
            FetchAccountUpdate { smtp_host: Some("smtp.example.net".into()), ..Default::default() },
            FetchAccountUpdate { smtp_port: Some(25), ..Default::default() },
        ];
        for update in moves {
            let refused = store.update_fetch_account(account_id, fetched.id, update.clone()).await;
            assert!(matches!(refused, Err(StoreError::Invalid(_))), "{update:?}");
        }
        let kept = store.fetch_account(account_id, fetched.id).await.unwrap().unwrap();
        assert_eq!(kept.host, "outlook.office365.com");
        assert_eq!(kept.username, "mini@example.com");
        // Other settings still change, the same servers may be sent again, and the servers change
        // together with a new grant or a password.
        let update = FetchAccountUpdate {
            interval_secs: Some(600),
            host: Some("Outlook.Office365.com".into()),
            port: Some(993),
            username: Some("mini@example.com".into()),
            ..Default::default()
        };
        store.update_fetch_account(account_id, fetched.id, update).await.unwrap();
        let update = FetchAccountUpdate {
            host: Some("imap.gmail.com".into()),
            oauth: Some(grant(FetchAuth::Google)),
            ..Default::default()
        };
        store.update_fetch_account(account_id, fetched.id, update).await.unwrap();
        let update = FetchAccountUpdate {
            host: Some("imap.example.net".into()),
            password: Some("app-password".into()),
            ..Default::default()
        };
        let moved = store.update_fetch_account(account_id, fetched.id, update).await.unwrap();
        assert_eq!(moved.host, "imap.example.net");
        // With a password, the servers are the person's to choose.
        let update = FetchAccountUpdate { host: Some("imap.example.org".into()), ..Default::default() };
        store.update_fetch_account(account_id, fetched.id, update).await.unwrap();
    }

    /// OAUTH-06: a control character in the user name would end a LOGIN line or add SASL fields.
    #[tokio::test]
    async fn a_user_name_has_no_control_characters() {
        let (store, _dir, account_id) = store_with_person().await;
        let mut new = new_account(account_id);
        new.username = "mini\u{1}auth=x@example.com".into();
        assert!(matches!(store.create_fetch_account(new).await, Err(StoreError::Invalid(_))));
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();
        let update = FetchAccountUpdate { username: Some("mini\r\n@example.com".into()), ..Default::default() };
        let refused = store.update_fetch_account(account_id, fetched.id, update).await;
        assert!(matches!(refused, Err(StoreError::Invalid(_))));
    }

    #[tokio::test]
    async fn the_password_comes_back_but_is_not_in_the_table() {
        let (store, _dir, account_id) = store_with_person().await;
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();
        assert_eq!(fetched.address, "mini@example.com", "the address is normalized");

        assert_eq!(
            store.fetch_password(account_id, fetched.id).await.unwrap().as_deref(),
            Some("secret-at-the-provider")
        );
        let stored: Vec<u8> = store
            .read(move |conn| {
                Ok(conn.query_row("SELECT password FROM fetch_accounts WHERE id = ?1", params![fetched.id], |row| {
                    row.get(0)
                })?)
            })
            .await
            .unwrap();
        assert!(
            !String::from_utf8_lossy(&stored).contains("secret-at-the-provider"),
            "the password is not in the table as text"
        );
    }

    #[tokio::test]
    async fn a_second_mailbox_for_the_same_address_is_refused() {
        let (store, _dir, account_id) = store_with_person().await;
        store.create_fetch_account(new_account(account_id)).await.unwrap();
        let again = store.create_fetch_account(new_account(account_id)).await;
        assert!(matches!(again, Err(StoreError::Invalid(_))));
    }

    #[tokio::test]
    async fn only_mailboxes_whose_turn_it_is_are_due() {
        let (store, _dir, account_id) = store_with_person().await;
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();
        assert_eq!(store.fetch_accounts_due().await.unwrap().len(), 1, "a mailbox that never ran is due");

        store.note_fetch_run(fetched.id, 3, None).await.unwrap();
        assert!(store.fetch_accounts_due().await.unwrap().is_empty(), "not again before the interval");
        assert_eq!(store.fetch_account(account_id, fetched.id).await.unwrap().unwrap().total_fetched, 3);

        store.fetch_account_due_now(account_id, fetched.id).await.unwrap();
        assert_eq!(store.fetch_accounts_due().await.unwrap().len(), 1, "asking for it now works");

        store
            .update_fetch_account(
                account_id,
                fetched.id,
                FetchAccountUpdate { enabled: Some(false), ..Default::default() },
            )
            .await
            .unwrap();
        assert!(store.fetch_accounts_due().await.unwrap().is_empty(), "a mailbox that is off is never due");
    }

    #[tokio::test]
    async fn a_folder_remembers_where_it_stood_and_what_it_held() {
        let (store, _dir, account_id) = store_with_person().await;
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();

        let state =
            FetchFolder { uid_validity: 7, last_uid: 42, held_uid: None, held_since: None, ..Default::default() };
        store.set_fetch_folder(fetched.id, "INBOX".into(), state).await.unwrap();
        assert_eq!(store.fetch_folder(fetched.id, "INBOX".into()).await.unwrap(), Some(state));

        let held = FetchFolder { held_uid: Some(43), held_since: Some(now()), ..state };
        store.set_fetch_folder(fetched.id, "INBOX".into(), held).await.unwrap();
        let read = store.fetch_folder(fetched.id, "INBOX".into()).await.unwrap().unwrap();
        assert_eq!(read.held_uid, Some(43));
        assert!(!read.hold_expired(now()), "a message that just arrived is not stuck yet");
        assert!(read.hold_expired(now() + FETCH_HOLD_LIMIT_SECS + 1), "one that waited a day is");
    }

    #[tokio::test]
    async fn a_message_is_only_brought_once() {
        let (store, _dir, account_id) = store_with_person().await;
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();

        let one = "<one@example.com>".to_owned();
        assert!(!store.mark_fetch_seen(fetched.id, one.clone()).await.unwrap(), "the first time it is new");
        assert!(store.mark_fetch_seen(fetched.id, one).await.unwrap(), "the second time it is known");
        assert!(
            !store.mark_fetch_seen(fetched.id, "<two@example.com>".into()).await.unwrap(),
            "another message is its own"
        );
    }

    #[tokio::test]
    async fn deleting_the_mailbox_takes_its_state_with_it() {
        let (store, _dir, account_id) = store_with_person().await;
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();
        let state =
            FetchFolder { uid_validity: 1, last_uid: 5, held_uid: None, held_since: None, ..Default::default() };
        store.set_fetch_folder(fetched.id, "INBOX".into(), state).await.unwrap();
        store.mark_fetch_seen(fetched.id, "<one@example.com>".into()).await.unwrap();

        store.delete_fetch_account(account_id, fetched.id).await.unwrap();
        assert!(store.fetch_folder(fetched.id, "INBOX".into()).await.unwrap().is_none());
        let remembered: i64 = store
            .read(move |conn| {
                Ok(conn.query_row("SELECT COUNT(*) FROM fetch_seen WHERE fetch_id = ?1", params![fetched.id], {
                    |row| row.get(0)
                })?)
            })
            .await
            .unwrap();
        assert_eq!(remembered, 0, "and what it remembered is gone with it");
    }

    #[tokio::test]
    async fn nobody_reaches_another_persons_fetched_mailbox() {
        let (store, _dir, account_id) = store_with_person().await;
        let other = store
            .create_account(NewAccount {
                address: "leni@uwu.test".into(),
                display_name: String::new(),
                password: None,
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap()
            .id;
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();

        // Knowing the row id is not enough: every single-row function asks whose it is.
        assert!(store.fetch_account(other, fetched.id).await.unwrap().is_none());
        assert!(store.fetch_password(other, fetched.id).await.unwrap().is_none(), "least of all the password");
        assert!(matches!(
            store.update_fetch_account(other, fetched.id, FetchAccountUpdate::default()).await,
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(store.fetch_account_due_now(other, fetched.id).await, Err(StoreError::NotFound(_))));
        assert!(matches!(store.delete_fetch_account(other, fetched.id).await, Err(StoreError::NotFound(_))));

        // Nothing of it was changed or taken away by trying.
        let mine = store.fetch_account(account_id, fetched.id).await.unwrap().unwrap();
        assert_eq!(mine.host, "imap.example.com");
        assert_eq!(
            store.fetch_password(account_id, fetched.id).await.unwrap().as_deref(),
            Some("secret-at-the-provider")
        );

        // Turning the host into one's own server is the point of asking: that is where the
        // provider's password would be sent on the next run.
        let hijack = FetchAccountUpdate { host: Some("imap.attacker.example".into()), ..Default::default() };
        assert!(store.update_fetch_account(other, fetched.id, hijack).await.is_err());
        assert_eq!(store.fetch_account(account_id, fetched.id).await.unwrap().unwrap().host, "imap.example.com");

        // And a listing only ever shows one's own.
        assert!(store.fetch_accounts(Some(other)).await.unwrap().is_empty());
        assert_eq!(store.fetch_accounts(Some(account_id)).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn answering_from_a_fetched_address_needs_a_server_and_one_owner() {
        let (store, _dir, account_id) = store_with_person().await;
        let other = store
            .create_account(NewAccount {
                address: "leni@uwu.test".into(),
                display_name: String::new(),
                password: None,
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap()
            .id;
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();
        let address = fetched.address.clone();

        // Fetching alone says nothing about sending: the address cannot be sent from yet.
        assert!(!store.account_owns_address(account_id, &address).await.unwrap());
        assert!(store.fetch_sender(account_id, &address).await.unwrap().is_none());

        // And it cannot be switched on without somewhere to send to.
        let just_on = FetchAccountUpdate { send_enabled: Some(true), ..Default::default() };
        assert!(matches!(
            store.update_fetch_account(account_id, fetched.id, just_on).await,
            Err(StoreError::Invalid(_))
        ));
        assert!(!store.account_owns_address(account_id, &address).await.unwrap());

        // A server can be saved, but sending stays off until a fetch has proven the mailbox is ours.
        let set_server = FetchAccountUpdate {
            smtp_host: Some("smtp.example.com".into()),
            smtp_port: Some(465),
            smtp_security: Some(SendSecurity::Tls),
            ..Default::default()
        };
        store.update_fetch_account(account_id, fetched.id, set_server).await.unwrap();
        let too_early = FetchAccountUpdate { send_enabled: Some(true), ..Default::default() };
        assert!(
            matches!(store.update_fetch_account(account_id, fetched.id, too_early).await, Err(StoreError::Invalid(_))),
            "send is refused before any successful fetch"
        );
        assert!(!store.account_owns_address(account_id, &address).await.unwrap());

        // One successful fetch lets the switch go on, but it only proves the login, not the address
        // typed in next to it (M-01): sending waits until the code mailed to the address arrives.
        store.note_fetch_run(fetched.id, 1, None).await.unwrap();
        let turn_on = FetchAccountUpdate { send_enabled: Some(true), ..Default::default() };
        let saved = store.update_fetch_account(account_id, fetched.id, turn_on).await.unwrap();
        assert!(saved.send_enabled && saved.smtp_port == 465);
        assert!(!saved.sender_verified);
        assert!(saved.last_run_at.is_none(), "the next run comes at once, to mail the code");
        assert!(!store.account_owns_address(account_id, &address).await.unwrap(), "not before the proof");
        assert!(store.fetch_sender(account_id, &address).await.unwrap().is_none());

        // A message that could not be queued gives its send back: the next run tries again, same code.
        let first = store.fetch_sender_proof_due(fetched.id).await.unwrap().unwrap();
        store.release_sender_proof(fetched.id, first.address.clone()).await.unwrap();
        let proof = store.fetch_sender_proof_due(fetched.id).await.unwrap().unwrap();
        assert_eq!(proof.code, first.code);
        assert_eq!((proof.account_id, proof.address.as_str()), (account_id, address.as_str()));
        assert_eq!(proof.code.len(), 32);
        assert!(store.fetch_sender_proof_due(fetched.id).await.unwrap().is_none(), "mailed at most once a day");
        assert_eq!(store.fetch_sender_proof(fetched.id).await.unwrap().as_deref(), Some(proof.code.as_str()));
        assert!(!store.confirm_fetch_sender(fetched.id, "0".repeat(32)).await.unwrap(), "only its own code counts");
        assert!(!store.account_owns_address(account_id, &address).await.unwrap());
        assert!(store.confirm_fetch_sender(fetched.id, proof.code.clone()).await.unwrap());
        assert!(!store.confirm_fetch_sender(fetched.id, proof.code).await.unwrap(), "a code counts once");
        assert!(store.fetch_account(account_id, fetched.id).await.unwrap().unwrap().sender_verified);
        assert!(store.fetch_sender_proof(fetched.id).await.unwrap().is_none());
        assert!(store.fetch_sender_proof_due(fetched.id).await.unwrap().is_none(), "nothing to mail once proven");

        // Now the owner may answer from it -- and only the owner.
        assert!(store.account_owns_address(account_id, &address).await.unwrap());
        assert!(!store.account_owns_address(other, &address).await.unwrap(), "not somebody else's address");

        // What the delivery worker needs to send it: the provider's server and the login.
        let sender = store.fetch_sender(account_id, &address).await.unwrap().unwrap();
        assert_eq!((sender.host.as_str(), sender.port), ("smtp.example.com", 465));
        assert_eq!(sender.security, SendSecurity::Tls);
        assert_eq!(sender.username, "mini@example.com");
        assert_eq!(sender.password, "secret-at-the-provider", "the same one that opens the mailbox");
        assert_eq!(sender.account_id, account_id);

        // Another account asking for the same address gets nothing: the route is the account's own.
        assert!(store.fetch_sender(other, &address).await.unwrap().is_none());

        // Switched off again, the address stops being one to send from at once.
        let off = FetchAccountUpdate { send_enabled: Some(false), ..Default::default() };
        store.update_fetch_account(account_id, fetched.id, off).await.unwrap();
        assert!(!store.account_owns_address(account_id, &address).await.unwrap());
        assert!(store.fetch_sender(account_id, &address).await.unwrap().is_none());
        // An account that may only send internally loses the provider route, and cannot turn it on.
        let turn_on = FetchAccountUpdate { send_enabled: Some(true), ..Default::default() };
        store.update_fetch_account(account_id, fetched.id, turn_on).await.unwrap();
        let internal = crate::AccountUpdate { internal_only: Some(true), ..Default::default() };
        store.update_account("mini@uwu.test", internal).await.unwrap();
        assert!(store.fetch_sender(account_id, &address).await.unwrap().is_none(), "switched off with the flag");
        let again = FetchAccountUpdate { send_enabled: Some(true), ..Default::default() };
        assert!(matches!(
            store.update_fetch_account(account_id, fetched.id, again).await,
            Err(StoreError::Rule { code: "internalOnly", .. })
        ));
    }

    #[tokio::test]
    async fn two_accounts_fetching_the_same_address_keep_their_own_outgoing_server() {
        // Two people may legitimately fetch the same shared mailbox; neither may leave through the
        // other's provider, and neither may read the other's outbound mail. The route is keyed on
        // the account, not on the address alone (S-1).
        let (store, _dir, a) = store_with_person().await;
        let b = store
            .create_account(NewAccount {
                address: "leni@uwu.test".into(),
                display_name: String::new(),
                password: None,
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap()
            .id;

        let shared = |account_id| NewFetchAccount { account_id, ..new_account(account_id) };
        let a_row = store.create_fetch_account(shared(a)).await.unwrap();
        let b_row = store.create_fetch_account(shared(b)).await.unwrap();
        let address = a_row.address.clone();
        assert_eq!(address, b_row.address, "the same shared address, two accounts");

        for (id, row, host) in [(a, a_row.id, "smtp.a.example"), (b, b_row.id, "smtp.b.example")] {
            store.note_fetch_run(row, 1, None).await.unwrap();
            let on = FetchAccountUpdate {
                smtp_host: Some(host.into()),
                smtp_port: Some(465),
                smtp_security: Some(SendSecurity::Tls),
                send_enabled: Some(true),
                ..Default::default()
            };
            store.update_fetch_account(id, row, on).await.unwrap();
        }
        // The address gets one proof a day, whichever account asks: the second waits its turn.
        let proof = store.fetch_sender_proof_due(a_row.id).await.unwrap().unwrap();
        assert!(store.confirm_fetch_sender(a_row.id, proof.code).await.unwrap());
        assert!(store.fetch_sender_proof_due(b_row.id).await.unwrap().is_none(), "one a day per address");
        // A day later (the mark wiped by hand here) it is the second account's turn.
        assert!(store.delete_setting(&sender_proof_limit_key(&address)).await.unwrap());
        let proof = store.fetch_sender_proof_due(b_row.id).await.unwrap().unwrap();
        assert!(store.confirm_fetch_sender(b_row.id, proof.code).await.unwrap());

        // Each account routes through its own server, whatever the row order in the table is.
        assert_eq!(store.fetch_sender(a, &address).await.unwrap().unwrap().host, "smtp.a.example");
        assert_eq!(store.fetch_sender(b, &address).await.unwrap().unwrap().host, "smtp.b.example");
    }

    #[tokio::test]
    async fn proof_codes_stay_within_what_the_account_may_send() {
        // The proof leaves outside every sending limit, so an account naming address after address
        // gets a few a day at most, and one that may not send gets none (R29-01).
        let (store, _dir, account_id) = store_with_person().await;
        let ready = async |address: String| {
            let row = store.create_fetch_account(NewFetchAccount { address, ..new_account(account_id) }).await.unwrap();
            store.note_fetch_run(row.id, 1, None).await.unwrap();
            let on = FetchAccountUpdate {
                smtp_host: Some("smtp.example.com".into()),
                smtp_port: Some(465),
                smtp_security: Some(SendSecurity::Tls),
                send_enabled: Some(true),
                ..Default::default()
            };
            store.update_fetch_account(account_id, row.id, on).await.unwrap();
            row.id
        };

        let disabled = crate::AccountUpdate { disabled: Some(true), ..Default::default() };
        store.update_account("mini@uwu.test", disabled).await.unwrap();
        let row = ready("first@example.com".into()).await;
        assert!(store.fetch_sender_proof_due(row).await.unwrap().is_none(), "a disabled account gets none");
        let enabled = crate::AccountUpdate { disabled: Some(false), ..Default::default() };
        store.update_account("mini@uwu.test", enabled).await.unwrap();
        assert!(store.fetch_sender_proof_due(row).await.unwrap().is_some());
        store.delete_fetch_account(account_id, row).await.unwrap();

        for n in 1..SENDER_PROOFS_PER_ACCOUNT {
            let row = ready(format!("victim{n}@example.com")).await;
            assert!(store.fetch_sender_proof_due(row).await.unwrap().is_some(), "proof {n}");
            store.delete_fetch_account(account_id, row).await.unwrap();
        }
        let row = ready("one-more@example.com".into()).await;
        assert!(store.fetch_sender_proof_due(row).await.unwrap().is_none(), "the day's count is used up");

        // A day later the count starts again, and the old marks are cleared on the way.
        let yesterday = now() - SENDER_PROOF_RESEND_SECS;
        store.set_setting(&sender_proof_account_key(account_id), &format!("{yesterday} 99")).await.unwrap();
        store.set_setting(&sender_proof_limit_key("victim1@example.com"), &yesterday.to_string()).await.unwrap();
        assert!(store.fetch_sender_proof_due(row).await.unwrap().is_some());
        assert!(store.setting(&sender_proof_limit_key("victim1@example.com")).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_fetched_address_of_a_hosted_domain_is_refused() {
        // A fetched mailbox is one somewhere else. An address of a domain hosted here would let an
        // account claim (and, with send on, impersonate) a local address it does not own (S-2).
        let (store, _dir, account_id) = store_with_person().await;
        let local = NewFetchAccount { address: "admin@uwu.test".into(), ..new_account(account_id) };
        assert!(matches!(store.create_fetch_account(local).await, Err(StoreError::Invalid(_))));
    }

    #[tokio::test]
    async fn a_private_or_loopback_host_is_refused() {
        // A fetched mailbox must live on the open internet; an IP literal in this host or the
        // sending host must not point the worker at this machine or the LAN (S-10).
        let (store, _dir, account_id) = store_with_person().await;
        for host in ["127.0.0.1", "10.0.0.5", "192.168.1.1", "169.254.0.1", "::ffff:10.0.0.1"] {
            let bad = NewFetchAccount { host: host.into(), ..new_account(account_id) };
            assert!(
                matches!(store.create_fetch_account(bad).await, Err(StoreError::Invalid(_))),
                "{host} is refused as a host"
            );
        }
        // A public IP literal and a normal name are fine.
        let ok = NewFetchAccount { host: "9.9.9.9".into(), ..new_account(account_id) };
        assert!(store.create_fetch_account(ok).await.is_ok());
    }

    #[tokio::test]
    async fn a_trashed_account_stops_fetching() {
        // Trashing a person must stop pulling their provider mail, and must not silently resume on
        // restore (S-13).
        let (store, _dir, account_id) = store_with_person().await;
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();
        assert_eq!(store.fetch_accounts_due().await.unwrap().len(), 1, "due before trashing");

        let login = store.account_by_id(account_id).await.unwrap().unwrap().login;
        store.trash_account(&login).await.unwrap();
        assert!(store.fetch_accounts_due().await.unwrap().is_empty(), "a trashed account is never due");
        assert!(!store.fetch_account(account_id, fetched.id).await.unwrap().unwrap().enabled, "and its fetch is off");

        // Restoring does not turn it back on by itself.
        store.restore_account(&login).await.unwrap();
        assert!(store.fetch_accounts_due().await.unwrap().is_empty(), "restore leaves the fetch off");
    }

    #[tokio::test]
    async fn the_mail_that_was_there_is_asked_for_and_finished_by_its_own_request() {
        let (store, _dir, account_id) = store_with_person().await;
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();
        assert_eq!(fetched.backlog_at, None, "nothing is asked for by itself");

        // Only its owner can ask for it.
        assert!(matches!(store.request_fetch_backlog(account_id + 1, fetched.id).await, Err(StoreError::NotFound(_))));

        store.request_fetch_backlog(account_id, fetched.id).await.unwrap();
        let asked = store.fetch_account(account_id, fetched.id).await.unwrap().unwrap();
        let at = asked.backlog_at.expect("it is waiting now");
        assert_eq!(asked.last_run_at, None, "and the next run starts right away");

        // A run that worked on an older request does not clear a newer one.
        store.finish_fetch_backlog(fetched.id, at - 1).await.unwrap();
        assert_eq!(store.fetch_account(account_id, fetched.id).await.unwrap().unwrap().backlog_at, Some(at));
        store.finish_fetch_backlog(fetched.id, at).await.unwrap();
        assert_eq!(store.fetch_account(account_id, fetched.id).await.unwrap().unwrap().backlog_at, None);
    }

    #[tokio::test]
    async fn a_folder_remembers_how_far_it_got_with_the_mail_that_was_there() {
        let (store, _dir, account_id) = store_with_person().await;
        let fetched = store.create_fetch_account(new_account(account_id)).await.unwrap();
        let state = FetchFolder {
            uid_validity: 3,
            last_uid: 90,
            backlog_at: Some(1_700_000_000),
            backlog_next: 41,
            backlog_until: Some(90),
            ..Default::default()
        };
        store.set_fetch_folder(fetched.id, "INBOX".into(), state).await.unwrap();
        assert_eq!(store.fetch_folder(fetched.id, "INBOX".into()).await.unwrap(), Some(state));
    }

    #[tokio::test]
    async fn a_message_is_recognised_however_it_came() {
        let (store, _dir, account_id) = store_with_person().await;
        let named = b"Message-ID: <alt@shop.example>\r\nSubject: Alt\r\n\r\nHallo\r\n".to_vec();
        let unnamed = b"Subject: ohne Namen\r\n\r\nHallo\r\n".to_vec();
        for raw in [&named, &unnamed] {
            store
                .ingest(crate::IngestRequest {
                    account_id,
                    raw: raw.clone(),
                    mailboxes: vec![crate::MailboxTarget::Role(crate::MailboxRole::Inbox)],
                    keywords: vec![],
                    received_at: None,
                })
                .await
                .unwrap();
        }
        let hash = |raw: &[u8]| BlobHash::of(raw);
        // The Message-ID is found with its brackets or without.
        assert!(store.holds_message(account_id, Some("<alt@shop.example>".into()), hash(b"x")).await.unwrap());
        assert!(store.holds_message(account_id, Some("alt@shop.example".into()), hash(b"x")).await.unwrap());
        assert!(!store.holds_message(account_id, Some("<neu@shop.example>".into()), hash(&named)).await.unwrap());
        // Without one, the bytes decide.
        assert!(store.holds_message(account_id, None, hash(&unnamed)).await.unwrap());
        assert!(!store.holds_message(account_id, None, hash(b"Subject: anders\r\n\r\n")).await.unwrap());
        // And only in the mailbox it was asked about.
        assert!(!store.holds_message(account_id + 1, Some("alt@shop.example".into()), hash(b"x")).await.unwrap());
    }
}
