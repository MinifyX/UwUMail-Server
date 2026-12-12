//! What AI assistants over MCP need kept (docs/mcp.md): the two switches, the admin's limits,
//! connections with their tokens, the activity log, approvals, the drafts assistants wrote and the
//! addresses a person knows.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{Account, Result, Store, StoreError, now, random_bytes};

/// The prefix of a token for MCP.
pub const MCP_TOKEN_PREFIX: &str = "uwu_mcp_";
/// Random characters after the prefix: 32 of 31 letters and digits are about 158 bits.
const MCP_TOKEN_CHARS: usize = 32;
const ALPHABET: &[u8; 31] = b"abcdefghjkmnpqrstuvwxyz23456789";
/// What the app password underneath a token may be used for: nothing but MCP.
pub const MCP_APP_PASSWORD_SCOPE: &str = "mcp";
/// The longest name of a connection.
pub const MCP_CONNECTION_NAME_CHARS: usize = 60;
/// The keyword of the "Not for AI" base label.
pub const NOT_FOR_AI_KEYWORD: &str = "$notforai";
/// The keyword of drafts an assistant wrote.
pub const AI_DRAFT_KEYWORD: &str = "$aidraft";
/// How long an approval waits.
pub const MCP_APPROVAL_TTL_SECS: i64 = 24 * 3600;
/// How long activity is kept, and how long it can be undone.
pub const MCP_ACTIVITY_RETENTION_SECS: i64 = 90 * 24 * 3600;
pub const MCP_UNDO_SECS: i64 = 7 * 24 * 3600;
const POLICY_KEY: &str = "mcp.policy";

/// The admin's switch and limits (docs/mcp.md, "Limits").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpPolicy {
    pub enabled: bool,
    pub calls_per_minute: u32,
    pub max_search_hits: u32,
    pub max_chars: u32,
    pub image_pixels: u32,
    pub image_bytes: u32,
    pub file_bytes: u32,
    pub max_ids_per_call: u32,
    pub approvals_per_day: u32,
    pub approvals_waiting: u32,
    pub max_connections: u32,
    pub session_idle_minutes: u32,
    pub connection_idle_days: u32,
}

impl Default for McpPolicy {
    fn default() -> Self {
        McpPolicy {
            enabled: false,
            calls_per_minute: 60,
            max_search_hits: 50,
            max_chars: 20_000,
            image_pixels: 1_600,
            image_bytes: 2 * 1024 * 1024,
            file_bytes: 25 * 1024 * 1024,
            max_ids_per_call: 100,
            approvals_per_day: 20,
            approvals_waiting: 5,
            max_connections: 10,
            session_idle_minutes: 30,
            connection_idle_days: 30,
        }
    }
}

impl McpPolicy {
    /// Keeps every limit within what makes sense, so a typo can't switch a limit off.
    pub fn checked(mut self) -> Result<McpPolicy> {
        fn within(name: &str, value: u32, min: u32, max: u32) -> Result<()> {
            if value < min || value > max {
                return Err(StoreError::Invalid(format!("{name} must be between {min} and {max}")));
            }
            Ok(())
        }
        within("callsPerMinute", self.calls_per_minute, 1, 1_000)?;
        within("maxSearchHits", self.max_search_hits, 1, 50)?;
        within("maxChars", self.max_chars, 1_000, 100_000)?;
        within("imagePixels", self.image_pixels, 200, 4_000)?;
        within("imageBytes", self.image_bytes, 64 * 1024, 10 * 1024 * 1024)?;
        within("fileBytes", self.file_bytes, 1024 * 1024, 50 * 1024 * 1024)?;
        within("maxIdsPerCall", self.max_ids_per_call, 1, 500)?;
        within("approvalsPerDay", self.approvals_per_day, 1, 200)?;
        within("approvalsWaiting", self.approvals_waiting, 1, 50)?;
        within("maxConnections", self.max_connections, 1, 50)?;
        within("sessionIdleMinutes", self.session_idle_minutes, 5, 24 * 60)?;
        within("connectionIdleDays", self.connection_idle_days, 1, 365)?;
        self.max_search_hits = self.max_search_hits.min(50);
        Ok(self)
    }
}

/// The person's switch and the admin's for one account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAccountSwitches {
    pub enabled: bool,
    pub admin_blocked: bool,
}

/// What an assistant sees of one shared mailbox.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SharedAccess {
    /// The member's own rights.
    #[default]
    Same,
    /// Only reading.
    Read,
    Off,
}

/// The folders of the own account an assistant does not see.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpFolders {
    /// Mailbox ids (database ids) that are hidden. Junk and Trash are hidden at first.
    pub hidden: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpConnection {
    pub id: i64,
    pub account_id: i64,
    pub name: String,
    /// `token` or `oauth`.
    pub kind: String,
    pub scopes: Vec<String>,
    pub folders: McpFolders,
    /// Owner account id → access.
    pub shared: BTreeMap<i64, SharedAccess>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub client_name: Option<String>,
}

impl McpConnection {
    /// When the connection ends by itself, without a request until then.
    pub fn ends_at(&self, idle_days: u32) -> i64 {
        self.last_used_at.unwrap_or(self.created_at) + i64::from(idle_days) * 86_400
    }

    pub fn shared_access(&self, owner: i64) -> SharedAccess {
        self.shared.get(&owner).copied().unwrap_or_default()
    }
}

/// A new token connection.
#[derive(Debug, Clone)]
pub struct NewMcpConnection {
    pub name: String,
    pub scopes: Vec<String>,
    pub folders: McpFolders,
    pub shared: BTreeMap<i64, SharedAccess>,
}

/// A change to a connection; `None` keeps what is there.
#[derive(Debug, Clone, Default)]
pub struct McpConnectionUpdate {
    pub name: Option<String>,
    pub scopes: Option<Vec<String>>,
    pub folders: Option<McpFolders>,
    pub shared: Option<BTreeMap<i64, SharedAccess>>,
}

#[derive(Clone)]
pub struct CreatedMcpToken {
    pub connection: McpConnection,
    /// Shown once.
    pub secret: String,
}

impl std::fmt::Debug for CreatedMcpToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreatedMcpToken").field("connection", &self.connection).finish_non_exhaustive()
    }
}

/// One tool call, as the activity log keeps it: never subjects, text or search words.
#[derive(Debug, Clone, Default)]
pub struct NewMcpActivity {
    pub account_id: i64,
    pub connection_id: i64,
    pub connection: String,
    pub session: String,
    pub tool: String,
    pub ids: Vec<String>,
    pub result: String,
    pub locked: bool,
    pub undo: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpActivity {
    pub id: i64,
    pub connection_id: i64,
    pub connection: String,
    pub session: String,
    pub at: i64,
    pub tool: String,
    pub ids: Vec<String>,
    pub result: String,
    pub locked: bool,
    /// Whether it can still be undone.
    pub undoable: bool,
    pub undone_at: Option<i64>,
    pub undo_note: Option<String>,
    #[serde(skip)]
    pub undo: Option<Value>,
}

/// A new approval.
#[derive(Debug, Clone)]
pub struct NewMcpApproval {
    pub account_id: i64,
    pub connection_id: i64,
    pub connection: String,
    pub kind: String,
    pub details: Value,
    pub action: Value,
    pub activity_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpApproval {
    pub id: i64,
    pub account_id: i64,
    pub connection_id: i64,
    pub connection: String,
    pub kind: String,
    pub status: String,
    pub details: Value,
    #[serde(skip)]
    pub action: Value,
    pub created_at: i64,
    pub expires_at: i64,
    pub decided_at: Option<i64>,
    pub activity_id: Option<i64>,
    pub outcome: Option<String>,
}

/// Calls per day of an account, for the admin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpDayCount {
    /// Days since the Unix epoch.
    pub day: i64,
    pub calls: i64,
}

fn token_hash(normalized: &str) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(b"mcp:");
    hasher.update(normalized.as_bytes());
    hasher.finalize().to_vec()
}

/// The hash to look up, if `token` looks like an MCP token at all.
fn token_candidate(token: &str) -> Option<Vec<u8>> {
    let rest = token.trim().strip_prefix(MCP_TOKEN_PREFIX)?;
    (rest.len() == MCP_TOKEN_CHARS && rest.bytes().all(|b| ALPHABET.contains(&b))).then(|| token_hash(rest))
}

/// Whether a bearer token is meant for MCP (and so for nothing else).
pub fn is_mcp_token(token: &str) -> bool {
    token.trim().starts_with(MCP_TOKEN_PREFIX)
}

fn random_token() -> String {
    let mut code = String::with_capacity(MCP_TOKEN_CHARS);
    while code.len() < MCP_TOKEN_CHARS {
        for byte in random_bytes::<32>() {
            if byte < 248 && code.len() < MCP_TOKEN_CHARS {
                code.push(ALPHABET[usize::from(byte % 31)] as char);
            }
        }
    }
    code
}

fn check_name(name: &str) -> Result<String> {
    let name = name.trim().to_owned();
    let hidden = |c: char| {
        c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    };
    if name.is_empty() || name.chars().count() > MCP_CONNECTION_NAME_CHARS || name.chars().any(hidden) {
        return Err(StoreError::Invalid(format!(
            "a connection needs a name of up to {MCP_CONNECTION_NAME_CHARS} characters"
        )));
    }
    Ok(name)
}

fn check_scopes(scopes: &[String]) -> Result<String> {
    if scopes.is_empty() || scopes.len() > 32 {
        return Err(StoreError::Invalid("a connection needs at least one scope".into()));
    }
    if scopes.iter().any(|s| s.len() > 40 || !s.starts_with("mcp") || !s.bytes().all(|b| b.is_ascii_graphic())) {
        return Err(StoreError::Invalid("unknown scope".into()));
    }
    let mut list = scopes.to_vec();
    list.sort();
    list.dedup();
    Ok(list.join(" "))
}

const CONNECTION_COLUMNS: &str =
    "id, account_id, name, kind, scopes, folders, shared, created_at, last_used_at, client_name";

fn connection_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpConnection> {
    let shared: HashMap<String, SharedAccess> = serde_json::from_str(&row.get::<_, String>(6)?).unwrap_or_default();
    Ok(McpConnection {
        id: row.get(0)?,
        account_id: row.get(1)?,
        name: row.get(2)?,
        kind: row.get(3)?,
        scopes: row.get::<_, String>(4)?.split_whitespace().map(str::to_owned).collect(),
        folders: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or_default(),
        shared: shared.into_iter().filter_map(|(k, v)| Some((k.parse().ok()?, v))).collect(),
        created_at: row.get(7)?,
        last_used_at: row.get(8)?,
        client_name: row.get(9)?,
    })
}

fn shared_json(shared: &BTreeMap<i64, SharedAccess>) -> String {
    serde_json::to_string(&shared.iter().map(|(k, v)| (k.to_string(), *v)).collect::<BTreeMap<_, _>>())
        .unwrap_or_else(|_| "{}".into())
}

const ACTIVITY_COLUMNS: &str =
    "id, connection_id, connection, session, at, tool, ids, result, locked, undo, undone_at, undo_note";

fn activity_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpActivity> {
    let at: i64 = row.get(4)?;
    let undo: Option<Value> = row.get::<_, Option<String>>(9)?.and_then(|text| serde_json::from_str(&text).ok());
    let undone_at: Option<i64> = row.get(10)?;
    Ok(McpActivity {
        id: row.get(0)?,
        connection_id: row.get(1)?,
        connection: row.get(2)?,
        session: row.get(3)?,
        at,
        tool: row.get(5)?,
        ids: serde_json::from_str(&row.get::<_, String>(6)?).unwrap_or_default(),
        result: row.get(7)?,
        locked: row.get(8)?,
        undoable: undo.is_some() && undone_at.is_none() && at > now() - MCP_UNDO_SECS,
        undone_at,
        undo_note: row.get(11)?,
        undo,
    })
}

const APPROVAL_COLUMNS: &str = "id, account_id, connection_id, connection, kind, status, details, action, created_at,
     expires_at, decided_at, activity_id, outcome";

fn approval_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpApproval> {
    Ok(McpApproval {
        id: row.get(0)?,
        account_id: row.get(1)?,
        connection_id: row.get(2)?,
        connection: row.get(3)?,
        kind: row.get(4)?,
        status: row.get(5)?,
        details: serde_json::from_str(&row.get::<_, String>(6)?).unwrap_or(Value::Null),
        action: serde_json::from_str(&row.get::<_, String>(7)?).unwrap_or(Value::Null),
        created_at: row.get(8)?,
        expires_at: row.get(9)?,
        decided_at: row.get(10)?,
        activity_id: row.get(11)?,
        outcome: row.get(12)?,
    })
}

fn approval_changed(conn: &Connection, account_id: i64, id: i64, change: &str) -> Result<i64> {
    let modseq = crate::db::next_modseq(conn, account_id)?;
    crate::db::record_change(conn, account_id, modseq, "McpApproval", id, change)?;
    Ok(modseq)
}

/// Lower-case addresses, trimmed, without empty ones and without repeats.
fn addresses(list: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    list.iter()
        .map(|a| a.trim().trim_matches(['<', '>']).to_lowercase())
        .filter(|a| !a.is_empty() && a.len() <= 320 && a.contains('@') && seen.insert(a.clone()))
        .collect()
}

impl Store {
    // Switches and limits

    /// Which of `list` (lower case) are addresses of a card in the person's address books.
    pub async fn contact_address_set(&self, account_id: i64, list: Vec<String>) -> Result<HashSet<String>> {
        self.read(move |conn| {
            let mut stmt =
                conn.prepare_cached("SELECT 1 FROM contact_emails WHERE account_id = ?1 AND email = ?2 LIMIT 1")?;
            let mut found = HashSet::new();
            for address in list {
                if stmt.exists(params![account_id, address])? {
                    found.insert(address);
                }
            }
            Ok(found)
        })
        .await
    }

    /// The person's language code (`de`, `en`, …), or the server's when they chose none.
    pub async fn language_of(&self, account_id: i64) -> Result<&'static str> {
        self.read(move |conn| crate::birthdays::language_code_of(conn, account_id)).await
    }

    pub async fn mcp_policy(&self) -> Result<McpPolicy> {
        Ok(self.setting(POLICY_KEY).await?.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default())
    }

    pub async fn set_mcp_policy(&self, policy: McpPolicy) -> Result<McpPolicy> {
        let policy = policy.checked()?;
        self.set_setting(POLICY_KEY, &serde_json::to_string(&policy).map_err(|e| StoreError::Internal(e.to_string()))?)
            .await?;
        Ok(policy)
    }

    pub async fn mcp_switches(&self, account_id: i64) -> Result<McpAccountSwitches> {
        self.read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT enabled, admin_blocked FROM mcp_account WHERE account_id = ?1",
                    [account_id],
                    |row| Ok(McpAccountSwitches { enabled: row.get(0)?, admin_blocked: row.get(1)? }),
                )
                .optional()?
                .unwrap_or_default())
        })
        .await
    }

    /// Whether MCP may be used by this account right now: the admin allows it for the server and
    /// the account, the person switched it on, and the account is a person with a mailbox.
    pub async fn mcp_allowed(&self, account: &Account) -> Result<bool> {
        if !account.can_use_portal() || !account.has_mailbox() || !account.can_log_in() {
            return Ok(false);
        }
        if !self.mcp_policy().await?.enabled {
            return Ok(false);
        }
        let switches = self.mcp_switches(account.id).await?;
        Ok(switches.enabled && !switches.admin_blocked)
    }

    pub async fn set_mcp_enabled(&self, account_id: i64, enabled: bool) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "INSERT INTO mcp_account (account_id, enabled, changed_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (account_id) DO UPDATE SET enabled = ?2, changed_at = ?3",
                params![account_id, enabled, now()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn set_mcp_admin_blocked(&self, account_id: i64, blocked: bool) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "INSERT INTO mcp_account (account_id, admin_blocked, changed_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (account_id) DO UPDATE SET admin_blocked = ?2, changed_at = ?3",
                params![account_id, blocked, now()],
            )?;
            Ok(())
        })
        .await
    }

    // Connections

    /// A new token for self-hosted tools: an app password underneath (same table and limit of 50),
    /// used for MCP only.
    pub async fn create_mcp_token(
        &self,
        account_id: i64,
        new: NewMcpConnection,
        max_connections: u32,
    ) -> Result<CreatedMcpToken> {
        let name = check_name(&new.name)?;
        let scopes = check_scopes(&new.scopes)?;
        let folders = serde_json::to_string(&new.folders).map_err(|e| StoreError::Internal(e.to_string()))?;
        let shared = shared_json(&new.shared);
        let secret = random_token();
        let hash = token_hash(&secret);
        let connection = self
            .write(move |tx| {
                let connections: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM mcp_connection WHERE account_id = ?1",
                    [account_id],
                    |r| r.get(0),
                )?;
                if connections >= i64::from(max_connections) {
                    return Err(StoreError::Rule {
                        code: "tooManyConnections",
                        message: format!("at most {max_connections} AI connections"),
                    });
                }
                let passwords: i64 =
                    tx.query_row("SELECT COUNT(*) FROM app_passwords WHERE account_id = ?1", [account_id], |r| {
                        r.get(0)
                    })?;
                if passwords >= crate::security::MAX_APP_PASSWORDS {
                    return Err(StoreError::Rule {
                        code: "tooManyAppPasswords",
                        message: format!("at most {} app passwords", crate::security::MAX_APP_PASSWORDS),
                    });
                }
                let created_at = now();
                let app_id = crate::db::next_id(tx, "app_passwords")?;
                tx.execute(
                    "INSERT INTO app_passwords (id, account_id, name, secret_hash, scopes, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![app_id, account_id, name, hash, MCP_APP_PASSWORD_SCOPE, created_at],
                )?;
                tx.execute(
                    "INSERT INTO mcp_connection (account_id, name, kind, app_password_id, scopes, folders, shared, created_at)
                     VALUES (?1, ?2, 'token', ?3, ?4, ?5, ?6, ?7)",
                    params![account_id, name, app_id, scopes, folders, shared, created_at],
                )?;
                let id = tx.last_insert_rowid();
                Ok(tx.query_row(
                    &format!("SELECT {CONNECTION_COLUMNS} FROM mcp_connection WHERE id = ?1"),
                    [id],
                    connection_row,
                )?)
            })
            .await?;
        Ok(CreatedMcpToken { connection, secret: format!("{MCP_TOKEN_PREFIX}{secret}") })
    }

    /// The connection and account behind a token, when both still hold. A connection unused for
    /// `idle_days` ends here and is gone.
    pub async fn mcp_connection_for_token(
        &self,
        token: &str,
        idle_days: u32,
    ) -> Result<Option<(McpConnection, Account)>> {
        let Some(hash) = token_candidate(token) else { return Ok(None) };
        let found = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        &format!(
                            "SELECT {} FROM mcp_connection c JOIN app_passwords p ON p.id = c.app_password_id
                             WHERE p.secret_hash = ?1 AND p.scopes = ?2 AND p.imported_hash IS NULL
                               AND (p.expires_at IS NULL OR p.expires_at > ?3)",
                            CONNECTION_COLUMNS.split(", ").map(|c| format!("c.{c}")).collect::<Vec<_>>().join(", ")
                        ),
                        params![hash, MCP_APP_PASSWORD_SCOPE, now()],
                        connection_row,
                    )
                    .optional()?)
            })
            .await?;
        let Some(connection) = found else { return Ok(None) };
        if connection.ends_at(idle_days) <= now() {
            self.delete_mcp_connection(connection.account_id, connection.id).await?;
            return Ok(None);
        }
        let Some(account) = self.account_by_id(connection.account_id).await? else { return Ok(None) };
        Ok(Some((connection, account)))
    }

    /// The connection as it is now, or `None` when it was ended.
    pub async fn mcp_connection(&self, account_id: i64, id: i64) -> Result<Option<McpConnection>> {
        self.read(move |conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {CONNECTION_COLUMNS} FROM mcp_connection WHERE id = ?1 AND account_id = ?2"),
                    params![id, account_id],
                    connection_row,
                )
                .optional()?)
        })
        .await
    }

    /// Notes a request, at most once a minute, and the client's own name.
    pub async fn touch_mcp_connection(&self, id: i64, client_name: Option<String>) -> Result<()> {
        let client_name = client_name.map(|n| n.chars().filter(|c| !c.is_control()).take(80).collect::<String>());
        self.write(move |tx| {
            let now = now();
            tx.execute(
                "UPDATE mcp_connection SET last_used_at = ?1 WHERE id = ?2 AND (last_used_at IS NULL OR last_used_at < ?1 - 60)",
                params![now, id],
            )?;
            if let Some(name) = client_name {
                tx.execute(
                    "UPDATE mcp_connection SET client_name = ?1 WHERE id = ?2 AND client_name IS NOT ?1",
                    params![name, id],
                )?;
            }
            Ok(())
        })
        .await
    }

    pub async fn mcp_connections(&self, account_id: i64) -> Result<Vec<McpConnection>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {CONNECTION_COLUMNS} FROM mcp_connection WHERE account_id = ?1 ORDER BY created_at DESC, id DESC"
            ))?;
            Ok(stmt.query_map([account_id], connection_row)?.collect::<Result<Vec<_>, _>>()?)
        })
        .await
    }

    pub async fn update_mcp_connection(
        &self,
        account_id: i64,
        id: i64,
        update: McpConnectionUpdate,
    ) -> Result<McpConnection> {
        let name = update.name.as_deref().map(check_name).transpose()?;
        let scopes = update.scopes.as_deref().map(check_scopes).transpose()?;
        let folders = update.folders.as_ref().map(|f| serde_json::to_string(f).unwrap_or_else(|_| "{}".into()));
        let shared = update.shared.as_ref().map(shared_json);
        self.write(move |tx| {
            let found = tx.execute(
                "UPDATE mcp_connection SET name = coalesce(?3, name), scopes = coalesce(?4, scopes),
                     folders = coalesce(?5, folders), shared = coalesce(?6, shared)
                 WHERE id = ?1 AND account_id = ?2",
                params![id, account_id, name, scopes, folders, shared],
            )?;
            if found == 0 {
                return Err(StoreError::NotFound(format!("connection {id}")));
            }
            if let Some(name) = &name {
                tx.execute(
                    "UPDATE app_passwords SET name = ?1 WHERE id = (SELECT app_password_id FROM mcp_connection WHERE id = ?2)",
                    params![name, id],
                )?;
            }
            Ok(tx.query_row(
                &format!("SELECT {CONNECTION_COLUMNS} FROM mcp_connection WHERE id = ?1"),
                [id],
                connection_row,
            )?)
        })
        .await
    }

    /// Ends a connection at once: its token stops working and its waiting approvals lapse.
    pub async fn delete_mcp_connection(&self, account_id: i64, id: i64) -> Result<bool> {
        let (gone, modseq) = self
            .write(move |tx| {
                let app: Option<Option<i64>> = tx
                    .query_row(
                        "SELECT app_password_id FROM mcp_connection WHERE id = ?1 AND account_id = ?2",
                        params![id, account_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                let Some(app) = app else { return Ok((false, None)) };
                tx.execute("DELETE FROM mcp_connection WHERE id = ?1", [id])?;
                if let Some(app) = app {
                    tx.execute("DELETE FROM app_passwords WHERE id = ?1", [app])?;
                    tx.execute(
                        "UPDATE accounts SET credentials_changed_at = ?1 WHERE id = ?2",
                        params![now(), account_id],
                    )?;
                }
                let waiting: Vec<i64> = tx
                    .prepare("SELECT id FROM mcp_approval WHERE connection_id = ?1 AND status = 'pending'")?
                    .query_map([id], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                let mut modseq = None;
                for approval in waiting {
                    tx.execute(
                        "UPDATE mcp_approval SET status = 'expired', decided_at = ?2 WHERE id = ?1",
                        params![approval, now()],
                    )?;
                    modseq = Some(approval_changed(tx, account_id, approval, "updated")?);
                }
                Ok((true, modseq))
            })
            .await?;
        if let Some(modseq) = modseq {
            self.notify_change(account_id, modseq);
        }
        Ok(gone)
    }

    // Activity

    pub async fn record_mcp_activity(&self, entry: NewMcpActivity) -> Result<i64> {
        let ids = serde_json::to_string(&entry.ids).unwrap_or_else(|_| "[]".into());
        let undo = entry.undo.as_ref().map(Value::to_string);
        self.write(move |tx| {
            tx.execute(
                "INSERT INTO mcp_activity (account_id, connection_id, connection, session, at, tool, ids, result, locked, undo)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    entry.account_id,
                    entry.connection_id,
                    entry.connection,
                    entry.session,
                    now(),
                    entry.tool,
                    ids,
                    entry.result,
                    entry.locked,
                    undo
                ],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .await
    }

    /// Changes the result of an entry, e.g. a pending call that was approved later.
    pub async fn set_mcp_activity_result(&self, account_id: i64, id: i64, result: &str) -> Result<()> {
        let result = result.to_owned();
        self.write(move |tx| {
            tx.execute(
                "UPDATE mcp_activity SET result = ?3 WHERE id = ?1 AND account_id = ?2",
                params![id, account_id, result],
            )?;
            Ok(())
        })
        .await
    }

    /// The newest activity first; `connection` and `session` narrow it down.
    pub async fn mcp_activity(
        &self,
        account_id: i64,
        connection: Option<i64>,
        session: Option<String>,
        limit: u32,
    ) -> Result<Vec<McpActivity>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {ACTIVITY_COLUMNS} FROM mcp_activity
                 WHERE account_id = ?1 AND (?2 IS NULL OR connection_id = ?2) AND (?3 IS NULL OR session = ?3)
                 ORDER BY at DESC, id DESC LIMIT ?4"
            ))?;
            Ok(stmt
                .query_map(params![account_id, connection, session, limit.min(1000)], activity_row)?
                .collect::<Result<Vec<_>, _>>()?)
        })
        .await
    }

    pub async fn mcp_activity_entry(&self, account_id: i64, id: i64) -> Result<Option<McpActivity>> {
        self.read(move |conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {ACTIVITY_COLUMNS} FROM mcp_activity WHERE id = ?1 AND account_id = ?2"),
                    params![id, account_id],
                    activity_row,
                )
                .optional()?)
        })
        .await
    }

    /// Marks an entry undone, once: `false` when it was undone already.
    pub async fn mark_mcp_undone(&self, account_id: i64, id: i64, note: Option<String>) -> Result<bool> {
        self.write(move |tx| {
            Ok(tx.execute(
                "UPDATE mcp_activity SET undone_at = ?3, undo_note = ?4
                 WHERE id = ?1 AND account_id = ?2 AND undone_at IS NULL AND undo IS NOT NULL",
                params![id, account_id, now(), note],
            )? == 1)
        })
        .await
    }

    /// Calls per day of the last `days`, for the admin; never what they were.
    pub async fn mcp_calls_per_day(&self, account_id: i64, days: i64) -> Result<Vec<McpDayCount>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT at / 86400, COUNT(*) FROM mcp_activity WHERE account_id = ?1 AND at > ?2
                 GROUP BY 1 ORDER BY 1",
            )?;
            Ok(stmt
                .query_map(params![account_id, now() - days * 86_400], |r| {
                    Ok(McpDayCount { day: r.get(0)?, calls: r.get(1)? })
                })?
                .collect::<Result<Vec<_>, _>>()?)
        })
        .await
    }

    // Approvals

    /// Holds an action for the person's yes, within the limits of a day and of what may wait.
    pub async fn create_mcp_approval(&self, new: NewMcpApproval, per_day: u32, waiting: u32) -> Result<McpApproval> {
        let account_id = new.account_id;
        let (approval, modseq) = self
            .write(move |tx| {
                let now = now();
                let today: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM mcp_approval WHERE account_id = ?1 AND created_at > ?2",
                    params![new.account_id, now - 86_400],
                    |r| r.get(0),
                )?;
                if today >= i64::from(per_day) {
                    return Err(StoreError::Rule {
                        code: "limit_reached",
                        message: format!("at most {per_day} approvals per day"),
                    });
                }
                let open: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM mcp_approval WHERE connection_id = ?1 AND status = 'pending' AND expires_at > ?2",
                    params![new.connection_id, now],
                    |r| r.get(0),
                )?;
                if open >= i64::from(waiting) {
                    return Err(StoreError::Rule {
                        code: "limit_reached",
                        message: format!("at most {waiting} approvals waiting per connection"),
                    });
                }
                tx.execute(
                    "INSERT INTO mcp_approval (account_id, connection_id, connection, kind, details, action, created_at,
                                               expires_at, activity_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        new.account_id,
                        new.connection_id,
                        new.connection,
                        new.kind,
                        new.details.to_string(),
                        new.action.to_string(),
                        now,
                        now + MCP_APPROVAL_TTL_SECS,
                        new.activity_id
                    ],
                )?;
                let id = tx.last_insert_rowid();
                let modseq = approval_changed(tx, new.account_id, id, "created")?;
                let approval = tx.query_row(
                    &format!("SELECT {APPROVAL_COLUMNS} FROM mcp_approval WHERE id = ?1"),
                    [id],
                    approval_row,
                )?;
                Ok((approval, modseq))
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(approval)
    }

    /// Links an approval to the activity entry of the call that asked for it.
    pub async fn set_mcp_approval_activity(&self, account_id: i64, id: i64, activity_id: i64) -> Result<()> {
        self.write(move |tx| {
            tx.execute(
                "UPDATE mcp_approval SET activity_id = ?3 WHERE id = ?1 AND account_id = ?2",
                params![id, account_id, activity_id],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn mcp_approval(&self, account_id: i64, id: i64) -> Result<Option<McpApproval>> {
        self.expire_mcp_approvals_of(account_id).await?;
        self.read(move |conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {APPROVAL_COLUMNS} FROM mcp_approval WHERE id = ?1 AND account_id = ?2"),
                    params![id, account_id],
                    approval_row,
                )
                .optional()?)
        })
        .await
    }

    /// Approvals of an account: the pending ones and those of the last 7 days, newest first,
    /// optionally of one connection and in some states.
    pub async fn mcp_approvals(
        &self,
        account_id: i64,
        connection: Option<i64>,
        states: Option<Vec<String>>,
    ) -> Result<Vec<McpApproval>> {
        self.expire_mcp_approvals_of(account_id).await?;
        self.read(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {APPROVAL_COLUMNS} FROM mcp_approval
                 WHERE account_id = ?1 AND (?2 IS NULL OR connection_id = ?2)
                   AND (status = 'pending' OR created_at > ?3)
                 ORDER BY created_at DESC, id DESC LIMIT 500"
            ))?;
            let all = stmt
                .query_map(params![account_id, connection, now() - 7 * 86_400], approval_row)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(match states {
                Some(states) => all.into_iter().filter(|a| states.contains(&a.status)).collect(),
                None => all,
            })
        })
        .await
    }

    /// Moves a pending approval on: `false` when it was no longer pending.
    pub async fn decide_mcp_approval(
        &self,
        account_id: i64,
        id: i64,
        status: &str,
        outcome: Option<String>,
    ) -> Result<bool> {
        if !matches!(status, "approved" | "declined" | "expired" | "changed" | "failed") {
            return Err(StoreError::Invalid(format!("unknown status {status}")));
        }
        let status = status.to_owned();
        let changed = self
            .write(move |tx| {
                let changed = tx.execute(
                    "UPDATE mcp_approval SET status = ?3, decided_at = ?4, outcome = ?5
                     WHERE id = ?1 AND account_id = ?2 AND status = 'pending'",
                    params![id, account_id, status, now(), outcome],
                )?;
                if changed == 0 {
                    return Ok(None);
                }
                Ok(Some(approval_changed(tx, account_id, id, "updated")?))
            })
            .await?;
        if let Some(modseq) = changed {
            self.notify_change(account_id, modseq);
        }
        Ok(changed.is_some())
    }

    /// An approved approval whose action failed after all.
    pub async fn fail_mcp_approval(&self, account_id: i64, id: i64, outcome: &str) -> Result<()> {
        let outcome = outcome.to_owned();
        let modseq = self
            .write(move |tx| {
                tx.execute(
                    "UPDATE mcp_approval SET status = 'failed', outcome = ?3 WHERE id = ?1 AND account_id = ?2",
                    params![id, account_id, outcome],
                )?;
                approval_changed(tx, account_id, id, "updated")
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    async fn expire_mcp_approvals_of(&self, account_id: i64) -> Result<()> {
        // Every read of approvals lands here: only take the single writer when something lapsed.
        let lapsed: bool = self
            .read(move |conn| {
                Ok(conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM mcp_approval
                     WHERE account_id = ?1 AND status = 'pending' AND expires_at <= ?2)",
                    params![account_id, now()],
                    |r| r.get(0),
                )?)
            })
            .await?;
        if !lapsed {
            return Ok(());
        }
        let modseq = self
            .write(move |tx| {
                let now = now();
                let lapsed: Vec<i64> = tx
                    .prepare(
                        "SELECT id FROM mcp_approval WHERE account_id = ?1 AND status = 'pending' AND expires_at <= ?2",
                    )?
                    .query_map(params![account_id, now], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                let mut modseq = None;
                for id in lapsed {
                    tx.execute(
                        "UPDATE mcp_approval SET status = 'expired', decided_at = ?2 WHERE id = ?1",
                        params![id, now],
                    )?;
                    modseq = Some(approval_changed(tx, account_id, id, "updated")?);
                }
                Ok(modseq)
            })
            .await?;
        if let Some(modseq) = modseq {
            self.notify_change(account_id, modseq);
        }
        Ok(())
    }

    /// Housekeeping, once in a while: approvals that lapsed, activity older than 90 days and
    /// connections unused for `idle_days`.
    pub async fn clean_up_mcp(&self, idle_days: u32) -> Result<()> {
        let accounts: Vec<i64> = self
            .read(move |conn| {
                Ok(conn
                    .prepare(
                        "SELECT DISTINCT account_id FROM mcp_approval WHERE status = 'pending' AND expires_at <= ?1",
                    )?
                    .query_map([now()], |r| r.get(0))?
                    .collect::<Result<_, _>>()?)
            })
            .await?;
        for account in accounts {
            self.expire_mcp_approvals_of(account).await?;
        }
        let idle: Vec<(i64, i64)> = self
            .write(move |tx| {
                let now = now();
                tx.execute("DELETE FROM mcp_activity WHERE at < ?1", [now - MCP_ACTIVITY_RETENTION_SECS])?;
                // What undoing needs can hold content (old values of notes, events, contacts):
                // gone once undo is over.
                tx.execute(
                    "UPDATE mcp_activity SET undo = NULL WHERE undo IS NOT NULL AND at < ?1",
                    [now - MCP_UNDO_SECS],
                )?;
                tx.execute(
                    "DELETE FROM mcp_approval WHERE created_at < ?1 AND status != 'pending'",
                    [now - 30 * 86_400],
                )?;
                Ok(tx
                    .prepare("SELECT account_id, id FROM mcp_connection WHERE coalesce(last_used_at, created_at) < ?1")?
                    .query_map([now - i64::from(idle_days) * 86_400], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()?)
            })
            .await?;
        for (account, id) in idle {
            self.delete_mcp_connection(account, id).await?;
        }
        Ok(())
    }

    // Drafts

    pub async fn record_mcp_draft(
        &self,
        account_id: i64,
        email_id: i64,
        connection_id: i64,
        connection: &str,
    ) -> Result<()> {
        let connection = connection.to_owned();
        self.write(move |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO mcp_draft (email_id, account_id, connection_id, connection, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![email_id, account_id, connection_id, connection, now()],
            )?;
            Ok(())
        })
        .await
    }

    /// The connection that wrote each of these drafts: email id → (connection id, name).
    pub async fn mcp_drafts(&self, account_id: i64, email_ids: Vec<i64>) -> Result<HashMap<i64, (i64, String)>> {
        if email_ids.is_empty() {
            return Ok(HashMap::new());
        }
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT connection_id, connection FROM mcp_draft WHERE email_id = ?1 AND account_id = ?2",
            )?;
            let mut found = HashMap::new();
            for id in email_ids {
                if let Some(row) = stmt.query_row(params![id, account_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()? {
                    found.insert(id, row);
                }
            }
            Ok(found)
        })
        .await
    }

    // Known addresses

    /// The person wrote to these addresses themselves (not through MCP).
    pub async fn note_written_to(&self, account_id: i64, to: Vec<String>) -> Result<()> {
        let to = addresses(&to);
        if to.is_empty() {
            return Ok(());
        }
        self.write(move |tx| {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO known_address (account_id, address, written_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (account_id, address) DO UPDATE SET written_at = ?3",
            )?;
            for address in to.iter().take(200) {
                stmt.execute(params![account_id, address, now()])?;
            }
            Ok(())
        })
        .await
    }

    /// [`Store::note_written_to`], unless the message is one an AI assistant wrote (its draft is on
    /// record with this Message-ID).
    pub async fn note_written_to_unless_ai(
        &self,
        account_id: i64,
        message_id: Option<String>,
        to: Vec<String>,
    ) -> Result<()> {
        if let Some(message_id) = message_id {
            let by_ai: bool = self
                .read(move |conn| {
                    Ok(conn.query_row(
                        "SELECT EXISTS (SELECT 1 FROM mcp_draft d JOIN emails e ON e.id = d.email_id
                                        WHERE d.account_id = ?1 AND e.message_id = ?2)",
                        params![account_id, message_id],
                        |r| r.get(0),
                    )?)
                })
                .await?;
            if by_ai {
                return Ok(());
            }
        }
        self.note_written_to(account_id, to).await
    }

    /// Mail from `from` arrived and its authentication vouched for the address.
    pub async fn note_authenticated_from(&self, account_id: i64, from: &str) -> Result<()> {
        let Some(from) = addresses(&[from.to_owned()]).pop() else { return Ok(()) };
        self.write(move |tx| {
            tx.execute(
                "INSERT INTO known_address (account_id, address, received_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (account_id, address) DO UPDATE SET received_at = ?3",
                params![account_id, from, now()],
            )?;
            Ok(())
        })
        .await
    }

    /// Of `list`, the addresses that are known: written to and received authenticated mail from.
    pub async fn known_addresses(&self, account_id: i64, list: Vec<String>) -> Result<HashSet<String>> {
        let list = addresses(&list);
        if list.is_empty() {
            return Ok(HashSet::new());
        }
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT 1 FROM known_address WHERE account_id = ?1 AND address = ?2
                   AND written_at IS NOT NULL AND received_at IS NOT NULL",
            )?;
            let mut known = HashSet::new();
            for address in list {
                if stmt.exists(params![account_id, address])? {
                    known.insert(address);
                }
            }
            Ok(known)
        })
        .await
    }

    /// Addresses written to without authenticated mail on record yet, and the newest mails from
    /// each that this server's SMTP delivered: for the once-only fill after the update.
    pub async fn known_address_candidates(
        &self,
        after: (i64, String),
        limit: u32,
    ) -> Result<Vec<(i64, String, Vec<i64>)>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT account_id, address FROM known_address
                 WHERE written_at IS NOT NULL AND received_at IS NULL AND (account_id, address) > (?1, ?2)
                 ORDER BY account_id, address LIMIT ?3",
            )?;
            let rows: Vec<(i64, String)> = stmt
                .query_map(params![after.0, after.1, limit], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let mut mails = conn.prepare_cached(
                "SELECT id FROM emails WHERE account_id = ?1 AND smtp_delivered = 1
                   AND instr(lower(from_addr), ?2) > 0 ORDER BY id DESC LIMIT 3",
            )?;
            let mut out = Vec::with_capacity(rows.len());
            for (account, address) in rows {
                let ids: Vec<i64> = mails
                    .query_map(params![account, format!("\"{address}\"")], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                out.push((account, address, ids));
            }
            Ok(out)
        })
        .await
    }

    // Visibility

    /// Of these threads, those where some mail has `keyword`.
    pub async fn threads_with_keyword(
        &self,
        account_id: i64,
        thread_ids: Vec<i64>,
        keyword: &'static str,
    ) -> Result<HashSet<i64>> {
        if thread_ids.is_empty() {
            return Ok(HashSet::new());
        }
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT 1 FROM emails e JOIN email_keywords k ON k.email_id = e.id
                 WHERE e.account_id = ?1 AND e.thread_id = ?2 AND k.keyword = ?3 LIMIT 1",
            )?;
            let mut found = HashSet::new();
            for thread in thread_ids {
                if stmt.exists(params![account_id, thread, keyword])? {
                    found.insert(thread);
                }
            }
            Ok(found)
        })
        .await
    }

    /// Total and unread mails per folder of an account, counting only what an assistant may see:
    /// no mail of a thread with *Not for AI*, none that also lies in one of `hidden`.
    pub async fn mcp_visible_counts(&self, account_id: i64, hidden: Vec<i64>) -> Result<HashMap<i64, (u64, u64)>> {
        let hidden = serde_json::to_string(&hidden).unwrap_or_else(|_| "[]".into());
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "WITH barred AS (
                     SELECT DISTINCT e.thread_id FROM email_keywords k JOIN emails e ON e.id = k.email_id
                     WHERE e.account_id = ?1 AND k.keyword = ?3
                 )
                 SELECT em.mailbox_id, COUNT(*),
                        SUM(CASE WHEN EXISTS (SELECT 1 FROM email_keywords s
                                              WHERE s.email_id = e.id AND s.keyword = '$seen') THEN 0 ELSE 1 END)
                 FROM email_mailboxes em JOIN emails e ON e.id = em.email_id
                 WHERE e.account_id = ?1
                   AND e.thread_id NOT IN (SELECT thread_id FROM barred)
                   AND NOT EXISTS (SELECT 1 FROM email_mailboxes h WHERE h.email_id = e.id
                                   AND h.mailbox_id IN (SELECT value FROM json_each(?2)))
                 GROUP BY em.mailbox_id",
            )?;
            let rows = stmt.query_map(params![account_id, hidden, NOT_FOR_AI_KEYWORD], |row| {
                Ok((row.get::<_, i64>(0)?, (row.get::<_, i64>(1)? as u64, row.get::<_, i64>(2)? as u64)))
            })?;
            Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
        })
        .await
    }

    /// The ids of the mails of a thread, oldest first.
    pub async fn thread_email_ids(&self, account_id: i64, thread_id: i64) -> Result<Vec<i64>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT id FROM emails WHERE account_id = ?1 AND thread_id = ?2 ORDER BY received_at, id LIMIT 500",
            )?;
            Ok(stmt.query_map(params![account_id, thread_id], |r| r.get(0))?.collect::<Result<_, _>>()?)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewAccount, Role};

    async fn account(store: &Store) -> i64 {
        store.create_domain("example.org").await.unwrap();
        store
            .create_account(NewAccount {
                address: "mini@example.org".into(),
                display_name: String::new(),
                password: None,
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap()
            .id
    }

    fn new(name: &str) -> NewMcpConnection {
        NewMcpConnection {
            name: name.into(),
            scopes: vec!["mcp:mail.read".into()],
            folders: McpFolders::default(),
            shared: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn a_token_finds_its_connection_and_nothing_else() {
        let (store, _dir) = crate::test_support::store().await;
        let id = account(&store).await;
        let created = store.create_mcp_token(id, new("n8n"), 10).await.unwrap();
        assert!(created.secret.starts_with(MCP_TOKEN_PREFIX));
        let (found, account) = store.mcp_connection_for_token(&created.secret, 30).await.unwrap().unwrap();
        assert_eq!((found.id, account.id), (created.connection.id, id));
        assert!(store.mcp_connection_for_token("uwu_mcp_nope", 30).await.unwrap().is_none());
        // The app password underneath opens no mail protocol.
        let auth = store.authenticate_bearer(&created.secret, crate::AppScope::Mail, "jmap", "").await.unwrap();
        assert!(matches!(auth, crate::MailAuth::Denied(_)));
        assert!(store.delete_mcp_connection(id, found.id).await.unwrap());
        assert!(store.mcp_connection_for_token(&created.secret, 30).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn connections_are_limited() {
        let (store, _dir) = crate::test_support::store().await;
        let id = account(&store).await;
        store.create_mcp_token(id, new("a"), 1).await.unwrap();
        let err = store.create_mcp_token(id, new("b"), 1).await.unwrap_err();
        assert!(matches!(err, StoreError::Rule { code: "tooManyConnections", .. }));
    }

    #[tokio::test]
    async fn approvals_are_limited_and_decided_once() {
        let (store, _dir) = crate::test_support::store().await;
        let id = account(&store).await;
        let approval = |c| NewMcpApproval {
            account_id: id,
            connection_id: c,
            connection: "Claude".into(),
            kind: "send".into(),
            details: serde_json::json!({}),
            action: serde_json::json!({}),
            activity_id: None,
        };
        let first = store.create_mcp_approval(approval(1), 3, 2).await.unwrap();
        store.create_mcp_approval(approval(1), 3, 2).await.unwrap();
        assert!(store.create_mcp_approval(approval(1), 3, 2).await.is_err());
        store.create_mcp_approval(approval(2), 3, 2).await.unwrap();
        assert!(store.create_mcp_approval(approval(3), 3, 2).await.is_err());
        assert!(store.decide_mcp_approval(id, first.id, "declined", None).await.unwrap());
        assert!(!store.decide_mcp_approval(id, first.id, "approved", None).await.unwrap());
    }

    #[tokio::test]
    async fn known_needs_both_ways() {
        let (store, _dir) = crate::test_support::store().await;
        let id = account(&store).await;
        store.note_written_to(id, vec!["Sam@Example.net".into()]).await.unwrap();
        assert!(store.known_addresses(id, vec!["sam@example.net".into()]).await.unwrap().is_empty());
        store.note_authenticated_from(id, "sam@example.net").await.unwrap();
        assert_eq!(store.known_addresses(id, vec!["SAM@example.net".into()]).await.unwrap().len(), 1);
    }
}
