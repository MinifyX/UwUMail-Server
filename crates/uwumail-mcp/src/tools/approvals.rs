//! Approval tools (docs/mcp.md, "Tools → Approvals"): what became of the actions this connection
//! asked the person to say yes to.

use serde_json::{Value, json};
use uwumail_store::McpApproval;

use super::{Call, Output, Tool, ToolError, ToolResult, required, schema};

pub(crate) fn tools() -> Vec<Tool> {
    vec![
        Tool::read(
            "get_approval",
            "State of an approval",
            "mcp:mail.read",
            "The state of one approval this connection asked for: pending, approved, declined, expired, changed or failed.",
            schema(json!({ "approvalId": { "type": "string" } }), &["approvalId"]),
        )
        .any_write(),
        Tool::read(
            "list_approvals",
            "List approvals",
            "mcp:mail.read",
            "This connection's approvals of the last 7 days, newest first.",
            schema(json!({}), &[]),
        )
        .any_write(),
    ]
}

pub(crate) async fn run(call: &mut Call<'_>, name: &str, args: &Value) -> Option<ToolResult> {
    Some(match name {
        "get_approval" => get(call, args).await,
        "list_approvals" => list(call).await,
        _ => return None,
    })
}

pub(crate) async fn to_json(call: &mut Call<'_>, approval: &McpApproval) -> Value {
    json!({
        "approvalId": format!("q{}", approval.id),
        "kind": approval.kind,
        "status": approval.status,
        "createdAt": call.time(approval.created_at).await,
        "expiresAt": call.time(approval.expires_at).await,
        "decidedAt": match approval.decided_at { Some(at) => Some(call.time(at).await), None => None },
        "outcome": approval.outcome,
    })
}

async fn get(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "approvalId")?;
    let number = id.trim_start_matches('q').parse::<i64>().map_err(|_| ToolError::not_found("The approval"))?;
    let approval = call
        .store()
        .mcp_approval(call.account.id, number)
        .await?
        .filter(|a| a.connection_id == call.connection.id)
        .ok_or_else(|| ToolError::not_found("The approval"))?;
    let value = to_json(call, &approval).await;
    let text = format!(
        "Approval q{} ({}): {}{}",
        approval.id,
        approval.kind,
        approval.status,
        approval.outcome.as_ref().map(|o| format!(" ({o})")).unwrap_or_default()
    );
    Ok(Output::new(text, value).ids(vec![format!("q{}", approval.id)]))
}

async fn list(call: &mut Call<'_>) -> ToolResult {
    let week = chrono::Utc::now().timestamp() - 7 * 86_400;
    let approvals = call.store().mcp_approvals(call.account.id, Some(call.connection.id), None).await?;
    let mut list = Vec::new();
    let mut lines = Vec::new();
    for approval in approvals.iter().filter(|a| a.created_at >= week || a.status == "pending") {
        lines.push(format!("q{} {}: {}", approval.id, approval.kind, approval.status));
        list.push(to_json(call, approval).await);
    }
    let text = if lines.is_empty() { "No approvals in the last 7 days.".to_owned() } else { lines.join("\n") };
    Ok(Output::new(text, json!({ "approvals": list })))
}
