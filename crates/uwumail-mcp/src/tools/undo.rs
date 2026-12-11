//! Undo (docs/mcp.md, "Activity and undo"): one action of this connection taken back, from the
//! tool or from the portal.

use std::sync::Arc;

use serde_json::{Value, json};
use uwumail_store::{Account, MCP_UNDO_SECS, McpActivity, McpConnection};

use super::{Call, Output, Tool, ToolError, ToolResult, Undone, required, schema};
use crate::session::Session;
use crate::{Authorized, Inner};

pub(crate) fn tools() -> Vec<Tool> {
    vec![
        Tool::write(
            "undo_action",
            "Undo an action",
            "mcp:mail.write",
            "Take back one action of this connection by its actionId (within 7 days). What was changed since by \
             someone else is left alone, and the answer says so. Sent mail, invitations and deletions can't be undone.",
            schema(json!({ "actionId": { "type": "string" } }), &["actionId"]),
        )
        .any_write(),
    ]
}

pub(crate) async fn run(call: &mut Call<'_>, name: &str, args: &Value) -> Option<ToolResult> {
    if name != "undo_action" {
        return None;
    }
    Some(undo_tool(call, args).await)
}

/// The scope an action's tool needed.
fn scope_of(tool: &str) -> Option<&'static str> {
    super::all_tools().into_iter().find(|t| t.name == tool).and_then(|t| match t.need {
        super::Need::Scope(scope) => Some(scope),
        super::Need::AnyWrite => None,
    })
}

async fn undo_tool(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "actionId")?;
    let number =
        id.strip_prefix("act").and_then(|n| n.parse::<i64>().ok()).ok_or_else(|| ToolError::not_found("The action"))?;
    let entry = call
        .store()
        .mcp_activity_entry(call.account.id, number)
        .await?
        .filter(|e| e.connection_id == call.connection.id)
        .ok_or_else(|| ToolError::not_found("The action"))?;
    if let Some(scope) = scope_of(&entry.tool)
        && !call.scopes.has(scope)
    {
        return Err(ToolError::new("scope_missing", format!("Undoing this needs the scope {scope}."))
            .with("scope", json!(scope)));
    }
    match undo_entry(call, &entry).await? {
        Undone::Done => {
            Ok(Output::new(format!("Action {id} undone."), json!({ "status": "undone", "undid": id })).ids(vec![id]))
        }
        Undone::Left(note) => Ok(Output::new(
            format!("Action {id} was left alone: {note}."),
            json!({ "status": "left", "note": note, "undid": id }),
        )
        .ids(vec![id])),
    }
}

/// Undoes one entry and notes it. Refuses what can't be undone (any more).
async fn undo_entry(call: &mut Call<'_>, entry: &McpActivity) -> Result<Undone, ToolError> {
    let Some(undo) = entry.undo.clone() else {
        return Err(ToolError::new("not_undoable", "This action can't be undone."));
    };
    if entry.undone_at.is_some() {
        return Err(ToolError::new("already_undone", "This action was undone already."));
    }
    if chrono::Utc::now().timestamp() - entry.at > MCP_UNDO_SECS {
        return Err(ToolError::new("expired", "Actions can be undone for 7 days."));
    }
    let kind = undo["kind"].as_str().unwrap_or("").to_owned();
    let outcome = match kind.split('.').next().unwrap_or("") {
        "mail" => super::mail::undo(call, &kind, &undo).await,
        "calendar" => super::calendar::undo(call, &kind, &undo).await,
        "contacts" => super::contacts::undo(call, &kind, &undo).await,
        "rules" => super::rules::undo(call, &kind, &undo).await,
        "prm" => super::prm::undo(call, &kind, &undo).await,
        "news" => super::news::undo(call, &kind, &undo).await,
        _ => None,
    };
    let outcome = outcome.unwrap_or_else(|| Err(ToolError::new("not_undoable", "This action can't be undone.")))?;
    let note = match &outcome {
        Undone::Done => None,
        Undone::Left(note) => Some(note.clone()),
    };
    if !call.store().mark_mcp_undone(call.account.id, entry.id, note).await? {
        return Err(ToolError::new("already_undone", "This action was undone already."));
    }
    Ok(outcome)
}

/// Undoes one activity entry for the portal: as the connection that made it, even when it is
/// gone since.
pub(crate) async fn undo_activity(inner: &Inner, account: &Account, id: i64) -> Result<String, String> {
    let entry = inner
        .store
        .mcp_activity_entry(account.id, id)
        .await
        .map_err(|_| "server_error".to_owned())?
        .ok_or_else(|| "not_found".to_owned())?;
    let connection = match inner.store.mcp_connection(account.id, entry.connection_id).await.ok().flatten() {
        Some(connection) => connection,
        None => McpConnection {
            id: entry.connection_id,
            account_id: account.id,
            name: entry.connection.clone(),
            kind: "token".into(),
            scopes: crate::scopes::ALL.iter().map(|s| (*s).to_owned()).collect(),
            folders: Default::default(),
            shared: Default::default(),
            created_at: entry.at,
            last_used_at: None,
            client_name: None,
        },
    };
    let policy = inner.store.mcp_policy().await.unwrap_or_default();
    let auth = Authorized { connection, account: account.clone(), policy };
    let session = Arc::new(Session::new(auth.connection.id, account.id, "portal".into(), &Value::Null, None));
    let mut call = Call::new(inner, &auth, &session, None);
    match undo_entry(&mut call, &entry).await {
        Ok(Undone::Done) => Ok("undone".into()),
        Ok(Undone::Left(note)) => Ok(format!("left: {note}")),
        Err(error) => Err(error.code.to_owned()),
    }
}
