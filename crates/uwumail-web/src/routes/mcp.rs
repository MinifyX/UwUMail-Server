//! "AI access" in My account and "AI assistants (MCP)" for the admin (docs/mcp.md): the two
//! switches, connections with their tokens, approvals, the activity log with undo, and the limits.
//!
//! The admin sees per account whether MCP is on, the connections and the calls per day, never the
//! activity.

use std::collections::{BTreeMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use uwumail_store::{
    Account, MailboxRole, McpConnection, McpConnectionUpdate, McpFolders, McpPolicy, NewMcpConnection, SharedAccess,
};

use super::audit;
use super::security::{confirm_identity, origin};
use crate::Web;
use crate::error::{ApiError, ApiResult};
use crate::notices::{Notice, Origin, notify};
use crate::session::{Admin, Session};

/// The most activity entries one answer holds.
const MAX_ACTIVITY: u32 = 1000;
/// How many days of calls the admin sees.
const CALL_DAYS: i64 = 30;

/// An id as the portal has it (`17`) or as JMAP has it (`q17` for an approval, `p12` for a
/// connection).
fn parse_id(raw: &str, prefix: char) -> ApiResult<i64> {
    raw.strip_prefix(prefix)
        .unwrap_or(raw)
        .parse()
        .ok()
        .filter(|id: &i64| *id > 0)
        .ok_or_else(|| ApiError::NotFound(format!("id {raw}")))
}

/// Whether the account could use MCP at all: a person with a mailbox.
fn eligible(account: &Account) -> bool {
    account.can_use_portal() && account.has_mailbox()
}

/// The scopes this account may hand out now: a switched-off protocol takes its scopes away, and
/// News switched off by the admin its own.
fn available_scopes(store: &uwumail_store::Store, account: &Account) -> Vec<String> {
    let protocols = account.protocols;
    uwumail_mcp::Mcp::scopes()
        .iter()
        .filter(|scope| {
            let area = scope.strip_prefix("mcp:").and_then(|s| s.split('.').next()).unwrap_or("");
            match area {
                "mail" | "rules" => protocols.jmap,
                "calendar" => protocols.jmap && protocols.caldav,
                "contacts" => protocols.jmap && protocols.carddav,
                "news" => protocols.jmap && store.news_allowed(),
                _ => false,
            }
        })
        .map(|scope| (*scope).to_owned())
        .collect()
}

/// What was asked for, expanded (write scopes bring their read scope) and cut to what the account
/// may hand out.
fn checked_scopes(store: &uwumail_store::Store, account: &Account, asked: &[String]) -> ApiResult<Vec<String>> {
    let available = available_scopes(store, account);
    let scopes: Vec<String> =
        uwumail_mcp::expand_scopes(asked).into_iter().filter(|scope| available.contains(scope)).collect();
    if scopes.is_empty() {
        return Err(ApiError::Invalid("choose at least one scope".into()));
    }
    Ok(scopes)
}

/// Hidden folders, only those of the account.
async fn checked_folders(web: &Web, account: &Account, folders: McpFolders) -> ApiResult<McpFolders> {
    let own: HashSet<i64> = web.store().mailboxes(account.id).await?.iter().map(|m| m.id).collect();
    let mut hidden: Vec<i64> = folders.hidden.into_iter().filter(|id| own.contains(id)).collect();
    hidden.sort_unstable();
    hidden.dedup();
    Ok(McpFolders { hidden })
}

/// Junk and Trash, which a new connection does not see.
async fn default_folders(web: &Web, account: &Account) -> ApiResult<McpFolders> {
    let hidden = web
        .store()
        .mailboxes(account.id)
        .await?
        .iter()
        .filter(|m| matches!(m.role, Some(MailboxRole::Junk | MailboxRole::Trash)))
        .map(|m| m.id)
        .collect();
    Ok(McpFolders { hidden })
}

/// Shared mailboxes, only of owners who share something with the account.
async fn checked_shared(
    web: &Web,
    account: &Account,
    shared: BTreeMap<i64, SharedAccess>,
) -> ApiResult<BTreeMap<i64, SharedAccess>> {
    let owners: HashSet<i64> =
        web.store().mailboxes_shared_with(account.id).await?.iter().map(|shared| shared.owner_id).collect();
    Ok(shared.into_iter().filter(|(owner, _)| owners.contains(owner)).collect())
}

fn connection_json(connection: &McpConnection, policy: &McpPolicy) -> Value {
    let mut value = json!(connection);
    value["endsAt"] = json!(connection.ends_at(policy.connection_idle_days));
    value
}

/// What the person's page needs: the switches, the address, the scopes and the folders to choose.
async fn account_view(web: &Web, account: &Account) -> ApiResult<Value> {
    let store = web.store();
    let policy = store.mcp_policy().await?;
    let switches = store.mcp_switches(account.id).await?;
    let mut folders: Vec<Value> = Vec::new();
    let mut shared: Vec<Value> = Vec::new();
    if eligible(account) {
        let defaults = default_folders(web, account).await?;
        folders = store
            .mailboxes(account.id)
            .await?
            .iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "parentId": m.parent_id,
                    "name": m.name,
                    "role": m.role,
                    "hiddenAtFirst": defaults.hidden.contains(&m.id),
                })
            })
            .collect();
        let mut owners: BTreeMap<i64, Value> = BTreeMap::new();
        for mailbox in store.mailboxes_shared_with(account.id).await? {
            owners.entry(mailbox.owner_id).or_insert_with(
                || json!({ "ownerId": mailbox.owner_id, "login": mailbox.owner_login, "name": mailbox.owner_name }),
            );
        }
        shared = owners.into_values().collect();
    }
    Ok(json!({
        "enabled": switches.enabled,
        "adminBlocked": switches.admin_blocked,
        "serverEnabled": policy.enabled,
        "available": eligible(account),
        "allowed": store.mcp_allowed(account).await?,
        "endpoint": format!("https://{}/mcp", web.settings().hostname),
        "scopes": available_scopes(store, account),
        "connectionIdleDays": policy.connection_idle_days,
        "maxConnections": policy.max_connections,
        "folders": folders,
        "shared": shared,
    }))
}

pub async fn show(State(web): State<Web>, session: Session) -> ApiResult<Json<Value>> {
    Ok(Json(account_view(&web, &session.account).await?))
}

#[derive(Deserialize)]
pub struct Switch {
    enabled: bool,
}

/// The person's own switch.
pub async fn set_enabled(
    State(web): State<Web>,
    session: Session,
    Json(switch): Json<Switch>,
) -> ApiResult<Json<Value>> {
    if switch.enabled && !eligible(&session.account) {
        return Err(ApiError::Rule("aiUnavailable", "this account cannot use AI assistants".into()));
    }
    web.store().set_mcp_enabled(session.account.id, switch.enabled).await?;
    if !switch.enabled {
        end_sessions(&web, &session.account).await?;
    }
    audit(&web, &session, "account.mcp", &session.account.login, json!({ "enabled": switch.enabled })).await;
    Ok(Json(account_view(&web, &session.account).await?))
}

pub async fn connections(State(web): State<Web>, session: Session) -> ApiResult<Json<Value>> {
    let policy = web.store().mcp_policy().await?;
    let list = web.store().mcp_connections(session.account.id).await?;
    Ok(Json(Value::Array(list.iter().map(|c| connection_json(c, &policy)).collect())))
}

#[derive(Deserialize)]
pub struct NewToken {
    name: String,
    scopes: Vec<String>,
    /// Without it Junk and Trash are hidden.
    folders: Option<McpFolders>,
    #[serde(default)]
    shared: BTreeMap<i64, SharedAccess>,
    password: Option<String>,
}

/// A token for a self-hosted tool, shown once.
pub async fn create_token(
    State(web): State<Web>,
    session: Session,
    Json(new): Json<NewToken>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let account = &session.account;
    if !web.store().mcp_allowed(account).await? {
        return Err(ApiError::Rule("aiAccessOff", "AI access is switched off".into()));
    }
    confirm_identity(&web, &session, new.password.as_deref()).await?;
    let scopes = checked_scopes(web.store(), account, &new.scopes)?;
    let folders = match new.folders {
        Some(folders) => checked_folders(&web, account, folders).await?,
        None => default_folders(&web, account).await?,
    };
    let shared = checked_shared(&web, account, new.shared).await?;
    let policy = web.store().mcp_policy().await?;
    let created = web
        .store()
        .create_mcp_token(
            account.id,
            NewMcpConnection { name: new.name, scopes, folders, shared },
            policy.max_connections,
        )
        .await?;
    let (actor, ip) = origin(&session);
    let notice = Notice::AppPasswordCreated { name: created.connection.name.clone() };
    notify(&web, account, notice, Origin { actor: &actor, ip: &ip }).await;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "connection": connection_json(&created.connection, &policy), "secret": created.secret })),
    ))
}

#[derive(Deserialize)]
pub struct ConnectionChanges {
    name: Option<String>,
    scopes: Option<Vec<String>>,
    folders: Option<McpFolders>,
    shared: Option<BTreeMap<i64, SharedAccess>>,
    password: Option<String>,
}

/// How much of a shared mailbox an assistant sees, for telling whether a change widens it.
fn reach(access: SharedAccess) -> u8 {
    match access {
        SharedAccess::Off => 0,
        SharedAccess::Read => 1,
        SharedAccess::Same => 2,
    }
}

/// Whether new scopes, folders or shared access give the connection more than it had.
fn widens(
    old: &McpConnection,
    scopes: Option<&[String]>,
    folders: Option<&McpFolders>,
    shared: Option<&BTreeMap<i64, SharedAccess>>,
) -> bool {
    let more_scopes = scopes.is_some_and(|scopes| scopes.iter().any(|scope| !old.scopes.contains(scope)));
    // An owner missing from the map gets the member's own rights, like `shared_access` reads it.
    let more_shared = shared.is_some_and(|shared| {
        old.shared
            .keys()
            .chain(shared.keys())
            .any(|owner| reach(shared.get(owner).copied().unwrap_or_default()) > reach(old.shared_access(*owner)))
    });
    let more_folders = folders.is_some_and(|folders| old.folders.hidden.iter().any(|id| !folders.hidden.contains(id)));
    more_scopes || more_shared || more_folders
}

pub async fn update_connection(
    State(web): State<Web>,
    session: Session,
    Path(id): Path<String>,
    Json(changes): Json<ConnectionChanges>,
) -> ApiResult<Json<Value>> {
    let account = &session.account;
    let id = parse_id(&id, 'p')?;
    let scopes = changes.scopes.as_deref().map(|asked| checked_scopes(web.store(), account, asked)).transpose()?;
    let folders = match changes.folders {
        Some(folders) => Some(checked_folders(&web, account, folders).await?),
        None => None,
    };
    let shared = match changes.shared {
        Some(shared) => Some(checked_shared(&web, account, shared).await?),
        None => None,
    };
    let old = web
        .store()
        .mcp_connection(account.id, id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("connection {id}")))?;
    // Folders deleted since are no longer hidden from anyone.
    let old = McpConnection { folders: checked_folders(&web, account, old.folders.clone()).await?, ..old };
    // More rights for an app need the same as a new token: AI access on and the password.
    let widened = widens(&old, scopes.as_deref(), folders.as_ref(), shared.as_ref());
    if widened {
        if !web.store().mcp_allowed(account).await? {
            return Err(ApiError::Rule("aiAccessOff", "AI access is switched off".into()));
        }
        confirm_identity(&web, &session, changes.password.as_deref()).await?;
    }
    let connection = web
        .store()
        .update_mcp_connection(account.id, id, McpConnectionUpdate { name: changes.name, scopes, folders, shared })
        .await?;
    if widened {
        let details = json!({
            "connection": id, "scopes": connection.scopes, "folders": connection.folders, "shared": connection.shared,
        });
        audit(&web, &session, "account.mcpWiden", &account.login, details).await;
    }
    let policy = web.store().mcp_policy().await?;
    Ok(Json(connection_json(&connection, &policy)))
}

/// Ends a connection and every session of it at once.
async fn disconnect(web: &Web, session: &Session, account: &Account, id: i64) -> ApiResult<()> {
    let name = web.store().mcp_connection(account.id, id).await?.map(|c| c.name);
    if !web.store().delete_mcp_connection(account.id, id).await? {
        return Err(ApiError::NotFound(format!("connection {id}")));
    }
    if let Some(mcp) = web.mcp() {
        mcp.end_sessions_of(id);
    }
    audit(web, session, "account.mcpDisconnect", &account.login, json!({ "connection": id, "name": name })).await;
    Ok(())
}

pub async fn delete_connection(
    State(web): State<Web>,
    session: Session,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let id = parse_id(&id, 'p')?;
    let account = session.account.clone();
    disconnect(&web, &session, &account, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// Approvals

pub async fn approvals(State(web): State<Web>, session: Session) -> ApiResult<Json<Value>> {
    Ok(Json(json!(web.store().mcp_approvals(session.account.id, None, None).await?)))
}

pub async fn approval(State(web): State<Web>, session: Session, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = parse_id(&id, 'q')?;
    let found = web.store().mcp_approval(session.account.id, id).await?;
    Ok(Json(json!(found.ok_or_else(|| ApiError::NotFound(format!("approval {id}")))?)))
}

#[derive(Deserialize)]
pub struct Decision {
    approve: bool,
}

/// Yes or no to an approval; a yes runs the action at once (docs/jmap-mcp.md).
pub async fn decide(
    State(web): State<Web>,
    session: Session,
    Path(id): Path<String>,
    Json(decision): Json<Decision>,
) -> ApiResult<Json<Value>> {
    let id = parse_id(&id, 'q')?;
    let account = &session.account;
    if web.store().mcp_approval(account.id, id).await?.is_none() {
        return Err(ApiError::NotFound(format!("approval {id}")));
    }
    let Some(jmap) = web.mcp_jmap() else {
        return Err(ApiError::Rule("aiUnavailable", "AI assistants are not available on this server".into()));
    };
    let status = jmap.decide_mcp_approval(account, id, decision.approve).await.map_err(|err| {
        let detail = err["description"].as_str().unwrap_or_default().to_owned();
        match err["type"].as_str() {
            Some("invalidPatch") => ApiError::Rule("notPending", detail),
            Some("forbidden") => ApiError::Rule("aiAccessOff", detail),
            Some("notFound") => ApiError::NotFound(format!("approval {id}")),
            _ => {
                tracing::warn!(error = %err, "deciding an approval failed");
                ApiError::Internal
            }
        }
    })?;
    let approval = web.store().mcp_approval(account.id, id).await?;
    Ok(Json(json!({ "status": status, "approval": approval })))
}

// Activity

#[derive(Deserialize)]
pub struct ActivityFilter {
    connection: Option<String>,
    session: Option<String>,
    limit: Option<u32>,
}

pub async fn activity(
    State(web): State<Web>,
    session: Session,
    Query(filter): Query<ActivityFilter>,
) -> ApiResult<Json<Value>> {
    let connection = filter.connection.filter(|c| !c.is_empty()).map(|c| parse_id(&c, 'p')).transpose()?;
    let conversation = filter.session.filter(|s| !s.is_empty());
    let limit = filter.limit.unwrap_or(200).clamp(1, MAX_ACTIVITY);
    let list = web.store().mcp_activity(session.account.id, connection, conversation, limit).await?;
    Ok(Json(json!(list)))
}

/// Undoes one entry: `undone`, or why it was left alone.
async fn undo_one(web: &Web, account: &Account, id: i64) -> ApiResult<(bool, String)> {
    let Some(mcp) = web.mcp() else {
        return Err(ApiError::Rule("aiUnavailable", "AI assistants are not available on this server".into()));
    };
    Ok(match mcp.undo_activity(account, id).await {
        Ok(result) => (result == "undone", result),
        Err(reason) => (false, reason),
    })
}

pub async fn undo(State(web): State<Web>, session: Session, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    if web.store().mcp_activity_entry(session.account.id, id).await?.is_none() {
        return Err(ApiError::NotFound(format!("activity {id}")));
    }
    let (undone, result) = undo_one(&web, &session.account, id).await?;
    Ok(Json(json!({ "id": id, "undone": undone, "result": result })))
}

#[derive(Deserialize)]
pub struct Conversation {
    session: String,
}

/// Undoes everything of one conversation that can still be undone, newest first.
pub async fn undo_session(
    State(web): State<Web>,
    session: Session,
    Json(conversation): Json<Conversation>,
) -> ApiResult<Json<Value>> {
    if conversation.session.is_empty() {
        return Err(ApiError::Invalid("which conversation?".into()));
    }
    let entries = web.store().mcp_activity(session.account.id, None, Some(conversation.session), MAX_ACTIVITY).await?;
    let mut results = Vec::new();
    let mut count = 0;
    for entry in entries.iter().filter(|entry| entry.undoable) {
        let (undone, result) = undo_one(&web, &session.account, entry.id).await?;
        count += usize::from(undone);
        results.push(json!({ "id": entry.id, "undone": undone, "result": result }));
    }
    Ok(Json(json!({ "undone": count, "results": results })))
}

// The admin's side

pub async fn admin_policy(State(web): State<Web>, _admin: Admin) -> ApiResult<Json<McpPolicy>> {
    Ok(Json(web.store().mcp_policy().await?))
}

pub async fn admin_set_policy(
    State(web): State<Web>,
    Admin(session): Admin,
    Json(policy): Json<McpPolicy>,
) -> ApiResult<Json<McpPolicy>> {
    let saved = web.store().set_mcp_policy(policy).await?;
    if !saved.enabled
        && let Some(mcp) = web.mcp()
    {
        mcp.end_all_sessions();
    }
    audit(&web, &session, "server.mcp", "mcp", json!(saved)).await;
    Ok(Json(saved))
}

async fn load_account(web: &Web, login: &str) -> ApiResult<Account> {
    web.store().person(login).await?.map(|p| p.account).ok_or_else(|| ApiError::NotFound(format!("person {login}")))
}

/// Per account: the switches, the connections and the calls per day. Never the activity.
pub async fn admin_account(State(web): State<Web>, _admin: Admin, Path(login): Path<String>) -> ApiResult<Json<Value>> {
    let account = load_account(&web, &login).await?;
    let store = web.store();
    let policy = store.mcp_policy().await?;
    let switches = store.mcp_switches(account.id).await?;
    let connections: Vec<Value> = store
        .mcp_connections(account.id)
        .await?
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "name": c.name,
                "kind": c.kind,
                "clientName": c.client_name,
                "createdAt": c.created_at,
                "lastUsedAt": c.last_used_at,
                "endsAt": c.ends_at(policy.connection_idle_days),
            })
        })
        .collect();
    Ok(Json(json!({
        "serverEnabled": policy.enabled,
        "available": eligible(&account),
        "enabled": switches.enabled,
        "adminBlocked": switches.admin_blocked,
        "connections": connections,
        "callsPerDay": store.mcp_calls_per_day(account.id, CALL_DAYS).await?,
    })))
}

pub async fn admin_disconnect(
    State(web): State<Web>,
    Admin(session): Admin,
    Path((login, id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let account = load_account(&web, &login).await?;
    disconnect(&web, &session, &account, parse_id(&id, 'p')?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The admin's switch for one account, from the person page (`PATCH /api/admin/people/{login}`).
pub(crate) async fn set_admin_blocked(web: &Web, account: &Account, blocked: bool) -> ApiResult<()> {
    web.store().set_mcp_admin_blocked(account.id, blocked).await?;
    if blocked {
        end_sessions(web, account).await?;
    }
    Ok(())
}

/// Ends every open session of the account: an open stream would keep hearing of changes.
async fn end_sessions(web: &Web, account: &Account) -> ApiResult<()> {
    if let Some(mcp) = web.mcp() {
        for connection in web.store().mcp_connections(account.id).await? {
            mcp.end_sessions_of(connection.id);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_more_scopes_folders_or_shared_access_widen_a_connection() {
        let old = McpConnection {
            id: 1,
            account_id: 1,
            name: "Tool".into(),
            kind: "token".into(),
            scopes: vec!["mcp:mail.read".into()],
            folders: McpFolders { hidden: vec![3, 4] },
            shared: BTreeMap::from([(7, SharedAccess::Read)]),
            created_at: 0,
            last_used_at: None,
            client_name: None,
        };
        let scopes = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(!widens(&old, None, None, None));
        assert!(!widens(&old, Some(&scopes(&["mcp:mail.read"])), None, None));
        assert!(widens(&old, Some(&scopes(&["mcp:mail.read", "mcp:mail.send"])), None, None));
        assert!(!widens(&old, None, None, Some(&BTreeMap::from([(7, SharedAccess::Off)]))));
        assert!(widens(&old, None, None, Some(&BTreeMap::from([(7, SharedAccess::Same)]))));
        assert!(!widens(&old, None, Some(&McpFolders { hidden: vec![3, 4, 5] }), None));
        assert!(widens(&old, None, Some(&McpFolders { hidden: vec![3] }), None));
        // Dropping an owner from the map gives it the member's own rights.
        assert!(widens(&old, None, None, Some(&BTreeMap::new())));
    }
}
