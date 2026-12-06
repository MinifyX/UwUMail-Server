//! ContactEntry (§5): notes, relationships, pets, life events, activities, reminders, tasks,
//! gifts and debts of one account. Kind-specific properties live in `data` under their JMAP
//! names, together with `title` and `text`; `date`, the links, the pair and the calendar event
//! are columns.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use super::calendar::sync_entry;
use super::cards::refresh;
use super::{
    ENTRY_TYPE, MAX_CONTACTS_PER_ACTIVITY, MAX_ENTRIES, MAX_ENTRIES_PER_CARD, bad, card_id, entry_id, forbidden,
    over_quota, parse_date, parse_id, text, utc_date, visible_card,
};
use crate::dav::ChangeLog;
use crate::{Result, StoreError};

pub const KINDS: [&str; 9] =
    ["note", "relationship", "pet", "lifeEvent", "activity", "reminder", "task", "gift", "debt"];
const COMMON: [&str; 8] = ["id", "kind", "contactIds", "title", "text", "date", "createdAt", "updatedAt"];
const SERVER: [&str; 7] = ["id", "createdAt", "updatedAt", "pairId", "calendarEventId", "doneAt", "settledAt"];
pub const MAX_QUERY_LIMIT: usize = 5_000;

const RELATIONS: [(&str, &str); 24] = [
    ("partner", "partner"),
    ("spouse", "spouse"),
    ("exPartner", "exPartner"),
    ("parent", "child"),
    ("child", "parent"),
    ("sibling", "sibling"),
    ("grandparent", "grandchild"),
    ("grandchild", "grandparent"),
    ("auntUncle", "nieceNephew"),
    ("nieceNephew", "auntUncle"),
    ("cousin", "cousin"),
    ("inLaw", "inLaw"),
    ("godparent", "godchild"),
    ("godchild", "godparent"),
    ("friend", "friend"),
    ("bestFriend", "bestFriend"),
    ("colleague", "colleague"),
    ("boss", "report"),
    ("report", "boss"),
    ("mentor", "mentee"),
    ("mentee", "mentor"),
    ("neighbor", "neighbor"),
    ("acquaintance", "acquaintance"),
    ("other", "other"),
];
const SPECIES: [&str; 9] = ["dog", "cat", "bird", "fish", "rabbit", "rodent", "reptile", "horse", "other"];
const CATEGORIES: [&str; 10] =
    ["work", "education", "family", "relationship", "home", "health", "travel", "achievement", "loss", "other"];

fn inverse(relation: &str) -> &'static str {
    RELATIONS.iter().find(|(r, _)| *r == relation).map_or("other", |(_, inv)| inv)
}

/// The kind's own properties with their defaults; server-set ones last.
fn kind_props(kind: &str) -> &'static [(&'static str, Value)] {
    use std::sync::LazyLock;
    type Defaults = Vec<(&'static str, Value)>;
    static PROPS: LazyLock<Vec<(&str, Defaults)>> = LazyLock::new(|| {
        vec![
            ("note", vec![("pinned", json!(false))]),
            (
                "relationship",
                vec![
                    ("relation", Value::Null),
                    ("relatedContactId", Value::Null),
                    ("name", Value::Null),
                    ("label", Value::Null),
                    ("pairId", Value::Null),
                ],
            ),
            ("pet", vec![("name", Value::Null), ("species", json!("other"))]),
            ("lifeEvent", vec![("category", json!("other"))]),
            (
                "activity",
                vec![("time", Value::Null), ("durationMinutes", Value::Null), ("calendarEventId", Value::Null)],
            ),
            (
                "reminder",
                vec![
                    ("time", Value::Null),
                    ("repeat", Value::Null),
                    ("emailAlert", json!(false)),
                    ("calendarEventId", Value::Null),
                ],
            ),
            ("task", vec![("done", json!(false)), ("doneAt", Value::Null)]),
            (
                "gift",
                vec![
                    ("direction", Value::Null),
                    ("url", Value::Null),
                    ("price", Value::Null),
                    ("occasion", Value::Null),
                ],
            ),
            (
                "debt",
                vec![
                    ("direction", Value::Null),
                    ("amount", Value::Null),
                    ("settled", json!(false)),
                    ("settledAt", Value::Null),
                ],
            ),
        ]
    });
    PROPS.iter().find(|(k, _)| *k == kind).map_or(&[], |(_, props)| props.as_slice())
}

/// One stored entry.
struct Stored {
    id: i64,
    kind: String,
    date: Option<String>,
    data: Map<String, Value>,
    pair_id: Option<i64>,
    calendar: Option<i64>,
    created_at: i64,
    updated_at: i64,
    contacts: Vec<i64>,
}

fn load(conn: &Connection, account_id: i64, id: i64) -> Result<Option<Stored>> {
    let found = conn
        .query_row(
            "SELECT kind, date, data, pair_id, calendar_resource_id, created_at, updated_at FROM prm_entries
             WHERE id = ?1 AND account_id = ?2",
            [id, account_id],
            |row| {
                let data: String = row.get(2)?;
                Ok(Stored {
                    id,
                    kind: row.get(0)?,
                    date: row.get(1)?,
                    data: serde_json::from_str(&data).unwrap_or_default(),
                    pair_id: row.get(3)?,
                    calendar: row.get(4)?,
                    created_at: row.get(5)?,
                    updated_at: row.get(6)?,
                    contacts: Vec::new(),
                })
            },
        )
        .optional()?;
    let Some(mut stored) = found else { return Ok(None) };
    stored.contacts = contacts_of(conn, id)?;
    Ok(Some(stored))
}

fn contacts_of(conn: &Connection, id: i64) -> Result<Vec<i64>> {
    let mut stmt =
        conn.prepare_cached("SELECT resource_id FROM prm_entry_contacts WHERE entry_id = ?1 ORDER BY rowid")?;
    Ok(stmt.query_map([id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

/// The JMAP object of an entry.
fn object(stored: &Stored) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), json!(entry_id(stored.id)));
    out.insert("kind".into(), json!(stored.kind));
    out.insert("contactIds".into(), json!(stored.contacts.iter().map(|&c| card_id(c)).collect::<Vec<_>>()));
    out.insert("title".into(), stored.data.get("title").cloned().unwrap_or(Value::Null));
    out.insert("text".into(), stored.data.get("text").cloned().unwrap_or(Value::Null));
    out.insert("date".into(), json!(stored.date));
    for (name, default) in kind_props(&stored.kind) {
        let value = match *name {
            "pairId" => json!(stored.pair_id.map(entry_id)),
            "calendarEventId" => json!(stored.calendar.map(|c| format!("v{c}"))),
            _ => stored.data.get(*name).cloned().unwrap_or_else(|| default.clone()),
        };
        out.insert((*name).into(), value);
    }
    out.insert("createdAt".into(), json!(utc_date(stored.created_at)));
    out.insert("updatedAt".into(), json!(utc_date(stored.updated_at)));
    Value::Object(out)
}

/// The entries of the account, all of them with `ids` `None`; unknown ids are left out.
pub(crate) fn get(conn: &Connection, account_id: i64, ids: Option<&[i64]>) -> Result<Vec<Value>> {
    let ids: Vec<i64> = match ids {
        Some(ids) => ids.to_vec(),
        None => {
            let mut stmt = conn.prepare("SELECT id FROM prm_entries WHERE account_id = ?1 ORDER BY id")?;
            stmt.query_map([account_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
        }
    };
    let mut out = Vec::new();
    for id in ids {
        if let Some(stored) = load(conn, account_id, id)? {
            out.push(object(&stored));
        }
    }
    Ok(out)
}

/// What a create or update writes, validated.
#[derive(Debug, PartialEq)]
struct Parsed {
    kind: String,
    contacts: Vec<i64>,
    date: Option<String>,
    data: Map<String, Value>,
}

fn one_of(property: &str, value: Option<&Value>, allowed: &[&str], default: Option<&str>) -> Result<Option<String>> {
    match value {
        None | Some(Value::Null) => match default {
            Some(default) => Ok(Some(default.to_owned())),
            None => Ok(None),
        },
        Some(Value::String(v)) if allowed.contains(&v.as_str()) => Ok(Some(v.clone())),
        Some(_) => Err(bad(property, format!("must be one of {}", allowed.join(", ")))),
    }
}

fn flag(property: &str, value: Option<&Value>) -> Result<bool> {
    match value {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(bad(property, "must be a boolean")),
    }
}

fn time(value: Option<&Value>) -> Result<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(t))
            if t.len() == 5 && chrono::NaiveTime::parse_from_str(t, "%H:%M").is_ok() && t.as_bytes()[2] == b':' =>
        {
            Ok(Some(t.clone()))
        }
        Some(_) => Err(bad("time", "must be HH:MM or null")),
    }
}

fn money(property: &str, value: Option<&Value>) -> Result<Option<Value>> {
    let object = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(object)) => object,
        Some(_) => return Err(bad(property, "must be an object with amount and currency")),
    };
    if object.len() != 2 {
        return Err(bad(property, "takes exactly amount and currency"));
    }
    let amount = object.get("amount").and_then(Value::as_str).unwrap_or_default();
    let (whole, fraction) = amount.split_once('.').unwrap_or((amount, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let amount_ok = (1..=12).contains(&whole.len())
        && digits(whole)
        && digits(fraction)
        && (!amount.contains('.') || (1..=4).contains(&fraction.len()));
    if !amount_ok {
        return Err(bad(property, "amount must look like 12.50"));
    }
    let currency = object.get("currency").and_then(Value::as_str).unwrap_or_default();
    if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(bad(property, "currency must be three upper-case letters"));
    }
    Ok(Some(json!({ "amount": amount, "currency": currency })))
}

fn url(value: Option<&Value>) -> Result<Option<String>> {
    let Some(url) = text("url", value, 2000, false)? else { return Ok(None) };
    let lower = url.to_ascii_lowercase();
    let scheme = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"));
    if scheme.is_none_or(str::is_empty) || url.contains(char::is_whitespace) {
        return Err(bad("url", "must be an http or https address"));
    }
    Ok(Some(url))
}

fn card_ref(conn: &Connection, account_id: i64, property: &str, value: &Value) -> Result<i64> {
    let id = value.as_str().and_then(|id| parse_id('k', id));
    match id {
        Some(id) if visible_card(conn, account_id, id)? => Ok(id),
        _ => Err(bad(property, "not a card you can see")),
    }
}

/// Validates a whole entry object: a create, or an update merged onto the stored object
/// (`old`). Server-set properties must be missing (create) or unchanged (update).
fn parse(conn: &Connection, account_id: i64, object: &Map<String, Value>, old: Option<&Value>) -> Result<Parsed> {
    let kind = match object.get("kind") {
        Some(Value::String(kind)) if KINDS.contains(&kind.as_str()) => kind.clone(),
        _ => return Err(bad("kind", format!("must be one of {}", KINDS.join(", ")))),
    };
    let own = kind_props(&kind);
    for (key, value) in object {
        let known = COMMON.contains(&key.as_str()) || own.iter().any(|(name, _)| name == key);
        if !known {
            return Err(bad(key, format!("does not belong to {kind}")));
        }
        if SERVER.contains(&key.as_str()) {
            let same = old.is_some_and(|old| old.get(key) == Some(value));
            if !same {
                return Err(bad(key, "is set by the server"));
            }
        }
    }
    let Some(Value::Array(ids)) = object.get("contactIds") else {
        return Err(bad("contactIds", "must be an array of card ids"));
    };
    let max = if kind == "activity" { MAX_CONTACTS_PER_ACTIVITY } else { 1 };
    if ids.is_empty() || ids.len() > max {
        return Err(bad("contactIds", format!("takes 1 to {max} cards")));
    }
    let mut contacts = Vec::new();
    for id in ids {
        let id = card_ref(conn, account_id, "contactIds", id)?;
        if contacts.contains(&id) {
            return Err(bad("contactIds", "lists a card twice"));
        }
        contacts.push(id);
    }
    let date = match object.get("date") {
        None | Some(Value::Null) => None,
        Some(Value::String(d)) if parse_date(d).is_some() => Some(d.clone()),
        Some(_) => return Err(bad("date", "must be YYYY-MM-DD or null")),
    };
    let mut data = Map::new();
    let title = text("title", object.get("title"), 200, false)?;
    let body = text("text", object.get("text"), if kind == "note" { 10_000 } else { 2_000 }, true)?;
    let need = |present: bool, property: &str| {
        if present { Ok(()) } else { Err(bad(property, format!("is required for {kind}"))) }
    };
    match kind.as_str() {
        "note" => {
            need(body.is_some(), "text")?;
            data.insert("pinned".into(), json!(flag("pinned", object.get("pinned"))?));
        }
        "relationship" => {
            let relations: Vec<&str> = RELATIONS.iter().map(|(r, _)| *r).collect();
            let relation = one_of("relation", object.get("relation"), &relations, None)?;
            need(relation.is_some(), "relation")?;
            let related = match object.get("relatedContactId") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let id = card_ref(conn, account_id, "relatedContactId", value)?;
                    if id == contacts[0] {
                        return Err(bad("relatedContactId", "must be another card"));
                    }
                    Some(card_id(id))
                }
            };
            let name = text("name", object.get("name"), 200, false)?;
            if related.is_some() == name.is_some() {
                return Err(bad("relatedContactId", "give either relatedContactId or name"));
            }
            data.insert("relation".into(), json!(relation));
            data.insert("relatedContactId".into(), json!(related));
            data.insert("name".into(), json!(name));
            data.insert("label".into(), json!(text("label", object.get("label"), 100, false)?));
        }
        "pet" => {
            let name = text("name", object.get("name"), 200, false)?;
            need(name.is_some(), "name")?;
            data.insert("name".into(), json!(name));
            data.insert("species".into(), json!(one_of("species", object.get("species"), &SPECIES, Some("other"))?));
        }
        "lifeEvent" => {
            need(title.is_some(), "title")?;
            need(date.is_some(), "date")?;
            data.insert(
                "category".into(),
                json!(one_of("category", object.get("category"), &CATEGORIES, Some("other"))?),
            );
        }
        "activity" => {
            need(title.is_some(), "title")?;
            need(date.is_some(), "date")?;
            let time = time(object.get("time"))?;
            let minutes = match object.get("durationMinutes") {
                None | Some(Value::Null) => time.as_ref().map(|_| 60),
                Some(value) => match value.as_i64().filter(|m| (1..=1440).contains(m)) {
                    Some(m) => Some(m),
                    None => return Err(bad("durationMinutes", "must be 1 to 1440 or null")),
                },
            };
            data.insert("time".into(), json!(time));
            data.insert("durationMinutes".into(), json!(minutes));
        }
        "reminder" => {
            need(title.is_some(), "title")?;
            need(date.is_some(), "date")?;
            let repeat = match object.get("repeat") {
                None | Some(Value::Null) => Value::Null,
                Some(Value::Object(r)) => {
                    let frequency = one_of("repeat", r.get("frequency"), &["week", "month", "year"], None)?;
                    let interval = r.get("interval").and_then(Value::as_i64).filter(|i| (1..=99).contains(i));
                    match (frequency, interval) {
                        (Some(f), Some(i)) if r.len() == 2 => json!({ "frequency": f, "interval": i }),
                        _ => return Err(bad("repeat", "must be {frequency, interval 1 to 99}")),
                    }
                }
                Some(_) => return Err(bad("repeat", "must be an object or null")),
            };
            data.insert("time".into(), json!(time(object.get("time"))?));
            data.insert("repeat".into(), repeat);
            data.insert("emailAlert".into(), json!(flag("emailAlert", object.get("emailAlert"))?));
        }
        "task" => {
            need(title.is_some(), "title")?;
            data.insert("done".into(), json!(flag("done", object.get("done"))?));
        }
        "gift" => {
            need(title.is_some(), "title")?;
            let direction = one_of("direction", object.get("direction"), &["idea", "given", "received"], None)?;
            need(direction.is_some(), "direction")?;
            data.insert("direction".into(), json!(direction));
            data.insert("url".into(), json!(url(object.get("url"))?));
            data.insert("price".into(), json!(money("price", object.get("price"))?));
            data.insert("occasion".into(), json!(text("occasion", object.get("occasion"), 200, false)?));
        }
        "debt" => {
            let direction = one_of("direction", object.get("direction"), &["iOwe", "owesMe"], None)?;
            need(direction.is_some(), "direction")?;
            let amount = money("amount", object.get("amount"))?;
            need(amount.is_some(), "amount")?;
            data.insert("direction".into(), json!(direction));
            data.insert("amount".into(), json!(amount));
            data.insert("settled".into(), json!(flag("settled", object.get("settled"))?));
        }
        _ => unreachable!("kind checked above"),
    }
    data.insert("title".into(), json!(title));
    data.insert("text".into(), json!(body));
    Ok(Parsed { kind, contacts, date, data })
}

/// Sets `doneAt`/`settledAt` from the flag: now when it turns true, kept while true, gone when false.
fn stamp(data: &mut Map<String, Value>, old: Option<&Map<String, Value>>, now: i64) {
    for (flag, at) in [("done", "doneAt"), ("settled", "settledAt")] {
        if !data.contains_key(flag) {
            continue;
        }
        let value = if data[flag] == json!(true) {
            old.and_then(|old| old.get(at)).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(utc_date(now)))
        } else {
            Value::Null
        };
        data.insert(at.into(), value);
    }
}

fn check_quota(conn: &Connection, account_id: i64, new_entries: i64, new_links: &[i64]) -> Result<()> {
    if new_entries > 0 {
        let count: i64 =
            conn.query_row("SELECT count(*) FROM prm_entries WHERE account_id = ?1", [account_id], |row| row.get(0))?;
        if count + new_entries > MAX_ENTRIES {
            return Err(over_quota(format!("at most {MAX_ENTRIES} entries")));
        }
    }
    for &card in new_links {
        let count: i64 = conn.query_row(
            "SELECT count(*) FROM prm_entry_contacts WHERE account_id = ?1 AND resource_id = ?2",
            [account_id, card],
            |row| row.get(0),
        )?;
        if count + 1 > MAX_ENTRIES_PER_CARD {
            return Err(over_quota(format!("at most {MAX_ENTRIES_PER_CARD} entries on one card")));
        }
    }
    Ok(())
}

fn insert(tx: &Transaction<'_>, account_id: i64, parsed: &Parsed, now: i64) -> Result<i64> {
    let id: i64 = tx.query_row(
        "INSERT INTO prm_entries (account_id, kind, date, data, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         RETURNING id",
        params![account_id, parsed.kind, parsed.date, Value::Object(parsed.data.clone()).to_string(), now],
        |row| row.get(0),
    )?;
    link(tx, account_id, id, &parsed.contacts)?;
    Ok(id)
}

fn link(tx: &Transaction<'_>, account_id: i64, id: i64, contacts: &[i64]) -> Result<()> {
    tx.execute("DELETE FROM prm_entry_contacts WHERE entry_id = ?1", [id])?;
    for card in contacts {
        tx.execute(
            "INSERT INTO prm_entry_contacts (entry_id, resource_id, account_id) VALUES (?1, ?2, ?3)",
            params![id, card, account_id],
        )?;
    }
    Ok(())
}

/// After an entry changed: its event, and the last contact of its cards when it is an activity.
#[allow(clippy::too_many_arguments)]
fn after_write(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    id: i64,
    kind: &str,
    written: Option<(&Option<String>, &Map<String, Value>)>,
    cards: &[i64],
    now: i64,
) -> Result<()> {
    let data = written.map(|(_, data)| Value::Object(data.clone()));
    sync_entry(tx, log, account_id, id, kind, written.and_then(|(date, _)| date.as_deref()), data.as_ref())?;
    if kind == "activity" {
        refresh(tx, log, account_id, cards, now, false)?;
    }
    Ok(())
}

/// Creates an entry (and the mirror of a relationship to another card). Returns the new object.
pub(crate) fn create(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    input: &Map<String, Value>,
    now: i64,
) -> Result<Value> {
    let parsed = parse(tx, account_id, input, None)?;
    let related = parsed.data.get("relatedContactId").and_then(Value::as_str).and_then(|id| parse_id('k', id));
    let mut links = parsed.contacts.clone();
    links.extend(related);
    check_quota(tx, account_id, 1 + i64::from(related.is_some()), &links)?;
    let mut data = parsed.data.clone();
    stamp(&mut data, None, now);
    let parsed = Parsed { data, ..parsed };
    let id = insert(tx, account_id, &parsed, now)?;
    log.record_for(tx, account_id, ENTRY_TYPE, id, "created")?;
    if let Some(other) = related {
        let mut data = parsed.data.clone();
        data.insert("relation".into(), json!(inverse(data["relation"].as_str().unwrap_or("other"))));
        data.insert("relatedContactId".into(), json!(card_id(parsed.contacts[0])));
        let mirror = Parsed { kind: parsed.kind.clone(), contacts: vec![other], date: parsed.date.clone(), data };
        let mirror_id = insert(tx, account_id, &mirror, now)?;
        tx.execute("UPDATE prm_entries SET pair_id = ?1 WHERE id = ?2", [mirror_id, id])?;
        tx.execute("UPDATE prm_entries SET pair_id = ?1 WHERE id = ?2", [id, mirror_id])?;
        log.record_for(tx, account_id, ENTRY_TYPE, mirror_id, "created")?;
    }
    after_write(tx, log, account_id, id, &parsed.kind, Some((&parsed.date, &parsed.data)), &parsed.contacts, now)?;
    let stored = load(tx, account_id, id)?.ok_or_else(|| StoreError::NotFound(entry_id(id)))?;
    Ok(object(&stored))
}

/// Applies a patch (top-level properties only) to an entry. Returns the new object.
pub(crate) fn update(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    id: i64,
    patch: &Map<String, Value>,
    now: i64,
) -> Result<Value> {
    let Some(stored) = load(tx, account_id, id)? else { return Err(StoreError::NotFound(entry_id(id))) };
    let old = object(&stored);
    let mut merged = old.as_object().cloned().unwrap_or_default();
    for (key, value) in patch {
        if key.contains('/') {
            return Err(bad(key, "patch whole properties"));
        }
        merged.insert(key.clone(), value.clone());
    }
    if merged["kind"] != old["kind"] {
        return Err(forbidden("kind cannot change"));
    }
    if stored.kind == "relationship" {
        if merged["contactIds"] != old["contactIds"] {
            return Err(forbidden("contactIds of a relationship cannot change"));
        }
        let linked = !old["relatedContactId"].is_null() || stored.pair_id.is_some();
        if merged["relatedContactId"] != old["relatedContactId"] || (linked && merged["name"] != old["name"]) {
            return Err(forbidden("delete and recreate the relationship to point it elsewhere"));
        }
    }
    let parsed = parse(tx, account_id, &merged, Some(&old))?;
    let mut data = parsed.data;
    stamp(&mut data, Some(&stored.data), now);
    let added: Vec<i64> = parsed.contacts.iter().copied().filter(|c| !stored.contacts.contains(c)).collect();
    check_quota(tx, account_id, 0, &added)?;
    if data == stored.data && parsed.date == stored.date && parsed.contacts == stored.contacts {
        return Ok(old);
    }
    tx.execute(
        "UPDATE prm_entries SET date = ?1, data = ?2, updated_at = ?3 WHERE id = ?4",
        params![parsed.date, Value::Object(data.clone()).to_string(), now, id],
    )?;
    if parsed.contacts != stored.contacts {
        link(tx, account_id, id, &parsed.contacts)?;
    }
    log.record_for(tx, account_id, ENTRY_TYPE, id, "updated")?;
    if let Some(pair) = stored.pair_id
        && let Some(mirror) = load(tx, account_id, pair)?
    {
        let mut mirror_data = mirror.data.clone();
        mirror_data.insert("relation".into(), json!(inverse(data["relation"].as_str().unwrap_or("other"))));
        mirror_data.insert("label".into(), data["label"].clone());
        mirror_data.insert("text".into(), data["text"].clone());
        if mirror_data != mirror.data {
            tx.execute(
                "UPDATE prm_entries SET data = ?1, updated_at = ?2 WHERE id = ?3",
                params![Value::Object(mirror_data).to_string(), now, pair],
            )?;
            log.record_for(tx, account_id, ENTRY_TYPE, pair, "updated")?;
        }
    }
    let cards: Vec<i64> =
        stored.contacts.iter().chain(&parsed.contacts).copied().collect::<BTreeSet<_>>().into_iter().collect();
    after_write(tx, log, account_id, id, &stored.kind, Some((&parsed.date, &data)), &cards, now)?;
    let stored = load(tx, account_id, id)?.ok_or_else(|| StoreError::NotFound(entry_id(id)))?;
    Ok(object(&stored))
}

/// Destroys an entry and the other side of its pair. Returns the destroyed ids.
pub(crate) fn destroy(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    id: i64,
    now: i64,
) -> Result<Vec<i64>> {
    let Some(stored) = load(tx, account_id, id)? else { return Err(StoreError::NotFound(entry_id(id))) };
    let mut gone = vec![id];
    destroy_one(tx, log, account_id, id, &stored.kind)?;
    if let Some(pair) = stored.pair_id
        && let Some(mirror) = load(tx, account_id, pair)?
    {
        destroy_one(tx, log, account_id, pair, &mirror.kind)?;
        gone.push(pair);
    }
    if stored.kind == "activity" {
        refresh(tx, log, account_id, &stored.contacts, now, false)?;
    }
    Ok(gone)
}

/// Deletes one entry and its event, nothing else.
pub(super) fn destroy_one(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    id: i64,
    kind: &str,
) -> Result<()> {
    sync_entry(tx, log, account_id, id, kind, None, None)?;
    tx.execute("DELETE FROM prm_entries WHERE id = ?1", [id])?;
    log.record_for(tx, account_id, ENTRY_TYPE, id, "destroyed")
}

/// What a query looks at per entry.
struct Row {
    id: i64,
    kind: String,
    date: Option<String>,
    created_at: i64,
    updated_at: i64,
    contacts: BTreeSet<i64>,
}

fn unsupported(why: impl Into<String>) -> StoreError {
    StoreError::Rule { code: "unsupportedFilter", message: why.into() }
}

fn matches(row: &Row, filter: &Value) -> Result<bool> {
    let Value::Object(filter) = filter else { return Err(unsupported("a filter is an object")) };
    if let Some(operator) = filter.get("operator") {
        let Some(Value::Array(conditions)) = filter.get("conditions") else {
            return Err(unsupported("an operator needs conditions"));
        };
        let results = conditions.iter().map(|c| matches(row, c)).collect::<Result<Vec<bool>>>()?;
        return match operator.as_str() {
            Some("AND") => Ok(results.iter().all(|&r| r)),
            Some("OR") => Ok(results.iter().any(|&r| r)),
            Some("NOT") => Ok(!results.iter().any(|&r| r)),
            _ => Err(unsupported("operator must be AND, OR or NOT")),
        };
    }
    for (key, value) in filter {
        let hit = match key.as_str() {
            "contactId" => {
                let id = value.as_str().and_then(|v| parse_id('k', v));
                id.is_some_and(|id| row.contacts.contains(&id))
            }
            "kind" => match value {
                Value::String(kind) => row.kind == *kind,
                Value::Array(kinds) => kinds.iter().any(|k| k.as_str() == Some(row.kind.as_str())),
                _ => return Err(unsupported("kind is a string or a list")),
            },
            "after" | "before" => {
                let Some(bound) = value.as_str().filter(|v| parse_date(v).is_some()) else {
                    return Err(unsupported(format!("{key} must be YYYY-MM-DD")));
                };
                row.date.as_deref().is_some_and(|d| if key == "after" { d >= bound } else { d < bound })
            }
            _ => return Err(unsupported(format!("unknown filter {key}"))),
        };
        if !hit {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The ids matching a query, sorted, and the total before paging.
pub(crate) fn query(
    conn: &Connection,
    account_id: i64,
    filter: Option<&Value>,
    sort: Option<&Value>,
    position: usize,
    limit: Option<usize>,
) -> Result<(Vec<i64>, usize)> {
    // shortcut: filters and sort run in memory over the account's entries (≤ 50,000); move to SQL if that gets slow.
    let mut stmt = conn.prepare(
        "SELECT e.id, e.kind, e.date, e.created_at, e.updated_at, ec.resource_id FROM prm_entries e
         LEFT JOIN prm_entry_contacts ec ON ec.entry_id = e.id WHERE e.account_id = ?1 ORDER BY e.id",
    )?;
    let mut rows: Vec<Row> = Vec::new();
    let mut found = stmt.query([account_id])?;
    while let Some(r) = found.next()? {
        let id: i64 = r.get(0)?;
        let card: Option<i64> = r.get(5)?;
        if rows.last().is_none_or(|last| last.id != id) {
            rows.push(Row {
                id,
                kind: r.get(1)?,
                date: r.get(2)?,
                created_at: r.get(3)?,
                updated_at: r.get(4)?,
                contacts: BTreeSet::new(),
            });
        }
        if let (Some(card), Some(last)) = (card, rows.last_mut()) {
            last.contacts.insert(card);
        }
    }
    let mut kept = Vec::new();
    for row in rows {
        if filter.map_or(Ok(true), |f| matches(&row, f))? {
            kept.push(row);
        }
    }
    let comparators = match sort {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                let property = item.get("property").and_then(Value::as_str).unwrap_or_default();
                if !["date", "createdAt", "updatedAt"].contains(&property) {
                    return Err(StoreError::Rule {
                        code: "unsupportedSort",
                        message: format!("cannot sort by {property}"),
                    });
                }
                Ok((property.to_owned(), item.get("isAscending").and_then(Value::as_bool).unwrap_or(true)))
            })
            .collect::<Result<Vec<_>>>()?,
        Some(_) => return Err(StoreError::Rule { code: "unsupportedSort", message: "sort is a list".into() }),
    };
    kept.sort_by(|a, b| {
        for (property, ascending) in &comparators {
            let order = match property.as_str() {
                // Entries without a date sort last either way.
                "date" => match (&a.date, &b.date) {
                    (Some(x), Some(y)) => {
                        if *ascending {
                            x.cmp(y)
                        } else {
                            y.cmp(x)
                        }
                    }
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                },
                "createdAt" => {
                    if *ascending {
                        a.created_at.cmp(&b.created_at)
                    } else {
                        b.created_at.cmp(&a.created_at)
                    }
                }
                _ => {
                    if *ascending {
                        a.updated_at.cmp(&b.updated_at)
                    } else {
                        b.updated_at.cmp(&a.updated_at)
                    }
                }
            };
            if order.is_ne() {
                return order;
            }
        }
        a.id.cmp(&b.id)
    });
    let total = kept.len();
    let limit = limit.unwrap_or(MAX_QUERY_LIMIT).min(MAX_QUERY_LIMIT);
    Ok((kept.into_iter().skip(position).take(limit).map(|r| r.id).collect(), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relations_have_inverses() {
        for (relation, inv) in RELATIONS {
            assert_eq!(inverse(inv), relation, "{relation}");
        }
    }

    #[test]
    fn money_is_strict() {
        assert!(money("amount", Some(&json!({"amount": "12.50", "currency": "EUR"}))).unwrap().is_some());
        assert!(money("amount", Some(&json!({"amount": "12", "currency": "EUR"}))).unwrap().is_some());
        for wrong in [
            json!({"amount": "-1", "currency": "EUR"}),
            json!({"amount": "1.", "currency": "EUR"}),
            json!({"amount": "1.12345", "currency": "EUR"}),
            json!({"amount": "1234567890123", "currency": "EUR"}),
            json!({"amount": "1", "currency": "eur"}),
            json!({"amount": 1, "currency": "EUR"}),
            json!({"amount": "1", "currency": "EUR", "x": 1}),
        ] {
            assert!(money("amount", Some(&wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn times_and_urls() {
        assert!(time(Some(&json!("09:30"))).is_ok());
        for wrong in ["9:30", "24:00", "09:3a", "09-30"] {
            assert!(time(Some(&json!(wrong))).is_err(), "{wrong}");
        }
        assert!(url(Some(&json!("https://shop.example.com/x"))).is_ok());
        for wrong in ["javascript:alert(1)", "ftp://example.com", "https://", "https://a b.example.com"] {
            assert!(url(Some(&json!(wrong))).is_err(), "{wrong}");
        }
    }

    #[test]
    fn stamps_follow_the_flag() {
        let mut data = Map::new();
        data.insert("done".into(), json!(true));
        stamp(&mut data, None, 0);
        assert_eq!(data["doneAt"], json!("1970-01-01T00:00:00Z"));
        let old = data.clone();
        stamp(&mut data, Some(&old), 99);
        assert_eq!(data["doneAt"], json!("1970-01-01T00:00:00Z"));
        data.insert("done".into(), json!(false));
        stamp(&mut data, Some(&old), 99);
        assert!(data["doneAt"].is_null());
    }
}
