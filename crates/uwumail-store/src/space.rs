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
use chrono::{Datelike, NaiveDate, NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use crate::birthdays::escape;
use crate::dav::{
    ChangeLog, DavCollection, DavKind, DavPrecondition, DavWrite, DavWriteOutcome, NewDavCollection, delete_entry,
    insert_collection, own_collection, put_entry,
};
use crate::fetch::{existing_sealer, seal_bytes, seal_with, sealer, unseal_bytes, unseal_with};
use crate::itip::{Component, Property, unescape};
use crate::prm::{bad, day_of, forbidden, over_quota, parse_date, utc_date};
// Europe/Berlin while the default calendar has no zone, so "at 9" is not 9 UTC.
use crate::prm2::parse_prefixed;
use crate::shipments::timezone;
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
/// The note an AI result came from, on tasks and events (`sn12`).
pub const SOURCE_PROPERTY: &str = "X-UWUMAIL-SPACE-SOURCE";
/// What a note, journal entry or task may be linked to.
pub const LINK_TYPES: [&str; 4] = ["contact", "email", "event", "document"];
pub const MAX_LINKS: usize = 50;
const MAX_LINK_ID_CHARS: usize = 256;
/// Photos of one journal entry, one photo, and all of an account's together.
pub const MAX_PHOTOS: usize = 20;
pub const MAX_PHOTO_BYTES: usize = 15 * 1024 * 1024;
pub const MAX_PHOTO_TOTAL: i64 = 512 * 1024 * 1024;
const MAX_MOOD_LABEL_CHARS: usize = 32;
const MAX_PROMPT_CHARS: usize = 500;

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
            Kind::Note => &["state", "text", "tags", "pinned", "links"],
            Kind::Journal => &["date", "text", "private", "mood", "moodLabel", "prompt", "photos", "links"],
            Kind::Task => &["title", "notes", "bucket", "due", "alert", "done", "order", "parentId", "links"],
        }
    }

    fn filters(self) -> &'static [&'static str] {
        match self {
            Kind::Note => &["state", "pinned", "tag", "text"],
            Kind::Journal => &["after", "before", "private", "review", "text"],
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
        "review" => object["review"].is_object() == (wanted == true),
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
            "pinned" | "private" | "done" | "review" => value.is_boolean(),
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

/// The sealing key for a Space write. Never a new one while sealed Space rows exist: after a lost
/// `fetch.secret_key`, new rows under a fresh key would hide that the old ones no longer open.
fn space_sealer(conn: &Connection) -> Result<LessSafeKey> {
    if let Some(key) = existing_sealer(conn)? {
        return Ok(key);
    }
    let sealed: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM space_notes) OR EXISTS (SELECT 1 FROM space_journal)
             OR EXISTS (SELECT 1 FROM space_photos)",
        [],
        |row| row.get(0),
    )?;
    if sealed {
        tracing::error!("the sealing key (fetch.secret_key) is gone while sealed Space data exists: restore it");
        return Err(StoreError::Internal("the server's sealing key is missing".into()));
    }
    sealer(conn)
}

fn unseal_content(key: Option<&LessSafeKey>, sealed: &[u8], aad: &[u8]) -> Result<Value> {
    let Some(key) = key else { return Ok(Value::Null) };
    serde_json::from_str(&unseal_with(key, sealed, aad)?)
        .map_err(|_| StoreError::Internal("a sealed Space entry is not JSON".into()))
}

fn count(conn: &Connection, table: &str, account_id: i64) -> Result<i64> {
    Ok(conn.query_row(&format!("SELECT count(*) FROM {table} WHERE account_id = ?1"), [account_id], |row| row.get(0))?)
}

/// `max`, or the account's quota when it has a smaller one (like DAV's budget).
fn budget(conn: &Connection, account_id: i64, max: i64) -> Result<i64> {
    let quota: Option<i64> = conn
        .query_row("SELECT quota_bytes FROM accounts WHERE id = ?1", [account_id], |row| row.get(0))
        .optional()?
        .flatten();
    Ok(quota.filter(|quota| *quota > 0).map_or(max, |quota| quota.min(max)))
}

/// Refuses a write that would take the account's sealed text over [`MAX_BYTES`] (or a smaller
/// quota); `replacing` is the row being rewritten, whose old size does not count.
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
    let max = budget(conn, account_id, MAX_BYTES)?;
    if used + size as i64 > max {
        return Err(over_quota(format!("notes and journal hold at most {max} bytes")));
    }
    Ok(())
}

// --- Notes -------------------------------------------------------------------------------------

const NOTE_COLUMNS: &str = "id, state, pinned, source_id, sealed, created_at, updated_at";

/// A note, or `None` (logged) for one that cannot be unsealed, so it does not take every read down.
fn note_row(
    conn: &Connection,
    key: Option<&LessSafeKey>,
    account_id: i64,
    row: &rusqlite::Row<'_>,
    with_links: bool,
) -> Result<Option<Value>> {
    let id = format!("sn{}", row.get::<_, i64>(0)?);
    let content = match unseal_content(key, &row.get::<_, Vec<u8>>(4)?, &aad("space_notes", account_id)) {
        Ok(content) => content,
        Err(err) => {
            tracing::warn!(account_id, id, %err, "a Space note cannot be unsealed: left out");
            return Ok(None);
        }
    };
    Ok(Some(json!({
        "links": if key.is_some() && with_links { links(conn, &id)? } else { Value::Null },
        "id": id,
        "state": row.get::<_, String>(1)?,
        "text": content["text"],
        "tags": content["tags"],
        // What the AI made of the note; `null` like the text when not unsealed.
        "results": if content.is_null() { Value::Null } else { content.get("results").cloned().unwrap_or(json!([])) },
        // Why the last sort made nothing (`nothingFound`, `overQuota`, `unavailable`, `failed`).
        "sortError": content.get("sortError").cloned().unwrap_or(Value::Null),
        "pinned": row.get::<_, bool>(2)?,
        "sourceNoteId": row.get::<_, Option<i64>>(3)?.map(|id| format!("sn{id}")),
        "createdAt": utc_date(row.get(5)?),
        "updatedAt": utc_date(row.get(6)?),
    })))
}

/// Notes with their text and tags, or with those `null` when `unseal` is false (a /query that
/// needs neither); `links` only `with_links` (a /query filters on none).
fn notes(
    conn: &Connection,
    account_id: i64,
    ids: Option<&[i64]>,
    unseal: bool,
    with_links: bool,
) -> Result<Vec<Value>> {
    let Some(key) = read_key(conn, unseal)? else { return Ok(Vec::new()) };
    let key = key.as_ref();
    let mut out = Vec::new();
    match ids {
        None => {
            let mut stmt =
                conn.prepare(&format!("SELECT {NOTE_COLUMNS} FROM space_notes WHERE account_id = ?1 ORDER BY id"))?;
            let mut rows = stmt.query([account_id])?;
            while let Some(row) = rows.next()? {
                out.extend(note_row(conn, key, account_id, row, with_links)?);
            }
        }
        Some(ids) => {
            let mut stmt = conn
                .prepare_cached(&format!("SELECT {NOTE_COLUMNS} FROM space_notes WHERE account_id = ?1 AND id = ?2"))?;
            for id in ids {
                if let Some(row) = stmt.query(params![account_id, id])?.next()? {
                    out.extend(note_row(conn, key, account_id, row, with_links)?);
                }
            }
        }
    }
    Ok(out)
}

fn one(conn: &Connection, kind: Kind, account_id: i64, id: i64) -> Result<Map<String, Value>> {
    let found = match kind {
        Kind::Note => notes(conn, account_id, Some(&[id]), true, true)?,
        Kind::Journal => journal(conn, account_id, Some(&[id]), true, true)?,
        Kind::Task => tasks(conn, account_id, Some(&[id]))?,
    };
    found.into_iter().next().and_then(|object| object.as_object().cloned()).ok_or_else(|| not_found(kind, id))
}

/// Writes a note's sealed part and plain columns; `None` inserts.
fn write_note(tx: &Transaction<'_>, account_id: i64, id: Option<i64>, object: &Map<String, Value>) -> Result<i64> {
    let state = match object.get("state").and_then(Value::as_str) {
        // `processed` is set by the server only; create and update refuse it from clients.
        Some(state @ ("inbox" | "note" | "processed")) => state.to_owned(),
        None if object.get("state").is_none_or(Value::is_null) => "note".to_owned(),
        _ => return Err(bad("state", "inbox or note")),
    };
    let results = object.get("results").filter(|r| r.is_array()).cloned().unwrap_or(json!([]));
    let sort_error = object.get("sortError").filter(|e| e.is_string()).cloned().unwrap_or(Value::Null);
    let content = json!({ "text": text(object, "text", MAX_TEXT_CHARS)?, "tags": tags(object)?, "results": results,
        "sortError": sort_error });
    let sealed = seal_with(&space_sealer(tx)?, &content.to_string(), &aad("space_notes", account_id))?;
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

const JOURNAL_COLUMNS: &str = "id, day, private, sealed, created_at, updated_at, review";
/// A year review still running after this long was cut off (a restart): it reads as failed.
const REVIEW_STALE_SECS: i64 = 3_600;

fn journal(
    conn: &Connection,
    account_id: i64,
    ids: Option<&[i64]>,
    unseal: bool,
    with_links: bool,
) -> Result<Vec<Value>> {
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
            let id = format!("sj{}", row.get::<_, i64>(0)?);
            let content = match unseal_content(key.as_ref(), &row.get::<_, Vec<u8>>(3)?, &aad) {
                Ok(content) => content,
                // Left out rather than taking every read of the journal down.
                Err(err) => {
                    tracing::warn!(account_id, id, %err, "a Space journal entry cannot be unsealed: left out");
                    continue;
                }
            };
            let sealed = |key: &str, empty: Value| {
                if content.is_null() { Value::Null } else { content.get(key).cloned().unwrap_or(empty) }
            };
            out.push(json!({
                "links": if content.is_null() || !with_links { Value::Null } else { links(conn, &id)? },
                "id": id,
                "date": row.get::<_, String>(1)?,
                "text": content["text"],
                "mood": sealed("mood", Value::Null),
                "moodLabel": sealed("moodLabel", Value::Null),
                "prompt": sealed("prompt", Value::Null),
                "photos": sealed("photos", json!([])),
                "private": row.get::<_, bool>(2)?,
                // Unsealed or not, a review reads as an object, so a /query can filter by it.
                "review": match (row.get::<_, bool>(6)?, content.is_null()) {
                    (false, _) => Value::Null,
                    (true, true) => json!({}),
                    (true, false) => year_review(&content, row.get(5)?),
                },
                "createdAt": utc_date(row.get(4)?),
                "updatedAt": utc_date(row.get(5)?),
            }));
        }
    }
    Ok(out)
}

/// The `review` of a year review entry (docs/jmap-space.md#year-review); one still pending after
/// [`REVIEW_STALE_SECS`] was cut off and reads as failed.
fn year_review(content: &Value, updated_at: i64) -> Value {
    let mut review = content.get("review").cloned().unwrap_or(Value::Null);
    if review["pending"] == true && updated_at < now() - REVIEW_STALE_SECS {
        review["pending"] = json!(false);
        review["error"] = json!("failed");
    }
    review
}

fn write_journal(tx: &Transaction<'_>, account_id: i64, id: Option<i64>, object: &Map<String, Value>) -> Result<i64> {
    let day = object
        .get("date")
        .and_then(Value::as_str)
        .filter(|day| parse_date(day).is_some())
        .ok_or_else(|| bad("date", "a date YYYY-MM-DD"))?;
    // A year review is an entry of its own: it never takes the day from the day's entry.
    let review = object.get("review").filter(|review| review.is_object());
    let taken: Option<i64> = tx
        .query_row(
            "SELECT id FROM space_journal WHERE account_id = ?1 AND day = ?2 AND review = 0",
            params![account_id, day],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(other) = taken.filter(|other| Some(*other) != id && review.is_none()) {
        // The message is the id: JMAP answers alreadyExists with it as existingId.
        return Err(unsupported("alreadyExists", format!("sj{other}")));
    }
    let mood = match object.get("mood") {
        None | Some(Value::Null) => Value::Null,
        Some(mood) if mood.as_i64().is_some_and(|m| (1..=5).contains(&m)) => mood.clone(),
        Some(_) => return Err(bad("mood", "1 to 5 or null")),
    };
    let photos = photo_ids(tx, account_id, id, object.get("photos"))?;
    let mut content = json!({
        "text": text(object, "text", MAX_TEXT_CHARS)?,
        "mood": mood,
        "moodLabel": optional_text(object, "moodLabel", MAX_MOOD_LABEL_CHARS)?,
        "prompt": optional_text(object, "prompt", MAX_PROMPT_CHARS)?,
        "photos": photos.iter().map(|id| photo_blob_id(*id)).collect::<Vec<_>>(),
    });
    if let Some(review) = review {
        content["review"] = review.clone();
    }
    let sealed = seal_with(&space_sealer(tx)?, &content.to_string(), &aad("space_journal", account_id))?;
    check_bytes(tx, account_id, "space_journal", id, sealed.len())?;
    let private = flag(object, "private")?;
    let now = now();
    let id = match id {
        Some(id) => {
            tx.execute(
                "UPDATE space_journal SET day = ?1, private = ?2, sealed = ?3, updated_at = ?4 WHERE id = ?5",
                params![day, private, sealed, now, id],
            )?;
            id
        }
        None => {
            if count(tx, "space_journal", account_id)? >= MAX_NOTES {
                return Err(over_quota(format!("at most {MAX_NOTES} journal entries")));
            }
            tx.query_row(
                "INSERT INTO space_journal (account_id, day, private, sealed, created_at, updated_at, review)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6) RETURNING id",
                params![account_id, day, private, sealed, now, review.is_some()],
                |row| row.get(0),
            )?
        }
    };
    // The entry's photos are these now; one taken out is gone, and so are photos added a day ago
    // that no entry took.
    let list = serde_json::to_string(&photos).unwrap_or_default();
    tx.execute(
        "DELETE FROM space_photos WHERE account_id = ?1
             AND (journal_id = ?2 OR (journal_id IS NULL AND created_at < ?3))
             AND id NOT IN (SELECT value FROM json_each(?4))",
        params![account_id, id, now - 86_400, list],
    )?;
    tx.execute(
        "UPDATE space_photos SET journal_id = ?1 WHERE account_id = ?2 AND id IN (SELECT value FROM json_each(?3))",
        params![id, account_id, list],
    )?;
    Ok(id)
}

fn optional_text(object: &Map<String, Value>, key: &str, max: usize) -> Result<Value> {
    let value = text(object, key, max)?;
    let value = value.trim();
    Ok(if value.is_empty() { Value::Null } else { json!(value) })
}

// --- Photos ------------------------------------------------------------------------------------

/// A journal photo's blob id (`J5`), downloaded like any blob.
pub fn photo_blob_id(id: i64) -> String {
    format!("J{id}")
}

/// The type of a photo by its first bytes, never by what an upload claimed.
pub fn photo_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("image/png"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [_, _, _, _, b'f', b't', b'y', b'p', brand @ ..] if brand.len() >= 4 => match &brand[..4] {
            b"heic" | b"heix" | b"mif1" | b"msf1" => Some("image/heic"),
            b"avif" => Some("image/avif"),
            _ => None,
        },
        _ => None,
    }
}

/// The photos a journal write names: blob ids of photos of this account that are free or already
/// the entry's own (`id`).
fn photo_ids(tx: &Transaction<'_>, account_id: i64, id: Option<i64>, value: Option<&Value>) -> Result<Vec<i64>> {
    let list = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) if list.len() <= MAX_PHOTOS => list,
        Some(_) => return Err(bad("photos", format!("a list of at most {MAX_PHOTOS} blob ids"))),
    };
    let mut stmt = tx.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM space_photos WHERE id = ?1 AND account_id = ?2
             AND (journal_id IS NULL OR journal_id IS ?3))",
    )?;
    let mut out = Vec::new();
    for photo in list {
        let photo =
            photo.as_str().and_then(|p| parse_prefixed("J", p)).ok_or_else(|| bad("photos", "unknown photo"))?;
        if !stmt.query_row(params![photo, account_id, id], |row| row.get::<_, bool>(0))? {
            return Err(bad("photos", "unknown photo"));
        }
        if !out.contains(&photo) {
            out.push(photo);
        }
    }
    Ok(out)
}

// --- Links -------------------------------------------------------------------------------------

/// An item's links, in the order they were given.
fn links(conn: &Connection, item: &str) -> Result<Value> {
    let mut stmt =
        conn.prepare_cached("SELECT target_type, target_id FROM space_links WHERE item = ?1 ORDER BY position")?;
    let rows =
        stmt.query_map([item], |row| Ok(json!({ "type": row.get::<_, String>(0)?, "id": row.get::<_, String>(1)? })))?;
    Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
}

/// Replaces an item's links. Targets are ids as the client knows them; they are not looked up.
fn write_links(tx: &Transaction<'_>, account_id: i64, item: &str, value: Option<&Value>) -> Result<()> {
    let list = match value {
        None | Some(Value::Null) => &Vec::new(),
        Some(Value::Array(list)) if list.len() <= MAX_LINKS => list,
        Some(_) => return Err(bad("links", format!("a list of at most {MAX_LINKS} links"))),
    };
    tx.execute("DELETE FROM space_links WHERE item = ?1", [item])?;
    let mut stmt = tx.prepare_cached(
        "INSERT OR IGNORE INTO space_links (account_id, item, target_type, target_id, position)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (position, link) in list.iter().enumerate() {
        let kind = link["type"].as_str().filter(|t| LINK_TYPES.contains(t));
        let id = link["id"].as_str().filter(|id| {
            !id.is_empty() && id.chars().count() <= MAX_LINK_ID_CHARS && !id.chars().any(char::is_control)
        });
        let fits = link.as_object().is_some_and(|o| o.keys().all(|k| k == "type" || k == "id"));
        let (Some(kind), Some(id), true) = (kind, id, fits) else {
            return Err(bad("links", format!("each link is {{type, id}}, type one of {}", LINK_TYPES.join(", "))));
        };
        stmt.execute(params![account_id, item, kind, id, position as i64])?;
    }
    Ok(())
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
        "alert": alarms(todo, tz).into_iter().map(|(_, at)| at).min().map(|at| local_text(at, tz)),
        "done": todo.value("STATUS").is_some_and(|s| s.eq_ignore_ascii_case("COMPLETED")),
        "order": todo.value(ORDER_PROPERTY).and_then(|o| o.trim().parse::<i64>().ok()),
        "parentId": parent.map(|id| format!("st{id}")),
        "sourceNoteId": todo.value(SOURCE_PROPERTY).filter(|s| parse_prefixed("sn", s).is_some()),
        "completedAt": todo.property("COMPLETED").and_then(|p| instant(p, tz)).map(utc_date),
        "repeats": todo.property("RRULE").is_some(),
        "links": links(conn, &format!("st{}", row.id))?,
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

/// A local `YYYY-MM-DDTHH:MM:SS` in `tz` as a Unix time; the earlier of a doubled hour. Years
/// outside 1970..=9999 are refused (chrono accepts up to +262142, where the arithmetic overflows).
fn local_time(text: &str, tz: Tz) -> Option<i64> {
    let local = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S").ok()?;
    (1970..=9999).contains(&chrono::Datelike::year(&local)).then_some(())?;
    local_stamp(local, tz)
}

/// A local time in `tz` as a Unix time: the earlier of a doubled hour, and a time skipped by the
/// clock change (02:30 on the spring day) an hour later.
fn local_stamp(local: NaiveDateTime, tz: Tz) -> Option<i64> {
    let at = tz
        .from_local_datetime(&local)
        .earliest()
        .or_else(|| tz.from_local_datetime(&local.checked_add_signed(chrono::Duration::hours(1))?).earliest())?;
    Some(at.timestamp())
}

fn local_text(at: i64, tz: Tz) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .unwrap_or_default()
        .with_timezone(&tz)
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

/// A DATE-TIME value as a Unix time: UTC, with an IANA `TZID`, or else floating in `tz`.
fn instant(property: &Property, tz: Tz) -> Option<i64> {
    let value = property.value.trim();
    if let Some(utc) = value.strip_suffix('Z') {
        return Some(NaiveDateTime::parse_from_str(utc, "%Y%m%dT%H%M%S").ok()?.and_utc().timestamp());
    }
    let zone = property.param("TZID").and_then(|id| id.parse::<Tz>().ok()).unwrap_or(tz);
    match NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S") {
        Ok(local) => local_stamp(local, zone),
        // A date: midnight there.
        Err(_) => local_stamp(NaiveDate::parse_from_str(value, "%Y%m%d").ok()?.and_time(chrono::NaiveTime::MIN), zone),
    }
}

/// When the VALARMs of a task go off (RFC 5545, 3.8.6.3), by alarm id: an absolute TRIGGER, or a
/// duration from DTSTART (`RELATED=START`, the default) or DUE (`RELATED=END`); a task without the
/// one named counts from the other. Alarms acknowledged at or after their time are left out.
fn alarms(todo: &Component, tz: Tz) -> Vec<(String, i64)> {
    let start = todo.property("DTSTART").and_then(|p| instant(p, tz));
    let due = todo.property("DUE").and_then(|p| instant(p, tz));
    let mut out = Vec::new();
    for (index, alarm) in todo.components.iter().filter(|c| c.name == "VALARM").enumerate() {
        let Some(trigger) = alarm.property("TRIGGER") else { continue };
        let at = if trigger.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE-TIME")) {
            instant(trigger, tz)
        } else {
            let base = if trigger.param("RELATED").is_some_and(|r| r.eq_ignore_ascii_case("END")) {
                due.or(start)
            } else {
                start.or(due)
            };
            base.zip(duration_secs(&trigger.value)).and_then(|(base, offset)| base.checked_add(offset))
        };
        let Some(at) = at else { continue };
        if alarm.property("ACKNOWLEDGED").and_then(|p| instant(p, tz)).is_some_and(|ack| ack >= at) {
            continue;
        }
        let id = alarm
            .value("X-WR-ALARMUID")
            .or_else(|| alarm.value("UID"))
            .map_or_else(|| index.to_string(), str::to_owned);
        out.push((id, at));
    }
    out
}

/// A signed iCalendar duration (`-PT15M`, `P1D`, `PT0S`) in seconds (RFC 5545, 3.3.6).
fn duration_secs(value: &str) -> Option<i64> {
    let value = value.trim();
    let (sign, value) = match value.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, value.trim_start_matches('+')),
    };
    let (mut total, mut number, mut in_time, mut units) = (0i64, String::new(), false, 0);
    for c in value.strip_prefix('P')?.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' => number.push(c),
            _ => {
                let n: i64 = number.parse().ok()?;
                number.clear();
                let unit = match (c, in_time) {
                    ('W', false) => 7 * 86_400,
                    ('D', false) => 86_400,
                    ('H', true) => 3600,
                    ('M', true) => 60,
                    ('S', true) => 1,
                    _ => return None,
                };
                total = total.checked_add(n.checked_mul(unit)?)?;
                units += 1;
            }
        }
    }
    (number.is_empty() && units > 0).then_some(sign * total)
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
                let at = local_time(due, tz).ok_or_else(|| bad("due", "YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS"))?;
                todo.set(Property::new("DUE", utc_stamp(at)));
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
    if changed("alert") {
        // One alarm at an absolute time, as Apple Reminders writes it; other alarms go with it.
        todo.components.retain(|c| c.name != "VALARM");
        match merged.get("alert") {
            None | Some(Value::Null) => {}
            Some(Value::String(at)) => {
                let at = local_time(at, tz).ok_or_else(|| bad("alert", "YYYY-MM-DDTHH:MM:SS"))?;
                let mut alarm = Component::new("VALARM");
                alarm.set(Property::new("X-WR-ALARMUID", hex::encode(random_bytes::<16>())));
                alarm.set(Property::new("ACTION", "DISPLAY"));
                alarm.set(Property::new("DESCRIPTION", "Reminder"));
                let mut trigger = Property::new("TRIGGER", utc_stamp(at));
                trigger.set_param("VALUE", "DATE-TIME");
                alarm.set(trigger);
                todo.components.push(alarm);
            }
            Some(_) => return Err(bad("alert", "YYYY-MM-DDTHH:MM:SS or null")),
        }
    }
    if existing.is_none()
        && let Some(source) = merged.get("sourceNoteId").and_then(Value::as_str)
    {
        todo.set(Property::new(SOURCE_PROPERTY, source));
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
        Kind::Note => {
            json!({ "state": "note", "text": "", "tags": [], "results": [], "sortError": null, "pinned": false,
                "sourceNoteId": null, "links": [] })
        }
        Kind::Journal => json!({ "date": null, "text": "", "private": false, "mood": null, "moodLabel": null,
            "prompt": null, "photos": [], "links": [], "review": null }),
        Kind::Task => {
            json!({ "title": "", "notes": "", "bucket": "inbox", "due": null, "alert": null, "done": false, "order": null,
                "parentId": null, "sourceNoteId": null, "completedAt": null, "repeats": false, "links": [] })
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
    if input.get("state").and_then(Value::as_str) == Some("processed") {
        return Err(bad("state", "inbox or note"));
    }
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
    write_links(tx, account_id, &format!("{}{id}", kind.prefix()), merged.get("links"))?;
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
    if merged.get("state") != old.get("state") && merged.get("state").and_then(Value::as_str) == Some("processed") {
        return Err(bad("state", "inbox or note"));
    }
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
    if merged.get("links") != old.get("links") {
        write_links(tx, account_id, &format!("{}{id}", kind.prefix()), merged.get("links"))?;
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
        self.space_read(account_id, kind, ids, true, true).await
    }

    async fn space_read(
        &self,
        account_id: i64,
        kind: Kind,
        ids: Option<Vec<i64>>,
        unseal: bool,
        with_links: bool,
    ) -> Result<Vec<Value>> {
        self.read(move |conn| match kind {
            Kind::Note => notes(conn, account_id, ids.as_deref(), unseal, with_links),
            Kind::Journal => journal(conn, account_id, ids.as_deref(), unseal, with_links),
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
        let unseal = filter
            .as_ref()
            .and_then(Value::as_object)
            .is_some_and(|f| ["text", "tag"].iter().any(|k| f.contains_key(*k)));
        // shortcut: a text search still unseals the whole account per call, bounded by MAX_BYTES and
        // the request rate limit; add a per-account cache keyed by modseq if it shows up in load.
        let all = self.space_read(account_id, kind, None, unseal, false).await?;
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

// --- AI results --------------------------------------------------------------------------------

/// One thing the AI made of an inbox note, already checked by the assistant
/// (docs/jmap-space.md#ai-sorting).
#[derive(Debug, Clone, PartialEq)]
pub enum SpaceResult {
    /// A SpaceTask create (title, notes, bucket, due, alert), with the person it is about.
    Task { object: Map<String, Value>, person: Option<String> },
    /// A SpaceNote create (text, tags).
    Note(Map<String, Value>),
    /// Text for the end of that day's journal entry.
    Journal { date: String, text: String },
    /// An event in the own default calendar: `start` a date (all day) or a local date and time.
    Event { title: String, notes: String, start: String, end: Option<String> },
    /// An event with other people: only proposed, never stored or sent.
    Suggestion(Value),
}

fn source_note(note_id: i64) -> String {
    format!("sn{note_id}")
}

/// The ETag of a CalDAV entry, so undo leaves one changed since alone.
fn etag(conn: &Connection, resource_id: i64) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT etag FROM dav_resources WHERE id = ?1", [resource_id], |row| row.get(0)).optional()?)
}

/// The journal entry of a day: its id and the entry.
fn journal_day(conn: &Connection, account_id: i64, day: &str) -> Result<Option<(i64, Map<String, Value>)>> {
    let id: Option<i64> = conn
        .query_row(
            "SELECT id FROM space_journal WHERE account_id = ?1 AND day = ?2 AND review = 0",
            params![account_id, day],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = id else { return Ok(None) };
    Ok(Some((id, one(conn, Kind::Journal, account_id, id)?)))
}

/// Rewrites the text of a day's entry and keeps the rest of it (`entry`), or makes a new one.
fn write_day(
    tx: &Transaction<'_>,
    account_id: i64,
    id: Option<i64>,
    day: &str,
    text: &str,
    entry: Option<&Map<String, Value>>,
) -> Result<i64> {
    let mut object = entry.cloned().unwrap_or_else(|| blank(Kind::Journal));
    object.insert("date".into(), json!(day));
    object.insert("text".into(), json!(text));
    write_journal(tx, account_id, id, &object)
}

/// Writes an event into the account's own default calendar; `None` when there is none to write to.
fn write_event(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    (title, notes, start, end): (&str, &str, &str, Option<&str>),
    source: &str,
) -> Result<Option<i64>> {
    let calendar: Option<i64> = tx
        .query_row(
            "SELECT id FROM dav_collections WHERE account_id = ?1 AND kind = 'calendar' AND is_default",
            [account_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(calendar) = calendar else { return Ok(None) };
    let calendar = own_collection(tx, account_id, calendar)?;
    if calendar.filled() {
        return Ok(None);
    }
    let tz = timezone(tx, account_id)?;
    let mut vevent = Component::new("VEVENT");
    let token = hex::encode(random_bytes::<16>());
    let uid = format!("{token}@uwumail");
    vevent.set(Property::new("UID", uid.clone()));
    vevent.set(Property::new("DTSTAMP", utc_stamp(now())));
    if let Some(date) = parse_date(start) {
        let mut begin = Property::new("DTSTART", date.format("%Y%m%d").to_string());
        begin.set_param("VALUE", "DATE");
        let mut until = Property::new("DTEND", (date + chrono::Duration::days(1)).format("%Y%m%d").to_string());
        until.set_param("VALUE", "DATE");
        vevent.set(begin);
        vevent.set(until);
    } else {
        let begin = local_time(start, tz).ok_or_else(|| bad("start", "YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS"))?;
        let until = end.and_then(|end| local_time(end, tz)).filter(|until| *until > begin).unwrap_or(begin + 3600);
        vevent.set(Property::new("DTSTART", utc_stamp(begin)));
        vevent.set(Property::new("DTEND", utc_stamp(until)));
    }
    vevent.set(Property::new("SUMMARY", escape(title)));
    if !notes.is_empty() {
        vevent.set(Property::new("DESCRIPTION", escape(notes)));
    }
    vevent.set(Property::new(SOURCE_PROPERTY, source));
    let mut body = Component::new("VCALENDAR");
    body.set(Property::new("VERSION", "2.0"));
    body.set(Property::new("PRODID", "-//UwUMail//Space//EN"));
    body.components.push(vevent);
    let content = body.to_ics();
    // A calendar that takes no events: offered as a suggestion instead.
    let Ok(checked) = crate::ical::check_calendar(&content, &calendar.components) else { return Ok(None) };
    let write = DavWrite {
        name: format!("{token}.ics"),
        content,
        uid,
        component: checked.component,
        starts_at: checked.starts_at,
        ends_at: checked.ends_at,
    };
    Ok(put_entry(tx, log, &calendar, &write, &DavPrecondition::default())?.1)
}

/// One result written; its entry in the note's `results`.
fn apply_one(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    note_id: i64,
    result: SpaceResult,
) -> Result<Option<Value>> {
    let source = source_note(note_id);
    Ok(match result {
        SpaceResult::Task { object, person } => {
            let mut merged = merge(Kind::Task, &blank(Kind::Task), &object)?;
            merged.insert("sourceNoteId".into(), json!(source));
            let list = ensure_list(tx, log, account_id)?;
            let id = write_task(tx, log, account_id, &list, None, &Map::new(), &merged)?;
            let suggested = suggested_links(tx, account_id, person.iter())?;
            Some(json!({ "type": TASK_TYPE, "id": format!("st{id}"), "person": person, "etag": etag(tx, id)?,
                "suggestedLinks": suggested }))
        }
        SpaceResult::Note(object) => {
            let merged = merge(Kind::Note, &blank(Kind::Note), &object)?;
            let id = write_note(tx, account_id, None, &merged)?;
            tx.execute("UPDATE space_notes SET source_id = ?1 WHERE id = ?2", params![note_id, id])?;
            log.record(tx, NOTE_TYPE, id, "created")?;
            let made = one(tx, Kind::Note, account_id, id)?;
            Some(json!({ "type": NOTE_TYPE, "id": format!("sn{id}"), "updatedAt": made["updatedAt"] }))
        }
        SpaceResult::Journal { date, text } => {
            let (id, created) = match journal_day(tx, account_id, &date)? {
                Some((id, entry)) => {
                    let old = entry["text"].as_str().unwrap_or_default();
                    let joined = if old.trim().is_empty() { text.clone() } else { format!("{old}\n\n{text}") };
                    write_day(tx, account_id, Some(id), &date, &joined, Some(&entry))?;
                    log.record(tx, JOURNAL_TYPE, id, "updated")?;
                    (id, false)
                }
                None => {
                    let id = write_day(tx, account_id, None, &date, &text, None)?;
                    log.record(tx, JOURNAL_TYPE, id, "created")?;
                    (id, true)
                }
            };
            let updated = one(tx, Kind::Journal, account_id, id)?["updatedAt"].clone();
            Some(
                json!({ "type": JOURNAL_TYPE, "id": format!("sj{id}"), "text": text, "created": created, "updatedAt": updated }),
            )
        }
        SpaceResult::Event { title, notes, start, end } => {
            match write_event(tx, log, account_id, (&title, &notes, &start, end.as_deref()), &source)? {
                Some(id) => Some(json!({ "type": "CalendarEvent", "id": format!("v{id}"), "etag": etag(tx, id)? })),
                // No calendar of its own to write to: offered like an event with others.
                None => {
                    Some(json!({ "type": "EventSuggestion", "title": title, "start": start, "end": end, "people": [] }))
                }
            }
        }
        SpaceResult::Suggestion(mut suggestion) => {
            suggestion["type"] = json!("EventSuggestion");
            let people: Vec<String> = suggestion["people"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().map(str::to_owned))
                .collect();
            suggestion["suggestedLinks"] = suggested_links(tx, account_id, people.iter())?;
            Some(suggestion)
        }
    })
}

/// Contacts whose name the AI named as the person a result is about: only offered as links, the
/// person adds them with one click (`links` in a /set). At most three per name.
fn suggested_links<'a>(conn: &Connection, account_id: i64, names: impl Iterator<Item = &'a String>) -> Result<Value> {
    let mut out: Vec<Value> = Vec::new();
    for name in names {
        for card in crate::prm::cards_named_in(conn, account_id, name, 3)? {
            let link = json!({ "type": "contact", "id": crate::prm::card_id(card) });
            if !out.contains(&link) {
                out.push(link);
            }
        }
    }
    Ok(Value::Array(out))
}

/// Writes what the AI made of an inbox note and marks the note `processed` with its results; a
/// note nothing was made of stays in the inbox with `sortError`. `None` when the note is gone or
/// no longer in the inbox (someone sorted it meanwhile).
fn apply(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    note_id: i64,
    results: Vec<SpaceResult>,
) -> Result<Option<Value>> {
    let mut note = match one(tx, Kind::Note, account_id, note_id) {
        Ok(note) if note.get("state").and_then(Value::as_str) == Some("inbox") => note,
        Ok(_) | Err(StoreError::NotFound(_)) => return Ok(None),
        Err(err) => return Err(err),
    };
    let mut made = Vec::new();
    for result in results {
        match apply_one(tx, log, account_id, note_id, result) {
            Ok(entry) => made.extend(entry),
            // One result that does not fit (a quota, a bad date) leaves out only itself.
            Err(err @ StoreError::Rule { .. }) => tracing::info!(%err, "a Space result was left out"),
            Err(err) => return Err(err),
        }
    }
    // Nothing usable: the note stays in the inbox, marked, rather than vanish from it.
    if made.is_empty() {
        note.insert("sortError".into(), json!("nothingFound"));
    } else {
        note.insert("state".into(), json!("processed"));
        note.insert("results".into(), Value::Array(made));
        note.insert("sortError".into(), Value::Null);
    }
    write_note(tx, account_id, Some(note_id), &note)?;
    log.record(tx, NOTE_TYPE, note_id, "updated")?;
    Ok(Some(Value::Object(one(tx, Kind::Note, account_id, note_id)?)))
}

/// Takes back everything made from a processed note and puts it back into the inbox. What was
/// deleted or changed since (another ETag or `updatedAt` than when it was made) is left as it is.
fn undo(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, note_id: i64) -> Result<Value> {
    let mut note = one(tx, Kind::Note, account_id, note_id)?;
    if note.get("state").and_then(Value::as_str) != Some("processed") {
        return Err(unsupported("invalidArguments", "only a processed note can be undone"));
    }
    let source = source_note(note_id);
    let results = note.get("results").and_then(Value::as_array).cloned().unwrap_or_default();
    for result in results {
        let id = result["id"].as_str().unwrap_or_default();
        let gone = |err: StoreError| match err {
            StoreError::NotFound(_) => Ok(()),
            other => Err(other),
        };
        match result["type"].as_str() {
            Some(TASK_TYPE) => {
                let Some(id) = parse_prefixed("st", id) else { continue };
                if etag(tx, id)?.is_some_and(|now| result["etag"] == now.as_str()) {
                    destroy(tx, log, account_id, Kind::Task, id).or_else(gone)?;
                }
            }
            Some(NOTE_TYPE) => {
                let Some(id) = parse_prefixed("sn", id) else { continue };
                // Only a note that still came from this one.
                let ours: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM space_notes WHERE id = ?1 AND account_id = ?2 AND source_id = ?3)",
                    params![id, account_id, note_id],
                    |row| row.get(0),
                )?;
                if ours && one(tx, Kind::Note, account_id, id)?["updatedAt"] == result["updatedAt"] {
                    destroy(tx, log, account_id, Kind::Note, id)?;
                }
            }
            Some(JOURNAL_TYPE) => {
                let added = result["text"].as_str().unwrap_or_default();
                let Some(id) = parse_prefixed("sj", id) else { continue };
                let Ok(entry) = one(tx, Kind::Journal, account_id, id) else { continue };
                let (day, text) =
                    (entry["date"].as_str().unwrap_or_default(), entry["text"].as_str().unwrap_or_default());
                // Only the text in the form it was added (appended after a blank line, or the whole
                // start of an entry made for it), never a match inside the person's own words.
                let joined = format!("\n\n{added}");
                let rest = if let Some(at) = text.rfind(&joined).filter(|_| !added.is_empty()) {
                    format!("{}{}", &text[..at], &text[at + joined.len()..])
                } else if let Some(after) = text
                    .strip_prefix(added)
                    .filter(|after| !added.is_empty() && (after.is_empty() || after.starts_with('\n')))
                {
                    after.to_owned()
                } else {
                    continue;
                };
                // The entry goes only when nothing was added to it since: no edit, photo, mood or link.
                let untouched = entry["updatedAt"] == result["updatedAt"]
                    && entry["photos"].as_array().is_none_or(Vec::is_empty)
                    && entry["links"].as_array().is_none_or(Vec::is_empty)
                    && entry["mood"].is_null();
                if rest.trim().is_empty() && result["created"] == true && untouched {
                    destroy(tx, log, account_id, Kind::Journal, id)?;
                } else {
                    write_day(tx, account_id, Some(id), day, &rest, Some(&entry))?;
                    log.record(tx, JOURNAL_TYPE, id, "updated")?;
                }
            }
            Some("CalendarEvent") => {
                let Some(id) = id.strip_prefix('v').and_then(|id| id.parse::<i64>().ok()) else { continue };
                let found: Option<(i64, String, String)> = tx
                    .query_row(
                        "SELECT r.collection_id, r.name, r.content FROM dav_resources r
                         JOIN dav_collections c ON c.id = r.collection_id WHERE r.id = ?1 AND c.account_id = ?2",
                        params![id, account_id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()?;
                let Some((collection, name, content)) = found else { continue };
                if etag(tx, id)?.is_none_or(|now| result["etag"] != now.as_str()) {
                    continue;
                }
                let marked = Component::parse(&content).is_some_and(|calendar| {
                    calendar.components.iter().any(|c| c.value(SOURCE_PROPERTY) == Some(source.as_str()))
                });
                if marked {
                    delete_entry(tx, log, &own_collection(tx, account_id, collection)?, &name, None)?;
                }
            }
            _ => {}
        }
    }
    note.insert("state".into(), json!("inbox"));
    note.insert("results".into(), json!([]));
    note.insert("sortError".into(), Value::Null);
    write_note(tx, account_id, Some(note_id), &note)?;
    log.record(tx, NOTE_TYPE, note_id, "updated")?;
    Ok(Value::Object(one(tx, Kind::Note, account_id, note_id)?))
}

/// A task of the account's Space list that is not done, parsed.
fn open_task(conn: &Connection, account_id: i64, resource_id: i64) -> Result<Option<(Component, Tz)>> {
    let Some(list) = list_id(conn, account_id)? else { return Ok(None) };
    let Some(row) = task_rows(conn, list, Some(&[resource_id]))?.pop() else { return Ok(None) };
    let Some(mut calendar) = Component::parse(&row.content) else { return Ok(None) };
    let Some(todo) = vtodo(&mut calendar).cloned() else { return Ok(None) };
    if todo.value("STATUS").is_some_and(|s| s.eq_ignore_ascii_case("COMPLETED") || s.eq_ignore_ascii_case("CANCELLED"))
    {
        return Ok(None);
    }
    Ok(Some((todo, timezone(conn, account_id)?)))
}

/// When a task's reminders go off after `now`: its VALARMs, or its due time when it has none and
/// is due at a time (not a whole day).
fn task_alerts(todo: &Component, tz: Tz, now: i64) -> Vec<crate::PlannedAlert> {
    let mut times = alarms(todo, tz);
    if todo.components.iter().all(|c| c.name != "VALARM")
        && let Some(due) = todo.property("DUE").filter(|due| due.value.trim().len() > 8)
        && let Some(at) = instant(due, tz)
    {
        times.push(("due".into(), at));
    }
    // shortcut: a repeating task rings for its first time only; later ones need RRULE expansion.
    times
        .into_iter()
        .filter(|(_, at)| *at > now)
        .map(|(alert_id, fire_at)| crate::PlannedAlert {
            alert_id,
            recurrence_id: None,
            fire_at,
            action: "display".into(),
        })
        .collect()
}

impl Store {
    /// Writes the AI's results for an inbox note; `None` when it is no longer in the inbox.
    pub async fn space_apply(&self, account_id: i64, note_id: i64, results: Vec<SpaceResult>) -> Result<Option<Value>> {
        self.space_write(account_id, move |tx, log| apply(tx, log, account_id, note_id, results)).await
    }

    /// The zone Space reads local times in: the default calendar's, else Europe/Berlin.
    pub async fn space_timezone(&self, account_id: i64) -> Result<Tz> {
        self.read(move |conn| timezone(conn, account_id)).await
    }

    /// Marks an inbox note whose sort failed with `sortError` (docs/jmap-space.md#ai-sorting), so
    /// clients stop waiting; a note no longer in the inbox is left alone.
    pub async fn space_sort_failed(&self, account_id: i64, note_id: i64, error: &'static str) -> Result<()> {
        self.space_write(account_id, move |tx, log| {
            let mut note = match one(tx, Kind::Note, account_id, note_id) {
                Ok(note) if note.get("state").and_then(Value::as_str) == Some("inbox") => note,
                Ok(_) | Err(StoreError::NotFound(_)) => return Ok(()),
                Err(err) => return Err(err),
            };
            note.insert("sortError".into(), json!(error));
            write_note(tx, account_id, Some(note_id), &note)?;
            log.record(tx, NOTE_TYPE, note_id, "updated")
        })
        .await
    }

    /// `SpaceNote/undo`: takes the results of a processed note back.
    pub async fn space_undo(&self, account_id: i64, note_id: i64) -> Result<Value> {
        self.space_write(account_id, move |tx, log| undo(tx, log, account_id, note_id)).await
    }

    /// The reminders of a Space task after `now`; `None` when the entry is no task of the
    /// account's Space list, empty when it is done.
    pub async fn space_task_alerts(
        &self,
        account_id: i64,
        resource_id: i64,
        now: i64,
    ) -> Result<Option<Vec<crate::PlannedAlert>>> {
        self.read(move |conn| {
            // One cheap look first: the alert worker asks this for every calendar event.
            let task: bool = conn.prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM space_lists l JOIN dav_resources r ON r.collection_id = l.collection_id
                 WHERE l.account_id = ?1 AND r.id = ?2 AND r.component = 'VTODO')",
            )?
            .query_row(params![account_id, resource_id], |row| row.get(0))?;
            if !task {
                return Ok(None);
            }
            Ok(Some(match open_task(conn, account_id, resource_id)? {
                Some((todo, tz)) => task_alerts(&todo, tz, now),
                None => Vec::new(),
            }))
        })
        .await
    }

    /// The UID and title of an open Space task, for its reminder. A UID over 255 bytes (any length
    /// over CalDAV) is left empty, so the push stays under 4 KB; clients have `spaceTaskId`.
    pub async fn space_task_reminder(&self, account_id: i64, resource_id: i64) -> Result<Option<(String, String)>> {
        self.read(move |conn| {
            Ok(open_task(conn, account_id, resource_id)?.map(|(todo, _)| {
                let uid = todo.value("UID").filter(|uid| uid.len() <= 255).unwrap_or_default().to_owned();
                (uid, todo.value("SUMMARY").map(unescape).unwrap_or_default())
            }))
        })
        .await
    }
}

// --- Journal extras, links, evening review -----------------------------------------------------

/// The setting with the evening review's time; 20:00 when not set.
pub const REVIEW_TIME_KEY: &str = "space.journal.reviewTime";
const REVIEW_KEY: &str = "space.journal.review";
/// Titles of done tasks one review lists, at most.
const MAX_REVIEW_TITLES: usize = 20;

const PROMPTS_DE: [&str; 30] = [
    "Was hat dich heute zum Lächeln gebracht?",
    "Wofür bist du heute dankbar?",
    "Was hast du heute gelernt?",
    "Welcher Moment heute war ruhig?",
    "Was war heute schwer, und wie bist du damit umgegangen?",
    "Mit wem hast du heute gern Zeit verbracht?",
    "Was möchtest du morgen anders machen?",
    "Worauf freust du dich gerade?",
    "Was hat dich heute überrascht?",
    "Was hast du heute für dich selbst getan?",
    "Welcher Gedanke ging dir heute nicht aus dem Kopf?",
    "Was würdest du deinem Ich von vor einem Jahr erzählen?",
    "Welches Geräusch, welcher Duft oder welches Bild bleibt dir von heute?",
    "Was hat dir heute Energie gegeben, was hat sie dir genommen?",
    "Worauf bist du heute stolz, auch wenn es klein ist?",
    "Welche Frage beschäftigt dich gerade?",
    "Was hast du heute losgelassen?",
    "Wem möchtest du bald einmal schreiben?",
    "Was war heute das Beste am Essen?",
    "Wie hast du dich heute bewegt?",
    "Was würde dir morgen den Tag leichter machen?",
    "Welche Kleinigkeit hat heute gut funktioniert?",
    "Was hast du heute zum ersten Mal gemacht?",
    "Wo warst du heute ganz bei der Sache?",
    "Was möchtest du dir von diesem Tag merken?",
    "Wer oder was hat dich heute inspiriert?",
    "Was hast du heute aufgeschoben, und warum?",
    "Wie geht es dir gerade, in drei Worten?",
    "Was war heute lustig?",
    "Was wünschst du dir für die nächste Woche?",
];

const PROMPTS_EN: [&str; 30] = [
    "What made you smile today?",
    "What are you grateful for today?",
    "What did you learn today?",
    "Which moment today was calm?",
    "What was hard today, and how did you deal with it?",
    "Who did you enjoy spending time with today?",
    "What would you like to do differently tomorrow?",
    "What are you looking forward to?",
    "What surprised you today?",
    "What did you do for yourself today?",
    "Which thought stayed on your mind today?",
    "What would you tell yourself from a year ago?",
    "Which sound, smell or sight stays with you from today?",
    "What gave you energy today, and what took it?",
    "What are you proud of today, even if it is small?",
    "Which question is on your mind right now?",
    "What did you let go of today?",
    "Who would you like to write to soon?",
    "What was the best thing you ate today?",
    "How did you move today?",
    "What would make tomorrow easier?",
    "Which small thing worked out well today?",
    "What did you do for the first time today?",
    "When were you fully absorbed today?",
    "What do you want to remember about today?",
    "Who or what inspired you today?",
    "What did you put off today, and why?",
    "How are you right now, in three words?",
    "What was funny today?",
    "What do you wish for next week?",
];

/// The writing prompt of a day from the built-in list, the same for everyone: `de` or else English.
pub fn daily_prompt(date: NaiveDate, language: &str) -> &'static str {
    let list = if language.starts_with("de") { &PROMPTS_DE } else { &PROMPTS_EN };
    list[date.num_days_from_ce().rem_euclid(list.len() as i32) as usize]
}

/// The patch that moves an open task to tomorrow: a due date on or before today moves to tomorrow
/// (at its time, if it has one), a later one stays; a written alert on or before today rings at
/// the same time tomorrow. `alert_movable` is false when the task has alarms relative to its
/// dates or more than one: those follow `due` and are kept as they are. It reads as `planned`
/// until tomorrow makes it `today`.
pub fn tomorrow_patch(task: &Value, today: NaiveDate, alert_movable: bool) -> Map<String, Value> {
    let tomorrow = today + chrono::Duration::days(1);
    let not_later = |text: &&str| {
        text.get(..10).and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()).is_none_or(|d| d <= today)
    };
    let at_tomorrow = |text: &str| text.get(10..).map(|time| format!("{tomorrow}{time}"));
    let mut patch = Map::new();
    patch.insert("bucket".into(), json!("planned"));
    match task["due"].as_str() {
        Some(due) if !not_later(&due) => {}
        due => {
            patch.insert("due".into(), json!(due.and_then(at_tomorrow).unwrap_or_else(|| tomorrow.to_string())));
        }
    }
    if alert_movable && let Some(alert) = task["alert"].as_str().filter(not_later).and_then(at_tomorrow) {
        patch.insert("alert".into(), json!(alert));
    }
    patch
}

/// Whether the task's alarms can be rewritten as one written alert: at most one, at a fixed time.
fn alert_movable(conn: &Connection, account_id: i64, id: i64) -> Result<bool> {
    let Some(list) = list_id(conn, account_id)? else { return Ok(false) };
    let Some(row) = task_rows(conn, list, Some(&[id]))?.into_iter().next() else { return Ok(false) };
    let Some(mut calendar) = Component::parse(&row.content) else { return Ok(false) };
    let Some(todo) = vtodo(&mut calendar) else { return Ok(false) };
    let mut alarms = todo.components.iter().filter(|c| c.name == "VALARM");
    let fixed = |alarm: &Component| {
        alarm.property("TRIGGER").is_some_and(|t| t.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE-TIME")))
    };
    Ok(match (alarms.next(), alarms.next()) {
        (None, _) => true,
        (Some(alarm), None) => fixed(alarm),
        (Some(_), Some(_)) => false,
    })
}

/// An evening review that is due: what the account got done today and how much is left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceReview {
    pub account_id: i64,
    pub date: String,
    /// Titles of the tasks ticked off today: at most twenty, and only as many as fit a push.
    pub done: Vec<String>,
    /// How many tasks were ticked off today, also those `done` leaves out.
    pub done_count: usize,
    /// Open tasks still in "today".
    pub left: usize,
}

/// Bytes the titles of one review take at most: the encrypted push holds 4096 (RFC 8291).
const MAX_REVIEW_BYTES: usize = 1500;

/// The titles a review lists: the first ones that fit [`MAX_REVIEW_TITLES`] and [`MAX_REVIEW_BYTES`].
fn review_titles(titles: Vec<String>) -> Vec<String> {
    let mut bytes = 0;
    titles
        .into_iter()
        .take(MAX_REVIEW_TITLES)
        .take_while(|title| {
            // As JSON, quoted and escaped, with its comma.
            bytes += serde_json::to_string(title).map_or(usize::MAX / 2, |json| json.len() + 1);
            bytes <= MAX_REVIEW_BYTES
        })
        .collect()
}

/// The review of an account for `today`, from its tasks.
fn review(conn: &Connection, account_id: i64, today: NaiveDate, tz: Tz) -> Result<SpaceReview> {
    let (mut done, mut left) = (Vec::new(), 0);
    let list = list_id(conn, account_id)?;
    let rows = match list {
        Some(list) => task_rows(conn, list, None)?,
        None => Vec::new(),
    };
    for row in &rows {
        // Buckets as of the review's day, not the clock's: a tick just before midnight agrees.
        let Some(task) = task_object(conn, list.unwrap_or_default(), row, tz, today)? else { continue };
        let completed = task["completedAt"]
            .as_str()
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&tz).date_naive());
        if task["done"] == true && completed == Some(today) {
            done.push(
                task["title"].as_str().unwrap_or_default().chars().filter(|c| !c.is_control()).take(120).collect(),
            );
        } else if task["done"] == false && task["bucket"] == "today" {
            left += 1;
        }
    }
    let done_count = done.len();
    Ok(SpaceReview { account_id, date: today.to_string(), done: review_titles(done), done_count, left })
}

/// Reviews due at `now`: accounts that turned the review on whose local time passed their review
/// time today and that have not had today's. Read without the writer, since mostly none is due.
fn reviews_due(conn: &Connection, now: i64) -> Result<Vec<SpaceReview>> {
    let mut stmt = conn.prepare_cached(
        "SELECT s.account_id, t.value, r.day FROM user_settings s
         LEFT JOIN user_settings t ON t.account_id = s.account_id AND t.key = ?2
         LEFT JOIN space_reviews r ON r.account_id = s.account_id
         WHERE s.key = ?1 AND s.value = 'true'",
    )?;
    let rows: Vec<(i64, Option<String>, Option<String>)> = stmt
        .query_map(params![REVIEW_KEY, REVIEW_TIME_KEY], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut out = Vec::new();
    for (account_id, time, sent) in rows {
        let due = || -> Result<Option<SpaceReview>> {
            let tz = timezone(conn, account_id)?;
            let local = chrono::DateTime::from_timestamp(now, 0).unwrap_or_default().with_timezone(&tz).naive_local();
            let at = time
                .and_then(|t| serde_json::from_str::<String>(&t).ok())
                .and_then(|t| chrono::NaiveTime::parse_from_str(&t, "%H:%M").ok())
                .unwrap_or(chrono::NaiveTime::from_hms_opt(20, 0, 0).unwrap_or_default());
            let today = local.date();
            if local.time() < at || sent.as_deref() == Some(today.to_string().as_str()) {
                return Ok(None);
            }
            review(conn, account_id, today, tz).map(Some)
        };
        // One account that cannot be read does not hold up everyone else's review.
        match due() {
            Ok(review) => out.extend(review),
            Err(err) => tracing::warn!(account_id, %err, "a Space evening review could not be read"),
        }
    }
    Ok(out)
}

impl Store {
    /// The notes, journal entries and tasks linked to a target (`contact`, `email`, `event`,
    /// `document`), as their ids.
    pub async fn space_links_for(
        &self,
        account_id: i64,
        target_type: &'static str,
        target_id: String,
    ) -> Result<Vec<String>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT item FROM space_links WHERE account_id = ?1 AND target_type = ?2 AND target_id = ?3
                 ORDER BY item",
            )?;
            Ok(stmt
                .query_map(params![account_id, target_type, target_id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Keeps a photo (checked to be one) sealed for a journal entry; its blob id. It belongs to no
    /// entry until a Journal write names it, and goes after a day if none does.
    pub async fn space_add_photo(&self, account_id: i64, bytes: Vec<u8>) -> Result<String> {
        let media_type =
            photo_type(&bytes).ok_or_else(|| bad("photos", "a JPEG, PNG, GIF, WebP, HEIC or AVIF photo"))?;
        if bytes.len() > MAX_PHOTO_BYTES {
            return Err(over_quota(format!("a photo has at most {MAX_PHOTO_BYTES} bytes")));
        }
        self.write(move |tx| {
            // Photos a day old that no entry took (a write that failed after the upload) go first.
            tx.execute(
                "DELETE FROM space_photos WHERE account_id = ?1 AND journal_id IS NULL AND created_at < ?2",
                params![account_id, now() - 86_400],
            )?;
            let used: i64 = tx.query_row(
                "SELECT COALESCE(SUM(size), 0) FROM space_photos WHERE account_id = ?1",
                [account_id],
                |row| row.get(0),
            )?;
            let max = budget(tx, account_id, MAX_PHOTO_TOTAL)?;
            if used + bytes.len() as i64 > max {
                return Err(over_quota(format!("journal photos hold at most {max} bytes")));
            }
            let sealed = seal_bytes(&space_sealer(tx)?, &bytes, &aad("space_photos", account_id))?;
            let id: i64 = tx.query_row(
                "INSERT INTO space_photos (account_id, media_type, size, sealed, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
                params![account_id, media_type, bytes.len() as i64, sealed, now()],
                |row| row.get(0),
            )?;
            Ok(photo_blob_id(id))
        })
        .await
    }

    /// A journal photo of the account, unsealed, with its type.
    pub async fn space_photo(&self, account_id: i64, id: i64) -> Result<Option<(Vec<u8>, String)>> {
        self.read(move |conn| {
            let row: Option<(Vec<u8>, String)> = conn
                .query_row(
                    "SELECT sealed, media_type FROM space_photos WHERE id = ?1 AND account_id = ?2",
                    params![id, account_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((sealed, media_type)) = row else { return Ok(None) };
            let Some(key) = existing_sealer(conn)? else { return Ok(None) };
            Ok(Some((unseal_bytes(&key, &sealed, &aad("space_photos", account_id))?, media_type)))
        })
        .await
    }

    /// Moves an open task of "today" to tomorrow ([`tomorrow_patch`]); a repeating one is moved
    /// in its calendar app.
    pub async fn space_move_to_tomorrow(&self, account_id: i64, id: i64) -> Result<Value> {
        self.space_write(account_id, move |tx, log| {
            let task = one(tx, Kind::Task, account_id, id)?;
            if task.get("done") == Some(&Value::Bool(true)) {
                return Err(bad("done", "the task is done"));
            }
            if task.get("repeats") == Some(&Value::Bool(true)) {
                return Err(bad("due", "a repeating task is moved in its calendar app"));
            }
            let today = day_of(now(), timezone(tx, account_id)?);
            let patch = tomorrow_patch(&Value::Object(task), today, alert_movable(tx, account_id, id)?);
            update(tx, log, account_id, Kind::Task, id, &patch)
        })
        .await
    }

    /// The evening reviews due at `now` (docs/jmap-space.md#evening-review), each marked sent; a
    /// review with nothing done and nothing left is marked but not returned.
    pub async fn space_reviews_due(&self, now: i64) -> Result<Vec<SpaceReview>> {
        let due = self.read(move |conn| reviews_due(conn, now)).await?;
        if due.is_empty() {
            return Ok(due);
        }
        self.write(move |tx| {
            let mut out = Vec::new();
            for review in due {
                // Only the tick that marks it sends it.
                let marked = tx.execute(
                    "INSERT INTO space_reviews (account_id, day) VALUES (?1, ?2)
                     ON CONFLICT (account_id) DO UPDATE SET day = excluded.day
                     WHERE space_reviews.day IS NOT excluded.day",
                    params![review.account_id, review.date],
                )?;
                if marked == 1 && (review.done_count > 0 || review.left > 0) {
                    out.push(review);
                }
            }
            Ok(out)
        })
        .await
    }
}

// --- Year review -------------------------------------------------------------------------------

/// The setting that offers a year review once in December (docs/jmap-space.md#year-review).
pub const YEAR_OFFER_KEY: &str = "space.review.december";
/// Years one review covers, at most.
pub const MAX_REVIEW_YEARS: usize = 5;
/// The local hour on 1 December from which the offer goes out.
const YEAR_OFFER_HOUR: u32 = 18;

/// What a year review may read of one year: never a private journal entry or another review.
/// Each list is in date order.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct YearInput {
    pub year: i32,
    /// Tasks ticked off that year: the day and title.
    pub done: Vec<(NaiveDate, String)>,
    /// Notes written that year: the day, text and tags.
    pub notes: Vec<(NaiveDate, String, Vec<String>)>,
    /// Journal entries: the day, mood (1 to 5), mood label and text.
    pub journal: Vec<(NaiveDate, Option<i64>, Option<String>, String)>,
    /// Contacts linked from those items: the name and how often, most linked first.
    pub people: Vec<(String, usize)>,
}

/// The local day of a `UTCDate` property.
fn local_day(value: &Value, tz: Tz) -> Option<NaiveDate> {
    let at = chrono::DateTime::parse_from_rfc3339(value.as_str()?).ok()?;
    Some(at.with_timezone(&tz).date_naive())
}

fn year_inputs(conn: &Connection, account_id: i64, years: &[i32]) -> Result<Vec<YearInput>> {
    let tz = timezone(conn, account_id)?;
    let mut out: Vec<YearInput> = years.iter().map(|year| YearInput { year: *year, ..YearInput::default() }).collect();
    let mut linked: Vec<Vec<String>> = vec![Vec::new(); years.len()];
    let mut slot = |day: NaiveDate, links: &Value| {
        let index = years.iter().position(|year| *year == day.year())?;
        for link in links.as_array().into_iter().flatten().filter(|link| link["type"] == "contact") {
            linked[index].extend(link["id"].as_str().map(str::to_owned));
        }
        Some(index)
    };
    let text = |object: &Value, key: &str| object[key].as_str().unwrap_or_default().to_owned();
    for task in tasks(conn, account_id, None)? {
        if task["done"] != true {
            continue;
        }
        let Some(day) = local_day(&task["completedAt"], tz) else { continue };
        if let Some(index) = slot(day, &task["links"]) {
            out[index].done.push((day, text(&task, "title")));
        }
    }
    for note in notes(conn, account_id, None, true, true)? {
        // A sorted note lives on as its tasks and entries, which may be private by now.
        if note["state"] == "processed" {
            continue;
        }
        let Some(day) = local_day(&note["createdAt"], tz) else { continue };
        if let Some(index) = slot(day, &note["links"]) {
            let tags = note["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_owned));
            out[index].notes.push((day, text(&note, "text"), tags.collect()));
        }
    }
    for entry in journal(conn, account_id, None, true, true)? {
        // Private entries and reviews are never read, nor what they link to.
        if entry["private"] != false || !entry["review"].is_null() {
            continue;
        }
        let Some(day) = entry["date"].as_str().and_then(parse_date) else { continue };
        if let Some(index) = slot(day, &entry["links"]) {
            let label = entry["moodLabel"].as_str().map(str::to_owned);
            out[index].journal.push((day, entry["mood"].as_i64(), label, text(&entry, "text")));
        }
    }
    let mut names: std::collections::HashMap<i64, String> = std::collections::HashMap::new();
    for (year, ids) in out.iter_mut().zip(linked) {
        year.done.sort();
        year.notes.sort_by_key(|(day, _, _)| *day);
        let mut counts: Vec<(String, usize)> = Vec::new();
        for id in ids {
            let Some(card) = crate::prm::parse_id('k', &id) else { continue };
            let name = match names.entry(card) {
                std::collections::hash_map::Entry::Occupied(known) => known.get().clone(),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    // Only the account's own or shared address books, like every other contact read.
                    let visible = crate::prm::visible_card(conn, account_id, card)?;
                    slot.insert(if visible { crate::prm::card_name(conn, card)? } else { String::new() }).clone()
                }
            };
            if name.trim().is_empty() {
                continue;
            }
            match counts.iter_mut().find(|(known, _)| *known == name) {
                Some((_, count)) => *count += 1,
                None => counts.push((name, 1)),
            }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        year.people = counts;
    }
    Ok(out)
}

/// The day a review of `years` is kept under: 31 December of a single past year, else today.
pub fn review_day(years: &[i32], today: NaiveDate) -> NaiveDate {
    match years {
        [year] if *year < today.year() => NaiveDate::from_ymd_opt(*year, 12, 31).unwrap_or(today),
        _ => today,
    }
}

/// Accounts due for the December offer at `now`: some Space data, local time past 1 December
/// 18:00, and no offer yet this year; with whether the setting is on. Read without the writer:
/// mostly none is due.
fn year_offers_due(conn: &Connection, now: i64) -> Result<Vec<(i64, i32, bool)>> {
    let utc = chrono::DateTime::from_timestamp(now, 0).unwrap_or_default();
    // Outside December anywhere on earth: nothing to look at.
    if !(utc.month() == 12 || (utc.month() == 11 && utc.day() == 30) || (utc.month() == 1 && utc.day() == 1)) {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(
        "SELECT a.account_id, o.year FROM (
             SELECT account_id FROM space_notes UNION SELECT account_id FROM space_journal
             UNION SELECT account_id FROM space_lists) a
         LEFT JOIN space_year_offers o ON o.account_id = a.account_id
         WHERE o.year IS NULL OR o.year < ?1",
    )?;
    let rows: Vec<(i64, Option<i32>)> =
        stmt.query_map([utc.year()], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut out = Vec::new();
    for (account_id, offered) in rows {
        let local = utc.with_timezone(&timezone(conn, account_id)?).naive_local();
        let early = local.day() == 1 && chrono::Timelike::hour(&local) < YEAR_OFFER_HOUR;
        if local.month() != 12 || early || offered == Some(local.year()) {
            continue;
        }
        let wanted = crate::prm::suggestions::option(conn, account_id, YEAR_OFFER_KEY)? == Value::Bool(true);
        out.push((account_id, local.year(), wanted));
    }
    Ok(out)
}

impl Store {
    /// What a year review reads of each of `years` ([`YearInput`]).
    pub async fn space_year_inputs(&self, account_id: i64, years: Vec<i32>) -> Result<Vec<YearInput>> {
        self.read(move |conn| year_inputs(conn, account_id, &years)).await
    }

    /// Makes the journal entry of a year review, pending until [`Store::space_review_finish`]: its
    /// id, which is the job's.
    pub async fn space_review_start(&self, account_id: i64, years: Vec<i32>) -> Result<i64> {
        self.space_write(account_id, move |tx, log| {
            let day = review_day(&years, day_of(now(), timezone(tx, account_id)?));
            let mut object = blank(Kind::Journal);
            object.insert("date".into(), json!(day.to_string()));
            object.insert(
                "review".into(),
                json!({ "years": years, "pending": true, "error": null, "counts": [], "themes": [], "people": [],
                    "highlights": [], "comparison": null }),
            );
            let id = write_journal(tx, account_id, None, &object)?;
            log.record(tx, JOURNAL_TYPE, id, "created")?;
            Ok(id)
        })
        .await
    }

    /// Ends a pending year review: `text` (when it worked) and what to put into its `review`. An
    /// entry deleted or ended meanwhile is left alone.
    pub async fn space_review_finish(
        &self,
        account_id: i64,
        id: i64,
        text: Option<String>,
        result: Map<String, Value>,
    ) -> Result<()> {
        self.space_write(account_id, move |tx, log| {
            let mut entry = match one(tx, Kind::Journal, account_id, id) {
                Ok(entry) if entry.get("review").is_some_and(|r| r["pending"] == true) => entry,
                Ok(_) | Err(StoreError::NotFound(_)) => return Ok(()),
                Err(err) => return Err(err),
            };
            let mut done = entry.clone();
            if let Some(Value::Object(review)) = done.get_mut("review") {
                review.extend(result);
                review.insert("pending".into(), json!(false));
            }
            // Text the person wrote meanwhile stays.
            if let Some(text) = text.filter(|_| entry["text"].as_str().unwrap_or_default().trim().is_empty()) {
                done.insert("text".into(), json!(text));
            }
            if let Err(err) = write_journal(tx, account_id, Some(id), &done) {
                // Over quota, say: the entry still ends, marked failed, rather than pending for an hour.
                tracing::info!(account_id, %err, "a Space year review could not be kept");
                if let Some(Value::Object(review)) = entry.get_mut("review") {
                    review.insert("pending".into(), json!(false));
                    review.insert("error".into(), json!("failed"));
                }
                write_journal(tx, account_id, Some(id), &entry)?;
            }
            log.record(tx, JOURNAL_TYPE, id, "updated")
        })
        .await
    }

    /// The December offers due at `now` (docs/jmap-space.md#year-review), each marked sent: the
    /// account and the year. Accounts with the setting off are marked too, so each is looked at
    /// once a year rather than on every tick of December.
    pub async fn space_year_offers_due(&self, now: i64) -> Result<Vec<(i64, i32)>> {
        let due = self.read(move |conn| year_offers_due(conn, now)).await?;
        if due.is_empty() {
            return Ok(Vec::new());
        }
        self.write(move |tx| {
            let mut out = Vec::new();
            for (account_id, year, wanted) in due {
                // Only the tick that marks it sends it.
                let marked = tx.execute(
                    "INSERT INTO space_year_offers (account_id, year) VALUES (?1, ?2)
                     ON CONFLICT (account_id) DO UPDATE SET year = excluded.year
                     WHERE space_year_offers.year IS NOT excluded.year",
                    params![account_id, year],
                )?;
                if marked == 1 && wanted {
                    out.push((account_id, year));
                }
            }
            Ok(out)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_row_that_cannot_be_unsealed_is_left_out_and_no_new_key_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        store.create_domain("uwu.test").await.unwrap();
        let account = crate::NewAccount {
            address: "mini@uwu.test".into(),
            display_name: String::new(),
            password: None,
            role: crate::Role::User,
            quota_bytes: 0,
            protocols: None,
        };
        let mia = store.create_account(account.clone()).await.unwrap().id;
        // A small quota caps Space too.
        let small = crate::NewAccount { address: "leni@uwu.test".into(), quota_bytes: 100, ..account };
        let leni = store.create_account(small).await.unwrap().id;
        assert!(store.space_capture(leni, "x".repeat(200)).await.is_err());
        let made = store.space_capture(mia, "kaputt".into()).await.unwrap();
        let broken = parse_prefixed("sn", made["id"].as_str().unwrap()).unwrap();
        store.space_capture(mia, "heil".into()).await.unwrap();
        store
            .write(move |tx| Ok(tx.execute("UPDATE space_notes SET sealed = x'00' WHERE id = ?1", [broken])?))
            .await
            .unwrap();
        let notes = store.space_get(mia, Kind::Note, None).await.unwrap();
        assert_eq!((notes.len(), notes[0]["text"].as_str()), (1, Some("heil")), "{notes:?}");

        // The key is gone: nothing new is sealed under a fresh one.
        store.write(|tx| crate::db::delete_setting(tx, "fetch.secret_key")).await.unwrap();
        assert!(store.space_capture(mia, "neu".into()).await.is_err());
    }

    #[test]
    fn local_time_near_chronos_limit_is_refused_not_a_panic() {
        let ny: Tz = "America/New_York".parse().unwrap();
        assert_eq!(local_time("+262142-12-31T23:30:00", ny), None);
        assert_eq!(local_time("10000-01-01T00:00:00", ny), None);
        let last = NaiveDateTime::parse_from_str("+262142-12-31T23:30:00", "%Y-%m-%dT%H:%M:%S").unwrap();
        assert_eq!(local_stamp(last, ny), None);
        assert!(local_time("2027-03-14T02:30:00", ny).is_some());
    }

    #[test]
    fn alarm_durations_and_times() {
        for (text, secs) in
            [("P1W", Some(604_800)), ("-P1DT2H", Some(-93_600)), ("+PT15M", Some(900)), ("PT0S", Some(0))]
        {
            assert_eq!(duration_secs(text), secs, "{text}");
        }
        for junk in ["P", "", "15M", "PT", "P1X", "PT1D", "P1H", "-P", "P99999999999999999W"] {
            assert_eq!(duration_secs(junk), None, "{junk}");
        }
        // A huge offset from the start overflows to no alarm rather than a panic.
        let mut calendar = Component::parse(
            "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nDTSTART:20270101T090000Z\r\nBEGIN:VALARM\r\nTRIGGER:P15250284452471W\r\nEND:VALARM\r\n\
             BEGIN:VALARM\r\nTRIGGER;TZID=Europe/Berlin;VALUE=DATE-TIME:20270328T023000\r\nEND:VALARM\r\nEND:VTODO\r\nEND:VCALENDAR\r\n",
        )
        .unwrap();
        let todo = vtodo(&mut calendar).unwrap().clone();
        // 02:30 does not exist on the spring day: it rings at 03:30 CEST like a written alert.
        let at = chrono::DateTime::parse_from_rfc3339("2027-03-28T01:30:00Z").unwrap().timestamp();
        assert_eq!(alarms(&todo, Tz::UTC), vec![("1".to_owned(), at)]);
    }

    #[test]
    fn moving_to_tomorrow_never_pulls_dates_earlier() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let late = json!({ "due": "2026-12-20T09:00:00", "alert": "2026-12-21T08:00:00" });
        let patch = tomorrow_patch(&late, today, true);
        assert_eq!(
            (patch["due"].as_str(), patch["alert"].as_str()),
            (Some("2026-12-22T09:00:00"), Some("2026-12-22T08:00:00"))
        );
        // A later due date and alert stay; only the bucket changes.
        let later = json!({ "due": "2026-12-28", "alert": "2026-12-27T09:00:00", "bucket": "today" });
        assert_eq!(Value::Object(tomorrow_patch(&later, today, true)), json!({ "bucket": "planned" }));
        // Alarms relative to the due date follow it and are left alone.
        let relative = tomorrow_patch(&json!({ "due": "2026-12-21", "alert": "2026-12-21T08:45:00" }), today, false);
        assert_eq!(Value::Object(relative), json!({ "bucket": "planned", "due": "2026-12-22" }));
        assert_eq!(tomorrow_patch(&json!({ "due": null, "alert": null }), today, true)["due"], "2026-12-22");
    }

    #[test]
    fn review_titles_fit_a_push() {
        let wide: Vec<String> = (0..20).map(|_| "\u{1F600}".repeat(120)).collect();
        let kept = review_titles(wide);
        assert!(!kept.is_empty() && kept.len() < 20);
        assert!(serde_json::to_string(&kept).unwrap().len() <= MAX_REVIEW_BYTES);
        assert_eq!(review_titles((0..30).map(|i| format!("t{i}")).collect()).len(), MAX_REVIEW_TITLES);
    }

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
