//! PRM 2 over JMAP (docs/jmap-prm-channels.md): PrmChannel, PrmHandle, PrmMessage, PrmSignal and
//! the methods Prm/checkIn, Prm/importChat and Prm/callLog. The store checks and stores
//! everything; this maps it to JMAP.

use serde_json::{Map, Value, json};
use uwumail_store::prm2::{self, HandleFilter, MessageFilter, parse_prefixed};

use super::contact_entry::set_error;
use super::{
    Ctx, SetResponse, check_filter_size, check_set_size, get_ids, if_in_state, pick, properties, query_response,
};
use crate::MAX_OBJECTS_IN_GET;
use crate::error::{MethodError, MethodResult, SetError};

/// The most ids one PrmHandle/query or PrmMessage/query hands out at once.
const MAX_QUERY_LIMIT: usize = 1000;
/// Signal rows one PrmSignal/query returns at most.
const MAX_SIGNALS: usize = 2000;

pub(super) fn id_of(ctx: &Ctx<'_>, prefix: &str, value: &str) -> Option<i64> {
    ctx.resolve(value).and_then(|id| parse_prefixed(prefix, id))
}

fn card_of(ctx: &Ctx<'_>, value: &Value) -> MethodResult<i64> {
    value
        .as_str()
        .and_then(|id| ctx.parse_id('k', id))
        .ok_or_else(|| MethodError::invalid_arguments("contactId must be a card id"))
}

/// A /get over objects the store already turned into JSON.
pub(super) fn get_response(
    ctx: &Ctx<'_>,
    args: &Value,
    state: String,
    found: Vec<Value>,
    requested: Option<Vec<String>>,
) -> MethodResult<Value> {
    let properties = match args.get("properties") {
        None | Some(Value::Null) => None,
        Some(_) => Some(properties(args, "properties", &[])?),
    };
    let show = |object: &Map<String, Value>| match &properties {
        Some(properties) => pick(object.clone(), properties),
        None => Value::Object(object.clone()),
    };
    let mut list = Vec::new();
    let mut not_found = Vec::new();
    match requested {
        None => list.extend(found.iter().filter_map(Value::as_object).take(MAX_OBJECTS_IN_GET).map(show)),
        Some(requested) => {
            for wanted in requested {
                let resolved = ctx.resolve(&wanted).unwrap_or_default();
                match found.iter().find(|o| o["id"].as_str() == Some(resolved)).and_then(Value::as_object) {
                    Some(object) => list.push(show(object)),
                    None => not_found.push(wanted),
                }
            }
        }
    }
    Ok(json!({ "accountId": ctx.account_id(), "state": state, "list": list, "notFound": not_found }))
}

/// The ids a /get asks for, as sent and as row ids.
type Requested = (Option<Vec<String>>, Option<Vec<i64>>);

pub(super) fn requested_ids(ctx: &Ctx<'_>, args: &Value, prefix: &str) -> MethodResult<Requested> {
    let requested = get_ids(args)?;
    if requested.as_ref().is_some_and(|ids| ids.len() > MAX_OBJECTS_IN_GET) {
        return Err(MethodError::kind("requestTooLarge"));
    }
    let ids = requested.as_ref().map(|ids| ids.iter().filter_map(|id| id_of(ctx, prefix, id)).collect());
    Ok((requested, ids))
}

// --- PrmChannel ------------------------------------------------------------------------------

pub async fn channel_get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let (requested, ids) = requested_ids(ctx, args, "pc")?;
    let found = ctx.jmap.store.prm_channels(ctx.account.id, ids).await?;
    let state = ctx.state().await?;
    get_response(ctx, args, state, found, requested)
}

pub async fn channel_set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let account_id = ctx.account.id;
    let mut response = SetResponse::default();
    for (creation_id, object) in args.get("create").and_then(Value::as_object).into_iter().flatten() {
        let result = match object.as_object() {
            None => Err(SetError::new("invalidArguments", "a channel is an object")),
            Some(object) => store.prm_create_channel(account_id, object.clone()).await.map_err(set_error),
        };
        match result {
            Ok(channel) => {
                if let Some(id) = channel["id"].as_str() {
                    ctx.created_ids.insert(creation_id.clone(), id.to_owned());
                }
                response.created.insert(creation_id.clone(), channel);
            }
            Err(err) => {
                response.not_created.insert(creation_id.clone(), err.to_json());
            }
        }
    }
    for (wanted, patch) in args.get("update").and_then(Value::as_object).into_iter().flatten() {
        let result = match (id_of(ctx, "pc", wanted), patch.as_object()) {
            (None, _) => Err(SetError::not_found()),
            (Some(_), None) => Err(SetError::new("invalidPatch", "a patch is an object")),
            (Some(id), Some(patch)) => store.prm_update_channel(account_id, id, patch.clone()).await.map_err(set_error),
        };
        match result {
            Ok(channel) => {
                // Only a new token is worth sending back; the rest the client knows.
                let answer = channel.get("bridgeToken").map_or(Value::Null, |t| json!({ "bridgeToken": t }));
                response.updated.insert(wanted.clone(), answer);
            }
            Err(err) => {
                response.not_updated.insert(wanted.clone(), err.to_json());
            }
        }
    }
    for wanted in args.get("destroy").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let result = match id_of(ctx, "pc", wanted) {
            None => Err(SetError::not_found()),
            Some(id) => store.prm_destroy_channel(account_id, id).await.map_err(set_error),
        };
        match result {
            Ok(()) => response.destroyed.push(wanted.to_owned()),
            Err(err) => {
                response.not_destroyed.insert(wanted.to_owned(), err.to_json());
            }
        }
    }
    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

// --- PrmHandle -------------------------------------------------------------------------------

pub async fn handle_get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let (requested, mut ids) = requested_ids(ctx, args, "ph")?;
    if ids.is_none() {
        // Suggestions cost: only for the handles this answer can hold.
        let all = ctx.jmap.store.prm_query_handles(ctx.account.id, HandleFilter::default()).await?;
        ids = Some(all.into_iter().take(MAX_OBJECTS_IN_GET).collect());
    }
    let found = ctx.jmap.store.prm_handles(ctx.account.id, ids).await?;
    let state = ctx.state().await?;
    get_response(ctx, args, state, found, requested)
}

fn optional_bool(filter: &Map<String, Value>, key: &str) -> MethodResult<Option<bool>> {
    match filter.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(on)) => Ok(Some(*on)),
        Some(_) => Err(MethodError::invalid_arguments(format!("{key} must be true or false"))),
    }
}

fn filter_object(args: &Value, allowed: &[&str]) -> MethodResult<Map<String, Value>> {
    let filter = args.get("filter").filter(|f| !f.is_null());
    check_filter_size(filter)?;
    let filter = match filter {
        None => Map::new(),
        Some(Value::Object(filter)) => filter.clone(),
        Some(_) => return Err(MethodError::kind("unsupportedFilter")),
    };
    if let Some(key) = filter.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(MethodError::new("unsupportedFilter", format!("unknown filter {key}")));
    }
    Ok(filter)
}

fn prefixed_filter(ctx: &Ctx<'_>, filter: &Map<String, Value>, key: &str, prefix: &str) -> MethodResult<Option<i64>> {
    match filter.get(key) {
        None | Some(Value::Null) => Ok(None),
        // An id that is not ours matches nothing: -1 is never a row id.
        Some(Value::String(id)) => Ok(Some(id_of(ctx, prefix, id).unwrap_or(-1))),
        Some(_) => Err(MethodError::invalid_arguments(format!("{key} must be an id"))),
    }
}

fn contact_filter(ctx: &Ctx<'_>, filter: &Map<String, Value>) -> MethodResult<Option<i64>> {
    match filter.get("contactId") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) => Ok(Some(ctx.parse_id('k', id).unwrap_or(-1))),
        Some(_) => Err(MethodError::invalid_arguments("contactId must be an id")),
    }
}

pub async fn handle_query(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let filter = filter_object(args, &["channelId", "contactId", "unassigned", "ignored"])?;
    let filter = HandleFilter {
        channel: prefixed_filter(ctx, &filter, "channelId", "pc")?,
        contact: contact_filter(ctx, &filter)?,
        unassigned: optional_bool(&filter, "unassigned")?,
        ignored: optional_bool(&filter, "ignored")?,
    };
    let state = ctx.state().await?;
    let ids = ctx.jmap.store.prm_query_handles(ctx.account.id, filter).await?;
    query_response(ctx, args, state, ids.into_iter().map(|id| format!("ph{id}")).collect(), MAX_QUERY_LIMIT)
}

pub async fn handle_set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let account_id = ctx.account.id;
    let mut response = SetResponse::default();
    for creation_id in args.get("create").and_then(Value::as_object).into_iter().flatten().map(|(id, _)| id) {
        let err = SetError::new("forbidden", "handles come from bridges and imports");
        response.not_created.insert(creation_id.clone(), err.to_json());
    }
    for (wanted, patch) in args.get("update").and_then(Value::as_object).into_iter().flatten() {
        let result = match (id_of(ctx, "ph", wanted), patch.as_object()) {
            (None, _) => Err(SetError::not_found()),
            (Some(_), None) => Err(SetError::new("invalidPatch", "a patch is an object")),
            (Some(id), Some(patch)) => {
                let mut patch = patch.clone();
                if let Some(contact) = patch.get_mut("contactId")
                    && let Some(resolved) = contact.as_str().and_then(|id| ctx.resolve(id))
                {
                    *contact = json!(resolved);
                }
                store.prm_update_handle(account_id, id, patch).await.map_err(set_error)
            }
        };
        match result {
            Ok(_) => {
                response.updated.insert(wanted.clone(), Value::Null);
            }
            Err(err) => {
                response.not_updated.insert(wanted.clone(), err.to_json());
            }
        }
    }
    for wanted in args.get("destroy").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let err = SetError::new("forbidden", "handles go with their channel");
        response.not_destroyed.insert(wanted.to_owned(), err.to_json());
    }
    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

// --- PrmMessage ------------------------------------------------------------------------------

pub async fn message_get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let (requested, ids) = requested_ids(ctx, args, "pm")?;
    let Some(ids) = ids else {
        return Err(MethodError::invalid_arguments("ids is required: find messages with PrmMessage/query"));
    };
    let found = ctx.jmap.store.prm_messages(ctx.account.id, ids).await?;
    let state = ctx.state().await?;
    get_response(ctx, args, state, found, requested)
}

fn utc_filter(filter: &Map<String, Value>, key: &str) -> MethodResult<Option<i64>> {
    match filter.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => chrono::DateTime::parse_from_rfc3339(text)
            .map(|at| Some(at.timestamp()))
            .map_err(|_| MethodError::invalid_arguments(format!("{key} must be a UTCDate"))),
        Some(_) => Err(MethodError::invalid_arguments(format!("{key} must be a UTCDate"))),
    }
}

pub async fn message_query(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let filter = filter_object(args, &["contactId", "channelId", "conversationId", "before", "after", "text"])?;
    let text = match filter.get("text") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.chars().take(256).collect()),
        Some(_) => return Err(MethodError::invalid_arguments("text must be a string")),
    };
    let filter = MessageFilter {
        contact: contact_filter(ctx, &filter)?,
        channel: prefixed_filter(ctx, &filter, "channelId", "pc")?,
        conversation: prefixed_filter(ctx, &filter, "conversationId", "pv")?,
        before: utc_filter(&filter, "before")?,
        after: utc_filter(&filter, "after")?,
        text,
    };
    // Sorted by `sentAt` only; newest first unless asked otherwise.
    let ascending = match args.get("sort").filter(|s| !s.is_null()) {
        None => false,
        Some(Value::Array(sort))
            if sort.len() == 1 && sort[0].get("property").and_then(Value::as_str) == Some("sentAt") =>
        {
            sort[0].get("isAscending").and_then(Value::as_bool).unwrap_or(true)
        }
        Some(_) => return Err(MethodError::kind("unsupportedSort")),
    };
    let state = ctx.state().await?;
    let ids = ctx.jmap.store.prm_query_messages(ctx.account.id, filter, ascending).await?;
    query_response(ctx, args, state, ids.into_iter().map(|id| format!("pm{id}")).collect(), MAX_QUERY_LIMIT)
}

// --- PrmSignal -------------------------------------------------------------------------------

fn date_arg(args: &Value, key: &str) -> MethodResult<Option<chrono::NaiveDate>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| MethodError::invalid_arguments(format!("{key} must be YYYY-MM-DD"))),
        Some(_) => Err(MethodError::invalid_arguments(format!("{key} must be YYYY-MM-DD"))),
    }
}

/// `PrmSignal/query`: the signal rows of one card (they have no ids of their own).
pub async fn signal_query(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let filter = args.get("filter").cloned().unwrap_or(Value::Null);
    let card = card_of(ctx, filter.get("contactId").unwrap_or(&Value::Null))?;
    let limit = match args.get("limit") {
        None | Some(Value::Null) => MAX_SIGNALS,
        Some(limit) => limit.as_u64().map_or(MAX_SIGNALS, |l| (l as usize).min(MAX_SIGNALS)),
    };
    let list = ctx
        .jmap
        .store
        .prm_signals(ctx.account.id, card, date_arg(&filter, "after")?, date_arg(&filter, "before")?, limit)
        .await?;
    let state = ctx.state().await?;
    Ok(json!({ "accountId": ctx.account_id(), "queryState": state, "list": list }))
}

// --- Prm/* -----------------------------------------------------------------------------------

pub(super) fn method_error(err: uwumail_store::StoreError) -> MethodError {
    match err {
        uwumail_store::StoreError::Rule { code: "invalidProperties", message } => {
            MethodError::invalid_arguments(message)
        }
        uwumail_store::StoreError::Rule { code, message } => MethodError::new(code, message),
        other => other.into(),
    }
}

pub async fn check_in(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let ids = args
        .get("contactIds")
        .and_then(Value::as_array)
        .ok_or_else(|| MethodError::invalid_arguments("contactIds is required"))?;
    if ids.len() > prm2::MAX_CHECK_IN_CONTACTS {
        return Err(MethodError::invalid_arguments(format!("at most {} contactIds", prm2::MAX_CHECK_IN_CONTACTS)));
    }
    let cards = ids.iter().map(|id| card_of(ctx, id)).collect::<MethodResult<Vec<_>>>()?;
    let channel = match args.get("channelId") {
        None | Some(Value::Null) => None,
        Some(id) => Some(
            id.as_str()
                .and_then(|id| id_of(ctx, "pc", id))
                .ok_or_else(|| MethodError::invalid_arguments("channelId must be a channel id"))?,
        ),
    };
    let date = match args.get("date") {
        None | Some(Value::Null) => None,
        Some(Value::String(date)) => Some(date.clone()),
        Some(_) => return Err(MethodError::invalid_arguments("date must be YYYY-MM-DD")),
    };
    let day = ctx.jmap.store.prm_check_in(ctx.account.id, cards, channel, date).await.map_err(method_error)?;
    Ok(json!({ "accountId": ctx.account_id(), "date": day }))
}

pub async fn call_log(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let calls = args
        .get("calls")
        .and_then(Value::as_array)
        .ok_or_else(|| MethodError::invalid_arguments("calls is required"))?;
    let result = ctx.jmap.store.prm_call_log(ctx.account.id, calls.clone()).await.map_err(method_error)?;
    let mut answer = json!({ "accountId": ctx.account_id() });
    answer["matched"] = result["matched"].clone();
    answer["unmatched"] = result["unmatched"].clone();
    Ok(answer)
}

/// The text of an export: a text file, or a zip holding one.
fn export_text(bytes: Vec<u8>) -> MethodResult<String> {
    let bytes = if bytes.starts_with(b"PK\x03\x04") {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .map_err(|_| MethodError::invalid_arguments("the zip cannot be read"))?;
        let names: Vec<String> = archive
            .file_names()
            .filter_map(|name| name.ok().map(|name| name.into_owned()))
            .filter(|name| name.to_ascii_lowercase().ends_with(".txt"))
            .collect();
        let [name] = &names[..] else {
            return Err(MethodError::invalid_arguments("the zip must hold exactly one .txt file"));
        };
        let file = archive.by_name(name).map_err(|_| MethodError::invalid_arguments("the zip cannot be read"))?;
        if file.size() > crate::MAX_UPLOAD_BYTES as u64 {
            return Err(MethodError::new("tooLarge", "the export is too large"));
        }
        let mut out = Vec::new();
        use std::io::Read;
        file.take(crate::MAX_UPLOAD_BYTES as u64 + 1)
            .read_to_end(&mut out)
            .map_err(|_| MethodError::invalid_arguments("the zip cannot be read"))?;
        if out.len() > crate::MAX_UPLOAD_BYTES {
            return Err(MethodError::new("tooLarge", "the export is too large"));
        }
        out
    } else {
        bytes
    };
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// `Prm/importChat` (§6.2): a chat export into a custom channel. Without `ownName` and more than
/// one name in the export, nothing is imported and the names come back to choose from.
pub async fn import_chat(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let blob_id = args
        .get("blobId")
        .and_then(Value::as_str)
        .ok_or_else(|| MethodError::invalid_arguments("blobId is required"))?;
    let channel = args
        .get("channelId")
        .and_then(Value::as_str)
        .and_then(|id| id_of(ctx, "pc", id))
        .ok_or_else(|| MethodError::invalid_arguments("channelId must be a channel id"))?;
    match args.get("format").and_then(Value::as_str) {
        Some("lines-v1") => {}
        _ => return Err(MethodError::invalid_arguments("format must be lines-v1")),
    }
    let own = match args.get("ownName") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name.trim().to_owned()),
        Some(_) => return Err(MethodError::invalid_arguments("ownName must be a string")),
    };
    let bytes = super::email::read_blob(ctx, blob_id).await.ok_or_else(|| MethodError::kind("blobNotFound"))?;
    let text = tokio::task::spawn_blocking(move || export_text(bytes))
        .await
        .map_err(|_| MethodError::server_fail("the import stopped"))??;
    let lines = tokio::task::spawn_blocking(move || prm2::parse_lines_v1(&text))
        .await
        .map_err(|_| MethodError::server_fail("the import stopped"))?
        .map_err(method_error)?;
    let names = prm2::import_names(&lines);
    let Some(own) = own.filter(|own| names.contains(own)) else {
        return Ok(json!({ "accountId": ctx.account_id(), "imported": false, "names": names }));
    };
    let tz = ctx.jmap.store.prm_timezone(ctx.account.id).await?;
    let messages = prm2::import_messages(&lines, &own, tz).map_err(method_error)?;
    let result = ctx.jmap.store.prm_import(ctx.account.id, channel, messages).await.map_err(method_error)?;
    let mut answer = result.to_json();
    answer["accountId"] = json!(ctx.account_id());
    answer["imported"] = json!(true);
    answer["names"] = json!(names);
    Ok(answer)
}

// --- PrmSuggestion ---------------------------------------------------------------------------

pub async fn suggestion_get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let (requested, ids) = requested_ids(ctx, args, "ps")?;
    let found = ctx.jmap.store.prm_suggestions(ctx.account.id, ids).await?;
    let state = ctx.state().await?;
    get_response(ctx, args, state, found, requested)
}

pub async fn suggestion_query(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let filter = filter_object(args, &["contactId", "kind", "state"])?;
    let text = |key: &str| match filter.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(MethodError::invalid_arguments(format!("{key} must be a string"))),
    };
    let filter =
        prm2::SuggestionFilter { contact: contact_filter(ctx, &filter)?, kind: text("kind")?, state: text("state")? };
    let state = ctx.state().await?;
    let ids = ctx.jmap.store.prm_query_suggestions(ctx.account.id, filter).await?;
    query_response(ctx, args, state, ids.into_iter().map(|id| format!("ps{id}")).collect(), MAX_QUERY_LIMIT)
}

/// Resolves creation ids (`#…`) in the string values of an object, one level deep.
fn resolve_refs(ctx: &Ctx<'_>, object: &mut Map<String, Value>) {
    for value in object.values_mut() {
        if let Some(resolved) = value.as_str().and_then(|id| ctx.resolve(id)) {
            *value = json!(resolved);
        }
    }
}

/// `PrmSuggestion/set`: only updates of `state` (and `accept`); suggestions come from the server.
pub async fn suggestion_set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let account_id = ctx.account.id;
    let mut response = SetResponse::default();
    for creation_id in args.get("create").and_then(Value::as_object).into_iter().flatten().map(|(id, _)| id) {
        let err = SetError::new("forbidden", "suggestions come from the server");
        response.not_created.insert(creation_id.clone(), err.to_json());
    }
    for (wanted, patch) in args.get("update").and_then(Value::as_object).into_iter().flatten() {
        let result = match (id_of(ctx, "ps", wanted), patch.as_object()) {
            (None, _) => Err(SetError::not_found()),
            (Some(_), None) => Err(SetError::new("invalidPatch", "a patch is an object")),
            (Some(id), Some(patch)) => {
                let mut patch = patch.clone();
                if let Some(Value::Object(accept)) = patch.get_mut("accept") {
                    resolve_refs(ctx, accept);
                }
                store.prm_decide_suggestion(account_id, id, patch).await.map_err(set_error)
            }
        };
        match result {
            Ok(done) => {
                response.updated.insert(wanted.clone(), done);
            }
            Err(err) => {
                response.not_updated.insert(wanted.clone(), err.to_json());
            }
        }
    }
    for wanted in args.get("destroy").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let err = SetError::new("forbidden", "dismiss a suggestion instead");
        response.not_destroyed.insert(wanted.to_owned(), err.to_json());
    }
    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

// --- PrmPhotoSource, PrmPhotoPerson ----------------------------------------------------------

pub async fn photo_source_get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let (requested, ids) = requested_ids(ctx, args, "pp")?;
    let found = ctx.jmap.store.prm_photo_sources(ctx.account.id, ids).await?;
    let state = ctx.state().await?;
    get_response(ctx, args, state, found, requested)
}

pub async fn photo_source_set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let account_id = ctx.account.id;
    let mut response = SetResponse::default();
    for (creation_id, object) in args.get("create").and_then(Value::as_object).into_iter().flatten() {
        let result = match object.as_object() {
            None => Err(SetError::new("invalidArguments", "a photo source is an object")),
            Some(object) => store.prm_create_photo_source(account_id, object.clone()).await.map_err(set_error),
        };
        match result {
            Ok(source) => {
                if let Some(id) = source["id"].as_str() {
                    ctx.created_ids.insert(creation_id.clone(), id.to_owned());
                }
                response.created.insert(creation_id.clone(), source);
            }
            Err(err) => {
                response.not_created.insert(creation_id.clone(), err.to_json());
            }
        }
    }
    for (wanted, patch) in args.get("update").and_then(Value::as_object).into_iter().flatten() {
        let result = match (id_of(ctx, "pp", wanted), patch.as_object()) {
            (None, _) => Err(SetError::not_found()),
            (Some(_), None) => Err(SetError::new("invalidPatch", "a patch is an object")),
            (Some(id), Some(patch)) => {
                store.prm_update_photo_source(account_id, id, patch.clone()).await.map_err(set_error)
            }
        };
        match result {
            Ok(()) => {
                response.updated.insert(wanted.clone(), Value::Null);
            }
            Err(err) => {
                response.not_updated.insert(wanted.clone(), err.to_json());
            }
        }
    }
    for wanted in args.get("destroy").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let result = match id_of(ctx, "pp", wanted) {
            None => Err(SetError::not_found()),
            Some(id) => store.prm_destroy_photo_source(account_id, id).await.map_err(set_error),
        };
        match result {
            Ok(()) => response.destroyed.push(wanted.to_owned()),
            Err(err) => {
                response.not_destroyed.insert(wanted.to_owned(), err.to_json());
            }
        }
    }
    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

/// `PrmPhotoSource/test`: asks the library for its people now; they are kept for mapping.
pub async fn photo_source_test(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let source = args
        .get("sourceId")
        .and_then(Value::as_str)
        .and_then(|id| id_of(ctx, "pp", id))
        .ok_or_else(|| MethodError::invalid_arguments("sourceId must be a photo source id"))?;
    let assist = super::assist::assist(ctx)?;
    let answer = match assist.prm_photo_test(ctx.account.id, source).await {
        Ok(info) => json!({ "ok": true, "people": info.people }),
        Err(uwumail_assist::AssistError::NotFound(_)) => {
            return Err(MethodError::new("notFound", "no such photo source"));
        }
        Err(uwumail_assist::AssistError::Store(err)) => return Err(err.into()),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    };
    let mut answer = answer;
    answer["accountId"] = json!(ctx.account_id());
    Ok(answer)
}

pub async fn photo_person_get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let (requested, ids) = requested_ids(ctx, args, "pf")?;
    let found = ctx.jmap.store.prm_photo_people(ctx.account.id, ids).await?;
    let state = ctx.state().await?;
    get_response(ctx, args, state, found, requested)
}

pub async fn photo_person_query(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let filter = filter_object(args, &["sourceId", "contactId", "unassigned", "ignored"])?;
    let filter = prm2::PersonFilter {
        source: prefixed_filter(ctx, &filter, "sourceId", "pp")?,
        contact: contact_filter(ctx, &filter)?,
        unassigned: optional_bool(&filter, "unassigned")?,
        ignored: optional_bool(&filter, "ignored")?,
    };
    let state = ctx.state().await?;
    let ids = ctx.jmap.store.prm_query_photo_people(ctx.account.id, filter).await?;
    query_response(ctx, args, state, ids.into_iter().map(|id| format!("pf{id}")).collect(), MAX_QUERY_LIMIT)
}

pub async fn photo_person_set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let account_id = ctx.account.id;
    let mut response = SetResponse::default();
    for creation_id in args.get("create").and_then(Value::as_object).into_iter().flatten().map(|(id, _)| id) {
        let err = SetError::new("forbidden", "people come from the photo library");
        response.not_created.insert(creation_id.clone(), err.to_json());
    }
    for (wanted, patch) in args.get("update").and_then(Value::as_object).into_iter().flatten() {
        let result = match (id_of(ctx, "pf", wanted), patch.as_object()) {
            (None, _) => Err(SetError::not_found()),
            (Some(_), None) => Err(SetError::new("invalidPatch", "a patch is an object")),
            (Some(id), Some(patch)) => {
                let mut patch = patch.clone();
                resolve_refs(ctx, &mut patch);
                store.prm_update_photo_person(account_id, id, patch).await.map_err(set_error)
            }
        };
        match result {
            Ok(()) => {
                response.updated.insert(wanted.clone(), Value::Null);
            }
            Err(err) => {
                response.not_updated.insert(wanted.clone(), err.to_json());
            }
        }
    }
    for wanted in args.get("destroy").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let err = SetError::new("forbidden", "people go with their photo source");
        response.not_destroyed.insert(wanted.to_owned(), err.to_json());
    }
    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

// --- Prm/capture, Prm/summarize --------------------------------------------------------------

/// `Prm/capture` (§9.2): a note or a voice note's transcript in, proposed ContactEntry creates out.
/// Nothing is stored; the client sends the ticked ones with `ContactEntry/set`.
pub async fn capture(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let text =
        args.get("text").and_then(Value::as_str).ok_or_else(|| MethodError::invalid_arguments("text is required"))?;
    let cards = match args.get("contactIds") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(ids)) => ids.iter().map(|id| card_of(ctx, id)).collect::<MethodResult<Vec<_>>>()?,
        Some(_) => return Err(MethodError::invalid_arguments("contactIds must be a list of card ids")),
    };
    let assist = super::assist::assist(ctx)?;
    let (proposals, effective) =
        assist.prm_capture(&ctx.account, text, &cards).await.map_err(super::assist::method_error)?;
    Ok(json!({ "accountId": ctx.account_id(), "proposals": proposals, "providerName": effective.provider_name }))
}

/// `Prm/summarize`: "Zusammenfassen" in the profile (§9.3), an answer only.
pub async fn summarize(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let card = card_of(ctx, args.get("contactId").unwrap_or(&Value::Null))?;
    let assist = super::assist::assist(ctx)?;
    let (summary, effective) = assist.prm_summarize(&ctx.account, card).await.map_err(super::assist::method_error)?;
    Ok(json!({ "accountId": ctx.account_id(), "summary": summary, "providerName": effective.provider_name }))
}
