//! The spam filter for server admins (`urn:uwumail:jmap:spamadmin`, docs/jmap-spam-admin.md): the
//! server's and the domains' rules, what the rule check finds over everything, and the settings of the
//! portal's Spamfilter → Einstellungen tab. The same store calls, checks and change log as the portal.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use serde_json::{Map, Value, json};
use uwumail_smtp::rule_check::{self, Finding};
use uwumail_store::{
    AuditEntry, BulkAction, ListOwner, NewRule, Role, Rule, RuleChange, RuleList, RuleQuery, RuleScope, RuleSort,
    RuleType, ScopeFilter, SenderKind, SenderList, StoreError,
};

use super::{Ctx, SetResponse, check_set_size, get_ids, if_in_state, pick, properties, query_response, unix_now};
use crate::error::{MethodError, MethodResult, SetError};
use crate::ids;

const DEFAULTS: &[&str] = &[
    "id",
    "type",
    "list",
    "kind",
    "value",
    "note",
    "points",
    "scope",
    "expiresAt",
    "hits",
    "lastHitAt",
    "createdAt",
    "createdBy",
];
/// Ids one `SpamRule/query` returns at most.
const QUERY_MAX: usize = 1000;
/// The one SpamSettings object.
const SINGLETON: &str = "singleton";

/// Only admins, in their own account, logged in fully: an app password never changes the server.
pub fn check_admin(ctx: &Ctx<'_>) -> MethodResult<()> {
    if ctx.account.role != Role::Admin || ctx.shared.is_some() {
        return Err(MethodError::new("forbidden", "only server admins look after the spam filter"));
    }
    if !ctx.credential.as_deref().is_some_and(crate::auth::is_full_login) {
        return Err(MethodError::new("forbidden", "the spam filter needs a full login, not an app password"));
    }
    Ok(())
}

/// Senders keep the ids of `SenderList`; words get their own letter.
pub fn rule_id(rule_type: RuleType, id: i64) -> String {
    match rule_type {
        RuleType::Sender => ids::sender(id),
        RuleType::Word => format!("o{id}"),
    }
}

fn parse_rule_id(ctx: &Ctx<'_>, id: &str) -> Option<(RuleType, i64)> {
    ctx.parse_id('l', id)
        .map(|id| (RuleType::Sender, id))
        .or_else(|| ctx.parse_id('o', id).map(|id| (RuleType::Word, id)))
}

/// A finding with JMAP ids and scopes written as `server`, `domain:<name>` or `account:<login>`.
pub fn finding_json(finding: &Finding) -> Value {
    let other = &finding.other;
    json!({
        "kind": finding.kind,
        "id": (finding.id != 0).then(|| rule_id(finding.rule_type, finding.id)),
        "other": {
            "id": other.id.map(|id| rule_id(other.rule_type, id)),
            "type": other.rule_type,
            "list": other.list,
            "kind": other.kind,
            "value": other.value,
            "scope": other.scope.key(),
        },
        "full": finding.full,
        "wins": finding.wins,
    })
}

fn rule_json(rule: &Rule) -> Map<String, Value> {
    let Value::Object(map) = json!({
        "id": rule_id(rule.rule_type, rule.id),
        "type": rule.rule_type,
        "list": rule.list,
        "kind": rule.kind,
        "value": rule.value,
        "note": rule.note,
        "points": rule.points,
        "scope": rule.scope.key(),
        "expiresAt": rule.expires_at,
        "hits": rule.hits,
        "lastHitAt": rule.last_hit_at,
        "createdAt": rule.created_at,
        "createdBy": rule.created_by,
    }) else {
        unreachable!("object literal")
    };
    map
}

async fn admin_rules(ctx: &Ctx<'_>, query: RuleQuery) -> MethodResult<Vec<Rule>> {
    let query = RuleQuery { owner: Some(ListOwner::Admin), ..query };
    Ok(ctx.jmap.store.all_rules(query).await?)
}

/// The rules have no change log; the state is a fingerprint of all of them.
async fn state(ctx: &Ctx<'_>) -> MethodResult<String> {
    let rules = admin_rules(ctx, RuleQuery { scope: ScopeFilter::ServerAndDomains, ..RuleQuery::default() }).await?;
    let mut hasher = DefaultHasher::new();
    for rule in &rules {
        (rule.id, rule.rule_type == RuleType::Word, &rule.value, &rule.note, rule.list == RuleList::Block)
            .hash(&mut hasher);
        (rule.points.map(f32::to_bits), rule.expires_at, rule.scope.key()).hash(&mut hasher);
    }
    Ok(format!("{:016x}", hasher.finish()))
}

/// `server` or `domain:<name>`; people's own lists stay theirs.
async fn parse_scope(ctx: &Ctx<'_>, text: Option<&str>) -> Result<RuleScope, SetError> {
    let text = text.unwrap_or("server").trim();
    if text == "server" {
        return Ok(RuleScope::Server);
    }
    if let Some(name) = text.strip_prefix("domain:")
        && let Some(domain) = ctx.jmap.store.domain(name).await.map_err(SetError::from)?
    {
        return Ok(RuleScope::Domain { id: domain.id, name: domain.name });
    }
    Err(SetError::invalid_properties(&["scope"], "scope is server or domain:<one of this server's domains>"))
}

fn parse<T: serde::de::DeserializeOwned>(
    object: &Map<String, Value>,
    property: &'static str,
) -> Result<Option<T>, SetError> {
    match object.get(property) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|_| SetError::invalid_properties(&[property], format!("{property} has an unknown value"))),
    }
}

/// `null` sets none, a missing property leaves it.
fn parse_nullable<T: serde::de::DeserializeOwned>(
    object: &Map<String, Value>,
    property: &'static str,
) -> Result<Option<Option<T>>, SetError> {
    match object.get(property) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(_) => parse(object, property).map(Some),
    }
}

fn future(expires_at: Option<i64>) -> Result<(), SetError> {
    match expires_at {
        Some(at) if at <= unix_now() => Err(SetError::new("ruleInvalid", "the end date has to be in the future")),
        _ => Ok(()),
    }
}

async fn audit(ctx: &Ctx<'_>, action: &str, target: &str, details: Value) {
    let entry = AuditEntry {
        actor_id: Some(ctx.account.id),
        actor: ctx.account.login.clone(),
        action: action.into(),
        target: target.into(),
        details,
        ip: ctx.client_ip.map(|ip| ip.to_string()).unwrap_or_default(),
    };
    if let Err(err) = ctx.jmap.store.record_audit(entry).await {
        tracing::error!(%err, "writing the change log failed");
    }
}

/// The parts of a new rule, as `SpamRule/set` and `SpamRule/check` take them.
struct Draft {
    rule_type: RuleType,
    list: SenderList,
    kind: Option<SenderKind>,
    value: String,
    note: String,
    points: Option<f32>,
    scope: RuleScope,
    expires_at: Option<i64>,
}

async fn draft(ctx: &Ctx<'_>, object: &Value) -> Result<Draft, SetError> {
    let object = object.as_object().ok_or_else(|| SetError::new("invalidProperties", "not an object"))?;
    let rule_type = parse(object, "type")?.unwrap_or(RuleType::Sender);
    let value = object
        .get("value")
        .and_then(Value::as_str)
        .ok_or_else(|| SetError::invalid_properties(&["value"], "value is required"))?;
    let expires_at = parse(object, "expiresAt")?;
    future(expires_at)?;
    Ok(Draft {
        rule_type,
        list: parse(object, "list")?.unwrap_or(SenderList::Block),
        kind: parse(object, "kind")?,
        value: value.to_owned(),
        note: object.get("note").and_then(Value::as_str).unwrap_or_default().to_owned(),
        points: parse(object, "points")?,
        scope: parse_scope(ctx, object.get("scope").and_then(Value::as_str)).await?,
        expires_at,
    })
}

pub async fn get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let properties = properties(args, "properties", DEFAULTS)?;
    let state = state(ctx).await?;
    let mut list = Vec::new();
    let mut not_found = Vec::new();
    let Some(requested) = get_ids(args)? else {
        return Err(MethodError::new("requestTooLarge", "ask for ids; SpamRule/query finds them"));
    };
    for id in requested {
        let rule = match parse_rule_id(ctx, &id) {
            Some((rule_type, number)) => ctx.jmap.store.rule(rule_type, number).await?,
            None => None,
        };
        match rule.filter(|rule| !matches!(rule.scope, RuleScope::Account { .. })) {
            Some(rule) => list.push(pick(rule_json(&rule), &properties)),
            None => not_found.push(id),
        }
    }
    Ok(json!({ "accountId": ctx.account_id(), "state": state, "list": list, "notFound": not_found }))
}

/// Filter: `scope` (`server`, `domains` or `domain:<name>`), `list`, `kind`, `text` and `hasFinding`.
pub async fn query(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let filter = args.get("filter").cloned().unwrap_or(Value::Null);
    let strings = |name: &str| -> Vec<String> {
        filter
            .get(name)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    };
    let scope = match filter.get("scope").and_then(Value::as_str) {
        None | Some("all") => ScopeFilter::ServerAndDomains,
        Some("server") => ScopeFilter::Server,
        Some("domains") => ScopeFilter::Domains,
        Some(other) => match parse_scope(ctx, Some(other)).await {
            Ok(scope) => ScopeFilter::One(scope.scope()),
            Err(_) => return Err(MethodError::new("unsupportedFilter", format!("unknown scope {other}"))),
        },
    };
    let lists = strings("list")
        .iter()
        .map(|list| serde_json::from_value(json!(list)))
        .collect::<Result<Vec<RuleList>, _>>()
        .map_err(|_| MethodError::new("unsupportedFilter", "list is allow, block or points"))?;
    let (sort, descending) = match args.get("sort").and_then(Value::as_array).and_then(|sort| sort.first()) {
        None => (RuleSort::Value, false),
        Some(comparator) => {
            let sort = match comparator.get("property").and_then(Value::as_str) {
                Some("value") => RuleSort::Value,
                Some("createdAt") => RuleSort::Created,
                Some("hits") => RuleSort::Hits,
                Some("lastHitAt") => RuleSort::LastHit,
                Some("expiresAt") => RuleSort::Expires,
                _ => return Err(MethodError::kind("unsupportedSort")),
            };
            (sort, !comparator.get("isAscending").and_then(Value::as_bool).unwrap_or(true))
        }
    };
    let mut query = RuleQuery {
        scope,
        search: filter.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
        lists,
        kinds: strings("kind"),
        sort,
        descending,
        ..RuleQuery::default()
    };
    if let Some(wanted) = filter.get("hasFinding").and_then(Value::as_bool) {
        let rules = rule_check::rules_for(&ctx.jmap.store, ListOwner::Admin, "").await?;
        let found = rule_check::findings(&rules, unix_now());
        let hinted: Vec<(RuleType, i64)> = found.iter().map(|finding| (finding.rule_type, finding.id)).collect();
        if wanted {
            query.only = Some(hinted);
        } else {
            let rules = admin_rules(ctx, query).await?;
            let ids = rules
                .iter()
                .filter(|rule| !hinted.contains(&(rule.rule_type, rule.id)))
                .map(|rule| rule_id(rule.rule_type, rule.id))
                .collect();
            return query_response(ctx, args, state(ctx).await?, ids, QUERY_MAX);
        }
    }
    let ids = admin_rules(ctx, query).await?.iter().map(|rule| rule_id(rule.rule_type, rule.id)).collect();
    query_response(ctx, args, state(ctx).await?, ids, QUERY_MAX)
}

/// A rule an admin may change here: the server's or a domain's.
async fn admin_rule(ctx: &Ctx<'_>, id: &str) -> Result<Rule, SetError> {
    let (rule_type, number) = parse_rule_id(ctx, id).ok_or_else(SetError::not_found)?;
    let rule = ctx.jmap.store.rule(rule_type, number).await.map_err(SetError::from)?;
    rule.filter(|rule| !matches!(rule.scope, RuleScope::Account { .. })).ok_or_else(SetError::not_found)
}

pub async fn set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = state(ctx).await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let mut response = SetResponse::default();

    if let Some(create) = args.get("create").and_then(Value::as_object) {
        for (creation_id, object) in create {
            let result: Result<Rule, SetError> = async {
                let draft = draft(ctx, object).await?;
                let new = NewRule {
                    rule_type: draft.rule_type,
                    scope: draft.scope.scope(),
                    list: draft.list,
                    kind: draft.kind,
                    value: draft.value,
                    note: draft.note,
                    points: draft.points,
                    expires_at: draft.expires_at,
                    created_by: ctx.account.login.clone(),
                };
                Ok(store.add_rule(new).await?)
            }
            .await;
            match result {
                Ok(rule) => {
                    let details = json!({ "type": rule.rule_type, "list": rule.list, "kind": rule.kind, "scope": rule.scope.key() });
                    audit(ctx, "spam.ruleAdd", &rule.value, details).await;
                    let id = rule_id(rule.rule_type, rule.id);
                    ctx.created_ids.insert(creation_id.clone(), id.clone());
                    let created =
                        json!({ "id": id, "kind": rule.kind, "value": rule.value, "createdAt": rule.created_at });
                    response.created.insert(creation_id.clone(), created);
                }
                Err(err) => {
                    response.not_created.insert(creation_id.clone(), err.to_json());
                }
            }
        }
    }

    if let Some(update) = args.get("update").and_then(Value::as_object) {
        for (id, patch) in update {
            let result: Result<Rule, SetError> = async {
                let rule = admin_rule(ctx, id).await?;
                let patch = patch.as_object().ok_or_else(|| SetError::new("invalidProperties", "not an object"))?;
                let expires_at = parse_nullable(patch, "expiresAt")?;
                future(expires_at.flatten())?;
                let scope = match patch.get("scope") {
                    Some(scope) => Some(parse_scope(ctx, scope.as_str()).await?.scope()),
                    None => None,
                };
                let change = RuleChange {
                    value: parse(patch, "value")?,
                    list: parse(patch, "list")?,
                    kind: parse(patch, "kind")?,
                    note: parse(patch, "note")?,
                    points: parse_nullable(patch, "points")?,
                    expires_at,
                    scope,
                };
                Ok(store.change_rule(ListOwner::Admin, rule.rule_type, rule.id, change).await?)
            }
            .await;
            match result {
                Ok(rule) => {
                    let details = json!({ "type": rule.rule_type, "list": rule.list, "scope": rule.scope.key() });
                    audit(ctx, "spam.ruleChange", &rule.value, details).await;
                    response.updated.insert(id.clone(), Value::Null);
                }
                Err(err) => {
                    response.not_updated.insert(id.clone(), err.to_json());
                }
            }
        }
    }

    if let Some(destroy) = args.get("destroy").and_then(Value::as_array) {
        let mut items = Vec::new();
        for id in destroy.iter().filter_map(Value::as_str) {
            match admin_rule(ctx, id).await {
                Ok(rule) => items.push((id.to_owned(), rule)),
                Err(err) => {
                    response.not_destroyed.insert(id.to_owned(), err.to_json());
                }
            }
        }
        if !items.is_empty() {
            let pairs = items.iter().map(|(_, rule)| (rule.rule_type, rule.id)).collect();
            let report = store.bulk_rules(ListOwner::Admin, pairs, BulkAction::Delete).await?;
            audit(ctx, "spam.ruleBulk", "delete", json!({ "rules": items.len(), "changed": report.changed })).await;
            response.destroyed.extend(items.into_iter().map(|(id, _)| id));
        }
    }

    let new_state = state(ctx).await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

/// Everything the rule check finds over all scopes, people's lists included.
pub async fn findings(ctx: &Ctx<'_>, _args: &Value) -> MethodResult<Value> {
    let rules = rule_check::rules_for(&ctx.jmap.store, ListOwner::Admin, "").await?;
    let found: Vec<Value> = rule_check::findings(&rules, unix_now()).iter().map(finding_json).collect();
    Ok(json!({ "accountId": ctx.account_id(), "findings": found }))
}

/// What the rule check would say about a rule before it is created or changed.
pub async fn check(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let rule = args.get("rule").ok_or_else(|| MethodError::invalid_arguments("rule is required"))?;
    let draft =
        draft(ctx, rule).await.map_err(|err| MethodError::invalid_arguments(err.description.unwrap_or_default()))?;
    let list = if draft.list == SenderList::Allow { RuleList::Allow } else { RuleList::Block };
    let candidate =
        rule_check::candidate(draft.rule_type, list, draft.kind, &draft.value, draft.scope, draft.expires_at)
            .map_err(invalid)?;
    let except = args.get("except").and_then(Value::as_str).and_then(|id| parse_rule_id(ctx, id));
    let rules = rule_check::rules_for(&ctx.jmap.store, ListOwner::Admin, "").await?;
    let found: Vec<Value> = rule_check::check_for(&rules, ListOwner::Admin, &candidate, except, unix_now())
        .iter()
        .map(finding_json)
        .collect();
    Ok(json!({
        "accountId": ctx.account_id(),
        "kind": candidate.kind,
        "value": candidate.value,
        "findings": found,
    }))
}

/// A value the rules refuse, as the arguments' fault.
pub fn invalid(err: StoreError) -> MethodError {
    match err {
        StoreError::Rule { message, .. } | StoreError::Invalid(message) => MethodError::invalid_arguments(message),
        other => other.into(),
    }
}

fn settings_access(ctx: &Ctx<'_>) -> MethodResult<std::sync::Arc<dyn crate::SpamSettingsAccess>> {
    ctx.jmap
        .spam_settings
        .clone()
        .ok_or_else(|| MethodError::new("accountNotSupportedByMethod", "this server has no settings to change"))
}

/// The settings of Spamfilter → Einstellungen as one object, `singleton`; `locked` names those the
/// config file holds, `specs` what each takes.
pub async fn settings_get(ctx: &Ctx<'_>, _args: &Value) -> MethodResult<Value> {
    let view = settings_access(ctx)?.view().await.map_err(|err| MethodError::new("serverFail", err))?;
    let mut object = view.get("values").and_then(Value::as_object).cloned().unwrap_or_default();
    object.insert("id".into(), json!(SINGLETON));
    Ok(json!({
        "accountId": ctx.account_id(),
        "state": settings_state(&object),
        "list": [object],
        "notFound": [],
        "locked": view["locked"],
        "specs": view["specs"],
    }))
}

fn settings_state(object: &Map<String, Value>) -> String {
    let mut hasher = DefaultHasher::new();
    Value::Object(object.clone()).to_string().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Changes them the way the portal does: checked, applied, saved and written to the change log.
pub async fn settings_set(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let access = settings_access(ctx)?;
    let state = |view: &Value| {
        let mut object = view.get("values").and_then(Value::as_object).cloned().unwrap_or_default();
        object.insert("id".into(), json!(SINGLETON));
        settings_state(&object)
    };
    let old_state = state(&access.view().await.map_err(|err| MethodError::new("serverFail", err))?);
    if_in_state(args, &old_state)?;
    let mut response = SetResponse::default();
    for id in args.get("create").and_then(Value::as_object).into_iter().flat_map(Map::keys) {
        response
            .not_created
            .insert(id.clone(), SetError::new("singleton", "there is one SpamSettings object").to_json());
    }
    for id in args.get("destroy").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        response
            .not_destroyed
            .insert(id.to_owned(), SetError::new("singleton", "there is one SpamSettings object").to_json());
    }
    for (id, patch) in args.get("update").and_then(Value::as_object).into_iter().flatten() {
        let result = match (id.as_str(), patch.as_object()) {
            (SINGLETON, Some(changes)) => {
                let ip = ctx.client_ip.map(|ip| ip.to_string()).unwrap_or_default();
                access
                    .change(ctx.account.clone(), ip, changes.clone())
                    .await
                    .map_err(|(code, message)| SetError::new(code, message))
            }
            (SINGLETON, None) => Err(SetError::new("invalidProperties", "not an object")),
            _ => Err(SetError::not_found()),
        };
        match result {
            Ok(()) => {
                response.updated.insert(id.clone(), Value::Null);
            }
            Err(err) => {
                response.not_updated.insert(id.clone(), err.to_json());
            }
        }
    }
    let new_state = state(&access.view().await.map_err(|err| MethodError::new("serverFail", err))?);
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}
