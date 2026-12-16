//! PRM 2 photo libraries, the stored side (docs/plans/prm-channels.md §8): the sources with
//! their sealed secrets, the people they know and which card each is, and the days with photos
//! as signals. Only "photos of person X on day D" is kept; no pictures, no asset ids. The
//! adapters that ask the libraries live in `uwumail-assist`.

use std::collections::BTreeSet;

use chrono::NaiveDate;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use super::channels::{CardKeys, add_signal, cards_for_suggestions, ensure_builtins};
use super::{bad, card_id, forbidden, over_quota, parse_id, text, utc_date, visible_card};
use crate::dav::ChangeLog;
use crate::{Result, StoreError};

type PersonRow = (i64, i64, Option<String>, Option<i64>, bool);
type SourceRow = (i64, i64, String, String, Option<String>, Vec<u8>, Option<i64>);
/// id, library reference, card, newest day counted.
pub(crate) type MappedPerson = (i64, String, i64, Option<NaiveDate>);

pub const SOURCE_TYPE: &str = "PrmPhotoSource";
pub const PERSON_TYPE: &str = "PrmPhotoPerson";
/// Photo sources one account may have (§13).
pub const MAX_SOURCES: i64 = 3;
/// People one source may know.
pub const MAX_PEOPLE: usize = 5_000;
pub const KINDS: [&str; 3] = ["immich", "photoprism", "synology"];
const MAX_URL_CHARS: usize = 500;
const MAX_SECRET_CHARS: usize = 1000;
const MAX_SUGGESTIONS: usize = 5;

pub(crate) fn source_id(id: i64) -> String {
    format!("pp{id}")
}

pub(crate) fn person_id(id: i64) -> String {
    format!("pf{id}")
}

fn source_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let synced: Option<i64> = row.get(8)?;
    Ok(json!({
        "id": source_id(row.get(0)?),
        "kind": row.get::<_, String>(1)?,
        "name": row.get::<_, String>(2)?,
        "baseUrl": row.get::<_, String>(3)?,
        "username": row.get::<_, Option<String>>(4)?,
        "channelId": super::channels::channel_id(row.get(5)?),
        "status": row.get::<_, String>(6)?,
        "detail": row.get::<_, Option<String>>(7)?,
        "syncedAt": synced.map(utc_date),
        "createdAt": utc_date(row.get(9)?),
    }))
}

pub(crate) fn sources(conn: &Connection, account_id: i64, ids: Option<&[i64]>) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, kind, name, base_url, username, channel_id, status, detail, synced_at, created_at
         FROM prm_photo_sources WHERE account_id = ?1
             AND (?2 IS NULL OR id IN (SELECT value FROM json_each(?2))) ORDER BY id",
    )?;
    let ids = ids.map(|ids| serde_json::to_string(ids).unwrap_or_default());
    Ok(stmt.query_map(params![account_id, ids], source_json)?.collect::<rusqlite::Result<_>>()?)
}

fn base_url(value: Option<&Value>) -> Result<String> {
    let url = text("baseUrl", value, MAX_URL_CHARS, false)?.ok_or_else(|| bad("baseUrl", "is required"))?;
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    let authority = rest.map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default());
    let fine = authority.is_some_and(|a| !a.is_empty() && !a.contains('@'))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control());
    if !fine {
        return Err(bad("baseUrl", "must be an http or https address without a login in it"));
    }
    Ok(url.trim_end_matches('/').to_owned())
}

const SOURCE_KEYS: [&str; 5] = ["kind", "name", "baseUrl", "username", "secret"];

/// `PrmPhotoSource/set` create: the source and its built-in channel `photos:<id>`.
pub(crate) fn create_source(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    object: &Map<String, Value>,
) -> Result<Value> {
    if let Some(key) = object.keys().find(|key| !SOURCE_KEYS.contains(&key.as_str())) {
        return Err(bad(key, "is not a property of PrmPhotoSource"));
    }
    let count: i64 =
        tx.query_row("SELECT count(*) FROM prm_photo_sources WHERE account_id = ?1", [account_id], |row| row.get(0))?;
    if count >= MAX_SOURCES {
        return Err(over_quota(format!("at most {MAX_SOURCES} photo libraries")));
    }
    let kind = match object.get("kind").and_then(Value::as_str) {
        Some(kind) if KINDS.contains(&kind) => kind,
        _ => return Err(bad("kind", "must be immich, photoprism or synology")),
    };
    let url = base_url(object.get("baseUrl"))?;
    let username = text("username", object.get("username"), 200, false)?;
    if kind == "synology" && username.is_none() {
        return Err(bad("username", "is required for synology"));
    }
    let secret =
        text("secret", object.get("secret"), MAX_SECRET_CHARS, false)?.ok_or_else(|| bad("secret", "is required"))?;
    let name = text("name", object.get("name"), 100, false)?.unwrap_or_else(|| kind.to_owned());
    let now = crate::now();
    ensure_builtins(tx, account_id)?;
    tx.execute(
        "INSERT INTO prm_channels (account_id, kind, name, icon, created_at) VALUES (?1, 'photos:new', ?2, 'camera', ?3)",
        params![account_id, name, now],
    )?;
    let channel = tx.last_insert_rowid();
    let sealed = crate::fetch::seal(tx, &secret)?;
    tx.execute(
        "INSERT INTO prm_photo_sources (account_id, kind, name, base_url, username, secret, channel_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![account_id, kind, name, url, username, sealed, channel, now],
    )?;
    let id = tx.last_insert_rowid();
    tx.execute("UPDATE prm_channels SET kind = ?1 WHERE id = ?2", params![format!("photos:{id}"), channel])?;
    log.record_for(tx, account_id, super::CHANNEL_TYPE, channel, "created")?;
    log.record_for(tx, account_id, SOURCE_TYPE, id, "created")?;
    let mut out = sources(tx, account_id, Some(&[id]))?.pop().unwrap_or_default();
    out["secret"] = Value::Null;
    Ok(out)
}

pub(crate) fn update_source(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    id: i64,
    patch: &Map<String, Value>,
) -> Result<()> {
    let (kind, channel): (String, i64) = tx
        .query_row(
            "SELECT kind, channel_id FROM prm_photo_sources WHERE id = ?1 AND account_id = ?2",
            [id, account_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(source_id(id)))?;
    for (key, value) in patch {
        match key.as_str() {
            "name" => {
                let name = text("name", Some(value), 100, false)?.unwrap_or_else(|| kind.clone());
                tx.execute("UPDATE prm_photo_sources SET name = ?1 WHERE id = ?2", params![name, id])?;
                tx.execute("UPDATE prm_channels SET name = ?1 WHERE id = ?2", params![name, channel])?;
                log.record_for(tx, account_id, super::CHANNEL_TYPE, channel, "updated")?;
            }
            "baseUrl" => {
                let url = base_url(Some(value))?;
                tx.execute(
                    "UPDATE prm_photo_sources SET base_url = ?1, status = 'new' WHERE id = ?2",
                    params![url, id],
                )?;
            }
            "username" => {
                let name = text("username", Some(value), 200, false)?;
                if kind == "synology" && name.is_none() {
                    return Err(bad("username", "is required for synology"));
                }
                tx.execute("UPDATE prm_photo_sources SET username = ?1 WHERE id = ?2", params![name, id])?;
            }
            "secret" => {
                let secret = text("secret", Some(value), MAX_SECRET_CHARS, false)?
                    .ok_or_else(|| bad("secret", "is required"))?;
                let sealed = crate::fetch::seal(tx, &secret)?;
                tx.execute(
                    "UPDATE prm_photo_sources SET secret = ?1, status = 'new' WHERE id = ?2",
                    params![sealed, id],
                )?;
            }
            "kind" => return Err(forbidden("kind cannot change")),
            other => return Err(bad(other, "is not a property of PrmPhotoSource")),
        }
    }
    log.record_for(tx, account_id, SOURCE_TYPE, id, "updated")
}

/// Deletes a source with its channel, people and signals.
pub(crate) fn destroy_source(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, id: i64) -> Result<()> {
    let channel: i64 = tx
        .query_row(
            "SELECT channel_id FROM prm_photo_sources WHERE id = ?1 AND account_id = ?2",
            [id, account_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(source_id(id)))?;
    let mut stmt = tx.prepare("SELECT DISTINCT resource_id FROM prm_signals WHERE channel_id = ?1")?;
    let cards: Vec<i64> = stmt.query_map([channel], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut stmt = tx.prepare("SELECT id FROM prm_photo_people WHERE source_id = ?1")?;
    let people: Vec<i64> = stmt.query_map([id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for person in people {
        log.record_for(tx, account_id, PERSON_TYPE, person, "destroyed")?;
    }
    tx.execute("DELETE FROM prm_photo_sources WHERE id = ?1", [id])?;
    tx.execute("DELETE FROM prm_channels WHERE id = ?1", [channel])?;
    log.record_for(tx, account_id, SOURCE_TYPE, id, "destroyed")?;
    log.record_for(tx, account_id, super::CHANNEL_TYPE, channel, "destroyed")?;
    super::cards::refresh(tx, log, account_id, &cards, crate::now(), false)
}

/// The cards a library's person may be, by name, best first.
fn suggest(cards: &[CardKeys], name: Option<&str>) -> Vec<String> {
    let Some(name) = name.map(crate::birthday_import::fold).filter(|n| !n.trim().is_empty()) else {
        return Vec::new();
    };
    let words: Vec<&str> = name.split_whitespace().collect();
    let mut found: Vec<i64> = cards.iter().filter(|c| c.names.contains(&name)).map(|c| c.id).collect();
    for card in cards.iter().filter(|c| words.iter().all(|w| c.words.contains(*w))) {
        if !found.contains(&card.id) {
            found.push(card.id);
        }
    }
    found.into_iter().take(MAX_SUGGESTIONS).map(card_id).collect()
}

pub(crate) fn people(conn: &Connection, account_id: i64, ids: Option<&[i64]>) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, source_id, name, resource_id, ignored FROM prm_photo_people WHERE account_id = ?1
             AND (?2 IS NULL OR id IN (SELECT value FROM json_each(?2))) ORDER BY id LIMIT 5000",
    )?;
    let ids = ids.map(|ids| serde_json::to_string(ids).unwrap_or_default());
    let rows: Vec<PersonRow> = stmt
        .query_map(params![account_id, ids], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let needs_cards = rows.iter().any(|(_, _, _, card, ignored)| card.is_none() && !ignored);
    let cards = if needs_cards { cards_for_suggestions(conn, account_id)? } else { Vec::new() };
    Ok(rows
        .into_iter()
        .map(|(id, source, name, card, ignored)| {
            let suggested = if card.is_none() && !ignored { suggest(&cards, name.as_deref()) } else { Vec::new() };
            json!({
                "id": person_id(id),
                "sourceId": source_id(source),
                "name": name,
                "contactId": card.map(card_id),
                "ignored": ignored,
                "suggestedContactIds": suggested,
            })
        })
        .collect())
}

#[derive(Debug, Clone, Default)]
pub struct PersonFilter {
    pub source: Option<i64>,
    pub contact: Option<i64>,
    pub unassigned: Option<bool>,
    pub ignored: Option<bool>,
}

pub(crate) fn query_people(conn: &Connection, account_id: i64, filter: &PersonFilter) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM prm_photo_people WHERE account_id = ?1 AND (?2 IS NULL OR source_id = ?2)
             AND (?3 IS NULL OR resource_id = ?3) AND (?4 IS NULL OR (resource_id IS NULL) = ?4)
             AND (?5 IS NULL OR ignored = ?5) ORDER BY name, id",
    )?;
    Ok(stmt
        .query_map(params![account_id, filter.source, filter.contact, filter.unassigned, filter.ignored], |row| {
            row.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// The signals of `card` in a source's channel, from the days of all people mapped to it. Days
/// are not stored apart from signals, so a card that lost a person starts over at the next sync.
fn forget_card(tx: &Transaction<'_>, account_id: i64, source: i64, card: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM prm_signals WHERE account_id = ?1 AND resource_id = ?2
             AND channel_id = (SELECT channel_id FROM prm_photo_sources WHERE id = ?3)",
        [account_id, card, source],
    )?;
    tx.execute(
        "UPDATE prm_photo_people SET synced_day = NULL WHERE source_id = ?1 AND resource_id = ?2",
        [source, card],
    )?;
    Ok(())
}

/// `PrmPhotoPerson/set` update: only `contactId` and `ignored`.
pub(crate) fn update_person(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    id: i64,
    patch: &Map<String, Value>,
) -> Result<()> {
    let (source, old): (i64, Option<i64>) = tx
        .query_row(
            "SELECT source_id, resource_id FROM prm_photo_people WHERE id = ?1 AND account_id = ?2",
            [id, account_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(person_id(id)))?;
    let mut touched = BTreeSet::new();
    for (key, value) in patch {
        match key.as_str() {
            "contactId" => {
                let card = match value {
                    Value::Null => None,
                    Value::String(text) => {
                        Some(parse_id('k', text).ok_or_else(|| bad("contactId", "must be a card id"))?)
                    }
                    _ => return Err(bad("contactId", "must be a card id or null")),
                };
                if let Some(card) = card
                    && !visible_card(tx, account_id, card)?
                {
                    return Err(bad("contactId", "no such card"));
                }
                if card != old {
                    tx.execute(
                        "UPDATE prm_photo_people SET resource_id = ?1, synced_day = NULL WHERE id = ?2",
                        params![card, id],
                    )?;
                    if let Some(old) = old {
                        forget_card(tx, account_id, source, old)?;
                        touched.insert(old);
                    }
                }
            }
            "ignored" => {
                let ignored = value.as_bool().ok_or_else(|| bad("ignored", "must be true or false"))?;
                tx.execute("UPDATE prm_photo_people SET ignored = ?1 WHERE id = ?2", params![ignored, id])?;
            }
            other => return Err(forbidden(format!("{other} cannot be changed"))),
        }
    }
    log.record_for(tx, account_id, PERSON_TYPE, id, "updated")?;
    let touched: Vec<i64> = touched.into_iter().collect();
    super::cards::refresh(tx, log, account_id, &touched, crate::now(), false)
}

// ---------------------------------------------------------------------------------------------
// The daily job (§8)

/// A source the daily job asks, with its secret unsealed.
#[derive(Debug, Clone)]
pub struct PhotoSourceDue {
    pub id: i64,
    pub account_id: i64,
    pub kind: String,
    pub base_url: String,
    pub username: Option<String>,
    pub secret: String,
    pub synced_at: Option<i64>,
}

/// The sources not synced for 20 hours of accounts with PRM and photo libraries on; with `only`,
/// that one source of `account` whatever its time (`PrmPhotoSource/test`).
pub(crate) fn due(conn: &Connection, now: i64, only: Option<(i64, i64)>) -> Result<Vec<PhotoSourceDue>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, account_id, kind, base_url, username, secret, synced_at FROM prm_photo_sources
         WHERE (?2 IS NULL AND ifnull(synced_at, 0) < ?1) OR (id = ?2 AND account_id = ?3) ORDER BY id",
    )?;
    let rows: Vec<SourceRow> = stmt
        .query_map(params![now - 20 * 3600, only.map(|o| o.0), only.map(|o| o.1)], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut out = Vec::new();
    for (id, account_id, kind, base_url, username, sealed, synced_at) in rows {
        let wanted = only.is_some()
            || (super::channels::enabled(conn, account_id)?
                && super::suggestions::option(conn, account_id, "prm.photos")? == Value::Bool(true));
        if !wanted {
            continue;
        }
        let secret = crate::fetch::unseal(conn, &sealed)?;
        out.push(PhotoSourceDue { id, account_id, kind, base_url, username, secret, synced_at });
    }
    Ok(out)
}

/// The people a library lists now: new ones are added unassigned, names kept up to date.
pub(crate) fn people_seen(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    source: i64,
    found: &[(String, String)],
) -> Result<()> {
    for (person, name) in found.iter().take(MAX_PEOPLE) {
        let name = (!name.trim().is_empty()).then(|| name.trim().chars().take(200).collect::<String>());
        let old: Option<(i64, Option<String>)> = tx
            .query_row(
                "SELECT id, name FROM prm_photo_people WHERE source_id = ?1 AND person_ref = ?2",
                params![source, person],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match old {
            Some((_, old_name)) if old_name == name => {}
            Some((id, _)) => {
                tx.execute("UPDATE prm_photo_people SET name = ?1 WHERE id = ?2", params![name, id])?;
                log.record_for(tx, account_id, PERSON_TYPE, id, "updated")?;
            }
            None => {
                let count: i64 =
                    tx.query_row("SELECT count(*) FROM prm_photo_people WHERE source_id = ?1", [source], |row| {
                        row.get(0)
                    })?;
                if count >= MAX_PEOPLE as i64 {
                    break;
                }
                tx.execute(
                    "INSERT INTO prm_photo_people (account_id, source_id, person_ref, name) VALUES (?1, ?2, ?3, ?4)",
                    params![account_id, source, person, name],
                )?;
                log.record_for(tx, account_id, PERSON_TYPE, tx.last_insert_rowid(), "created")?;
            }
        }
    }
    Ok(())
}

/// A person mapped to a card, for the daily job: id, the library's reference, the card, and
/// the newest day already counted.
pub(crate) fn mapped(conn: &Connection, source: i64) -> Result<Vec<MappedPerson>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, person_ref, resource_id, synced_day FROM prm_photo_people
         WHERE source_id = ?1 AND resource_id IS NOT NULL AND NOT ignored ORDER BY id",
    )?;
    Ok(stmt
        .query_map([source], |row| {
            let day: Option<String> = row.get(3)?;
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, day.as_deref().and_then(super::parse_date)))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// The days with photos of one mapped person: a signal per day (two people on one card count
/// once a day).
pub(crate) fn person_days(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    source: i64,
    person: i64,
    days: &[NaiveDate],
) -> Result<()> {
    let found: Option<(i64, i64)> = tx
        .query_row(
            "SELECT p.resource_id, s.channel_id FROM prm_photo_people p JOIN prm_photo_sources s ON s.id = p.source_id
             WHERE p.id = ?1 AND p.source_id = ?2 AND p.resource_id IS NOT NULL",
            [person, source],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((card, channel)) = found else { return Ok(()) };
    let today = super::day_of(crate::now(), super::timezone(tx, account_id)?);
    for day in days.iter().filter(|d| **d <= today) {
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM prm_signals WHERE account_id = ?1 AND resource_id = ?2 AND day = ?3
                 AND channel_id = ?4)",
            params![account_id, card, day.to_string(), channel],
            |row| row.get(0),
        )?;
        if !exists {
            add_signal(tx, account_id, card, *day, channel, "both")?;
        }
    }
    if let Some(newest) = days.iter().max() {
        tx.execute(
            "UPDATE prm_photo_people SET synced_day = max(ifnull(synced_day, ''), ?1) WHERE id = ?2",
            params![newest.to_string(), person],
        )?;
    }
    super::cards::refresh(tx, log, account_id, &[card], crate::now(), false)
}

/// How the last sync went.
pub(crate) fn status(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    source: i64,
    error: Option<&str>,
    now: i64,
) -> Result<()> {
    match error {
        None => tx.execute(
            "UPDATE prm_photo_sources SET status = 'ok', detail = NULL, synced_at = ?1 WHERE id = ?2",
            params![now, source],
        )?,
        Some(detail) => tx.execute(
            "UPDATE prm_photo_sources SET status = 'error', detail = ?1, synced_at = ?2 WHERE id = ?3",
            params![detail.chars().take(300).collect::<String>(), now, source],
        )?,
    };
    log.record_for(tx, account_id, SOURCE_TYPE, source, "updated")
}
