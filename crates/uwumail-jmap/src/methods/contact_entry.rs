//! ContactEntry/get, /changes, /query and /set: private notes, activities, reminders and more
//! about people (docs/jmap-prm.md). The store checks and stores everything; this maps it to JMAP.

use serde_json::{Map, Value, json};
use uwumail_store::{MAX_ENTRY_QUERY_LIMIT, StoreError};

use super::{
    Ctx, SetResponse, check_filter_size, check_set_size, check_sort_size, get_ids, if_in_state, pick, properties,
    query_response,
};
use crate::MAX_OBJECTS_IN_GET;
use crate::error::{MethodError, MethodResult, SetError};

/// A store refusal as a SetError; `invalidProperties` names the property its message starts with.
pub(crate) fn set_error(err: StoreError) -> SetError {
    if let StoreError::Rule { code: "invalidProperties", message } = &err
        && let Some((property, _)) = message.split_once(": ")
        && !property.contains(' ')
    {
        return SetError::invalid_properties(&[property], message.clone());
    }
    SetError::from(err)
}

/// Store refusals of a query (an unsupported filter or sort) as method errors.
fn method_error(err: StoreError) -> MethodError {
    match err {
        StoreError::Rule { code, message } => MethodError::new(code, message),
        other => other.into(),
    }
}

/// `#creationId` references among contact ids, to the cards created earlier in the request.
fn resolve_contacts(ctx: &Ctx<'_>, object: &mut Map<String, Value>) {
    for key in ["contactIds", "relatedContactId"] {
        match object.get_mut(key) {
            Some(Value::Array(list)) => {
                for id in list {
                    resolve(ctx, id);
                }
            }
            Some(id) => resolve(ctx, id),
            None => {}
        }
    }
}

fn resolve(ctx: &Ctx<'_>, id: &mut Value) {
    if let Some(text) = id.as_str()
        && let Some(resolved) = ctx.resolve(text)
    {
        *id = json!(resolved);
    }
}

pub async fn get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let state = ctx.state().await?;
    // No `properties`: everything the entry's kind has.
    let properties = match args.get("properties") {
        None | Some(Value::Null) => None,
        Some(_) => Some(properties(args, "properties", &[])?),
    };
    let show = |object: Map<String, Value>| match &properties {
        Some(properties) => pick(object, properties),
        None => Value::Object(object),
    };
    let store = &ctx.jmap.store;
    let mut list = Vec::new();
    let mut not_found = Vec::new();
    match get_ids(args)? {
        None => {
            let all = store.prm_entries(ctx.account.id, None).await?;
            // shortcut: ids null returns the first MAX_OBJECTS_IN_GET entries, page with /query beyond.
            list.extend(all.into_iter().take(MAX_OBJECTS_IN_GET).filter_map(|e| e.as_object().cloned()).map(show));
        }
        Some(requested) => {
            if requested.len() > MAX_OBJECTS_IN_GET {
                return Err(MethodError::kind("requestTooLarge"));
            }
            let wanted: Vec<i64> = requested.iter().filter_map(|id| ctx.parse_id('y', id)).collect();
            let found = store.prm_entries(ctx.account.id, Some(wanted)).await?;
            for wanted in requested {
                let resolved = ctx.resolve(&wanted).unwrap_or_default();
                match found.iter().find(|entry| entry["id"].as_str() == Some(resolved)).and_then(Value::as_object) {
                    Some(object) => list.push(show(object.clone())),
                    None => not_found.push(wanted),
                }
            }
        }
    }
    Ok(json!({ "accountId": ctx.account_id(), "state": state, "list": list, "notFound": not_found }))
}

pub async fn changes(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    super::changes(ctx, args, uwumail_store::PRM_ENTRY_TYPE, 'y').await
}

pub async fn query(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let mut filter = args.get("filter").filter(|filter| !filter.is_null()).cloned();
    check_filter_size(filter.as_ref())?;
    let sort = args.get("sort").filter(|sort| !sort.is_null()).cloned();
    check_sort_size(sort.as_ref().and_then(Value::as_array).map_or(&[][..], Vec::as_slice))?;
    if let Some(filter) = &mut filter {
        resolve_filter(ctx, filter);
    }
    let state = ctx.state().await?;
    let (ids, _) =
        ctx.jmap.store.prm_query_entries(ctx.account.id, filter, sort, 0, None).await.map_err(method_error)?;
    let ids = ids.into_iter().map(|id| format!("y{id}")).collect();
    query_response(ctx, args, state, ids, MAX_ENTRY_QUERY_LIMIT)
}

/// `contactId: "#creationId"` anywhere in a filter tree.
fn resolve_filter(ctx: &Ctx<'_>, filter: &mut Value) {
    if let Some(conditions) = filter.get_mut("conditions").and_then(Value::as_array_mut) {
        for condition in conditions {
            resolve_filter(ctx, condition);
        }
    }
    if let Some(id) = filter.get_mut("contactId") {
        resolve(ctx, id);
    }
}

pub async fn set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let account_id = ctx.account.id;
    let mut response = SetResponse::default();
    if let Some(create) = args.get("create").and_then(Value::as_object) {
        for (creation_id, object) in create {
            let Some(object) = object.as_object() else {
                let err = SetError::new("invalidArguments", "an entry is an object");
                response.not_created.insert(creation_id.clone(), err.to_json());
                continue;
            };
            let mut object = object.clone();
            resolve_contacts(ctx, &mut object);
            match store.prm_create_entry(account_id, object).await {
                Ok(entry) => {
                    if let Some(id) = entry["id"].as_str() {
                        ctx.created_ids.insert(creation_id.clone(), id.to_owned());
                    }
                    response.created.insert(creation_id.clone(), entry);
                }
                Err(err) => {
                    response.not_created.insert(creation_id.clone(), set_error(err).to_json());
                }
            }
        }
    }
    if let Some(update) = args.get("update").and_then(Value::as_object) {
        for (wanted, patch) in update {
            let result = match (ctx.parse_id('y', wanted), patch.as_object()) {
                (None, _) => Err(SetError::not_found()),
                (Some(_), None) => Err(SetError::new("invalidPatch", "a patch is an object")),
                (Some(id), Some(patch)) => {
                    let mut patch = patch.clone();
                    resolve_contacts(ctx, &mut patch);
                    store.prm_update_entry(account_id, id, patch).await.map_err(set_error)
                }
            };
            match result {
                Ok(entry) => {
                    response.updated.insert(wanted.clone(), entry);
                }
                Err(err) => {
                    response.not_updated.insert(wanted.clone(), err.to_json());
                }
            }
        }
    }
    if let Some(destroy) = args.get("destroy").and_then(Value::as_array) {
        for wanted in destroy.iter().filter_map(Value::as_str) {
            let result = match ctx.parse_id('y', wanted) {
                None => Err(SetError::not_found()),
                Some(id) => store.prm_destroy_entry(account_id, id).await.map_err(set_error),
            };
            match result {
                Ok(ids) => {
                    for id in ids {
                        let id = format!("y{id}");
                        if !response.destroyed.contains(&id) {
                            response.destroyed.push(id);
                        }
                    }
                }
                Err(err) => {
                    response.not_destroyed.insert(wanted.to_owned(), err.to_json());
                }
            }
        }
    }
    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}
