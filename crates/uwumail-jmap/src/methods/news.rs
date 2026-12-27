//! News (docs/news.md): NewsSource, NewsCollection and NewsItem with /get, /set, /changes, and
//! /query and /queryChanges for items; NewsSource/discover, NewsItem/markAllRead, NewsOpml/import and
//! /export. Only in the person's own account, only while the admin has News on (mod.rs).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use uwumail_news::{Allowlist, Fetcher, discover::Found};
use uwumail_store::{
    NewsCollection, NewsItem, NewsItemFilter, NewsMailRule, NewsSource, NewsSourceSettings, StoreError,
};

use super::{
    Ctx, SetResponse, check_filter_size, check_set_size, check_sort_size, get_ids, if_in_state, pick, properties,
    query_response,
};
use crate::error::{MethodError, MethodResult, SetError};
use crate::safe_html::{news_picture, sanitize_news};
use crate::{MAX_OBJECTS_IN_GET, dates, ids};

/// The largest OPML file NewsOpml/import reads.
const MAX_OPML_BYTES: usize = 2 * 1024 * 1024;

/// `ns12`, `nc3`, `ni40` (ids.rs), also as `#creationId`.
fn parse(ctx: &Ctx<'_>, kind: char, value: &str) -> Option<i64> {
    ids::parse(kind, ctx.resolve(value)?.strip_prefix('n')?)
}

/// The store's refusals as JMAP knows them.
fn refused(err: StoreError) -> SetError {
    match err {
        StoreError::Conflict(what) => SetError::new("alreadyExists", format!("there already is {what}")),
        other => SetError::from(other),
    }
}

fn check_known(object: &Map<String, Value>, allowed: &[&str]) -> Result<(), SetError> {
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(SetError::invalid_properties(&[key.as_str()], format!("{key} cannot be set"))),
        None => Ok(()),
    }
}

fn text(object: &Map<String, Value>, key: &'static str) -> Result<Option<String>, SetError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(SetError::invalid_properties(&[key], format!("{key} must be a string"))),
    }
}

fn flag(object: &Map<String, Value>, key: &'static str) -> Result<Option<bool>, SetError> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::Bool(on)) => Ok(Some(*on)),
        Some(_) => Err(SetError::invalid_properties(&[key], format!("{key} is true or false"))),
    }
}

fn number(object: &Map<String, Value>, key: &'static str) -> Result<Option<i64>, SetError> {
    match object.get(key) {
        None => Ok(None),
        Some(value) => {
            value.as_i64().map(Some).ok_or_else(|| SetError::invalid_properties(&[key], format!("{key} is a number")))
        }
    }
}

/// Feed lookups across requests: the fetcher, kept while the allowlist stays, and each account's
/// recent lookups. In memory: a restart forgets them.
#[derive(Default)]
pub struct NewsLookups {
    fetcher: Mutex<Option<(Vec<String>, Fetcher)>>,
    recent: Mutex<HashMap<i64, VecDeque<Instant>>>,
}

/// Feed lookups (each up to 16 outbound requests) one account may start per window.
const LOOKUPS_PER_WINDOW: usize = 30;
const LOOKUP_WINDOW: Duration = Duration::from_secs(600);

/// A fetcher with the admin's allowlist, leaving the way remote pictures do. Built again only
/// when the admin changed the allowlist, as the scheduler does.
fn fetcher(ctx: &Ctx<'_>) -> Fetcher {
    let allowlist = ctx.jmap.store.news_config().allowlist;
    let mut cached = ctx.jmap.news.fetcher.lock().expect("news fetcher");
    match cached.as_ref() {
        Some((list, fetcher)) if *list == allowlist => fetcher.clone(),
        _ => {
            let fetcher = Fetcher::new(ctx.jmap.egress.clone(), Allowlist::parse(&allowlist).unwrap_or_default());
            *cached = Some((allowlist, fetcher.clone()));
            fetcher
        }
    }
}

fn found_json(found: &Found) -> Value {
    json!({ "url": found.url, "title": found.feed.title, "siteUrl": found.feed.site_url })
}

/// Creates with an address one NewsSource/set looks up at most: each can cost 16 outbound requests.
const MAX_DISCOVER_PER_SET: usize = 5;
/// How far into a request discovery may still start, across all its method calls.
const DISCOVER_BUDGET: Duration = Duration::from_secs(60);

/// Whether one more lookup may start: within the request's time and the account's window, which
/// it then counts against.
fn discovery_left(ctx: &Ctx<'_>) -> bool {
    if ctx.started.elapsed() >= DISCOVER_BUDGET {
        return false;
    }
    let mut recent = ctx.jmap.news.recent.lock().expect("news lookups");
    recent.retain(|_, list| list.back().is_some_and(|at| at.elapsed() < LOOKUP_WINDOW));
    let list = recent.entry(ctx.account.id).or_default();
    while list.front().is_some_and(|at| at.elapsed() >= LOOKUP_WINDOW) {
        list.pop_front();
    }
    if list.len() >= LOOKUPS_PER_WINDOW {
        return false;
    }
    list.push_back(Instant::now());
    true
}

fn rate_limited() -> SetError {
    SetError::new("rateLimit", "too many feeds looked up lately; try the rest later")
}

/// Refuses one more source when the person has as many as the admin allows, before anything is
/// fetched. The store checks again when it adds one.
async fn check_room(ctx: &Ctx<'_>) -> Result<(), SetError> {
    let max = ctx.jmap.store.news_config().max_sources as usize;
    if ctx.jmap.store.news_sources(ctx.account.id, None).await.map_err(SetError::from)?.len() >= max {
        return Err(SetError::new("overQuota", format!("at most {max} sources per account")));
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------
// NewsSource

fn source_json(ctx: &Ctx<'_>, source: &NewsSource) -> Map<String, Value> {
    let account = ctx.account_id();
    let Value::Object(map) = json!({
        "id": ids::news_source(source.id),
        "kind": source.kind,
        "url": source.url,
        "matcher": source.mail_rule,
        "title": source.settings.title,
        "feedTitle": source.feed_title,
        "siteUrl": source.site_url,
        "iconUrl": source.icon_url.as_deref().and_then(|url| news_picture(&account, url)),
        "notify": source.settings.notify,
        "fullText": source.settings.fulltext,
        "position": source.settings.position,
        "folder": source.settings.folder,
        "lastFetchAt": source.last_fetch_at.map(dates::format),
        "lastError": source.last_error,
        "failures": source.failures,
        "created": dates::format(source.created_at),
    }) else {
        unreachable!("object literal")
    };
    map
}

const SOURCE_DEFAULTS: &[&str] = &[
    "id",
    "kind",
    "url",
    "matcher",
    "title",
    "feedTitle",
    "siteUrl",
    "iconUrl",
    "notify",
    "fullText",
    "position",
    "folder",
    "lastFetchAt",
    "lastError",
    "failures",
    "created",
];
const SOURCE_UPDATABLE: &[&str] = &["title", "notify", "fullText", "position", "folder"];
const SOURCE_CREATABLE: &[&str] = &["kind", "url", "matcher", "title", "notify", "fullText", "position", "folder"];

pub async fn source_get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let state = ctx.state().await?;
    let properties = properties(args, "properties", SOURCE_DEFAULTS)?;
    let requested = get_ids(args)?;
    let wanted = requested.as_ref().map(|ids| ids.iter().filter_map(|id| parse(ctx, 's', id)).collect());
    let found = ctx.jmap.store.news_sources(ctx.account.id, wanted).await?;
    let mut list = Vec::new();
    let mut not_found = Vec::new();
    match requested {
        None => list.extend(found.iter().map(|source| pick(source_json(ctx, source), &properties))),
        Some(requested) => {
            for wanted in requested {
                match parse(ctx, 's', &wanted).and_then(|n| found.iter().find(|source| source.id == n)) {
                    Some(source) => list.push(pick(source_json(ctx, source), &properties)),
                    None => not_found.push(wanted),
                }
            }
        }
    }
    Ok(json!({ "accountId": ctx.account_id(), "state": state, "list": list, "notFound": not_found }))
}

/// What a source's patch (or its create) says, over `settings`.
fn apply_source(object: &Map<String, Value>, mut settings: NewsSourceSettings) -> Result<NewsSourceSettings, SetError> {
    if object.contains_key("title") {
        settings.title = text(object, "title")?;
    }
    if object.contains_key("folder") {
        settings.folder = text(object, "folder")?;
    }
    settings.notify = flag(object, "notify")?.unwrap_or(settings.notify);
    settings.fulltext = flag(object, "fullText")?.unwrap_or(settings.fulltext);
    settings.position = number(object, "position")?.unwrap_or(settings.position);
    Ok(settings)
}

/// Creates a source from whatever address was given: the server finds the feed. A page that
/// offers several is refused with `multipleFeeds` and the choice in `feeds`. Errors come as the
/// `notCreated` JSON.
async fn create_source(ctx: &Ctx<'_>, object: &Value) -> Result<i64, Value> {
    let object = object.as_object().ok_or_else(|| SetError::new("invalidProperties", "not an object").to_json())?;
    check_known(object, SOURCE_CREATABLE).map_err(|e| e.to_json())?;
    match text(object, "kind").map_err(|e| e.to_json())?.as_deref() {
        None | Some("feed") => {}
        Some("mail") => return create_mail_source(ctx, object).await.map_err(|e| e.to_json()),
        Some(_) => return Err(SetError::invalid_properties(&["kind"], "kind is feed or mail").to_json()),
    }
    let url = text(object, "url")
        .and_then(|url| url.ok_or_else(|| SetError::invalid_properties(&["url"], "url is required")))
        .map_err(|e| e.to_json())?;
    let settings = apply_source(object, NewsSourceSettings::default()).map_err(|e| e.to_json())?;
    check_room(ctx).await.map_err(|e| e.to_json())?;
    if !discovery_left(ctx) {
        return Err(rate_limited().to_json());
    }
    let mut found = uwumail_news::discover::discover_all(&fetcher(ctx), &url)
        .await
        .map_err(|err| SetError::new("feedNotFound", err.to_string()).to_json())?;
    if found.len() > 1 {
        let mut error = SetError::invalid_properties(&["url"], "the page offers several feeds; create one of `feeds`");
        error.kind = "multipleFeeds";
        let mut error = error.to_json();
        error["feeds"] = found.iter().map(found_json).collect();
        return Err(error);
    }
    let found = found.swap_remove(0);
    ctx.jmap.store.create_news_source(ctx.account.id, &found.url, settings).await.map_err(|e| refused(e).to_json())
}

/// A newsletter source: a `matcher` on the sender, its domain or the List-Id, no address.
async fn create_mail_source(ctx: &Ctx<'_>, object: &Map<String, Value>) -> Result<i64, SetError> {
    if object.contains_key("url") || object.contains_key("fullText") {
        return Err(SetError::invalid_properties(&["url"], "a mail source has no address and no full text"));
    }
    let bad = || SetError::invalid_properties(&["matcher"], "matcher is {type: sender | domain | listId, value}");
    let rule: NewsMailRule =
        serde_json::from_value(object.get("matcher").cloned().ok_or_else(bad)?).map_err(|_| bad())?;
    let rule = rule.checked().map_err(|_| bad())?;
    let settings = apply_source(object, NewsSourceSettings::default())?;
    check_room(ctx).await?;
    let id = ctx.jmap.store.create_news_mail_source(ctx.account.id, rule, settings).await.map_err(refused)?;
    sort_backlog(ctx, id).await;
    Ok(id)
}

/// Accounts whose mail already there is being sorted into a new newsletter source right now.
static SORTING: Mutex<Option<HashSet<i64>>> = Mutex::new(None);

/// The Inbox mail already there that a new newsletter source takes joins it, by the bar delivery
/// uses: an authenticated From, never Junk (docs/news.md). One run per account at a time; a source
/// made while one runs takes only new mail (security-audit-0.53.0 NB-1). A failure leaves the
/// mail where it was.
async fn sort_backlog(ctx: &Ctx<'_>, source_id: i64) {
    let account_id = ctx.account.id;
    let first = SORTING.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new).insert(account_id);
    if !first {
        return;
    }
    let store = &ctx.jmap.store;
    let hostname = ctx.jmap.smtp.hostname().to_owned();
    let result = async {
        let Some((rule, backlog)) = store.newsletter_backlog(account_id, source_id).await? else { return Ok(0) };
        // The headers are the sender's text, read off the async runtime (security review SPAM-4).
        let ids = tokio::task::spawn_blocking(move || {
            backlog
                .into_iter()
                .filter(|(record, head)| rule.takes(head) && uwumail_assist::from_authentic(record, head, &hostname))
                .map(|(record, _)| record.id)
                .collect()
        })
        .await
        .unwrap_or_default();
        store.add_newsletter_backlog(account_id, source_id, ids).await
    }
    .await;
    if let Some(running) = SORTING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        running.remove(&account_id);
    }
    if let Err(err) = result {
        tracing::warn!(account = account_id, %err, "sorting mail into a newsletter source failed");
    }
}

/// The matchers a newsletter source could have for one of the person's mails, the narrowest
/// first, to create one with NewsSource/set ("Read in News").
pub async fn suggest(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let email = args
        .get("emailId")
        .and_then(Value::as_str)
        .and_then(|id| ids::parse('e', ctx.resolve(id)?))
        .ok_or_else(|| MethodError::invalid_arguments("emailId is required"))?;
    let rules = match ctx.jmap.store.news_mail_rules_for(ctx.account.id, email).await {
        Ok(rules) => rules,
        Err(StoreError::NotFound(_)) => return Err(MethodError::new("notFound", "no such email")),
        Err(err) => return Err(err.into()),
    };
    let sources = ctx.jmap.store.news_sources(ctx.account.id, None).await?;
    let matchers: Vec<Value> = rules
        .into_iter()
        .map(|rule| {
            let existing = sources.iter().find(|source| source.mail_rule.as_ref() == Some(&rule));
            let mut matcher = json!(rule);
            matcher["sourceId"] = json!(existing.map(|source| ids::news_source(source.id)));
            matcher
        })
        .collect();
    Ok(json!({ "accountId": ctx.account_id(), "emailId": ids::email(email), "matchers": matchers }))
}

pub async fn source_set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let account_id = ctx.account.id;
    let mut response = SetResponse::default();

    if let Some(create) = args.get("create").and_then(Value::as_object) {
        let mut lookups = 0;
        for (creation_id, object) in create {
            if object.get("url").is_some() {
                lookups += 1;
                if lookups > MAX_DISCOVER_PER_SET {
                    response.not_created.insert(creation_id.clone(), rate_limited().to_json());
                    continue;
                }
            }
            match create_source(ctx, object).await {
                Ok(number) => {
                    let created = ids::news_source(number);
                    ctx.created_ids.insert(creation_id.clone(), created.clone());
                    let mut answer = json!({ "id": created });
                    if let Some(source) = store.news_sources(account_id, Some(vec![number])).await?.first() {
                        let full = source_json(ctx, source);
                        for key in ["url", "kind", "created"] {
                            answer[key] = full[key].clone();
                        }
                    }
                    response.created.insert(creation_id.clone(), answer);
                }
                Err(error) => {
                    response.not_created.insert(creation_id.clone(), error);
                }
            }
        }
    }

    if let Some(update) = args.get("update").and_then(Value::as_object) {
        for (wanted, patch) in update {
            let result: Result<(), SetError> = async {
                let number = parse(ctx, 's', wanted).ok_or_else(SetError::not_found)?;
                let patch = patch.as_object().ok_or_else(|| SetError::new("invalidPatch", "not an object"))?;
                check_known(patch, SOURCE_UPDATABLE)?;
                let source = store
                    .news_sources(account_id, Some(vec![number]))
                    .await
                    .map_err(SetError::from)?
                    .pop()
                    .ok_or_else(SetError::not_found)?;
                let settings = apply_source(patch, source.settings)?;
                store.update_news_source(account_id, number, settings).await.map_err(refused)
            }
            .await;
            match result {
                Ok(()) => {
                    response.updated.insert(wanted.clone(), Value::Null);
                }
                Err(err) => {
                    response.not_updated.insert(wanted.clone(), err.to_json());
                }
            }
        }
    }

    if let Some(destroy) = args.get("destroy").and_then(Value::as_array) {
        for wanted in destroy.iter().filter_map(Value::as_str) {
            let result = match parse(ctx, 's', wanted) {
                Some(number) => store.destroy_news_source(account_id, number).await.map_err(refused),
                None => Err(SetError::not_found()),
            };
            match result {
                Ok(()) => response.destroyed.push(wanted.to_owned()),
                Err(err) => {
                    response.not_destroyed.insert(wanted.to_owned(), err.to_json());
                }
            }
        }
    }

    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

/// The feeds behind an address, to choose from before NewsSource/set creates one.
pub async fn discover(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let url =
        args.get("url").and_then(Value::as_str).ok_or_else(|| MethodError::invalid_arguments("url is required"))?;
    if !discovery_left(ctx) {
        return Err(MethodError::new("rateLimit", "too many feeds looked up lately; try again later"));
    }
    let found = uwumail_news::discover::discover_all(&fetcher(ctx), url)
        .await
        .map_err(|err| MethodError::new("feedNotFound", err.to_string()))?;
    Ok(json!({ "accountId": ctx.account_id(), "feeds": found.iter().map(found_json).collect::<Vec<_>>() }))
}

// ------------------------------------------------------------------------------------------------
// NewsCollection

fn collection_json(collection: &NewsCollection) -> Map<String, Value> {
    let search_in = match collection.rules.search_in {
        uwumail_news::SearchIn::Title => "title",
        uwumail_news::SearchIn::TitleAndContent => "titleAndContent",
    };
    let Value::Object(map) = json!({
        "id": ids::news_collection(collection.id),
        "name": collection.name,
        "symbol": collection.symbol,
        "color": collection.color,
        "sourceIds": collection.source_ids.as_ref().map(|list| list.iter().map(|id| ids::news_source(*id)).collect::<Vec<_>>()),
        "rules": {
            "any": collection.rules.any,
            "all": collection.rules.all,
            "exclude": collection.rules.exclude,
            "searchIn": search_in,
        },
        "notify": collection.notify,
        "position": collection.position,
    }) else {
        unreachable!("object literal")
    };
    map
}

const COLLECTION_DEFAULTS: &[&str] = &["id", "name", "symbol", "color", "sourceIds", "rules", "notify", "position"];
const COLLECTION_SETTABLE: &[&str] = &["name", "symbol", "color", "sourceIds", "rules", "notify", "position"];

pub async fn collection_get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let state = ctx.state().await?;
    let properties = properties(args, "properties", COLLECTION_DEFAULTS)?;
    let all = ctx.jmap.store.news_collections(ctx.account.id).await?;
    let mut list = Vec::new();
    let mut not_found = Vec::new();
    match get_ids(args)? {
        None => list.extend(all.iter().map(|collection| pick(collection_json(collection), &properties))),
        Some(requested) => {
            for wanted in requested {
                match parse(ctx, 'c', &wanted).and_then(|n| all.iter().find(|collection| collection.id == n)) {
                    Some(collection) => list.push(pick(collection_json(collection), &properties)),
                    None => not_found.push(wanted),
                }
            }
        }
    }
    Ok(json!({ "accountId": ctx.account_id(), "state": state, "list": list, "notFound": not_found }))
}

fn words(rules: &Map<String, Value>, key: &str) -> Result<Vec<String>, SetError> {
    match rules.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(list)) => list
            .iter()
            .map(|word| word.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| SetError::invalid_properties(&["rules"], format!("rules.{key} is a list of words"))),
        Some(_) => Err(SetError::invalid_properties(&["rules"], format!("rules.{key} is a list of words"))),
    }
}

/// What a collection's patch (or its create) says, over `collection`. Source ids must be the
/// person's own sources.
fn apply_collection(
    ctx: &Ctx<'_>,
    object: &Map<String, Value>,
    sources: &[NewsSource],
    mut collection: NewsCollection,
) -> Result<NewsCollection, SetError> {
    check_known(object, COLLECTION_SETTABLE)?;
    if object.contains_key("name") {
        collection.name = text(object, "name")?.unwrap_or_default();
    }
    if object.contains_key("symbol") {
        collection.symbol = text(object, "symbol")?;
    }
    if object.contains_key("color") {
        collection.color = text(object, "color")?;
    }
    match object.get("sourceIds") {
        None => {}
        Some(Value::Null) => collection.source_ids = None,
        Some(Value::Array(list)) => {
            let bad = || SetError::invalid_properties(&["sourceIds"], "sourceIds is null or a list of your sources");
            let mut ids = Vec::with_capacity(list.len());
            for id in list {
                let id = id.as_str().and_then(|id| parse(ctx, 's', id)).ok_or_else(bad)?;
                if !sources.iter().any(|source| source.id == id) {
                    return Err(bad());
                }
                ids.push(id);
            }
            collection.source_ids = Some(ids);
        }
        Some(_) => return Err(SetError::invalid_properties(&["sourceIds"], "sourceIds is null or a list")),
    }
    if let Some(rules) = object.get("rules") {
        let rules = rules.as_object().ok_or_else(|| SetError::invalid_properties(&["rules"], "rules is an object"))?;
        if let Some(key) = rules.keys().find(|key| !matches!(key.as_str(), "any" | "all" | "exclude" | "searchIn")) {
            return Err(SetError::invalid_properties(&["rules"], format!("rules have no {key}")));
        }
        collection.rules = uwumail_news::Rules {
            any: words(rules, "any")?,
            all: words(rules, "all")?,
            exclude: words(rules, "exclude")?,
            search_in: match rules.get("searchIn").and_then(Value::as_str) {
                None | Some("title") => uwumail_news::SearchIn::Title,
                Some("titleAndContent") => uwumail_news::SearchIn::TitleAndContent,
                Some(_) => {
                    return Err(SetError::invalid_properties(&["rules"], "searchIn is title or titleAndContent"));
                }
            },
        };
    }
    collection.notify = flag(object, "notify")?.unwrap_or(collection.notify);
    collection.position = number(object, "position")?.unwrap_or(collection.position);
    Ok(collection)
}

pub async fn collection_set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let account_id = ctx.account.id;
    let sources = store.news_sources(account_id, None).await?;
    let mut response = SetResponse::default();

    if let Some(create) = args.get("create").and_then(Value::as_object) {
        for (creation_id, object) in create {
            let result: Result<i64, SetError> = async {
                let object = object.as_object().ok_or_else(|| SetError::new("invalidProperties", "not an object"))?;
                if !object.contains_key("name") {
                    return Err(SetError::invalid_properties(&["name"], "name is required"));
                }
                let collection = apply_collection(ctx, object, &sources, NewsCollection::default())?;
                store.create_news_collection(account_id, collection).await.map_err(refused)
            }
            .await;
            match result {
                Ok(number) => {
                    let created = ids::news_collection(number);
                    ctx.created_ids.insert(creation_id.clone(), created.clone());
                    response.created.insert(creation_id.clone(), json!({ "id": created }));
                }
                Err(err) => {
                    response.not_created.insert(creation_id.clone(), err.to_json());
                }
            }
        }
    }

    if let Some(update) = args.get("update").and_then(Value::as_object) {
        let all = store.news_collections(account_id).await?;
        for (wanted, patch) in update {
            let result: Result<(), SetError> = async {
                let number = parse(ctx, 'c', wanted).ok_or_else(SetError::not_found)?;
                let patch = patch.as_object().ok_or_else(|| SetError::new("invalidPatch", "not an object"))?;
                let current = all.iter().find(|c| c.id == number).cloned().ok_or_else(SetError::not_found)?;
                let collection = apply_collection(ctx, patch, &sources, current)?;
                store.update_news_collection(account_id, collection).await.map_err(refused)
            }
            .await;
            match result {
                Ok(()) => {
                    response.updated.insert(wanted.clone(), Value::Null);
                }
                Err(err) => {
                    response.not_updated.insert(wanted.clone(), err.to_json());
                }
            }
        }
    }

    if let Some(destroy) = args.get("destroy").and_then(Value::as_array) {
        for wanted in destroy.iter().filter_map(Value::as_str) {
            let result = match parse(ctx, 'c', wanted) {
                Some(number) => store.destroy_news_collection(account_id, number).await.map_err(refused),
                None => Err(SetError::not_found()),
            };
            match result {
                Ok(()) => response.destroyed.push(wanted.to_owned()),
                Err(err) => {
                    response.not_destroyed.insert(wanted.to_owned(), err.to_json());
                }
            }
        }
    }

    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

// ------------------------------------------------------------------------------------------------
// NewsItem

/// Every property but the HTML, which is cleaned for each item that asks for it.
const ITEM_DEFAULTS: &[&str] = &[
    "id",
    "sourceId",
    "emailId",
    "title",
    "link",
    "author",
    "publishedAt",
    "receivedAt",
    "summary",
    "imageUrl",
    "hasFullText",
    "isRead",
    "isStarred",
    "starredAt",
];

fn item_json(ctx: &Ctx<'_>, item: &NewsItem, properties: &[String]) -> Value {
    let account = ctx.account_id();
    let mut map = Map::new();
    for property in properties {
        let value = match property.as_str() {
            "id" => json!(ids::news_item(item.id)),
            "sourceId" => json!(ids::news_source(item.source_id)),
            "emailId" => json!(item.email_id.map(ids::email)),
            "title" => json!(item.title),
            "link" => json!(item.link),
            "author" => json!(item.author),
            "publishedAt" => json!(item.published_at.map(dates::format)),
            "receivedAt" => json!(dates::format(item.created_at)),
            "summary" => json!(item.summary),
            "imageUrl" => json!(item.image_url.as_deref().and_then(|url| news_picture(&account, url))),
            "hasFullText" => json!(item.fulltext.is_some()),
            "isRead" => json!(item.read),
            "isStarred" => json!(item.starred_at.is_some()),
            "starredAt" => json!(item.starred_at.map(dates::format)),
            "contentHtml" => json!(sanitize_news(&item.content, &account).unwrap_or_default()),
            "fullTextHtml" => json!(item.fulltext.as_deref().and_then(|html| sanitize_news(html, &account))),
            _ => continue,
        };
        map.insert(property.clone(), value);
    }
    Value::Object(map)
}

/// Items NewsItem/get returns with their bodies in one call.
const MAX_ITEMS_WITH_CONTENT: usize = 20;

pub async fn item_get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let state = ctx.state().await?;
    let properties = properties(args, "properties", ITEM_DEFAULTS)?;
    // All of someone's items may be tens of thousands: ids come from NewsItem/query.
    let requested = get_ids(args)?.ok_or_else(|| MethodError::kind("requestTooLarge"))?;
    // Each body may be 256 KiB twice over: the reader asks for one item at a time.
    if requested.len() > MAX_ITEMS_WITH_CONTENT && properties.iter().any(|p| p == "contentHtml" || p == "fullTextHtml")
    {
        return Err(MethodError::new(
            "requestTooLarge",
            format!("contentHtml and fullTextHtml for at most {MAX_ITEMS_WITH_CONTENT} items per call"),
        ));
    }
    let wanted = requested.iter().filter_map(|id| parse(ctx, 'i', id)).collect();
    let found = ctx.jmap.store.news_items(ctx.account.id, wanted).await?;
    let mut list = Vec::new();
    let mut not_found = Vec::new();
    for wanted in requested {
        match parse(ctx, 'i', &wanted).and_then(|n| found.iter().find(|item| item.id == n)) {
            Some(item) => list.push(item_json(ctx, item, &properties)),
            None => not_found.push(wanted),
        }
    }
    Ok(json!({ "accountId": ctx.account_id(), "state": state, "list": list, "notFound": not_found }))
}

/// A NewsItem filter: one object of conditions, all of which must hold.
fn item_filter(ctx: &Ctx<'_>, filter: Option<&Value>) -> MethodResult<NewsItemFilter> {
    let mut out = NewsItemFilter::default();
    let Some(filter) = filter.filter(|filter| !filter.is_null()) else { return Ok(out) };
    let unsupported = |what: &str| MethodError::new("unsupportedFilter", what.to_owned());
    let filter = filter.as_object().ok_or_else(|| unsupported("a filter is an object"))?;
    for (key, value) in filter {
        let id = |kind: char| value.as_str().and_then(|id| parse(ctx, kind, id));
        let yes = || value.as_bool().ok_or_else(|| unsupported(&format!("{key} is true or false")));
        match key.as_str() {
            // An id that is not the person's finds nothing, like any other.
            "sourceId" => out.source_id = Some(id('s').unwrap_or(0)),
            "collectionId" => out.collection_id = Some(id('c').unwrap_or(0)),
            "isUnread" => out.read = Some(!yes()?),
            "isStarred" => out.starred = Some(yes()?),
            "text" => out.text = Some(value.as_str().ok_or_else(|| unsupported("text is a string"))?.to_owned()),
            "before" => {
                out.until = Some(value.as_str().and_then(dates::parse).ok_or_else(|| unsupported("before is a date"))?)
            }
            other => return Err(unsupported(&format!("{other} is not a NewsItem filter (operators neither)"))),
        }
    }
    Ok(out)
}

/// The store's answer to a query, with an unknown collection as no items.
async fn query_ids(ctx: &Ctx<'_>, filter: NewsItemFilter) -> MethodResult<Vec<i64>> {
    match ctx.jmap.store.query_news_items(ctx.account.id, filter).await {
        Ok(ids) => Ok(ids),
        Err(StoreError::NotFound(_)) => Ok(Vec::new()),
        Err(err) => Err(err.into()),
    }
}

pub async fn item_query(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_filter_size(args.get("filter"))?;
    let sort = args.get("sort").and_then(Value::as_array).cloned().unwrap_or_default();
    check_sort_size(&sort)?;
    let mut ascending = false;
    for comparator in &sort {
        if comparator.get("property").and_then(Value::as_str) != Some("publishedAt") {
            return Err(MethodError::new("unsupportedSort", "items are sorted by publishedAt"));
        }
        ascending = comparator.get("isAscending").and_then(Value::as_bool).unwrap_or(true);
    }
    let filter = item_filter(ctx, args.get("filter"))?;
    let state = ctx.state().await?;
    let mut found = query_ids(ctx, filter).await?;
    if ascending {
        found.reverse();
    }
    let ids = found.into_iter().map(ids::news_item).collect();
    query_response(ctx, args, state, ids, MAX_OBJECTS_IN_GET)
}

/// Only `isRead` and `isStarred` change; items come and go with their feeds.
pub async fn item_set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let mut response = SetResponse::default();
    if let Some(create) = args.get("create").and_then(Value::as_object) {
        for creation_id in create.keys() {
            let err = SetError::new("forbidden", "items come from their feeds");
            response.not_created.insert(creation_id.clone(), err.to_json());
        }
    }
    if let Some(update) = args.get("update").and_then(Value::as_object) {
        for (wanted, patch) in update {
            let result: Result<(), SetError> = async {
                let number = parse(ctx, 'i', wanted).ok_or_else(SetError::not_found)?;
                let patch = patch.as_object().ok_or_else(|| SetError::new("invalidPatch", "not an object"))?;
                check_known(patch, &["isRead", "isStarred"])?;
                let (read, starred) = (flag(patch, "isRead")?, flag(patch, "isStarred")?);
                ctx.jmap.store.set_news_item_state(ctx.account.id, number, read, starred).await.map_err(refused)
            }
            .await;
            match result {
                Ok(()) => {
                    response.updated.insert(wanted.clone(), Value::Null);
                }
                Err(err) => {
                    response.not_updated.insert(wanted.clone(), err.to_json());
                }
            }
        }
    }
    if let Some(destroy) = args.get("destroy").and_then(Value::as_array) {
        for wanted in destroy.iter().filter_map(Value::as_str) {
            let err = SetError::new("forbidden", "items go with their feeds or the cleanup");
            response.not_destroyed.insert(wanted.to_owned(), err.to_json());
        }
    }
    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

/// Marks everything unread of a source, a collection or all as read, up to `before` when given.
/// Answers the items it marked, so a client can undo it with NewsItem/set.
pub async fn mark_all_read(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let old_state = ctx.state().await?;
    let mut conditions = Map::new();
    for key in ["sourceId", "collectionId", "before"] {
        if let Some(value) = args.get(key).filter(|value| !value.is_null()) {
            conditions.insert(key.into(), value.clone());
        }
    }
    let filter = item_filter(ctx, Some(&Value::Object(conditions)))
        .map_err(|err| MethodError::invalid_arguments(err.to_json()["description"].as_str().unwrap_or_default()))?;
    let marked = match ctx.jmap.store.mark_news_read(ctx.account.id, filter).await {
        Ok(marked) => marked,
        Err(StoreError::NotFound(_)) => Vec::new(),
        Err(err) => return Err(err.into()),
    };
    let new_state = ctx.state().await?;
    Ok(json!({
        "accountId": ctx.account_id(),
        "oldState": old_state,
        "newState": new_state,
        "markedIds": marked.into_iter().map(ids::news_item).collect::<Vec<_>>(),
    }))
}

// ------------------------------------------------------------------------------------------------
// NewsOpml

/// Subscribes to every feed of an uploaded OPML file, with its folders. Nothing is fetched now:
/// the scheduler asks for each feed at its next turn, and a feed that fails shows its error.
pub async fn opml_import(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let blob_id = args
        .get("blobId")
        .and_then(Value::as_str)
        .ok_or_else(|| MethodError::invalid_arguments("blobId is required"))?;
    let bytes = super::email::read_blob(ctx, blob_id).await.ok_or_else(|| MethodError::kind("blobNotFound"))?;
    if bytes.len() > MAX_OPML_BYTES {
        return Err(MethodError::new("tooLarge", format!("an OPML file may have at most {MAX_OPML_BYTES} bytes")));
    }
    let opml = tokio::task::spawn_blocking(move || uwumail_news::opml::read(&bytes))
        .await
        .map_err(|err| MethodError::server_fail(err.to_string()))?
        .map_err(|err| MethodError::invalid_arguments(err.to_string()))?;
    let store = &ctx.jmap.store;
    let mut position = store.news_sources(ctx.account.id, None).await?.len() as i64;
    // Every store call is a write: at most one per free place, and none once the account is full.
    let mut room = (i64::from(store.news_config().max_sources) - position).max(0);
    let mut seen = HashSet::new();
    let mut outlines: Vec<(Option<String>, uwumail_news::opml::Outline)> =
        opml.feeds.into_iter().map(|outline| (None, outline)).collect();
    for (folder, feeds) in opml.folders {
        outlines.extend(feeds.into_iter().map(|outline| (Some(folder.clone()), outline)));
    }
    let mut created = Vec::new();
    let mut not_created = Map::new();
    for (folder, outline) in outlines {
        let result = match uwumail_news::discover::normalise(&outline.xml_url) {
            Err(err) => Err(SetError::invalid_properties(&["url"], err.to_string())),
            Ok(url) if !seen.insert(url.clone()) => continue,
            Ok(_) if room <= 0 => Err(SetError::new("overQuota", "the account has as many sources as it may")),
            Ok(url) => {
                let settings = NewsSourceSettings {
                    title: Some(outline.title.clone()).filter(|title| !title.trim().is_empty()),
                    folder,
                    position,
                    ..Default::default()
                };
                store.create_news_source(ctx.account.id, &url, settings).await.map_err(refused)
            }
        };
        match result {
            Ok(id) => {
                position += 1;
                room -= 1;
                created.push(ids::news_source(id));
            }
            Err(err) => {
                if err.kind == "overQuota" {
                    room = 0;
                }
                not_created.insert(outline.xml_url.clone(), err.to_json());
            }
        }
    }
    Ok(json!({ "accountId": ctx.account_id(), "created": created, "notCreated": not_created }))
}

/// The person's feeds as an OPML file, with their folders, as a blob to download.
pub async fn opml_export(ctx: &Ctx<'_>, _args: &Value) -> MethodResult<Value> {
    let sources = ctx.jmap.store.news_sources(ctx.account.id, None).await?;
    let mut opml = uwumail_news::opml::Opml::default();
    for source in sources {
        let Some(xml_url) = source.url else { continue };
        let outline = uwumail_news::opml::Outline {
            title: source.settings.title.or(source.feed_title).unwrap_or_else(|| xml_url.clone()),
            xml_url,
            html_url: source.site_url,
        };
        match source.settings.folder {
            None => opml.feeds.push(outline),
            Some(folder) => match opml.folders.iter_mut().find(|(name, _)| *name == folder) {
                Some((_, feeds)) => feeds.push(outline),
                None => opml.folders.push((folder, vec![outline])),
            },
        }
    }
    let bytes = uwumail_news::opml::write(&opml).into_bytes();
    let hash = ctx.jmap.store.upload(ctx.account.id, &bytes, "text/x-opml").await?;
    Ok(json!({ "accountId": ctx.account_id(), "blobId": ids::blob(&hash), "type": "text/x-opml", "size": bytes.len() }))
}
