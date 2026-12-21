//! Space over JMAP (docs/jmap-space.md): SpaceNote, Journal and SpaceTask with /get, /changes,
//! /query and /set, and Space/capture. The store checks and stores everything; this maps it.

use serde_json::{Value, json};
use uwumail_store::StoreError;
use uwumail_store::space::{self, Kind};

use super::contact_entry::set_error;
use super::prm_channels::{get_response, id_of, method_error, requested_ids};
use super::{Ctx, SetResponse, check_filter_size, check_set_size, check_sort_size, if_in_state, query_response};
use crate::error::{MethodError, MethodResult, SetError};
use crate::{MAX_OBJECTS_IN_GET, ids};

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
    // `parentId: "#creationId"` names a task made earlier in the request, and so may a link's id.
    let resolve = |ctx: &Ctx<'_>, object: &mut serde_json::Map<String, Value>| {
        let swap = |id: &mut Value| {
            if let Some(resolved) = id.as_str().and_then(|id| ctx.resolve(id)) {
                *id = json!(resolved);
            }
        };
        object.get_mut("parentId").into_iter().for_each(swap);
        let links = object.get_mut("links").and_then(Value::as_array_mut).into_iter().flatten();
        links.filter_map(|link| link.get_mut("id")).for_each(swap);
    };
    for (creation_id, object) in args.get("create").and_then(Value::as_object).into_iter().flatten() {
        let result = match object.as_object() {
            None => Err(SetError::new("invalidArguments", "an object is an object").to_json()),
            Some(object) => {
                let mut object = object.clone();
                resolve(ctx, &mut object);
                match take_photos(ctx, kind, &mut object).await {
                    Ok(()) => store.space_create(account_id, kind, object).await.map_err(error),
                    Err(err) => Err(err),
                }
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
                match take_photos(ctx, kind, &mut patch).await {
                    Ok(()) => store.space_update(account_id, kind, id, patch).await.map_err(error),
                    Err(err) => Err(err),
                }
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
    // The AI sorts it in the background when the person lets it; without one it stays in the inbox.
    if let Some(assist) = &ctx.jmap.assist
        && assist.space_sorts(ctx.account.id).await.unwrap_or(false)
        && let Some(id) = note["id"].as_str().and_then(|id| id_of(ctx, Kind::Note.prefix(), id))
    {
        assist.spawn_space_sort(ctx.account.clone(), vec![id]);
    }
    Ok(json!({ "accountId": ctx.account_id(), "id": note["id"] }))
}

/// SpaceNote/process: sorts inbox notes with the AI in the background, also with `space.ai` off.
pub async fn process(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let ids =
        args.get("ids").and_then(Value::as_array).ok_or_else(|| MethodError::invalid_arguments("ids is required"))?;
    if ids.len() > crate::MAX_OBJECTS_IN_SET {
        return Err(MethodError::kind("requestTooLarge"));
    }
    let assist = ctx
        .jmap
        .assist
        .as_ref()
        .ok_or_else(|| MethodError::new("assistUnavailable", "the AI assistant is not set up here"))?;
    assist.space_available(&ctx.account).await.map_err(super::assist::method_error)?;
    let (mut processing, mut sort) = (Vec::new(), Vec::new());
    let mut not_processing = serde_json::Map::new();
    for wanted in ids {
        let Some(wanted) = wanted.as_str() else {
            return Err(MethodError::invalid_arguments("ids are strings"));
        };
        if processing.contains(&json!(wanted)) || not_processing.contains_key(wanted) {
            continue;
        }
        let note = match id_of(ctx, Kind::Note.prefix(), wanted) {
            Some(id) => {
                ctx.jmap.store.space_get(ctx.account.id, Kind::Note, Some(vec![id])).await?.pop().map(|n| (id, n))
            }
            None => None,
        };
        match note {
            Some((id, note)) if note["state"] == "inbox" => {
                sort.push(id);
                processing.push(json!(wanted));
            }
            Some(_) => {
                not_processing.insert(wanted.into(), SetError::new("invalidProperties", "not in the inbox").to_json());
            }
            None => {
                not_processing.insert(wanted.into(), SetError::not_found().to_json());
            }
        }
    }
    // One job works through them in order: jobs side by side would only wait for each other.
    assist.spawn_space_sort(ctx.account.clone(), sort);
    Ok(json!({ "accountId": ctx.account_id(), "processing": processing, "notProcessing": not_processing }))
}

/// SpaceNote/undo: removes what the AI made of a note and puts it back into the inbox.
pub async fn undo(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| id_of(ctx, Kind::Note.prefix(), id))
        .ok_or_else(|| MethodError::invalid_arguments("id must be a note id"))?;
    let note = ctx.jmap.store.space_undo(ctx.account.id, id).await.map_err(method_error)?;
    Ok(json!({ "accountId": ctx.account_id(), "id": note["id"] }))
}

/// Uploads a journal's `photos` name become sealed Space photos (`J5`, docs/jmap-space.md#journal);
/// photos already kept stay as they are. Anything else the store refuses.
async fn take_photos(ctx: &Ctx<'_>, kind: Kind, object: &mut serde_json::Map<String, Value>) -> Result<(), Value> {
    let store = &ctx.jmap.store;
    let Some(Value::Array(list)) = object.get_mut("photos").filter(|_| kind == Kind::Journal) else { return Ok(()) };
    if list.len() > space::MAX_PHOTOS {
        return Ok(());
    }
    for entry in list.iter_mut() {
        let Some(wanted) = entry.as_str().map(str::to_owned) else { continue };
        if wanted.starts_with('J') {
            continue;
        }
        let missing = || SetError::blob_not_found(vec![wanted.clone()]).to_json();
        let hash = match ctx.resolve(&wanted).and_then(ids::parse_blob) {
            Some(ids::BlobRef::Whole(hash)) => hash,
            _ => return Err(missing()),
        };
        if !store.blob_accessible(ctx.account.id, &hash).await.unwrap_or(false) {
            return Err(missing());
        }
        if store.blob_size(&hash).await.map_err(|err| set_error(err).to_json())?.unwrap_or(0)
            > space::MAX_PHOTO_BYTES as u64
        {
            return Err(SetError::new("tooLarge", "a photo is larger than maxPhotoBytes").to_json());
        }
        let bytes = store.blob(&hash).await.map_err(|_| missing())?;
        *entry = json!(store.space_add_photo(ctx.account.id, bytes).await.map_err(error)?);
    }
    Ok(())
}

/// `language` of a call: a tag, the person's language by default.
async fn language(ctx: &Ctx<'_>, args: &Value) -> MethodResult<String> {
    Ok(match args.get("language") {
        None | Some(Value::Null) => ctx.jmap.store.language_of(ctx.account.id).await.map_err(method_error)?.to_owned(),
        Some(Value::String(language)) if language.len() <= 35 => language.clone(),
        Some(_) => return Err(MethodError::invalid_arguments("language is a language tag")),
    })
}

/// Space/review: starts an AI review of one to five years; it ends up as a journal entry, whose
/// id is the job's (docs/jmap-space.md#year-review).
pub async fn review(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    use chrono::Datelike;
    let tz = ctx.jmap.store.space_timezone(ctx.account.id).await.map_err(method_error)?;
    let this_year = chrono::Utc::now().with_timezone(&tz).year();
    let years: Vec<i32> = args
        .get("years")
        .and_then(Value::as_array)
        .filter(|years| (1..=space::MAX_REVIEW_YEARS).contains(&years.len()))
        .and_then(|years| {
            years
                .iter()
                .map(|year| year.as_i64().filter(|y| (1970..=i64::from(this_year)).contains(y)).map(|y| y as i32))
                .collect()
        })
        .ok_or_else(|| {
            MethodError::invalid_arguments(format!(
                "years lists 1 to {} years from 1970 to {this_year}",
                space::MAX_REVIEW_YEARS
            ))
        })?;
    let language = language(ctx, args).await?;
    let assist = ctx
        .jmap
        .assist
        .as_ref()
        .ok_or_else(|| MethodError::new("assistUnavailable", "the AI assistant is not set up here"))?;
    // Busy or without a provider: refused before the whole Space is read.
    if assist.space_reviewing(ctx.account.id) {
        return Err(super::assist::method_error(uwumail_assist::AssistError::Busy));
    }
    assist.space_available(&ctx.account).await.map_err(super::assist::method_error)?;
    // Nothing in those years: no entry is made and nobody is asked.
    let inputs = ctx.jmap.store.space_year_inputs(ctx.account.id, years.clone()).await.map_err(method_error)?;
    if inputs.iter().all(|year| year.done.is_empty() && year.notes.is_empty() && year.journal.is_empty()) {
        return Err(MethodError::new("nothingFound", "there is nothing to look back on in those years"));
    }
    let id = assist.space_review(&ctx.account, years, language).await.map_err(super::assist::method_error)?;
    Ok(json!({ "accountId": ctx.account_id(), "jobId": format!("sj{id}") }))
}

/// Space/prompt: the writing prompt of a day, from the built-in list or, with `ai`, the AI.
pub async fn prompt(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let store = &ctx.jmap.store;
    let tz = store.space_timezone(ctx.account.id).await.map_err(method_error)?;
    let date = match args.get("date") {
        None | Some(Value::Null) => chrono::Utc::now().with_timezone(&tz).date_naive(),
        Some(date) => date
            .as_str()
            .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .ok_or_else(|| MethodError::invalid_arguments("date is YYYY-MM-DD"))?,
    };
    let language = &language(ctx, args).await?;
    let setting = store.prm_option(ctx.account.id, "space.journal.prompts").await.map_err(method_error)?;
    let (prompt, source) = match setting.as_str() {
        Some("off") => (Value::Null, Value::Null),
        Some("ai") => {
            // The AI only when the person lets it sort too; any failure falls back to the list.
            // Only around today, so stepping through days doesn't spend the AI quota.
            let today = chrono::Utc::now().with_timezone(&tz).date_naive();
            let near = (date - today).num_days().abs() <= 1;
            let made = match &ctx.jmap.assist {
                Some(assist) if near && assist.space_sorts(ctx.account.id).await.unwrap_or(false) => assist
                    .space_prompt(&ctx.account, date, language)
                    .await
                    .inspect_err(|err| {
                        tracing::info!(%err, "an AI writing prompt failed; the list's is used");
                    })
                    .ok(),
                _ => None,
            };
            match made {
                Some(text) => (json!(text), json!("ai")),
                None => (json!(space::daily_prompt(date, language)), json!("list")),
            }
        }
        _ => (json!(space::daily_prompt(date, language)), json!("list")),
    };
    Ok(json!({ "accountId": ctx.account_id(), "date": date.to_string(), "prompt": prompt, "source": source }))
}

/// Space/linksFor: the notes, journal entries and tasks linked to one contact, mail, event or
/// document.
pub async fn links_for(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let named: Vec<(&'static str, &str)> =
        [("contact", "contactId"), ("email", "emailId"), ("event", "eventId"), ("document", "documentId")]
            .into_iter()
            .filter_map(|(kind, key)| args.get(key).and_then(Value::as_str).map(|id| (kind, id)))
            .collect();
    let [(kind, id)] = named[..] else {
        return Err(MethodError::invalid_arguments("name exactly one of contactId, emailId, eventId, documentId"));
    };
    let id = ctx.resolve(id).unwrap_or(id).to_owned();
    let items = ctx.jmap.store.space_links_for(ctx.account.id, kind, id.clone()).await.map_err(method_error)?;
    let items: Vec<Value> = items
        .into_iter()
        .map(|item| {
            let type_name = match item.get(..2) {
                Some("sn") => space::NOTE_TYPE,
                Some("sj") => space::JOURNAL_TYPE,
                _ => space::TASK_TYPE,
            };
            json!({ "type": type_name, "id": item })
        })
        .collect();
    Ok(json!({ "accountId": ctx.account_id(), "type": kind, "id": id, "items": items }))
}

/// SpaceTask/moveToTomorrow: open tasks of "today" (`ids`, or all of them) move to tomorrow.
pub async fn move_to_tomorrow(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let store = &ctx.jmap.store;
    let wanted: Vec<String> = match args.get("ids") {
        None | Some(Value::Null) => {
            let filter = json!({ "bucket": "today", "done": false });
            let ids = store.space_query(ctx.account.id, Kind::Task, Some(filter), None).await.map_err(method_error)?;
            ids.into_iter().map(|id| format!("st{id}")).collect()
        }
        Some(Value::Array(ids)) if ids.len() <= crate::MAX_OBJECTS_IN_SET => ids
            .iter()
            .map(|id| id.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or_else(|| MethodError::invalid_arguments("ids are strings"))?,
        Some(Value::Array(_)) => return Err(MethodError::kind("requestTooLarge")),
        Some(_) => return Err(MethodError::invalid_arguments("ids is a list or null")),
    };
    let (mut moved, mut not_moved) = (serde_json::Map::new(), serde_json::Map::new());
    for wanted in wanted {
        let result = match id_of(ctx, Kind::Task.prefix(), &wanted) {
            None => Err(SetError::not_found().to_json()),
            Some(id) => store.space_move_to_tomorrow(ctx.account.id, id).await.map_err(error),
        };
        match result {
            Ok(task) => moved.insert(wanted, task),
            Err(err) => not_moved.insert(wanted, err),
        };
    }
    Ok(json!({ "accountId": ctx.account_id(), "moved": moved, "notMoved": not_moved }))
}
