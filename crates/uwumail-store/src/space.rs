//! Space (docs/jmap-space.md): quick notes, notes, one journal entry per day and tasks.
//!
//! Notes and journal entries are rows of their own. What people wrote (text, tags) is sealed with
//! the server key that also seals the passwords of fetched mailboxes ([`crate::fetch`]), so the
//! server can still read it for search, and later for the AI and reminders. Only what lists and
//! sorts need stays readable: state, pinned, the day, times.
//!
//! Tasks are VTODOs in a normal CalDAV calendar "Space", made on first use, so Apple Reminders and
//! Thunderbird sync them both ways. `SpaceTask` is a view over that calendar: writing one rewrites
//! only the properties it has and keeps everything else a client put into the VTODO.

use std::cmp::Ordering;

use aws_lc_rs::aead::LessSafeKey;
use chrono::{NaiveDate, NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use crate::birthdays::escape;
use crate::dav::{
    ChangeLog, DavCollection, DavKind, DavPrecondition, DavWrite, DavWriteOutcome, NewDavCollection, delete_entry,
    insert_collection, own_collection, put_entry,
};
use crate::fetch::{existing_sealer, seal_with, sealer, unseal_with};
use crate::itip::{Component, Property, unescape};
use crate::prm::{bad, day_of, forbidden, over_quota, parse_date, timezone, utc_date};
use crate::prm2::parse_prefixed;
use crate::{Result, Store, StoreError, now, random_bytes};

pub const NOTE_TYPE: &str = "SpaceNote";
pub const JOURNAL_TYPE: &str = "Journal";
pub const TASK_TYPE: &str = "SpaceTask";
/// Longest note, journal entry or task description, in characters.
pub const MAX_TEXT_CHARS: usize = 100_000;
pub const MAX_TITLE_CHARS: usize = 1_000;
pub const MAX_TAGS: usize = 50;
pub const MAX_TAG_CHARS: usize = 64;
/// Notes per account; journal entries are one a day, so the same is plenty for them.
pub const MAX_NOTES: i64 = 50_000;
/// All sealed notes and journal entries of an account together: a /query unseals them all.
pub const MAX_BYTES: i64 = 64 * 1024 * 1024;
pub const MAX_QUERY_LIMIT: usize = 5_000;
pub const BUCKETS: [&str; 5] = ["inbox", "today", "soon", "planned", "someday"];
/// Where a bucket that a due date cannot tell is kept in the VTODO.
const BUCKET_PROPERTY: &str = "X-UWUMAIL-SPACE-BUCKET";
/// Apple Reminders' own order; Thunderbird keeps it untouched.
const ORDER_PROPERTY: &str = "X-APPLE-SORT-ORDER";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Note,
    Journal,
    Task,
}

impl Kind {
    /// The id prefix.
    pub fn prefix(self) -> &'static str {
        match self {
            Kind::Note => "sn",
            Kind::Journal => "sj",
            Kind::Task => "st",
        }
    }

    fn writable(self) -> &'static [&'static str] {
        match self {
            Kind::Note => &["state", "text", "tags", "pinned"],
            Kind::Journal => &["date", "text", "private"],
            Kind::Task => &["title", "notes", "bucket", "due", "done", "order", "parentId"],
        }
    }

    fn filters(self) -> &'static [&'static str] {
        match self {
            Kind::Note => &["state", "pinned", "tag", "text"],
            Kind::Journal => &["after", "before", "private", "text"],
            Kind::Task => &["bucket", "done", "parentId", "text"],
        }
    }

    /// Sortable properties; the first is the default.
    fn sorts(self) -> &'static [&'static str] {
        match self {
            Kind::Note => &["createdAt", "updatedAt"],
            Kind::Journal => &["date", "createdAt", "updatedAt"],
            Kind::Task => &["order", "due", "title", "updatedAt"],
        }
    }
}

// --- Shared ------------------------------------------------------------------------------------

/// A whole object after a patch: writable properties replaced, server-set ones only echoed.
fn merge(kind: Kind, old: &Map<String, Value>, patch: &Map<String, Value>) -> Result<Map<String, Value>> {
    let mut merged = old.clone();
    for (key, value) in patch {
        if key.contains('/') {
            return Err(bad(key, "patch whole properties"));
        }
        if kind.writable().contains(&key.as_str()) {
            merged.insert(key.clone(), value.clone());
        } else if old.get(key) != Some(value) {
            return Err(bad(key, "is unknown or set by the server"));
        }
    }
    Ok(merged)
}

fn text(object: &Map<String, Value>, key: &str, max: usize) -> Result<String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(value)) if value.chars().count() <= max => Ok(value.clone()),
        Some(Value::String(_)) => Err(bad(key, format!("at most {max} characters"))),
        Some(_) => Err(bad(key, "must be a string")),
    }
}

fn flag(object: &Map<String, Value>, key: &str) -> Result<bool> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(bad(key, "must be true or false")),
    }
}

fn tags(object: &Map<String, Value>) -> Result<Vec<String>> {
    let list = match object.get("tags") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) if list.len() <= MAX_TAGS => list,
        Some(_) => return Err(bad("tags", format!("a list of at most {MAX_TAGS} strings"))),
    };
    let mut out: Vec<String> = Vec::new();
    for tag in list {
        let tag = tag.as_str().map(str::trim).ok_or_else(|| bad("tags", "a list of strings"))?;
        if tag.is_empty() || tag.chars().count() > MAX_TAG_CHARS {
            return Err(bad("tags", format!("each tag has 1 to {MAX_TAG_CHARS} characters")));
        }
        if !out.iter().any(|known| known == tag) {
            out.push(tag.to_owned());
        }
    }
    Ok(out)
}

fn unsupported(code: &'static str, why: impl Into<String>) -> StoreError {
    StoreError::Rule { code, message: why.into() }
}

fn not_found(kind: Kind, id: i64) -> StoreError {
    StoreError::NotFound(format!("{}{id}", kind.prefix()))
}

/// Whether one object passes the conditions of a filter.
fn matches(object: &Value, conditions: &Map<String, Value>) -> bool {
    conditions.iter().all(|(key, wanted)| match key.as_str() {
        "text" => {
            let needle = wanted.as_str().unwrap_or_default().to_lowercase();
            ["text", "title", "notes"]
                .iter()
                .filter_map(|key| object[key].as_str())
                .any(|haystack| haystack.to_lowercase().contains(&needle))
        }
        "tag" => object["tags"].as_array().is_some_and(|tags| tags.contains(wanted)),
        "after" => object["date"].as_str() >= wanted.as_str(),
        "before" => object["date"].as_str() < wanted.as_str(),
        _ => &object[key] == wanted,
    })
}

/// Nulls last, whichever way round.
fn compare(a: &Value, b: &Value, ascending: bool) -> Ordering {
    let order = match (a, b) {
        (Value::Null, Value::Null) => return Ordering::Equal,
        (Value::Null, _) => return Ordering::Greater,
        (_, Value::Null) => return Ordering::Less,
        (Value::Number(a), Value::Number(b)) => a.as_f64().partial_cmp(&b.as_f64()).unwrap_or(Ordering::Equal),
        (Value::String(a), Value::String(b)) => a.cmp(b),
        _ => Ordering::Equal,
    };
    if ascending { order } else { order.reverse() }
}

fn query(kind: Kind, mut objects: Vec<Value>, filter: Option<&Value>, sort: Option<&Value>) -> Result<Vec<i64>> {
    let conditions = match filter {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(conditions)) => conditions.clone(),
        Some(_) => return Err(unsupported("invalidArguments", "filter is an object")),
    };
    for (key, value) in &conditions {
        if !kind.filters().contains(&key.as_str()) {
            return Err(unsupported("unsupportedFilter", format!("cannot filter by {key}")));
        }
        let fits = match key.as_str() {
            "pinned" | "private" | "done" => value.is_boolean(),
            "parentId" => value.is_null() || value.is_string(),
            _ => value.is_string(),
        };
        if !fits {
            return Err(unsupported("invalidArguments", format!("filter {key} has the wrong type")));
        }
    }
    let mut comparators = Vec::new();
    for comparator in sort.and_then(Value::as_array).into_iter().flatten() {
        let property = comparator["property"].as_str().unwrap_or_default();
        if !kind.sorts().contains(&property) {
            return Err(unsupported("unsupportedSort", format!("cannot sort by {property}")));
        }
        comparators.push((property.to_owned(), comparator["isAscending"].as_bool().unwrap_or(true)));
    }
    if comparators.is_empty() {
        // Newest first for notes and the journal, the list's own order for tasks.
        comparators.push((kind.sorts()[0].to_owned(), kind == Kind::Task));
    }
    objects.retain(|object| matches(object, &conditions));
    let id = |object: &Value| object["id"].as_str().and_then(|id| parse_prefixed(kind.prefix(), id)).unwrap_or(0);
    objects.sort_by(|a, b| {
        comparators
            .iter()
            .map(|(property, ascending)| compare(&a[property], &b[property], *ascending))
            .find(|order| order.is_ne())
            .unwrap_or_else(|| {
                // Ties (same second) follow the first comparator's direction by id.
                let order = id(a).cmp(&id(b));
                if comparators[0].1 { order } else { order.reverse() }
            })
    });
    Ok(objects.iter().map(id).collect())
}

/// Binds sealed text to its table and account, so it cannot be moved to another row's account.
fn aad(table: &str, account_id: i64) -> Vec<u8> {
    format!("{table}:{account_id}").into_bytes()
}

/// The key to unseal with (`Some(None)` when only plain columns are wanted), or `None` when there
/// is no key yet: then nothing was ever sealed, and the caller answers empty without making one,
/// since readers are read-only connections.
fn read_key(conn: &Connection, unseal: bool) -> Result<Option<Option<LessSafeKey>>> {
    if !unseal {
        return Ok(Some(None));
    }
    Ok(existing_sealer(conn)?.map(Some))
}

fn unseal_content(key: Option<&LessSafeKey>, sealed: &[u8], aad: &[u8]) -> Result<Value> {
    let Some(key) = key else { return Ok(Value::Null) };
    serde_json::from_str(&unseal_with(key, sealed, aad)?)
        .map_err(|_| StoreError::Internal("a sealed Space entry is not JSON".into()))
}

fn count(conn: &Connection, table: &str, account_id: i64) -> Result<i64> {
    Ok(conn.query_row(&format!("SELECT count(*) FROM {table} WHERE account_id = ?1"), [account_id], |row| row.get(0))?)
}

/// Refuses a write that would take the account's sealed text over [`MAX_BYTES`]; `replacing` is
/// the row being rewritten, whose old size does not count.
fn check_bytes(conn: &Connection, account_id: i64, table: &str, replacing: Option<i64>, size: usize) -> Result<()> {
    let used: i64 = conn.query_row(
        &format!(
            "SELECT (SELECT COALESCE(SUM(length(sealed)), 0) FROM space_notes WHERE account_id = ?1)
                  + (SELECT COALESCE(SUM(length(sealed)), 0) FROM space_journal WHERE account_id = ?1)
                  - COALESCE((SELECT length(sealed) FROM {table} WHERE id = ?2), 0)"
        ),
        params![account_id, replacing],
        |row| row.get(0),
    )?;
    if used + size as i64 > MAX_BYTES {
        return Err(over_quota(format!("notes and journal hold at most {MAX_BYTES} bytes")));
    }
    Ok(())
}

// --- Notes -------------------------------------------------------------------------------------

const NOTE_COLUMNS: &str = "id, state, pinned, source_id, sealed, created_at, updated_at";

fn note_row(key: Option<&LessSafeKey>, account_id: i64, row: &rusqlite::Row<'_>) -> Result<Value> {
    let content = unseal_content(key, &row.get::<_, Vec<u8>>(4)?, &aad("space_notes", account_id))?;
    Ok(json!({
        "id": format!("sn{}", row.get::<_, i64>(0)?),
        "state": row.get::<_, String>(1)?,
        "text": content["text"],
        "tags": content["tags"],
        "pinned": row.get::<_, bool>(2)?,
        "sourceNoteId": row.get::<_, Option<i64>>(3)?.map(|id| format!("sn{id}")),
        "createdAt": utc_date(row.get(5)?),
        "updatedAt": utc_date(row.get(6)?),
    }))
}

/// Notes with their text and tags, or with those `null` when `unseal` is false (a /query that
/// needs neither).
fn notes(conn: &Connection, account_id: i64, ids: Option<&[i64]>, unseal: bool) -> Result<Vec<Value>> {
    let Some(key) = read_key(conn, unseal)? else { return Ok(Vec::new()) };
    let key = key.as_ref();
    let mut out = Vec::new();
    match ids {
        None => {
            let mut stmt =
                conn.prepare(&format!("SELECT {NOTE_COLUMNS} FROM space_notes WHERE account_id = ?1 ORDER BY id"))?;
            let mut rows = stmt.query([account_id])?;
            while let Some(row) = rows.next()? {
                out.push(note_row(key, account_id, row)?);
            }
        }
        Some(ids) => {
            let mut stmt = conn
                .prepare_cached(&format!("SELECT {NOTE_COLUMNS} FROM space_notes WHERE account_id = ?1 AND id = ?2"))?;
            for id in ids {
                if let Some(row) = stmt.query(params![account_id, id])?.next()? {
                    out.push(note_row(key, account_id, row)?);
                }
            }
        }
    }
    Ok(out)
}

fn one(conn: &Connection, kind: Kind, account_id: i64, id: i64) -> Result<Map<String, Value>> {
    let found = match kind {
        Kind::Note => notes(conn, account_id, Some(&[id]), true)?,
        Kind::Journal => journal(conn, account_id, Some(&[id]), true)?,
        Kind::Task => tasks(conn, account_id, Some(&[id]))?,
    };
    found.into_iter().next().and_then(|object| object.as_object().cloned()).ok_or_else(|| not_found(kind, id))
}

/// Writes a note's sealed part and plain columns; `None` inserts.
fn write_note(tx: &Transaction<'_>, account_id: i64, id: Option<i64>, object: &Map<String, Value>) -> Result<i64> {
    let state = match object.get("state").and_then(Value::as_str) {
        Some(state @ ("inbox" | "note")) => state.to_owned(),
        None if object.get("state").is_none_or(Value::is_null) => "note".to_owned(),
        _ => return Err(bad("state", "inbox or note")),
    };
    let content = json!({ "text": text(object, "text", MAX_TEXT_CHARS)?, "tags": tags(object)? });
    let sealed = seal_with(&sealer(tx)?, &content.to_string(), &aad("space_notes", account_id))?;
    check_bytes(tx, account_id, "space_notes", id, sealed.len())?;
    let pinned = flag(object, "pinned")?;
    let now = now();
    match id {
        Some(id) => {
            tx.execute(
                "UPDATE space_notes SET state = ?1, pinned = ?2, sealed = ?3, updated_at = ?4 WHERE id = ?5",
                params![state, pinned, sealed, now, id],
            )?;
            Ok(id)
        }
        None => {
            if count(tx, "space_notes", account_id)? >= MAX_NOTES {
                return Err(over_quota(format!("at most {MAX_NOTES} notes")));
            }
            Ok(tx.query_row(
                "INSERT INTO space_notes (account_id, state, pinned, sealed, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5) RETURNING id",
                params![account_id, state, pinned, sealed, now],
                |row| row.get(0),
            )?)
        }
    }
}

// --- Journal -----------------------------------------------------------------------------------

const JOURNAL_COLUMNS: &str = "id, day, private, sealed, created_at, updated_at";

fn journal(conn: &Connection, account_id: i64, ids: Option<&[i64]>, unseal: bool) -> Result<Vec<Value>> {
    let Some(key) = read_key(conn, unseal)? else { return Ok(Vec::new()) };
    let aad = aad("space_journal", account_id);
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {JOURNAL_COLUMNS} FROM space_journal WHERE account_id = ?1 AND (?2 IS NULL OR id = ?2) ORDER BY day"
    ))?;
    let mut out = Vec::new();
    let wanted: Vec<Option<i64>> = match ids {
        None => vec![None],
        Some(ids) => ids.iter().copied().map(Some).collect(),
    };
    for id in wanted {
        let mut rows = stmt.query(params![account_id, id])?;
        while let Some(row) = rows.next()? {
            let content = unseal_content(key.as_ref(), &row.get::<_, Vec<u8>>(3)?, &aad)?;
            out.push(json!({
                "id": format!("sj{}", row.get::<_, i64>(0)?),
                "date": row.get::<_, String>(1)?,
                "text": content["text"],
                "private": row.get::<_, bool>(2)?,
                "createdAt": utc_date(row.get(4)?),
                "updatedAt": utc_date(row.get(5)?),
            }));
        }
    }
    Ok(out)
}

fn write_journal(tx: &Transaction<'_>, account_id: i64, id: Option<i64>, object: &Map<String, Value>) -> Result<i64> {
    let day = object
        .get("date")
        .and_then(Value::as_str)
        .filter(|day| parse_date(day).is_some())
        .ok_or_else(|| bad("date", "a date YYYY-MM-DD"))?;
    let taken: Option<i64> = tx
        .query_row("SELECT id FROM space_journal WHERE account_id = ?1 AND day = ?2", params![account_id, day], |row| {
            row.get(0)
        })
        .optional()?;
    if let Some(other) = taken.filter(|other| Some(*other) != id) {
        // The message is the id: JMAP answers alreadyExists with it as existingId.
        return Err(unsupported("alreadyExists", format!("sj{other}")));
    }
    let content = json!({ "text": text(object, "text", MAX_TEXT_CHARS)? });
    let sealed = seal_with(&sealer(tx)?, &content.to_string(), &aad("space_journal", account_id))?;
    check_bytes(tx, account_id, "space_journal", id, sealed.len())?;
    let private = flag(object, "private")?;
    let now = now();
    match id {
        Some(id) => {
            tx.execute(
                "UPDATE space_journal SET day = ?1, private = ?2, sealed = ?3, updated_at = ?4 WHERE id = ?5",
                params![day, private, sealed, now, id],
            )?;
            Ok(id)
        }
        None => {
            if count(tx, "space_journal", account_id)? >= MAX_NOTES {
                return Err(over_quota(format!("at most {MAX_NOTES} journal entries")));
            }
            Ok(tx.query_row(
                "INSERT INTO space_journal (account_id, day, private, sealed, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5) RETURNING id",
                params![account_id, day, private, sealed, now],
                |row| row.get(0),
            )?)
        }
    }
}

// --- Tasks -------------------------------------------------------------------------------------

fn list_id(conn: &Connection, account_id: i64) -> Result<Option<i64>> {
    Ok(conn
        .query_row("SELECT collection_id FROM space_lists WHERE account_id = ?1", [account_id], |row| row.get(0))
        .optional()?)
}

/// Whether a calendar is someone's Space list: its tasks are `SpaceTask`s.
pub(crate) fn is_list(conn: &Connection, collection: &DavCollection) -> Result<bool> {
    if collection.kind != DavKind::Calendar {
        return Ok(false);
    }
    let mut stmt = conn.prepare_cached("SELECT EXISTS (SELECT 1 FROM space_lists WHERE collection_id = ?1)")?;
    Ok(stmt.query_row([collection.id], |row| row.get(0))?)
}

/// The Space list, made the first time a task is written. Deleting it over CalDAV takes the row
/// with it, and the next task makes a new one.
fn ensure_list(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64) -> Result<DavCollection> {
    if let Some(id) = list_id(tx, account_id)? {
        return own_collection(tx, account_id, id);
    }
    let taken: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM dav_collections WHERE account_id = ?1 AND kind = 'calendar' AND slug = 'space')",
        [account_id],
        |row| row.get(0),
    )?;
    let slug = if taken { format!("space-{}", hex::encode(random_bytes::<4>())) } else { "space".to_owned() };
    let new = NewDavCollection {
        slug,
        display_name: "Space".into(),
        color: Some("#FF4D8DFF".into()),
        components: vec!["VTODO".into()],
        ..Default::default()
    };
    let id = insert_collection(tx, log, account_id, DavKind::Calendar, &new)?;
    tx.execute("UPDATE dav_collections SET is_default = 0 WHERE id = ?1", [id])?;
    tx.execute(
        "UPDATE dav_collections SET timezone = (SELECT timezone FROM dav_collections
             WHERE account_id = ?1 AND kind = 'calendar' AND is_default)
         WHERE id = ?2",
        params![account_id, id],
    )?;
    tx.execute("INSERT INTO space_lists (account_id, collection_id) VALUES (?1, ?2)", params![account_id, id])?;
    own_collection(tx, account_id, id)
}

struct TaskRow {
    id: i64,
    name: String,
    content: String,
    modified_at: i64,
}

fn task_rows(conn: &Connection, collection_id: i64, ids: Option<&[i64]>) -> Result<Vec<TaskRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, name, content, modified_at FROM dav_resources
         WHERE collection_id = ?1 AND component = 'VTODO' AND (?2 IS NULL OR id = ?2) ORDER BY id",
    )?;
    let wanted: Vec<Option<i64>> = match ids {
        None => vec![None],
        Some(ids) => ids.iter().copied().map(Some).collect(),
    };
    let mut out = Vec::new();
    for id in wanted {
        let rows = stmt.query_map(params![collection_id, id], |row| {
            Ok(TaskRow { id: row.get(0)?, name: row.get(1)?, content: row.get(2)?, modified_at: row.get(3)? })
        })?;
        for row in rows {
            out.push(row?);
        }
    }
    Ok(out)
}

fn vtodo(calendar: &mut Component) -> Option<&mut Component> {
    calendar.components.iter_mut().find(|c| c.name == "VTODO")
}

/// The UID of a task (itip's looks at events only).
fn task_uid(content: &str) -> Option<String> {
    Component::parse(content)?.components.iter().find(|c| c.name == "VTODO")?.value("UID").map(str::to_owned)
}

/// DUE as the client sees it: a date, or a local date and time in the account's time zone.
fn read_due(property: &Property, tz: Tz) -> Option<(String, NaiveDate)> {
    let value = property.value.trim();
    if property.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE")) || value.len() == 8 {
        let date = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        return Some((date.format("%Y-%m-%d").to_string(), date));
    }
    let local = match value.strip_suffix('Z') {
        Some(utc) => {
            let at = NaiveDateTime::parse_from_str(utc, "%Y%m%dT%H%M%S").ok()?.and_utc();
            at.with_timezone(&tz).naive_local()
        }
        None => {
            let at = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S").ok()?;
            // shortcut: a TZID that is no IANA name (VTIMEZONE only) is read in the account's zone.
            match property.param("TZID").and_then(|id| id.parse::<Tz>().ok()) {
                Some(zone) if zone != tz => zone.from_local_datetime(&at).earliest()?.with_timezone(&tz).naive_local(),
                _ => at,
            }
        }
    };
    Some((local.format("%Y-%m-%dT%H:%M:%S").to_string(), local.date()))
}

fn task_object(
    conn: &Connection,
    collection_id: i64,
    row: &TaskRow,
    tz: Tz,
    today: NaiveDate,
) -> Result<Option<Value>> {
    let Some(mut calendar) = Component::parse(&row.content) else { return Ok(None) };
    let Some(todo) = vtodo(&mut calendar) else { return Ok(None) };
    let text = |name: &str| todo.value(name).map(unescape).unwrap_or_default();
    let due = todo.property("DUE").and_then(|due| read_due(due, tz));
    let stored = todo.value(BUCKET_PROPERTY).filter(|b| ["today", "soon", "someday"].contains(b));
    let bucket = match (&due, stored) {
        (Some((_, date)), _) if *date <= today => "today",
        (_, Some(bucket)) => bucket,
        (Some(_), None) => "planned",
        (None, None) => "inbox",
    };
    let parent_uid = todo
        .properties_named("RELATED-TO")
        .find(|p| p.param("RELTYPE").is_none_or(|t| t.eq_ignore_ascii_case("PARENT")))
        .map(|p| p.value.clone());
    let parent: Option<i64> = match parent_uid {
        Some(uid) => conn
            .prepare_cached(
                "SELECT id FROM dav_resources WHERE collection_id = ?1 AND uid = ?2 AND component = 'VTODO'",
            )?
            .query_row(params![collection_id, uid], |r| r.get(0))
            .optional()?,
        None => None,
    };
    Ok(Some(json!({
        "id": format!("st{}", row.id),
        "title": text("SUMMARY"),
        "notes": text("DESCRIPTION"),
        "bucket": bucket,
        "due": due.map(|(due, _)| due),
        "done": todo.value("STATUS").is_some_and(|s| s.eq_ignore_ascii_case("COMPLETED")),
        "order": todo.value(ORDER_PROPERTY).and_then(|o| o.trim().parse::<i64>().ok()),
        "parentId": parent.map(|id| format!("st{id}")),
        "updatedAt": utc_date(row.modified_at),
    })))
}

fn tasks(conn: &Connection, account_id: i64, ids: Option<&[i64]>) -> Result<Vec<Value>> {
    let Some(list) = list_id(conn, account_id)? else { return Ok(Vec::new()) };
    let tz = timezone(conn, account_id)?;
    let today = day_of(now(), tz);
    let mut out = Vec::new();
    for row in task_rows(conn, list, ids)? {
        out.extend(task_object(conn, list, &row, tz, today)?);
    }
    Ok(out)
}

fn utc_stamp(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0).unwrap_or_default().format("%Y%m%dT%H%M%SZ").to_string()
}

/// Turns `merged` into the VTODO, touching only what differs from `old`.
#[allow(clippy::too_many_arguments)]
fn write_task(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    list: &DavCollection,
    existing: Option<&TaskRow>,
    old: &Map<String, Value>,
    merged: &Map<String, Value>,
) -> Result<i64> {
    let tz = timezone(tx, account_id)?;
    let now = now();
    let (mut calendar, name, uid) = match existing {
        Some(row) => {
            let calendar = Component::parse(&row.content).ok_or_else(|| forbidden("the stored task is unreadable"))?;
            let uid = task_uid(&row.content).ok_or_else(|| forbidden("the stored task has no UID"))?;
            (calendar, row.name.clone(), uid)
        }
        None => {
            let token = hex::encode(random_bytes::<16>());
            let mut calendar = Component::new("VCALENDAR");
            calendar.set(Property::new("VERSION", "2.0"));
            calendar.set(Property::new("PRODID", "-//UwUMail//Space//EN"));
            let mut todo = Component::new("VTODO");
            let uid = format!("{token}@uwumail");
            todo.set(Property::new("UID", uid.clone()));
            todo.set(Property::new("CREATED", utc_stamp(now)));
            calendar.components.push(todo);
            (calendar, format!("{token}.ics"), uid)
        }
    };
    let changed = |key: &str| merged.get(key) != old.get(key);
    let parent_uid = match merged.get("parentId") {
        Some(Value::String(parent)) if changed("parentId") => {
            let id = parse_prefixed("st", parent).ok_or_else(|| bad("parentId", "a task id"))?;
            let rows = task_rows(tx, list.id, Some(&[id]))?;
            let parent = rows.first().ok_or_else(|| bad("parentId", "no such task"))?;
            // No task may end up its own ancestor.
            let mut cursor = Some(parent.id);
            for _ in 0..100 {
                let Some(current) = cursor else { break };
                if existing.is_some_and(|row| row.id == current) {
                    return Err(bad("parentId", "a task cannot be below itself"));
                }
                let row = task_rows(tx, list.id, Some(&[current]))?.pop();
                cursor = row
                    .and_then(|row| task_object(tx, list.id, &row, tz, NaiveDate::MIN).ok().flatten())
                    .and_then(|object| object["parentId"].as_str().and_then(|p| parse_prefixed("st", p)));
            }
            task_uid(&parent.content)
        }
        _ => None,
    };
    let todo = vtodo(&mut calendar).ok_or_else(|| forbidden("the stored task has no VTODO"))?;
    if changed("title") {
        let title = text(merged, "title", MAX_TITLE_CHARS)?;
        todo.set(Property::new("SUMMARY", escape(&title)));
    }
    if changed("notes") {
        match text(merged, "notes", MAX_TEXT_CHARS)? {
            notes if notes.is_empty() => todo.remove("DESCRIPTION"),
            notes => todo.set(Property::new("DESCRIPTION", escape(&notes))),
        }
    }
    if changed("due") {
        // A DTSTART a client wrote next to DUE could end up after it or of another value type.
        todo.remove("DTSTART");
        todo.remove("DUE");
        match merged.get("due") {
            None | Some(Value::Null) => {}
            Some(Value::String(due)) if due.len() == 10 => {
                let date = parse_date(due).ok_or_else(|| bad("due", "YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS"))?;
                let mut property = Property::new("DUE", date.format("%Y%m%d").to_string());
                property.set_param("VALUE", "DATE");
                todo.set(property);
            }
            Some(Value::String(due)) => {
                let local = NaiveDateTime::parse_from_str(due, "%Y-%m-%dT%H:%M:%S")
                    .ok()
                    .and_then(|local| tz.from_local_datetime(&local).earliest())
                    .ok_or_else(|| bad("due", "YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS"))?;
                todo.set(Property::new("DUE", utc_stamp(local.timestamp())));
            }
            Some(_) => return Err(bad("due", "YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS")),
        }
    }
    if changed("bucket") {
        match merged.get("bucket").and_then(Value::as_str) {
            Some(bucket @ ("today" | "soon" | "someday")) => todo.set(Property::new(BUCKET_PROPERTY, bucket)),
            Some("inbox" | "planned") => todo.remove(BUCKET_PROPERTY),
            _ => return Err(bad("bucket", BUCKETS.join(", "))),
        }
    }
    if changed("done") {
        if todo.property("RRULE").is_some() {
            // Completing one occurrence needs RECURRENCE-ID handling; the whole series would end.
            return Err(bad("done", "a repeating task is ticked off in its calendar app"));
        }
        if flag(merged, "done")? {
            todo.set(Property::new("STATUS", "COMPLETED"));
            todo.set(Property::new("COMPLETED", utc_stamp(now)));
            todo.set(Property::new("PERCENT-COMPLETE", "100"));
        } else {
            todo.set(Property::new("STATUS", "NEEDS-ACTION"));
            todo.remove("COMPLETED");
            todo.remove("PERCENT-COMPLETE");
        }
    }
    if changed("order") {
        match merged.get("order") {
            None | Some(Value::Null) => todo.remove(ORDER_PROPERTY),
            Some(order) => {
                let order = order.as_i64().ok_or_else(|| bad("order", "an integer"))?;
                todo.set(Property::new(ORDER_PROPERTY, order.to_string()));
            }
        }
    }
    if changed("parentId") {
        todo.properties.retain(|p| {
            p.name != "RELATED-TO" || p.param("RELTYPE").is_some_and(|t| !t.eq_ignore_ascii_case("PARENT"))
        });
        if let Some(parent) = parent_uid {
            let mut property = Property::new("RELATED-TO", parent);
            property.set_param("RELTYPE", "PARENT");
            todo.set(property);
        }
    }
    todo.set(Property::new("DTSTAMP", utc_stamp(now)));
    todo.set(Property::new("LAST-MODIFIED", utc_stamp(now)));
    let content = calendar.to_ics();
    let checked = crate::ical::check_calendar(&content, &list.components)
        .map_err(|refused| forbidden(format!("the task cannot be stored: {refused:?}")))?;
    let write = DavWrite {
        name,
        content,
        uid,
        component: checked.component,
        starts_at: checked.starts_at,
        ends_at: checked.ends_at,
    };
    match put_entry(tx, log, list, &write, &DavPrecondition::default())? {
        (DavWriteOutcome::Created { .. } | DavWriteOutcome::Updated { .. }, Some(id)) => Ok(id),
        _ => Err(StoreError::Internal("a Space task was not stored".into())),
    }
}

/// The bucket asked for has to be the one the task reads as afterwards; "planned" needs a due
/// date, a task due by today is "today".
fn check_bucket(asked: Option<&Value>, stored: &Map<String, Value>) -> Result<()> {
    match asked {
        Some(asked) if Some(asked) != stored.get("bucket") => Err(bad(
            "bucket",
            format!("the task reads as {}: planned needs a due date, a task due by today is today", stored["bucket"]),
        )),
        _ => Ok(()),
    }
}

// --- Store -------------------------------------------------------------------------------------

/// What an empty object of a kind holds, so a create is a patch on it.
fn blank(kind: Kind) -> Map<String, Value> {
    let blank = match kind {
        Kind::Note => json!({ "state": "note", "text": "", "tags": [], "pinned": false }),
        Kind::Journal => json!({ "date": null, "text": "", "private": false }),
        Kind::Task => {
            json!({ "title": "", "notes": "", "bucket": "inbox", "due": null, "done": false, "order": null, "parentId": null })
        }
    };
    blank.as_object().cloned().unwrap_or_default()
}

fn type_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Note => NOTE_TYPE,
        Kind::Journal => JOURNAL_TYPE,
        Kind::Task => TASK_TYPE,
    }
}

fn create(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    kind: Kind,
    input: &Map<String, Value>,
) -> Result<Value> {
    let blank = blank(kind);
    let merged = merge(kind, &blank, input)?;
    let id = match kind {
        Kind::Note => write_note(tx, account_id, None, &merged)?,
        Kind::Journal => write_journal(tx, account_id, None, &merged)?,
        Kind::Task => {
            let list = ensure_list(tx, log, account_id)?;
            write_task(tx, log, account_id, &list, None, &Map::new(), &merged)?
        }
    };
    if kind != Kind::Task {
        log.record(tx, type_of(kind), id, "created")?;
    }
    let stored = one(tx, kind, account_id, id)?;
    if kind == Kind::Task {
        check_bucket(input.get("bucket"), &stored)?;
    }
    Ok(Value::Object(stored))
}

fn update(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    kind: Kind,
    id: i64,
    patch: &Map<String, Value>,
) -> Result<Value> {
    let old = one(tx, kind, account_id, id)?;
    let merged = merge(kind, &old, patch)?;
    if merged == old {
        return Ok(Value::Object(old));
    }
    match kind {
        Kind::Note => {
            write_note(tx, account_id, Some(id), &merged)?;
        }
        Kind::Journal => {
            write_journal(tx, account_id, Some(id), &merged)?;
        }
        Kind::Task => {
            let list = ensure_list(tx, log, account_id)?;
            let row = task_rows(tx, list.id, Some(&[id]))?.pop().ok_or_else(|| not_found(kind, id))?;
            write_task(tx, log, account_id, &list, Some(&row), &old, &merged)?;
        }
    }
    if kind != Kind::Task {
        log.record(tx, type_of(kind), id, "updated")?;
    }
    let stored = one(tx, kind, account_id, id)?;
    if kind == Kind::Task && patch.get("bucket") != old.get("bucket") {
        check_bucket(patch.get("bucket"), &stored)?;
    }
    Ok(Value::Object(stored))
}

fn destroy(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, kind: Kind, id: i64) -> Result<()> {
    match kind {
        Kind::Note => {
            // Notes made from this one lose their source.
            let mut stmt = tx.prepare("SELECT id FROM space_notes WHERE source_id = ?1 AND account_id = ?2")?;
            let children: Vec<i64> =
                stmt.query_map(params![id, account_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
            drop(stmt);
            if tx.execute("DELETE FROM space_notes WHERE id = ?1 AND account_id = ?2", params![id, account_id])? == 0 {
                return Err(not_found(kind, id));
            }
            log.record(tx, NOTE_TYPE, id, "destroyed")?;
            for child in children {
                log.record(tx, NOTE_TYPE, child, "updated")?;
            }
        }
        Kind::Journal => {
            if tx.execute("DELETE FROM space_journal WHERE id = ?1 AND account_id = ?2", params![id, account_id])? == 0
            {
                return Err(not_found(kind, id));
            }
            log.record(tx, JOURNAL_TYPE, id, "destroyed")?;
        }
        Kind::Task => {
            let Some(list) = list_id(tx, account_id)? else { return Err(not_found(kind, id)) };
            let list = own_collection(tx, account_id, list)?;
            let row = task_rows(tx, list.id, Some(&[id]))?.pop().ok_or_else(|| not_found(kind, id))?;
            delete_entry(tx, log, &list, &row.name, None)?;
        }
    }
    Ok(())
}

impl Store {
    /// The objects of a kind; all of the account's with `ids` `None`, unknown ids left out.
    pub async fn space_get(&self, account_id: i64, kind: Kind, ids: Option<Vec<i64>>) -> Result<Vec<Value>> {
        self.space_read(account_id, kind, ids, true).await
    }

    async fn space_read(&self, account_id: i64, kind: Kind, ids: Option<Vec<i64>>, unseal: bool) -> Result<Vec<Value>> {
        self.read(move |conn| match kind {
            Kind::Note => notes(conn, account_id, ids.as_deref(), unseal),
            Kind::Journal => journal(conn, account_id, ids.as_deref(), unseal),
            Kind::Task => tasks(conn, account_id, ids.as_deref()),
        })
        .await
    }

    /// The ids a /query finds, sorted.
    pub async fn space_query(
        &self,
        account_id: i64,
        kind: Kind,
        filter: Option<Value>,
        sort: Option<Value>,
    ) -> Result<Vec<i64>> {
        // Only a filter by text or tag needs the sealed part; sorts are all on plain columns.
        let unseal =
            filter.as_ref().and_then(Value::as_object).is_some_and(|f| f.contains_key("text") || f.contains_key("tag"));
        let all = self.space_read(account_id, kind, None, unseal).await?;
        query(kind, all, filter.as_ref(), sort.as_ref())
    }

    pub async fn space_create(&self, account_id: i64, kind: Kind, object: Map<String, Value>) -> Result<Value> {
        self.space_write(account_id, move |tx, log| create(tx, log, account_id, kind, &object)).await
    }

    pub async fn space_update(&self, account_id: i64, kind: Kind, id: i64, patch: Map<String, Value>) -> Result<Value> {
        self.space_write(account_id, move |tx, log| update(tx, log, account_id, kind, id, &patch)).await
    }

    pub async fn space_destroy(&self, account_id: i64, kind: Kind, id: i64) -> Result<()> {
        self.space_write(account_id, move |tx, log| destroy(tx, log, account_id, kind, id)).await
    }

    /// Keeps raw text as a note in the inbox before anything else looks at it.
    pub async fn space_capture(&self, account_id: i64, text: String) -> Result<Value> {
        if text.trim().is_empty() {
            return Err(bad("text", "write something"));
        }
        let object = json!({ "state": "inbox", "text": text });
        self.space_create(account_id, Kind::Note, object.as_object().cloned().unwrap_or_default()).await
    }

    async fn space_write<T: Send + 'static>(
        &self,
        account_id: i64,
        f: impl FnOnce(&Transaction<'_>, &mut ChangeLog) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (value, logged) = self
            .write(move |tx| {
                let mut log = ChangeLog::new(account_id);
                let value = f(tx, &mut log)?;
                Ok((value, log.modseq()))
            })
            .await?;
        self.notify_log(account_id, logged);
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_filters_and_sorts_with_nulls_last() {
        let tasks = vec![
            json!({ "id": "st1", "title": "Milch", "notes": "", "bucket": "today", "order": null, "done": false }),
            json!({ "id": "st2", "title": "Steuer", "notes": "Belege", "bucket": "soon", "order": 2, "done": false }),
            json!({ "id": "st3", "title": "Abwasch", "notes": "", "bucket": "today", "order": 1, "done": true }),
        ];
        assert_eq!(query(Kind::Task, tasks.clone(), None, None).unwrap(), [3, 2, 1]);
        let today = json!({ "bucket": "today" });
        assert_eq!(query(Kind::Task, tasks.clone(), Some(&today), None).unwrap(), [3, 1]);
        let text = json!({ "text": "BELEG" });
        assert_eq!(query(Kind::Task, tasks.clone(), Some(&text), None).unwrap(), [2]);
        let down = json!([{ "property": "order", "isAscending": false }]);
        assert_eq!(query(Kind::Task, tasks.clone(), None, Some(&down)).unwrap(), [2, 3, 1]);
        let wrong = json!({ "tag": "x" });
        assert!(matches!(
            query(Kind::Task, tasks, Some(&wrong), None),
            Err(StoreError::Rule { code: "unsupportedFilter", .. })
        ));
    }

    #[test]
    fn due_reads_as_date_or_local_time() {
        let tz: Tz = "Europe/Berlin".parse().unwrap();
        let mut date = Property::new("DUE", "20261224");
        date.set_param("VALUE", "DATE");
        assert_eq!(read_due(&date, tz).unwrap().0, "2026-12-24");
        assert_eq!(read_due(&Property::new("DUE", "20261224T080000Z"), tz).unwrap().0, "2026-12-24T09:00:00");
        assert!(read_due(&Property::new("DUE", "morgen"), tz).is_none());
        let mut zoned = Property::new("DUE", "20261224T080000");
        zoned.set_param("TZID", "America/New_York");
        assert_eq!(read_due(&zoned, tz).unwrap().0, "2026-12-24T14:00:00");
        zoned.set_param("TZID", "Custom/Zone");
        assert_eq!(read_due(&zoned, tz).unwrap().0, "2026-12-24T08:00:00");
    }

    #[test]
    fn server_set_properties_are_only_echoed() {
        let old = json!({ "id": "sn1", "text": "a" }).as_object().cloned().unwrap();
        let echo = json!({ "id": "sn1", "text": "b" }).as_object().cloned().unwrap();
        assert_eq!(merge(Kind::Note, &old, &echo).unwrap()["text"], "b");
        let other = json!({ "id": "sn2" }).as_object().cloned().unwrap();
        assert!(merge(Kind::Note, &old, &other).is_err());
        let path = json!({ "tags/0": "x" }).as_object().cloned().unwrap();
        assert!(merge(Kind::Note, &old, &path).is_err());
    }
}
