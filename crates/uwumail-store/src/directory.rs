//! Domains, accounts, addresses and DKIM keys.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::address::{base_local_part, normalize_address, normalize_domain};
use crate::masked_domains::{DomainKind, ensure_mail_domain};
use crate::{Result, Store, StoreError, mail, now, password};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    User,
    /// A mailbox that belongs to a program: it never signs in to the portal, and each protocol is
    /// switched on by itself. Stored as `kind = 'service'` beside `role = 'user'`; see migration 25.
    Service,
}

impl Role {
    /// What goes into `accounts.role`. A service is a user there, and its own column says the rest.
    fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::User | Role::Service => "user",
        }
    }

    /// What goes into `accounts.kind`.
    fn kind_str(self) -> &'static str {
        match self {
            Role::Service => "service",
            _ => "person",
        }
    }

    fn parse(role: &str, kind: &str) -> Role {
        match (role, kind) {
            (_, "service") => Role::Service,
            ("admin", _) => Role::Admin,
            _ => Role::User,
        }
    }
}

/// Which protocols an account may use at all, whoever holds its password.
///
/// A person has all of them. A service is set up switch by switch, and with neither IMAP nor JMAP
/// it has no mailbox: mail to its address is refused, or sent on to [`Account::redirect_to`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Protocols {
    pub smtp: bool,
    pub imap: bool,
    pub jmap: bool,
    pub caldav: bool,
    pub carddav: bool,
}

impl Default for Protocols {
    fn default() -> Self {
        Protocols { smtp: true, imap: true, jmap: true, caldav: true, carddav: true }
    }
}

impl Protocols {
    /// What a new service starts with: mail in and out, no calendars and no address books.
    pub fn for_service() -> Protocols {
        Protocols { smtp: true, imap: true, jmap: true, caldav: false, carddav: false }
    }

    /// Whether mail can be stored for this account at all.
    pub fn has_mailbox(self) -> bool {
        self.imap || self.jmap
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Domain {
    pub id: i64,
    pub name: String,
    /// Login of the account that receives mail for unknown addresses.
    pub catch_all: Option<String>,
    pub created_at: i64,
    /// A mail domain, or one only for masked addresses.
    pub kind: DomainKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum DkimKeyAlgorithm {
    #[serde(rename = "rsa-sha256")]
    RsaSha256,
    #[serde(rename = "ed25519-sha256")]
    Ed25519Sha256,
}

impl DkimKeyAlgorithm {
    pub fn as_str(self) -> &'static str {
        match self {
            DkimKeyAlgorithm::RsaSha256 => "rsa-sha256",
            DkimKeyAlgorithm::Ed25519Sha256 => "ed25519-sha256",
        }
    }

    /// The `k=` tag of the DNS record.
    pub fn dns_key_type(self) -> &'static str {
        match self {
            DkimKeyAlgorithm::RsaSha256 => "rsa",
            DkimKeyAlgorithm::Ed25519Sha256 => "ed25519",
        }
    }

    fn parse(value: &str) -> DkimKeyAlgorithm {
        if value == "ed25519-sha256" { DkimKeyAlgorithm::Ed25519Sha256 } else { DkimKeyAlgorithm::RsaSha256 }
    }
}

#[derive(Clone, Serialize)]
pub struct DkimKey {
    pub id: i64,
    pub domain: String,
    pub selector: String,
    pub algorithm: DkimKeyAlgorithm,
    /// PKCS#8 DER.
    #[serde(skip)]
    pub private_key: Vec<u8>,
    pub public_key: String,
    /// Signs outgoing mail.
    pub active: bool,
    pub created_at: i64,
    /// No longer signs; its DNS record should stay a few days for mail still on its way.
    pub retired_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DkimKeyState {
    /// Created for a rotation, waiting for its DNS record before it signs.
    Pending,
    Active,
    Retired,
}

impl DkimKey {
    pub fn state(&self) -> DkimKeyState {
        if self.active {
            DkimKeyState::Active
        } else if self.retired_at.is_some() {
            DkimKeyState::Retired
        } else {
            DkimKeyState::Pending
        }
    }

    /// Name and value of the TXT record that publishes this key.
    pub fn dns_record(&self) -> (String, String) {
        (
            format!("{}._domainkey.{}", self.selector, self.domain),
            format!("v=DKIM1; k={}; p={}", self.algorithm.dns_key_type(), self.public_key),
        )
    }
}

impl std::fmt::Debug for DkimKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DkimKey")
            .field("domain", &self.domain)
            .field("selector", &self.selector)
            .field("algorithm", &self.algorithm)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Account {
    pub id: i64,
    pub login: String,
    pub display_name: String,
    pub role: Role,
    pub quota_bytes: i64,
    pub used_bytes: i64,
    /// Locked out: cannot log in, but mail still arrives.
    pub disabled: bool,
    pub created_at: i64,
    /// In the trash since then: cannot log in and receives no mail.
    pub deleted_at: Option<i64>,
    /// When a password, app password or second factor last changed. Cached logins from before end.
    pub credentials_changed_at: i64,
    /// Which protocols this account may use at all.
    pub protocols: Protocols,
    /// Where mail goes for a service without a mailbox. Empty means its address refuses mail.
    pub redirect_to: String,
    /// Whether this account may open its mailbox in the browser. Its own switch, not a protocol:
    /// see migration 0028.
    pub webmail: bool,
    /// A mailbox several people use (docs/groups.md). Stored as a service; nobody signs in to it,
    /// its members reach its folders from their own accounts.
    pub shared_mailbox: bool,
    /// May only send to addresses on this server (docs/jmap-sending.md).
    pub internal_only: bool,
}

impl Account {
    /// Whether a password of this account counts at all, for any protocol.
    pub fn can_log_in(&self) -> bool {
        !self.disabled && self.deleted_at.is_none()
    }

    pub fn is_service(&self) -> bool {
        self.role == Role::Service
    }

    /// The web portal, and with it webmail, calendars and address books in the browser. A service
    /// (a shared mailbox too) never gets in: it has no password of its own, and this says so a
    /// second time.
    pub fn can_use_portal(&self) -> bool {
        self.can_log_in() && !self.is_service()
    }

    /// Whether mail is stored for this account. A send-only service has no mailbox at all.
    pub fn has_mailbox(&self) -> bool {
        self.protocols.has_mailbox()
    }

    /// Whether this account may use a protocol at all: `imap`, `managesieve`, `jmap`, `smtp` or
    /// `dav`. A name nobody taught this function about is never quietly allowed.
    ///
    /// `dav` means calendars or address books; which of the two a request may touch is decided
    /// where the collections are served, because one password covers both. `managesieve` manages
    /// mail rules, which belongs to reading mail in a mail app: the IMAP switch covers it.
    pub fn may_use(&self, protocol: &str) -> bool {
        match protocol {
            "imap" | "managesieve" => self.protocols.imap,
            "jmap" => self.protocols.jmap,
            "smtp" => self.protocols.smtp,
            "dav" => self.protocols.caldav || self.protocols.carddav,
            _ => false,
        }
    }
}

#[derive(Clone)]
pub struct NewAccount {
    pub address: String,
    pub display_name: String,
    /// A service has none of its own: its app passwords are the only way in.
    pub password: Option<String>,
    pub role: Role,
    /// 0 means unlimited.
    pub quota_bytes: i64,
    /// Left out means all of them for a person, and [`Protocols::for_service`] for a service.
    pub protocols: Option<Protocols>,
}

impl std::fmt::Debug for NewAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The password never into a log line.
        f.debug_struct("NewAccount")
            .field("address", &self.address)
            .field("display_name", &self.display_name)
            .field("role", &self.role)
            .field("quota_bytes", &self.quota_bytes)
            .field("protocols", &self.protocols)
            .finish_non_exhaustive()
    }
}

pub(crate) const ACCOUNT_COLUMNS: &str = "id, login, display_name, role, quota_bytes, used_bytes, disabled, \
     created_at, deleted_at, credentials_changed_at, kind, smtp_enabled, imap_enabled, jmap_enabled, \
     caldav_enabled, carddav_enabled, redirect_to, webmail_enabled, shared_mailbox, internal_only";
/// Number of columns in [`ACCOUNT_COLUMNS`]; extra columns of a query start here.
pub(crate) const ACCOUNT_COLUMN_COUNT: usize = 20;

pub(crate) fn account_from_row(row: &Row<'_>) -> rusqlite::Result<Account> {
    Ok(Account {
        id: row.get(0)?,
        login: row.get(1)?,
        display_name: row.get(2)?,
        role: Role::parse(&row.get::<_, String>(3)?, &row.get::<_, String>(10)?),
        quota_bytes: row.get(4)?,
        used_bytes: row.get(5)?,
        disabled: row.get(6)?,
        created_at: row.get(7)?,
        deleted_at: row.get(8)?,
        credentials_changed_at: row.get(9)?,
        protocols: Protocols {
            smtp: row.get(11)?,
            imap: row.get(12)?,
            jmap: row.get(13)?,
            caldav: row.get(14)?,
            carddav: row.get(15)?,
        },
        redirect_to: row.get(16)?,
        webmail: row.get(17)?,
        shared_mailbox: row.get(18)?,
        internal_only: row.get(19)?,
    })
}

pub(crate) fn domain_id(conn: &Connection, name: &str) -> Result<i64> {
    conn.query_row("SELECT id FROM domains WHERE name = ?1", [name], |row| row.get(0))
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("domain {name}")))
}

pub(crate) fn account_id(conn: &Connection, login: &str) -> Result<i64> {
    conn.query_row("SELECT id FROM accounts WHERE login = ?1", [login], |row| row.get(0))
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("account {login}")))
}

/// Refuses an address someone deleted themselves recently: it stays theirs for a while. `for_account`
/// is the account that would take it, which may take its own back.
pub(crate) fn check_not_released(
    conn: &Connection,
    local: &str,
    domain_id: i64,
    for_account: Option<i64>,
) -> Result<()> {
    let reserved_for: Option<i64> = conn
        .query_row(
            "SELECT account_id FROM released_addresses WHERE local_part = ?1 AND domain_id = ?2 AND released_at >= ?3",
            params![local, domain_id, now() - crate::RELEASED_ADDRESS_SECS],
            |row| row.get(0),
        )
        .optional()?;
    if reserved_for.is_some_and(|owner| Some(owner) != for_account) {
        let domain: String = conn.query_row("SELECT name FROM domains WHERE id = ?1", [domain_id], |row| row.get(0))?;
        return Err(StoreError::Rule {
            code: "addressReserved",
            message: format!("{local}@{domain} was deleted recently and is still reserved"),
        });
    }
    Ok(())
}

pub(crate) fn login_key(address: &str) -> Result<String> {
    let (local, domain) = normalize_address(address)?;
    Ok(format!("{local}@{domain}"))
}

/// Looks up the account an address delivers to, following sub-addresses and catch-alls. A forwarding
/// address has no account, and no catch-all takes its mail.
///
/// Disabled accounts still receive mail; accounts in the trash do not.
pub(crate) fn resolve(conn: &Connection, address: &str) -> Result<Option<i64>> {
    let Ok((local, domain)) = normalize_address(address) else {
        return Ok(None);
    };
    let Some((domain_id, catch_all)) = conn
        .query_row(
            "SELECT d.id, a.id FROM domains d
             LEFT JOIN accounts a ON a.id = d.catch_all_account_id AND a.deleted_at IS NULL
             WHERE d.name = ?1",
            [&domain],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let lookup = |local: &str| -> Result<Option<i64>> {
        Ok(conn
            .query_row(
                "SELECT a.account_id FROM addresses a JOIN accounts acc ON acc.id = a.account_id
                 WHERE a.local_part = ?1 AND a.domain_id = ?2 AND acc.deleted_at IS NULL",
                params![local, domain_id],
                |row| row.get(0),
            )
            .optional()?)
    };
    if let Some(id) = lookup(&local)? {
        return Ok(Some(id));
    }
    let base = base_local_part(&local);
    if base != local
        && let Some(id) = lookup(base)?
    {
        return Ok(Some(id));
    }
    // A masked address delivers to its owner until it is deleted; a deleted one takes nothing,
    // and no catch-all takes its mail either, or it would not be gone.
    if let Some(masked) = crate::masked::find(conn, &local, domain_id)? {
        return Ok(masked.delivers_to());
    }
    // A group has no account of its own: its members are looked up where mail is delivered.
    if crate::groups::find(conn, &local, domain_id)?.is_some() {
        return Ok(None);
    }
    if crate::forward_addresses::forward_targets(conn, &local, domain_id)?.is_some() {
        return Ok(None);
    }
    if catch_all.is_some() {
        return Ok(catch_all);
    }
    // RFC 5321 requires postmaster; abuse is expected by blocklist operators.
    if matches!(base, "postmaster" | "abuse") {
        return Ok(conn
            .query_row(
                "SELECT id FROM accounts WHERE role = 'admin' AND disabled = 0 AND deleted_at IS NULL ORDER BY id LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?);
    }
    Ok(None)
}

impl Store {
    /// Adds a mail domain.
    pub async fn create_domain(&self, name: &str) -> Result<Domain> {
        self.create_domain_with_kind(name, DomainKind::Mail).await
    }

    pub async fn create_domain_with_kind(&self, name: &str, kind: DomainKind) -> Result<Domain> {
        let name = normalize_domain(name)?;
        self.write(move |tx| {
            let exists: bool =
                tx.query_row("SELECT EXISTS (SELECT 1 FROM domains WHERE name = ?1)", [&name], |r| r.get(0))?;
            if exists {
                return Err(StoreError::Conflict(format!("domain {name}")));
            }
            let created_at = now();
            tx.execute(
                "INSERT INTO domains (name, created_at, kind) VALUES (?1, ?2, ?3)",
                params![name, created_at, kind.as_str()],
            )?;
            Ok(Domain { id: tx.last_insert_rowid(), name, catch_all: None, created_at, kind })
        })
        .await
    }

    pub async fn domains(&self) -> Result<Vec<Domain>> {
        self.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT d.id, d.name, a.login, d.created_at, d.kind FROM domains d
                 LEFT JOIN accounts a ON a.id = d.catch_all_account_id ORDER BY d.name",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(Domain {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    catch_all: row.get(2)?,
                    created_at: row.get(3)?,
                    kind: DomainKind::parse(&row.get::<_, String>(4)?).unwrap_or_default(),
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    pub async fn domain(&self, name: &str) -> Result<Option<Domain>> {
        let name = normalize_domain(name)?;
        Ok(self.domains().await?.into_iter().find(|d| d.name == name))
    }

    /// Deletes a domain. Refuses while addresses still use it. Policies that named it as a
    /// masked-only domain stop doing so (see [`Store::masked_domain_users`]).
    pub async fn delete_domain(&self, name: &str) -> Result<()> {
        let name = normalize_domain(name)?;
        self.write(move |tx| {
            let id = domain_id(tx, &name)?;
            // Deleted masked addresses only keep their name from being handed out again; they
            // go with the domain.
            let in_use: i64 = tx.query_row(
                "SELECT (SELECT count(*) FROM addresses WHERE domain_id = ?1)
                      + (SELECT count(*) FROM forward_addresses WHERE domain_id = ?1)
                      + (SELECT count(*) FROM groups WHERE domain_id = ?1)
                      + (SELECT count(*) FROM masked_addresses WHERE domain_id = ?1 AND state <> 'deleted')",
                [id],
                |r| r.get(0),
            )?;
            if in_use > 0 {
                return Err(StoreError::Invalid(format!("{in_use} addresses still use {name}, remove them first")));
            }
            tx.execute("DELETE FROM domains WHERE id = ?1", [id])?;
            crate::masked_domains::bump_version(tx)?;
            // Nobody can send from the domain any more (a send-as domain on it went with it), so
            // the identities on it go too.
            let mut stmt = tx.prepare(
                "SELECT DISTINCT account_id, email FROM identities
                 WHERE lower(substr(email, instr(email, '@') + 1)) = ?1",
            )?;
            let on_domain = stmt
                .query_map([&name], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);
            let mut granted = crate::identity_grants::Granted::default();
            for (account_id, email) in on_domain {
                crate::identity_grants::revoke_identities(tx, account_id, &email, &mut granted)?;
            }
            Ok(granted)
        })
        .await
        .map(|granted| self.notify_granted(granted))
    }

    /// Finishes a rotation: the pending keys sign from now on, the keys they replace are retired.
    pub async fn activate_dkim_keys(&self, domain: &str) -> Result<()> {
        let domain = normalize_domain(domain)?;
        self.write(move |tx| {
            let domain_id = domain_id(tx, &domain)?;
            let pending: Vec<String> = tx
                .prepare("SELECT algorithm FROM dkim_keys WHERE domain_id = ?1 AND active = 0 AND retired_at IS NULL")?
                .query_map([domain_id], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            if pending.is_empty() {
                return Err(StoreError::Rule {
                    code: "noPendingKeys",
                    message: format!("{domain} has no new keys to switch to"),
                });
            }
            let now = now();
            for algorithm in pending {
                tx.execute(
                    "UPDATE dkim_keys SET active = 0, retired_at = ?1 WHERE domain_id = ?2 AND algorithm = ?3 AND active = 1",
                    params![now, domain_id, algorithm],
                )?;
                tx.execute(
                    "UPDATE dkim_keys SET active = 1 WHERE domain_id = ?1 AND algorithm = ?2 AND active = 0 AND retired_at IS NULL",
                    params![domain_id, algorithm],
                )?;
            }
            Ok(())
        })
        .await
    }

    /// Removes a pending or retired key. Active keys cannot be removed.
    pub async fn remove_dkim_key(&self, domain: &str, selector: &str) -> Result<()> {
        let domain = normalize_domain(domain)?;
        let selector = selector.to_owned();
        self.write(move |tx| {
            let domain_id = domain_id(tx, &domain)?;
            let active: Option<bool> = tx
                .query_row(
                    "SELECT active FROM dkim_keys WHERE domain_id = ?1 AND selector = ?2",
                    params![domain_id, selector],
                    |row| row.get(0),
                )
                .optional()?;
            match active {
                None => Err(StoreError::NotFound(format!("DKIM key {selector} of {domain}"))),
                Some(true) => Err(StoreError::Rule {
                    code: "keyActive",
                    message: format!("{selector} still signs mail for {domain}"),
                }),
                Some(false) => {
                    tx.execute(
                        "DELETE FROM dkim_keys WHERE domain_id = ?1 AND selector = ?2",
                        params![domain_id, selector],
                    )?;
                    Ok(())
                }
            }
        })
        .await
    }

    pub async fn set_catch_all(&self, domain: &str, login: Option<&str>) -> Result<()> {
        let domain = normalize_domain(domain)?;
        let login = login.map(login_key).transpose()?;
        self.write(move |tx| {
            let domain_id = domain_id(tx, &domain)?;
            if login.is_some() {
                ensure_mail_domain(tx, domain_id)?;
            }
            let account = login.as_deref().map(|login| account_id(tx, login)).transpose()?;
            tx.execute("UPDATE domains SET catch_all_account_id = ?1 WHERE id = ?2", params![account, domain_id])?;
            Ok(())
        })
        .await
    }

    /// Every domain this server holds, mail and masked-only, in lowercase: where an internal-only
    /// account may send to.
    pub async fn internal_domains(&self) -> Result<Vec<String>> {
        self.read(|conn| {
            let mut stmt = conn.prepare("SELECT lower(name) FROM domains ORDER BY lower(name)")?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        })
        .await
    }

    pub async fn is_local_domain(&self, domain: &str) -> Result<bool> {
        let Ok(domain) = normalize_domain(domain) else {
            return Ok(false);
        };
        self.read(move |conn| {
            Ok(conn.query_row("SELECT EXISTS (SELECT 1 FROM domains WHERE name = ?1)", [domain], |r| r.get(0))?)
        })
        .await
    }

    /// Adds a signing key; `active: false` prepares it for a rotation.
    pub async fn add_dkim_key(
        &self,
        domain: &str,
        selector: &str,
        algorithm: DkimKeyAlgorithm,
        private_key: Vec<u8>,
        public_key: String,
        active: bool,
    ) -> Result<DkimKey> {
        let domain = normalize_domain(domain)?;
        let selector = selector.to_owned();
        self.write(move |tx| {
            let domain_id = domain_id(tx, &domain)?;
            let created_at = now();
            tx.execute(
                "INSERT INTO dkim_keys (domain_id, selector, algorithm, private_key, public_key, active, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![domain_id, selector, algorithm.as_str(), private_key, public_key, active, created_at],
            )
            .map_err(|err| match err {
                rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
                    StoreError::Conflict(format!("DKIM selector {selector} for {domain}"))
                }
                other => other.into(),
            })?;
            Ok(DkimKey {
                id: tx.last_insert_rowid(),
                domain,
                selector,
                algorithm,
                private_key,
                public_key,
                active,
                created_at,
                retired_at: None,
            })
        })
        .await
    }

    /// All DKIM keys of a domain, newest first.
    pub async fn dkim_keys(&self, domain: &str) -> Result<Vec<DkimKey>> {
        let domain = normalize_domain(domain)?;
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT k.id, d.name, k.selector, k.algorithm, k.private_key, k.public_key, k.active, k.created_at, k.retired_at
                 FROM dkim_keys k JOIN domains d ON d.id = k.domain_id
                 WHERE d.name = ?1 ORDER BY k.created_at DESC, k.id DESC",
            )?;
            let rows = stmt.query_map([domain], |row| {
                Ok(DkimKey {
                    id: row.get(0)?,
                    domain: row.get(1)?,
                    selector: row.get(2)?,
                    algorithm: DkimKeyAlgorithm::parse(&row.get::<_, String>(3)?),
                    private_key: row.get(4)?,
                    public_key: row.get(5)?,
                    active: row.get(6)?,
                    created_at: row.get(7)?,
                    retired_at: row.get(8)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    pub async fn create_account(&self, new: NewAccount) -> Result<Account> {
        self.create_account_then(new, |_, _| Ok(())).await.map(|(account, ())| account)
    }

    /// Creates an account and runs `then` on it in the same transaction: if `then` fails, there is
    /// no account either.
    pub(crate) async fn create_account_then<T, F>(&self, new: NewAccount, then: F) -> Result<(Account, T)>
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Transaction<'_>, &Account) -> Result<T> + Send + 'static,
    {
        let (local, domain) = normalize_address(&new.address)?;
        if new.quota_bytes < 0 {
            return Err(StoreError::Invalid("the quota cannot be negative".into()));
        }
        // A service never has a password of its own, only app passwords.
        let password_hash = match new.password.filter(|_| new.role != Role::Service) {
            Some(password) => Some(
                tokio::task::spawn_blocking(move || password::hash(&password))
                    .await
                    .map_err(|err| StoreError::Internal(err.to_string()))??,
            ),
            None => None,
        };
        // A person may use everything; a service starts with mail only, and the rest is switched on
        // one by one.
        let protocols = new.protocols.unwrap_or(match new.role {
            Role::Service => Protocols::for_service(),
            _ => Protocols::default(),
        });
        self.write(move |tx| {
            let domain_id = domain_id(tx, &domain)?;
            ensure_mail_domain(tx, domain_id)?;
            let login = format!("{local}@{domain}");
            let taken: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM accounts WHERE login = ?1)",
                params![login],
                |r| r.get(0),
            )?;
            if taken || crate::forward_addresses::address_in_use(tx, &local, domain_id)? {
                return Err(StoreError::Conflict(format!("address {login}")));
            }
            let created_at = now();
            // Never an id an account had before (migration 0048): a connection, a cached login or
            // learned spam words of a purged account must not carry over to a new one.
            let id = crate::db::next_id(tx, "accounts")?;
            tx.execute(
                // credentials_changed_at is set to the creation time, not left at 0: a login cached
                // for a purged account must not compare as "unchanged since" and open another
                // account (security-audit-0.5.2 S-22). Ids are no longer reused since 0.16.0, this
                // stays as a second guard.
                "INSERT INTO accounts (id, login, display_name, password_hash, role, kind, quota_bytes, created_at,
                                       credentials_changed_at, password_changed_at,
                                       smtp_enabled, imap_enabled, jmap_enabled, caldav_enabled, carddav_enabled)
                 VALUES (?13, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    login,
                    new.display_name.trim(),
                    password_hash,
                    new.role.as_str(),
                    new.role.kind_str(),
                    new.quota_bytes,
                    created_at,
                    protocols.smtp,
                    protocols.imap,
                    protocols.jmap,
                    protocols.caldav,
                    protocols.carddav,
                    id
                ],
            )?;
            tx.execute(
                "INSERT INTO addresses (local_part, domain_id, account_id, kind, created_at) VALUES (?1, ?2, ?3, 'primary', ?4)",
                params![local, domain_id, id, created_at],
            )?;
            crate::honeypot::forget_trap(tx, &login)?;
            // A service that only sends has no mailbox, so it gets no folders either.
            if protocols.has_mailbox() {
                mail::create_default_mailboxes(tx, id)?;
            }
            let account = Account {
                id,
                login,
                display_name: new.display_name.trim().to_owned(),
                role: new.role,
                quota_bytes: new.quota_bytes,
                used_bytes: 0,
                disabled: false,
                created_at,
                deleted_at: None,
                credentials_changed_at: created_at,
                protocols,
                redirect_to: String::new(),
                webmail: true,
                shared_mailbox: false,
                internal_only: false,
            };
            let then = then(tx, &account)?;
            Ok((account, then))
        })
        .await
    }

    pub async fn accounts(&self) -> Result<Vec<Account>> {
        self.read(|conn| {
            let mut stmt = conn.prepare(&format!("SELECT {ACCOUNT_COLUMNS} FROM accounts ORDER BY login"))?;
            let rows = stmt.query_map([], account_from_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    pub async fn account(&self, login: &str) -> Result<Option<Account>> {
        let login = login_key(login)?;
        self.read(move |conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE login = ?1"),
                    [login],
                    account_from_row,
                )
                .optional()?)
        })
        .await
    }

    /// Which account a message for this one is stored under: itself, or the single address a
    /// mailbox-less service hands its mail to. `None` means the address takes no mail at all.
    ///
    /// One hop only: a redirect into another account without a mailbox is no redirect. Every way
    /// in asks this, so the answer at the door and the answer at delivery cannot drift apart.
    pub async fn delivery_target(&self, account_id: i64) -> Result<Option<i64>> {
        let Some(account) = self.account_by_id(account_id).await? else { return Ok(None) };
        if account.has_mailbox() {
            return Ok(Some(account.id));
        }
        let to = account.redirect_to.trim().to_owned();
        if to.is_empty() {
            return Ok(None);
        }
        let Some(target) = self.resolve_recipient(&to).await? else { return Ok(None) };
        match self.account_by_id(target).await? {
            Some(target) if target.has_mailbox() => Ok(Some(target.id)),
            _ => Ok(None),
        }
    }

    pub async fn account_by_id(&self, id: i64) -> Result<Option<Account>> {
        self.read(move |conn| {
            Ok(conn
                .query_row(&format!("SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE id = ?1"), [id], account_from_row)
                .optional()?)
        })
        .await
    }

    pub async fn delete_account(&self, login: &str) -> Result<()> {
        let login = login_key(login)?;
        // The mail goes first, a thousand emails per write, so a big account does not hold up
        // every other writer; the account itself then goes in one transaction.
        loop {
            let login = login.clone();
            let deleted = self
                .write(move |tx| {
                    let id = account_id(tx, &login)?;
                    Ok(tx.execute(
                        "DELETE FROM emails WHERE id IN (SELECT id FROM emails WHERE account_id = ?1 LIMIT 1000)",
                        [id],
                    )?)
                })
                .await?;
            if deleted == 0 {
                break;
            }
        }
        let granted = self
            .write(move |tx| {
                let id = account_id(tx, &login)?;
                // The members of a shared mailbox lose the identities it gave them, once it is gone.
                let members = crate::shared_mailboxes::sending_members(tx, id)?;
                // Threads are only referenced by emails of the same account.
                tx.execute("DELETE FROM emails WHERE account_id = ?1", [id])?;
                // Their refused mail and the copies kept to send it again go with them.
                tx.execute("DELETE FROM refused_deliveries WHERE account_id = ?1", [id])?;
                // Before the account: its foreign key would only blank the sender and let the mail go.
                crate::queue::drop_queued_mail(tx, id)?;
                tx.execute("DELETE FROM accounts WHERE id = ?1", [id])?;
                // What the spam filter learned for this person has no foreign key to cascade.
                for table in ["bayes_tokens", "bayes_totals", "bayes_learned", "bayes_queue"] {
                    tx.execute(&format!("DELETE FROM {table} WHERE account_id = ?1"), [id])?;
                }
                let mut granted = crate::identity_grants::Granted::default();
                for (member, addresses) in members {
                    for address in addresses {
                        crate::identity_grants::revoke_identities(tx, member, &address, &mut granted)?;
                    }
                }
                Ok(granted)
            })
            .await?;
        self.notify_granted(granted);
        Ok(())
    }

    pub async fn set_password(&self, login: &str, new_password: &str) -> Result<()> {
        let login = login_key(login)?;
        let new_password = new_password.to_owned();
        let hash = tokio::task::spawn_blocking(move || password::hash(&new_password))
            .await
            .map_err(|err| StoreError::Internal(err.to_string()))??;
        self.write(move |tx| {
            let service: bool = tx
                .query_row("SELECT kind = 'service' FROM accounts WHERE login = ?1", [&login], |row| row.get(0))
                .optional()?
                .ok_or_else(|| StoreError::NotFound(format!("account {login}")))?;
            // It would open nothing: a service gets in with app passwords only.
            if service {
                return Err(StoreError::Rule {
                    code: "serviceAccount",
                    message: format!("{login} is a service, it only ever gets app passwords"),
                });
            }
            tx.execute(
                "UPDATE accounts SET password_hash = ?1, credentials_changed_at = ?2, password_changed_at = ?2 WHERE login = ?3",
                params![hash, now(), login],
            )?;
            let id = account_id(tx, &login)?;
            crate::held::cancel_held(
                tx,
                id,
                crate::held::HeldBy::Password { keep: None },
                crate::held::NOT_SENT_PASSWORD,
            )?;
            Ok(())
        })
        .await
    }

    pub async fn set_account_disabled(&self, login: &str, disabled: bool) -> Result<()> {
        let login = login_key(login)?;
        self.write(move |tx| {
            let changed = tx.execute("UPDATE accounts SET disabled = ?1 WHERE login = ?2", params![disabled, login])?;
            if changed == 0 {
                return Err(StoreError::NotFound(format!("account {login}")));
            }
            if disabled {
                let id = account_id(tx, &login)?;
                crate::held::cancel_held(tx, id, crate::held::HeldBy::Anyone, crate::held::NOT_SENT_DISABLED)?;
            }
            Ok(())
        })
        .await
    }

    /// Checks a login and password. Unknown logins take as long as wrong passwords. Accounts whose
    /// password lives in the directory (`auth_source = 'ldap'`) are checked there.
    pub async fn authenticate(&self, login: &str, password: &str) -> Result<Option<Account>> {
        let login = login_key(login).unwrap_or_default();
        let found = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        &format!("SELECT {ACCOUNT_COLUMNS}, password_hash, auth_source FROM accounts WHERE login = ?1"),
                        [login],
                        |row| {
                            Ok((
                                account_from_row(row)?,
                                row.get::<_, Option<String>>(ACCOUNT_COLUMN_COUNT)?,
                                row.get::<_, String>(ACCOUNT_COLUMN_COUNT + 1)?,
                            ))
                        },
                    )
                    .optional()?)
            })
            .await?;
        if let Some((account, _, source)) = &found
            && source == "ldap"
            && !account.is_service()
        {
            // Unreachable is no reason to let anyone in; the check itself logged why.
            let valid = self.check_external_password(&account.login, password).await.unwrap_or(false);
            return Ok((valid && account.can_log_in()).then(|| account.clone()));
        }
        let valid = self.verify_password(password, found.as_ref().and_then(|(_, hash, _)| hash.clone())).await?;
        let Some((account, hash, _)) = found.filter(|(account, _, _)| valid && account.can_log_in()) else {
            return Ok(None);
        };
        if let Some(old) = hash.filter(|hash| password::is_imported(hash)) {
            self.upgrade_imported_hash(account.id, old, password.to_owned()).await;
        }
        Ok(Some(account))
    }

    pub async fn add_alias(&self, address: &str, login: &str) -> Result<()> {
        let (local, domain) = normalize_address(address)?;
        let login = login_key(login)?;
        self.write(move |tx| {
            let domain_id = domain_id(tx, &domain)?;
            ensure_mail_domain(tx, domain_id)?;
            let account_id = account_id(tx, &login)?;
            check_not_released(tx, &local, domain_id, Some(account_id))?;
            if crate::forward_addresses::address_in_use(tx, &local, domain_id)? {
                return Err(StoreError::Conflict(format!("address {local}@{domain}")));
            }
            tx.execute("DELETE FROM released_addresses WHERE local_part = ?1 AND domain_id = ?2", params![local, domain_id])?;
            tx.execute(
                "INSERT INTO addresses (local_part, domain_id, account_id, kind, created_at) VALUES (?1, ?2, ?3, 'alias', ?4)",
                params![local, domain_id, account_id, now()],
            )
            .map_err(|err| match err {
                rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
                    StoreError::Conflict(format!("address {local}@{domain}"))
                }
                other => other.into(),
            })?;
            // The account may send as its new address right away, so it finds it among its
            // identities; one that has none yet gets it with its defaults. Members who send for a
            // shared mailbox answer from its new address too.
            let mut granted = crate::identity_grants::Granted::default();
            let address = format!("{local}@{domain}");
            crate::honeypot::forget_trap(tx, &address)?;
            crate::identity_grants::grant_identity(tx, account_id, &address, "", &mut granted)?;
            crate::shared_mailboxes::address_changed(tx, account_id, &address, true, &mut granted)?;
            Ok(granted)
        })
        .await
        .map(|granted| self.notify_granted(granted))
    }

    pub async fn remove_alias(&self, address: &str) -> Result<()> {
        let (local, domain) = normalize_address(address)?;
        let granted = self
            .write(move |tx| {
                let domain_id = domain_id(tx, &domain)?;
                let Some(account_id): Option<i64> = tx
                    .query_row(
                        "SELECT account_id FROM addresses WHERE local_part = ?1 AND domain_id = ?2 AND kind = 'alias'",
                        params![local, domain_id],
                        |row| row.get(0),
                    )
                    .optional()?
                else {
                    return Err(StoreError::NotFound(format!("alias {local}@{domain}")));
                };
                tx.execute(
                    "DELETE FROM addresses WHERE local_part = ?1 AND domain_id = ?2 AND kind = 'alias'",
                    params![local, domain_id],
                )?;
                // An identity the account can no longer send as goes with the address, unless the
                // account may still send as it some other way (a send-as domain, say).
                let mut granted = crate::identity_grants::Granted::default();
                let address = format!("{local}@{domain}");
                crate::identity_grants::revoke_identities(tx, account_id, &address, &mut granted)?;
                crate::shared_mailboxes::address_changed(tx, account_id, &address, false, &mut granted)?;
                Ok(granted)
            })
            .await?;
        self.notify_granted(granted);
        Ok(())
    }

    /// All addresses of an account, primary address first.
    pub async fn addresses(&self, login: &str) -> Result<Vec<String>> {
        let login = login_key(login)?;
        self.read(move |conn| {
            let id = account_id(conn, &login)?;
            let mut stmt = conn.prepare(
                "SELECT a.local_part || '@' || d.name FROM addresses a JOIN domains d ON d.id = a.domain_id
                 WHERE a.account_id = ?1 ORDER BY a.kind = 'primary' DESC, 1",
            )?;
            let rows = stmt.query_map([id], |row| row.get(0))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    /// The account that receives mail for `address`, if it is hosted here.
    pub async fn resolve_recipient(&self, address: &str) -> Result<Option<i64>> {
        let address = address.to_owned();
        self.read(move |conn| resolve(conn, &address)).await
    }

    /// The account `address` is an own address of: its login or an alias, or a sub-address of one;
    /// never a masked address, a group, a forwarding address or a catch-all, so a masked address
    /// does not lead to its owner.
    pub async fn own_address_account(&self, address: &str) -> Result<Option<i64>> {
        let Ok((local, domain)) = normalize_address(address) else {
            return Ok(None);
        };
        self.read(move |conn| own_address_in(conn, &local, &domain).map(|found| found.map(|(owner, _)| owner))).await
    }

    /// The account whose calendars say when `address` is busy, for a free-busy lookup by `viewer`
    /// (RFC 6638). Only an own address ([`Store::own_address_account`]), and only people the
    /// viewer may know of: in one of the viewer's own domains, or sharing a calendar with them
    /// (security-audit-0.16.0 PROTOCOLS-L4). Everyone else is nobody here.
    pub async fn free_busy_owner(&self, viewer: i64, address: &str) -> Result<Option<i64>> {
        let Ok((local, domain)) = normalize_address(address) else {
            return Ok(None);
        };
        self.read(move |conn| {
            let Some((owner, domain_id)) = own_address_in(conn, &local, &domain)? else {
                return Ok(None);
            };
            let visible: bool = conn.query_row(
                "SELECT ?1 = ?2
                     OR EXISTS (SELECT 1 FROM addresses WHERE account_id = ?2 AND domain_id = ?3)
                     OR EXISTS (SELECT 1 FROM dav_shares s JOIN dav_collections c ON c.id = s.collection_id
                                WHERE c.account_id = ?1 AND s.account_id = ?2 AND c.kind = 'calendar')",
                params![owner, viewer, domain_id],
                |row| row.get(0),
            )?;
            Ok(visible.then_some(owner))
        })
        .await
    }

    /// The accounts whose availability `viewer` may ask for (JMAP `Principal/getAvailability`): its
    /// own, everyone with an address in one of the viewer's own domains, and everyone who shares a
    /// calendar with the viewer; the same people [`Store::free_busy_owner`] answers for
    /// (security-audit-0.16.0 PROTOCOLS-L4).
    pub async fn availability_visible(&self, viewer: i64) -> Result<std::collections::HashSet<i64>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT ?1
                 UNION SELECT a.account_id FROM addresses a
                       WHERE a.domain_id IN (SELECT domain_id FROM addresses WHERE account_id = ?1)
                 UNION SELECT c.account_id FROM dav_shares s JOIN dav_collections c ON c.id = s.collection_id
                       WHERE s.account_id = ?1 AND c.kind = 'calendar'",
            )?;
            let rows = stmt.query_map([viewer], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Whether the account may send as `address`: its own addresses and their sub-addresses, and every
    /// address of the domains it may send as.
    pub async fn account_owns_address(&self, account_id: i64, address: &str) -> Result<bool> {
        let address = address.to_owned();
        self.read(move |conn| crate::extras::owns(conn, account_id, &address)).await
    }

    /// Whether the account may only send to addresses on this server, as it is now. One lookup by
    /// id, cheap enough for every delivery attempt; an account that is gone counts as not.
    pub async fn account_internal_only(&self, account_id: i64) -> Result<bool> {
        self.read(move |conn| {
            Ok(conn
                .query_row("SELECT internal_only FROM accounts WHERE id = ?1", [account_id], |row| row.get(0))
                .optional()?
                .unwrap_or(false))
        })
        .await
    }

    /// Whether any of `addresses` belongs to an internal-only account here: the switch on a shared
    /// mailbox or a service account goes with its address, whoever sends as it.
    pub async fn addresses_internal_only(&self, addresses: Vec<String>) -> Result<bool> {
        let parsed: Vec<(String, String)> =
            addresses.iter().filter_map(|address| normalize_address(address).ok()).collect();
        if parsed.is_empty() {
            return Ok(false);
        }
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM addresses a JOIN domains d ON d.id = a.domain_id
                                JOIN accounts acc ON acc.id = a.account_id
                                WHERE d.name = ?1 AND a.local_part IN (?2, ?3) AND acc.internal_only = 1)",
            )?;
            for (local, domain) in &parsed {
                let base = base_local_part(local);
                if stmt.query_row(params![domain, local, base], |row| row.get::<_, bool>(0))? {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .await
    }

    /// The domains an account may send as with any address.
    pub async fn send_as_domains(&self, account_id: i64) -> Result<Vec<String>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT d.name FROM send_as_domains s JOIN domains d ON d.id = s.domain_id
                 WHERE s.account_id = ?1 ORDER BY d.name",
            )?;
            let rows = stmt.query_map([account_id], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Replaces the domains an account may send as with any address.
    pub async fn set_send_as_domains(&self, account_id: i64, domains: Vec<String>) -> Result<Vec<String>> {
        let domains = domains.iter().map(|name| normalize_domain(name)).collect::<Result<Vec<_>>>()?;
        self.write(move |tx| {
            let ids = domains.iter().map(|name| domain_id(tx, name)).collect::<Result<Vec<_>>>()?;
            // Any address of a masked-only domain is someone's masked address, or one nobody may use.
            for id in &ids {
                ensure_mail_domain(tx, *id)?;
            }
            tx.execute("DELETE FROM send_as_domains WHERE account_id = ?1", [account_id])?;
            for id in ids {
                tx.execute(
                    "INSERT OR IGNORE INTO send_as_domains (account_id, domain_id, created_at) VALUES (?1, ?2, ?3)",
                    params![account_id, id, now()],
                )?;
            }
            Ok(())
        })
        .await?;
        self.send_as_domains(account_id).await
    }
}

/// The account and domain of an own address (login, alias or a sub-address of one) of a live account.
fn own_address_in(conn: &Connection, local: &str, domain: &str) -> Result<Option<(i64, i64)>> {
    let lookup = |local: &str| -> rusqlite::Result<Option<(i64, i64)>> {
        conn.query_row(
            "SELECT a.account_id, a.domain_id FROM addresses a JOIN domains d ON d.id = a.domain_id
             JOIN accounts acc ON acc.id = a.account_id
             WHERE a.local_part = ?1 AND d.name = ?2 AND acc.deleted_at IS NULL",
            params![local, domain],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
    };
    Ok(match lookup(local)? {
        Some(found) => Some(found),
        None => lookup(base_local_part(local))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::store;

    #[test]
    fn debug_leaves_the_password_out() {
        let new = NewAccount {
            address: "leni@example.org".into(),
            display_name: "Leni".into(),
            password: Some("hunter2-plaintext".into()),
            role: Role::User,
            quota_bytes: 0,
            protocols: None,
        };
        let shown = format!("{new:?}");
        assert!(shown.contains("leni@example.org"), "{shown}");
        assert!(!shown.contains("hunter2-plaintext"), "{shown}");
    }

    fn person(address: &str) -> NewAccount {
        NewAccount {
            address: address.into(),
            display_name: "Mini".into(),
            password: Some("katzenpfote".into()),
            role: Role::User,
            quota_bytes: 0,
            protocols: None,
        }
    }

    /// Purging the newest account used to hand its row id to the next one, and with it open
    /// connections, cached logins and learned spam words (security audit 0.16.0 STORE-1).
    #[tokio::test]
    async fn ids_of_purged_accounts_and_revoked_credentials_are_never_handed_out_again() {
        let (store, _dir) = store().await;
        store.create_domain("example.org").await.unwrap();
        store.create_account(person("mini@example.org")).await.unwrap();
        let nyu = store.create_account(person("nyu@example.org")).await.unwrap();
        store
            .write(move |tx| {
                tx.execute("INSERT INTO bayes_totals (account_id, spam, ham) VALUES (?1, 3, 4)", [nyu.id])?;
                tx.execute(
                    "INSERT INTO bayes_tokens (account_id, token, spam, updated_at) VALUES (?1, 42, 3, 0)",
                    [nyu.id],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        store.delete_account("nyu@example.org").await.unwrap();
        let leni = store.create_account(person("leni@example.org")).await.unwrap();
        assert!(leni.id > nyu.id, "{} took the id of the purged {}", leni.id, nyu.id);
        let learned: i64 = store
            .read(move |conn| {
                Ok(conn.query_row(
                    "SELECT (SELECT count(*) FROM bayes_totals WHERE account_id = ?1)
                          + (SELECT count(*) FROM bayes_tokens WHERE account_id = ?1)",
                    [nyu.id],
                    |row| row.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(learned, 0, "what the spam filter learned for someone goes with them");

        // Not even a row written by hand, or with an id SQLite picks, gets an old id.
        for sql in [
            "INSERT INTO accounts (login, created_at) VALUES ('ghost@example.org', 0)",
            "INSERT INTO accounts (id, login, created_at) VALUES (2, 'ghost@example.org', 0)",
        ] {
            let refused = store.write(move |tx| Ok(tx.execute(sql, [])?)).await;
            assert!(refused.is_err(), "{sql} went through");
        }

        // App passwords are credentials by their id too (push subscriptions and connections name them).
        let new =
            || crate::NewAppPassword { name: "phone".into(), scopes: vec![crate::AppScope::Mail], expires_at: None };
        let first = store.create_app_password(leni.id, new()).await.unwrap().app_password.id;
        store.revoke_app_password(leni.id, first).await.unwrap();
        let second = store.create_app_password(leni.id, new()).await.unwrap().app_password.id;
        assert!(second > first);
    }

    #[tokio::test]
    async fn domains_and_accounts() {
        let (store, _dir) = store().await;
        store.create_domain("Example.org").await.unwrap();
        assert!(matches!(store.create_domain("example.org").await, Err(StoreError::Conflict(_))));
        assert!(matches!(store.create_account(person("mini@nowhere.invalid")).await, Err(StoreError::NotFound(_))));

        let mini = store.create_account(person("Mini@example.org")).await.unwrap();
        assert_eq!(mini.login, "mini@example.org");
        assert!(matches!(store.create_account(person("mini@example.org")).await, Err(StoreError::Conflict(_))));
        assert_eq!(store.accounts().await.unwrap().len(), 1);
        assert!(matches!(store.delete_domain("example.org").await, Err(StoreError::Invalid(_))));

        assert!(store.authenticate("MINI@example.org", "katzenpfote").await.unwrap().is_some());
        assert!(store.authenticate("mini@example.org", "wrong").await.unwrap().is_none());
        assert!(store.authenticate("ghost@example.org", "katzenpfote").await.unwrap().is_none());

        store.set_password("mini@example.org", "neues-passwort").await.unwrap();
        assert!(store.authenticate("mini@example.org", "neues-passwort").await.unwrap().is_some());

        store.set_account_disabled("mini@example.org", true).await.unwrap();
        assert!(store.authenticate("mini@example.org", "neues-passwort").await.unwrap().is_none());
        assert_eq!(
            store.resolve_recipient("mini@example.org").await.unwrap(),
            Some(mini.id),
            "disabled people still get mail"
        );
    }

    #[tokio::test]
    async fn recipient_resolution() {
        let (store, _dir) = store().await;
        store.create_domain("example.org").await.unwrap();
        let mini = store.create_account(person("mini@example.org")).await.unwrap();
        let ami = store.create_account(NewAccount { role: Role::Admin, ..person("ami@example.org") }).await.unwrap();
        store.add_alias("kontakt@example.org", "mini@example.org").await.unwrap();

        assert_eq!(store.resolve_recipient("mini@example.org").await.unwrap(), Some(mini.id));
        assert_eq!(store.resolve_recipient("<MINI+shop@Example.org>").await.unwrap(), Some(mini.id));
        assert_eq!(store.resolve_recipient("kontakt@example.org").await.unwrap(), Some(mini.id));
        assert_eq!(store.resolve_recipient("postmaster@example.org").await.unwrap(), Some(ami.id));
        assert_eq!(store.resolve_recipient("ghost@example.org").await.unwrap(), None);
        assert_eq!(store.resolve_recipient("mini@elsewhere.example").await.unwrap(), None);

        store.set_catch_all("example.org", Some("ami@example.org")).await.unwrap();
        assert_eq!(store.resolve_recipient("ghost@example.org").await.unwrap(), Some(ami.id));

        assert!(store.account_owns_address(mini.id, "kontakt+x@example.org").await.unwrap());
        assert!(!store.account_owns_address(mini.id, "ami@example.org").await.unwrap());
        store.create_domain("verein.example").await.unwrap();
        let domains = vec!["Verein.example".into(), "verein.example".into()];
        assert_eq!(store.set_send_as_domains(mini.id, domains).await.unwrap(), vec!["verein.example"]);
        assert!(store.account_owns_address(mini.id, "vorstand@verein.example").await.unwrap(), "any address of it");
        assert!(!store.account_owns_address(mini.id, "ami@example.org").await.unwrap(), "not other domains");
        assert!(store.set_send_as_domains(mini.id, vec!["elsewhere.example".into()]).await.is_err());
        assert!(store.set_send_as_domains(mini.id, vec![]).await.unwrap().is_empty());
        assert!(!store.account_owns_address(mini.id, "vorstand@verein.example").await.unwrap());
        assert_eq!(store.addresses("mini@example.org").await.unwrap(), vec!["mini@example.org", "kontakt@example.org"]);

        store.remove_alias("kontakt@example.org").await.unwrap();
        assert_eq!(store.resolve_recipient("kontakt@example.org").await.unwrap(), Some(ami.id));
    }

    /// An alias added after the account first read its identities never became one, so mail apps
    /// did not offer it as a sender although the server let it send as it.
    #[tokio::test]
    async fn an_alias_comes_and_goes_with_its_identity() {
        let (store, _dir) = store().await;
        store.create_domain("example.org").await.unwrap();
        store.create_domain("verein.example").await.unwrap();
        let mini = store.create_account(person("mini@example.org")).await.unwrap();
        let emails = |list: Vec<crate::Identity>| list.into_iter().map(|identity| identity.email).collect::<Vec<_>>();
        assert_eq!(emails(store.identities(mini.id).await.unwrap()), vec!["mini@example.org"]);

        store.add_alias("kontakt@example.org", "mini@example.org").await.unwrap();
        store.add_alias("info@verein.example", "mini@example.org").await.unwrap();
        let list = store.identities(mini.id).await.unwrap();
        assert_eq!(emails(list.clone()), vec!["mini@example.org", "kontakt@example.org", "info@verein.example"]);
        assert!(list.iter().all(|identity| identity.name == "Mini"), "named like the account");

        store.remove_alias("kontakt@example.org").await.unwrap();
        // Still allowed through the send-as domain, so that identity stays.
        store.set_send_as_domains(mini.id, vec!["verein.example".into()]).await.unwrap();
        store.remove_alias("info@verein.example").await.unwrap();
        assert_eq!(emails(store.identities(mini.id).await.unwrap()), vec!["mini@example.org", "info@verein.example"]);

        // Added back, the address is offered again, once.
        store.add_alias("kontakt@example.org", "mini@example.org").await.unwrap();
        store.add_alias("info@verein.example", "mini@example.org").await.unwrap();
        assert_eq!(
            emails(store.identities(mini.id).await.unwrap()),
            vec!["mini@example.org", "info@verein.example", "kontakt@example.org"]
        );

        // An identity kept as it was once typed goes too: addresses compare without case.
        store
            .write(|tx| {
                tx.execute(
                    "UPDATE identities SET email = 'Kontakt@Example.org' WHERE email = 'kontakt@example.org'",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        store.remove_alias("kontakt@example.org").await.unwrap();
        assert_eq!(emails(store.identities(mini.id).await.unwrap()), vec!["mini@example.org", "info@verein.example"]);

        // With its domain gone nobody sends from it, send-as domain or not.
        store.remove_alias("info@verein.example").await.unwrap();
        store.delete_domain("verein.example").await.unwrap();
        assert_eq!(emails(store.identities(mini.id).await.unwrap()), vec!["mini@example.org"]);
    }

    #[tokio::test]
    async fn dkim_keys_round_trip() {
        let (store, _dir) = store().await;
        store.create_domain("example.org").await.unwrap();
        let key = store
            .add_dkim_key(
                "example.org",
                "uwu1",
                DkimKeyAlgorithm::Ed25519Sha256,
                vec![1, 2, 3],
                "cHVibGlj".into(),
                true,
            )
            .await
            .unwrap();
        assert_eq!(key.dns_record(), ("uwu1._domainkey.example.org".into(), "v=DKIM1; k=ed25519; p=cHVibGlj".into()));
        let keys = store.dkim_keys("example.org").await.unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].private_key, vec![1, 2, 3]);
    }

    #[tokio::test]
    async fn dkim_rotation() {
        let (store, _dir) = store().await;
        store.create_domain("example.org").await.unwrap();
        let add = |selector: &'static str, active| {
            let store = store.clone();
            async move {
                store
                    .add_dkim_key("example.org", selector, DkimKeyAlgorithm::RsaSha256, vec![1], "a2V5".into(), active)
                    .await
                    .unwrap()
            }
        };
        add("old", true).await;
        let refused = store.activate_dkim_keys("example.org").await;
        assert!(matches!(refused, Err(StoreError::Rule { code: "noPendingKeys", .. })));
        assert_eq!(add("new", false).await.state(), DkimKeyState::Pending);

        store.activate_dkim_keys("example.org").await.unwrap();
        let keys = store.dkim_keys("example.org").await.unwrap();
        let states: Vec<_> = keys.iter().map(|k| (k.selector.as_str(), k.state())).collect();
        assert!(states.contains(&("new", DkimKeyState::Active)));
        assert!(states.contains(&("old", DkimKeyState::Retired)));

        let refused = store.remove_dkim_key("example.org", "new").await;
        assert!(matches!(refused, Err(StoreError::Rule { code: "keyActive", .. })));
        store.remove_dkim_key("example.org", "old").await.unwrap();
        assert_eq!(store.dkim_keys("example.org").await.unwrap().len(), 1);
    }
}
