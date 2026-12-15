//! What the MCP endpoint (crate `uwumail-mcp`, docs/mcp.md) needs of JMAP: method calls run
//! in-process as the person, so every rule of JMAP holds for assistants too, and approvals that
//! run what an assistant asked for once the person says yes (docs/jmap-mcp.md).

use std::collections::HashMap;

use serde_json::{Value, json};
use uwumail_store::{Account, McpApproval};

use crate::error::SetError;
use crate::methods::{self, Ctx};
use crate::{Inner, Jmap, Login};

/// The answer of an in-process request: the JMAP response object, or the request-level error's
/// problem details.
pub type CallResult = Result<Value, Value>;

impl Jmap {
    /// The store the JMAP service works on.
    pub fn store(&self) -> &uwumail_store::Store {
        &self.inner.store
    }

    /// The server's own host name (`mail.example.com`).
    pub fn hostname(&self) -> &str {
        self.inner.smtp.hostname()
    }

    /// Runs a JMAP request object (`using`, `methodCalls`) for `login`, without HTTP: the same
    /// rights, shared mailboxes, quotas, change log and push as `POST /jmap/api`.
    pub async fn call(&self, login: Login, request: Value) -> CallResult {
        // What an assistant's calls make the server send says so: invitations and answers it
        // causes don't make their recipients "written to" (security-audit-0.42.0 MCP-9).
        if login.credential.starts_with("mcp:") {
            let process = crate::api::process(self, login, request, None);
            return uwumail_smtp::scheduling::by_assistant(process).await.map_err(|err| err.body);
        }
        crate::api::process(self, login, request, None).await.map_err(|err| err.body)
    }

    /// Says yes or no to an approval, as `McpApproval/set` does; for the portal. Answers the new
    /// status, or the reason it can't (`notFound`, `invalidPatch`, `forbidden`).
    pub async fn decide_mcp_approval(&self, account: &Account, id: i64, approve: bool) -> Result<String, Value> {
        decide(&self.inner, account, id, approve).await.map_err(|err| err.to_json())
    }

    /// Tells the person's devices that an approval waits (Web Push, `McpApprovalRequest`).
    pub async fn announce_mcp_approval(&self, approval: &McpApproval) {
        let body = json!({
            "@type": "McpApprovalRequest",
            "accountId": crate::ids::account(approval.account_id),
            "approvalId": crate::methods::mcp_approval::id(approval.id),
            "kind": approval.kind,
            "summary": approval.details.get("summary").cloned().unwrap_or(Value::Null),
        });
        self.inner.push.approval(approval.account_id, body).await;
    }
}

/// The first error in a response list: a method error, or an object that was not created,
/// updated or destroyed.
pub fn first_error(responses: &[(String, Value)]) -> Option<String> {
    for (name, output) in responses {
        if name == "error" {
            return Some(output["type"].as_str().unwrap_or("serverFail").to_owned());
        }
        for key in ["notCreated", "notUpdated", "notDestroyed"] {
            if let Some(map) = output.get(key).and_then(Value::as_object)
                && let Some(first) = map.values().next()
            {
                return Some(first["type"].as_str().unwrap_or("serverFail").to_owned());
            }
        }
    }
    None
}

/// Whether what an approval is bound to is still as it was (docs/jmap-mcp.md, "Bindings"). Each
/// entry of `bind` is one of
///
/// - `{account, email, blob}`: the mail (a draft) is still there with the same content;
/// - `{account, email, inMailbox}`: the mail is still there and still lies in that mailbox
///   (a database id or a JMAP id like `m5`);
/// - `{account, event, etag}`: the event (database id) is still there, unchanged since.
///
/// Anything else counts as changed.
async fn still_bound(inner: &Inner, action: &Value) -> bool {
    let Some(binds) = action.get("bind").and_then(Value::as_array) else { return true };
    for bind in binds {
        let Some(account) = bind["account"].as_i64() else { return false };
        let holds = if let Some(event) = bind["event"].as_i64() {
            let Some(etag) = bind["etag"].as_str() else { return false };
            matches!(
                inner.store.calendar_events(account, Some(vec![event])).await.as_deref(),
                Ok([record]) if record.id == event && record.etag == etag
            )
        } else if let Some(email) = bind["email"].as_i64() {
            let record = match inner.store.email(account, email).await {
                Ok(record) => record,
                Err(_) => return false,
            };
            if let Some(blob) = bind["blob"].as_str() {
                record.blob.as_str() == blob
            } else if let Some(mailbox) = mailbox_of(&bind["inMailbox"]) {
                record.mailbox_ids.contains(&mailbox)
            } else {
                false
            }
        } else {
            false
        };
        if !holds {
            return false;
        }
    }
    true
}

/// A mailbox in a bind entry: its database id, or its JMAP id.
fn mailbox_of(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str().and_then(|id| crate::ids::parse('m', id)))
}

/// The scope an approval of `kind` needs, and whether the account's protocols still allow it (the
/// connection's stored scopes are already expanded: write scopes carry their read scope).
fn needed_scope(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "send" => "mcp:mail.send",
        "delete" | "emptyTrash" => "mcp:mail.delete",
        "vacation" | "vacationOff" => "mcp:rules.vacation",
        "invite" | "respond" | "cancel" => "mcp:calendar.invite",
        "prmDelete" => "mcp:prm.write",
        _ => return None,
    })
}

/// Whether the approval's connection is still there and may still do what it asked for.
async fn still_allowed(inner: &Inner, account: &Account, approval: &McpApproval) -> Result<bool, SetError> {
    let Some(connection) = inner.store.mcp_connection(account.id, approval.connection_id).await? else {
        return Ok(false);
    };
    let Some(scope) = needed_scope(&approval.kind) else { return Ok(false) };
    let protocols = &account.protocols;
    let area_on = match scope.split(['.', ':']).nth(1) {
        Some("mail" | "rules") => protocols.jmap,
        Some("calendar") => protocols.jmap && protocols.caldav,
        Some("prm") => protocols.jmap && protocols.carddav,
        _ => false,
    };
    // Another account's mail (a shared mailbox) only while the connection may still change it.
    let shared_ok = approval.action["calls"].as_array().into_iter().flatten().all(|call| {
        let target = call.get(1).and_then(|args| args["accountId"].as_str());
        match target.and_then(|id| id.strip_prefix('a')).and_then(|id| id.parse::<i64>().ok()) {
            None => true,
            Some(owner) if owner == account.id => true,
            Some(owner) => connection.shared_access(owner) == uwumail_store::SharedAccess::Same,
        }
    });
    Ok(area_on && shared_ok && connection.scopes.iter().any(|s| s == scope))
}

pub(crate) async fn decide(inner: &Inner, account: &Account, id: i64, approve: bool) -> Result<String, SetError> {
    let store = &inner.store;
    let approval = store.mcp_approval(account.id, id).await?.ok_or_else(SetError::not_found)?;
    if approval.status != "pending" {
        return Err(SetError::new("invalidPatch", format!("not pending, but {}", approval.status)));
    }
    let activity_id = approval.activity_id;
    let note = |result: &'static str| async move {
        if let Some(activity) = activity_id
            && let Err(err) = store.set_mcp_activity_result(account.id, activity, result).await
        {
            tracing::warn!(%err, "noting the outcome of an approval failed");
        }
    };
    if !approve {
        if !store.decide_mcp_approval(account.id, id, "declined", None).await? {
            return Err(SetError::new("invalidPatch", "not pending"));
        }
        note("declined").await;
        return Ok("declined".into());
    }
    if !store.mcp_allowed(account).await? {
        return Err(SetError::new("forbidden", "AI access is switched off"));
    }
    if !still_bound(inner, &approval.action).await {
        if store.decide_mcp_approval(account.id, id, "changed", Some("approval_changed".into())).await? {
            note("approval_changed").await;
        }
        return Ok("changed".into());
    }
    // The person may have taken the scope away (or ended the connection) since it asked.
    if !still_allowed(inner, account, &approval).await? {
        if store.decide_mcp_approval(account.id, id, "failed", Some("scope_removed".into())).await? {
            note("scope_removed").await;
        }
        return Ok("failed".into());
    }
    // Taken first, so a second yes at the same time runs nothing.
    if !store.decide_mcp_approval(account.id, id, "approved", None).await? {
        return Err(SetError::new("invalidPatch", "not pending"));
    }
    let using: Vec<String> = approval.action["using"]
        .as_array()
        .map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let calls: Vec<(String, Value)> = approval.action["calls"]
        .as_array()
        .map(|list| list.iter().filter_map(|call| Some((call[0].as_str()?.to_owned(), call[1].clone()))).collect())
        .unwrap_or_default();
    let mut ctx = Ctx::new(inner, account.clone(), using, HashMap::new());
    ctx.credential = Some(format!("mcp-approval:{id}"));
    let run = async {
        let mut responses = Vec::new();
        for (name, args) in calls {
            match Box::pin(methods::dispatch(&mut ctx, &name, args)).await {
                Ok(outputs) => responses.extend(outputs),
                Err(err) => responses.push(("error".to_owned(), err.to_json())),
            }
        }
        responses
    };
    // Invitations and answers it sends were asked for by an assistant (MCP-9).
    let responses = uwumail_smtp::scheduling::by_assistant(run).await;
    match first_error(&responses) {
        Some(error) => {
            let outcome = match error.as_str() {
                "overQuota" => "quota".to_owned(),
                other => other.to_owned(),
            };
            store.fail_mcp_approval(account.id, id, &outcome).await?;
            note("failed").await;
            Ok("failed".into())
        }
        None => {
            note("approved").await;
            Ok("approved".into())
        }
    }
}

/// Builds the login an assistant's calls run with: the person's account, calendars and contacts
/// only when the connection may use them.
pub fn mcp_login(account: Account, connection_id: i64, dav: bool) -> Login {
    let mut scopes = vec![uwumail_store::AppScope::Mail];
    if dav {
        scopes.push(uwumail_store::AppScope::Dav);
    }
    Login { account, credential: format!("mcp:{connection_id}"), scopes }
}
