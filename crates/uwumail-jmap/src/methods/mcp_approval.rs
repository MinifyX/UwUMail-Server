//! `McpApproval/*` (docs/jmap-mcp.md): what AI assistants wait for, for the webmail and the apps to
//! show and decide; and the `uwuAiDraft` property of drafts an assistant wrote.

use serde_json::{Map, Value, json};
use uwumail_store::McpApproval;

use super::{Ctx, SetResponse, get_ids};
use crate::api::requires;
use crate::dates;
use crate::error::{MethodError, MethodResult, SetError};
use crate::session::MCP;

pub(crate) fn id(id: i64) -> String {
    format!("q{id}")
}

pub(crate) fn to_json(approval: &McpApproval) -> Value {
    json!({
        "id": id(approval.id),
        "connectionId": format!("p{}", approval.connection_id),
        "connectionName": approval.connection,
        "kind": approval.kind,
        "status": approval.status,
        "summary": approval.details.get("summary").cloned().unwrap_or(Value::Null),
        "details": approval.details.get("details").cloned().unwrap_or_else(|| json!({})),
        "createdAt": dates::format(approval.created_at),
        "expiresAt": dates::format(approval.expires_at),
        "decidedAt": approval.decided_at.map(dates::format),
        "outcome": approval.outcome,
    })
}

fn own_only(ctx: &Ctx<'_>) -> MethodResult<()> {
    if ctx.shared.is_some() {
        return Err(MethodError::new("accountNotSupportedByMethod", "approvals belong to the own account only"));
    }
    Ok(())
}

pub async fn get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    own_only(ctx)?;
    let state = ctx.state().await?;
    let all = ctx.jmap.store.mcp_approvals(ctx.account.id, None, None).await?;
    let (list, not_found) = match get_ids(args)? {
        None => (all.iter().map(to_json).collect::<Vec<_>>(), Vec::new()),
        Some(requested) => {
            let mut list = Vec::new();
            let mut not_found = Vec::new();
            for wanted in requested {
                let found = match ctx.parse_id('q', &wanted) {
                    Some(n) => match all.iter().find(|a| a.id == n) {
                        Some(approval) => Some(approval.clone()),
                        None => ctx.jmap.store.mcp_approval(ctx.account.id, n).await?,
                    },
                    None => None,
                };
                match found {
                    Some(approval) => list.push(to_json(&approval)),
                    None => not_found.push(wanted),
                }
            }
            (list, not_found)
        }
    };
    Ok(json!({ "accountId": ctx.account_id(), "state": state, "list": list, "notFound": not_found }))
}

pub async fn query(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    own_only(ctx)?;
    let states = match args.get("filter").and_then(|f| f.get("status")) {
        None | Some(Value::Null) => None,
        Some(Value::String(one)) => Some(vec![one.clone()]),
        Some(Value::Array(list)) => Some(list.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        Some(_) => return Err(MethodError::kind("unsupportedFilter")),
    };
    let all = ctx.jmap.store.mcp_approvals(ctx.account.id, None, states).await?;
    let position = args.get("position").and_then(Value::as_u64).unwrap_or(0) as usize;
    let limit = args.get("limit").and_then(Value::as_u64).map_or(500, |l| l.min(500) as usize);
    let ids: Vec<String> = all.iter().skip(position).take(limit).map(|a| id(a.id)).collect();
    Ok(json!({
        "accountId": ctx.account_id(),
        "queryState": ctx.state().await?,
        "canCalculateChanges": false,
        "position": position,
        "ids": ids,
        "total": all.len(),
    }))
}

pub async fn set(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    own_only(ctx)?;
    let old_state = ctx.state().await?;
    super::if_in_state(args, &old_state)?;
    let mut response = SetResponse::default();
    if let Some(Value::Object(create)) = args.get("create") {
        for key in create.keys() {
            response
                .not_created
                .insert(key.clone(), SetError::new("forbidden", "approvals are made by AI assistants").to_json());
        }
    }
    if let Some(Value::Array(destroy)) = args.get("destroy") {
        for key in destroy.iter().filter_map(Value::as_str) {
            response.not_destroyed.insert(
                key.to_owned(),
                SetError::new("forbidden", "approvals are kept, decline one instead").to_json(),
            );
        }
    }
    if let Some(Value::Object(update)) = args.get("update") {
        for (key, patch) in update {
            let result = update_one(ctx, key, patch).await;
            match result {
                Ok(status) => {
                    response.updated.insert(key.clone(), json!({ "status": status }));
                }
                Err(err) => {
                    response.not_updated.insert(key.clone(), err.to_json());
                }
            }
        }
    }
    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

async fn update_one(ctx: &Ctx<'_>, key: &str, patch: &Value) -> Result<String, SetError> {
    let Some(number) = ctx.parse_id('q', key) else { return Err(SetError::not_found()) };
    let Some(patch) = patch.as_object() else {
        return Err(SetError::invalid_properties(&["status"], "the patch must be an object"));
    };
    if patch.keys().any(|k| k != "status") {
        return Err(SetError::invalid_properties(&["status"], "only status can be changed"));
    }
    let approve = match patch.get("status").and_then(Value::as_str) {
        Some("approved") => true,
        Some("declined") => false,
        _ => return Err(SetError::invalid_properties(&["status"], "status is approved or declined")),
    };
    crate::mcp::decide(ctx.jmap, &ctx.account, number, approve).await
}

/// `uwuAiDraft` on the drafts an assistant wrote, with the capability in `using`.
pub async fn fill_ai_draft(ctx: &Ctx<'_>, properties: &[String], list: &mut [Value]) -> MethodResult<()> {
    if !properties.iter().any(|p| p == "uwuAiDraft") {
        return Ok(());
    }
    if !requires(MCP, &ctx.using) {
        for email in list.iter_mut() {
            if let Some(object) = email.as_object_mut() {
                object.remove("uwuAiDraft");
            }
        }
        return Ok(());
    }
    let numbers: Vec<i64> =
        list.iter().filter_map(|email| email["id"].as_str().and_then(|id| ctx.parse_id('e', id))).collect();
    let found = ctx.jmap.store.mcp_drafts(ctx.account.id, numbers).await?;
    for email in list.iter_mut() {
        let draft = email["id"].as_str().and_then(|id| ctx.parse_id('e', id)).and_then(|n| found.get(&n));
        email["uwuAiDraft"] = match draft {
            Some((_, name)) => {
                let mut object = Map::new();
                object.insert("connectionName".into(), json!(name));
                Value::Object(object)
            }
            None => Value::Null,
        };
    }
    Ok(())
}
