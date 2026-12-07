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
        crate::api::process(self, login, request).await.map_err(|err| err.body)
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

/// Whether what an approval is bound to is still as it was: each mail (a draft) still there with
/// the same content.
async fn still_bound(inner: &Inner, action: &Value) -> bool {
    let Some(binds) = action.get("bind").and_then(Value::as_array) else { return true };
    for bind in binds {
        let (Some(account), Some(email), Some(blob)) = (
            bind["account"].as_i64(),
            bind["email"].as_i64(),
            bind["blob"].as_str(),
        ) else {
            return false;
        };
        match inner.store.email(account, email).await {
            Ok(record) if record.blob.as_str() == blob => {}
            _ => return false,
        }
    }
    true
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
        .map(|list| {
            list.iter().filter_map(|call| Some((call[0].as_str()?.to_owned(), call[1].clone()))).collect()
        })
        .unwrap_or_default();
    let mut ctx = Ctx::new(inner, account.clone(), using, HashMap::new());
    ctx.credential = Some(format!("mcp-approval:{id}"));
    let mut responses = Vec::new();
    for (name, args) in calls {
        match Box::pin(methods::dispatch(&mut ctx, &name, args)).await {
            Ok(outputs) => responses.extend(outputs),
            Err(err) => responses.push(("error".to_owned(), err.to_json())),
        }
    }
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
