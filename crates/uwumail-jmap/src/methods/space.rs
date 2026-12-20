//! Space over JMAP (docs/jmap-space.md): SpaceNote, Journal and SpaceTask with /get, /changes,
//! /query and /set, and Space/capture. The store checks and stores everything; this maps it.

use serde_json::{Value, json};
use uwumail_store::StoreError;
use uwumail_store::space::{self, Kind};

use super::contact_entry::set_error;
use super::prm_channels::{get_response, id_of, method_error, requested_ids};
use super::{Ctx, SetResponse, check_filter_size, check_set_size, check_sort_size, if_in_state, query_response};
use crate::MAX_OBJECTS_IN_GET;
use crate::error::{MethodError, MethodResult, SetError};

pub fn kind_of(type_name: &str) -> Option<Kind> {
    match type_name {
        "SpaceNote" => Some(Kind::Note),
        "Journal" => Some(Kind::Journal),
        "SpaceTask" => Some(Kind::Task),
        _ => None,
    }
}

/// A journal entry for a day that has one answers with the id of that entry (RFC 8620, 5.3).
fn error(err: StoreError) -> Value {
    if let StoreError::Rule { code: "alreadyExists", message } = &err {
        return json!({ "type": "alreadyExists", "description": "there is an entry for this date", "existingId": message });
    }
    set_error(err).to_json()
}

pub async fn get(ctx: &Ctx<'_>, args: &Value, kind: Kind) -> MethodResult<Value> {
    let (requested, mut ids) = requested_ids(ctx, args, kind.prefix())?;
    let state = ctx.state().await?;
    if ids.is_none() {
        // ids null: refuse rather than unseal a whole account; the ids come cheap from /query.
        let all = ctx.jmap.store.space_query(ctx.account.id, kind, None, None).await.map_err(method_error)?;
        if all.len() > MAX_OBJECTS_IN_GET {
            return Err(MethodError::new("requestTooLarge", "too many to fetch at once; ask for ids"));
        }
        ids = Some(all);
    }
    let found = ctx.jmap.store.space_get(ctx.account.id, kind, ids).await?;
    get_response(ctx, args, state, found, requested)
}

pub async fn query(ctx: &Ctx<'_>, args: &Value, kind: Kind) -> MethodResult<Value> {
    let mut filter = args.get("filter").filter(|filter| !filter.is_null()).cloned();
    check_filter_size(filter.as_ref())?;
    let sort = args.get("sort").filter(|sort| !sort.is_null()).cloned();
    check_sort_size(sort.as_ref().and_then(Value::as_array).map_or(&[][..], Vec::as_slice))?;
    if let Some(parent) = filter.as_mut().and_then(|filter| filter.get_mut("parentId"))
        && let Some(resolved) = parent.as_str().and_then(|id| ctx.resolve(id))
    {
        *parent = json!(resolved);
    }
    let state = ctx.state().await?;
    let ids = ctx.jmap.store.space_query(ctx.account.id, kind, filter, sort).await.map_err(method_error)?;
    let ids = ids.into_iter().map(|id| format!("{}{id}", kind.prefix())).collect();
    query_response(ctx, args, state, ids, space::MAX_QUERY_LIMIT)
}

pub async fn set(ctx: &mut Ctx<'_>, args: &Value, kind: Kind) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let account_id = ctx.account.id;
    let prefix = kind.prefix();
    let mut response = SetResponse::default();
    // `parentId: "#creationId"` names a task made earlier in the request.
    let resolve = |ctx: &Ctx<'_>, object: &mut serde_json::Map<String, Value>| {
        if let Some(parent) = object.get_mut("parentId")
            && let Some(resolved) = parent.as_str().and_then(|id| ctx.resolve(id))
        {
            *parent = json!(resolved);
        }
    };
    for (creation_id, object) in args.get("create").and_then(Value::as_object).into_iter().flatten() {
        let result = match object.as_object() {
            None => Err(SetError::new("invalidArguments", "an object is an object").to_json()),
            Some(object) => {
                let mut object = object.clone();
                resolve(ctx, &mut object);
                store.space_create(account_id, kind, object).await.map_err(error)
            }
        };
        match result {
            Ok(created) => {
                if let Some(id) = created["id"].as_str() {
                    ctx.created_ids.insert(creation_id.clone(), id.to_owned());
                }
                response.created.insert(creation_id.clone(), created);
            }
            Err(err) => {
                response.not_created.insert(creation_id.clone(), err);
            }
        }
    }
    for (wanted, patch) in args.get("update").and_then(Value::as_object).into_iter().flatten() {
        let result = match (id_of(ctx, prefix, wanted), patch.as_object()) {
            (None, _) => Err(SetError::not_found().to_json()),
            (Some(_), None) => Err(SetError::new("invalidPatch", "a patch is an object").to_json()),
            (Some(id), Some(patch)) => {
                let mut patch = patch.clone();
                resolve(ctx, &mut patch);
                store.space_update(account_id, kind, id, patch).await.map_err(error)
            }
        };
        match result {
            Ok(updated) => {
                response.updated.insert(wanted.clone(), updated);
            }
            Err(err) => {
                response.not_updated.insert(wanted.clone(), err);
            }
        }
    }
    for wanted in args.get("destroy").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let result = match id_of(ctx, prefix, wanted) {
            None => Err(SetError::not_found().to_json()),
            Some(id) => store.space_destroy(account_id, kind, id).await.map_err(error),
        };
        match result {
            Ok(()) => response.destroyed.push(wanted.to_owned()),
            Err(err) => {
                response.not_destroyed.insert(wanted.to_owned(), err);
            }
        }
    }
    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

/// Space/capture: keeps the raw text as a note in the inbox.
pub async fn capture(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let text =
        args.get("text").and_then(Value::as_str).ok_or_else(|| MethodError::invalid_arguments("text is required"))?;
    if text.chars().count() > space::MAX_TEXT_CHARS {
        return Err(MethodError::invalid_arguments(format!("text has at most {} characters", space::MAX_TEXT_CHARS)));
    }
    let note = ctx.jmap.store.space_capture(ctx.account.id, text.to_owned()).await.map_err(method_error)?;
    Ok(json!({ "accountId": ctx.account_id(), "id": note["id"] }))
}
