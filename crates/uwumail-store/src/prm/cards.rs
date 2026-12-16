//! The private card properties (§4) and the last contact (§6): what is stored per account and
//! card, what is derived from mail, events and activities, and what happens when a card goes.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use super::calendar::{drop_stays, stay_written, sync_stay};
use super::{
    CARD_TYPE, ENTRY_TYPE, bad, card_id, card_name, day_of, parse_date, parse_id, text, timezone, visible_card,
};
use crate::dav::{ChangeLog, DavCollection, DavKind, audience};
use crate::itip::Component;
use crate::{Result, sharing::VISIBLE};

pub const MAX_TAGS: usize = 50;
pub const MAX_TAG_CHARS: usize = 64;
const CLIENT_KEYS: [&str; 6] = ["uwuFavorite", "uwuArchived", "uwuTags", "uwuStayInTouchDays", "uwuHowMet", "uwuFood"];
const SERVER_KEYS: [&str; 3] = ["uwuLastContact", "uwuStayInTouchDue", "uwuVcardBlobId"];

/// Whether a ContactCard property is one of the private PRM ones.
pub fn is_card_property(name: &str) -> bool {
    CLIENT_KEYS.contains(&name) || SERVER_KEYS.contains(&name)
}

/// One `prm_cards` row, or the defaults.
#[derive(Debug, Clone, Default, PartialEq)]
struct Row {
    favorite: bool,
    archived: bool,
    tags: Vec<String>,
    stay_days: Option<i64>,
    stay_since: Option<String>,
    how_met: Option<Value>,
    food: Option<String>,
    last_contact: Option<String>,
    last_contact_source: Option<String>,
    stay_due: Option<String>,
}

fn row(conn: &Connection, account_id: i64, resource_id: i64) -> Result<Option<Row>> {
    Ok(conn
        .query_row(
            "SELECT favorite, archived, tags, stay_days, stay_since, how_met, food, last_contact, last_contact_source,
                 stay_due FROM prm_cards WHERE account_id = ?1 AND resource_id = ?2",
            [account_id, resource_id],
            |row| {
                let tags: Option<String> = row.get(2)?;
                let how_met: Option<String> = row.get(5)?;
                Ok(Row {
                    favorite: row.get(0)?,
                    archived: row.get(1)?,
                    tags: tags.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(),
                    stay_days: row.get(3)?,
                    stay_since: row.get(4)?,
                    how_met: how_met.and_then(|h| serde_json::from_str(&h).ok()),
                    food: row.get(6)?,
                    last_contact: row.get(7)?,
                    last_contact_source: row.get(8)?,
                    stay_due: row.get(9)?,
                })
            },
        )
        .optional()?)
}

fn store_row(tx: &Transaction<'_>, account_id: i64, resource_id: i64, row: &Row) -> Result<()> {
    let tags = (!row.tags.is_empty()).then(|| serde_json::to_string(&row.tags).unwrap_or_default());
    let how_met = row.how_met.as_ref().map(Value::to_string);
    tx.execute(
        "INSERT INTO prm_cards (account_id, resource_id, favorite, archived, tags, stay_days, stay_since, how_met, food,
             last_contact, last_contact_source, stay_due) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT (account_id, resource_id) DO UPDATE SET favorite = excluded.favorite, archived = excluded.archived,
             tags = excluded.tags, stay_days = excluded.stay_days, stay_since = excluded.stay_since,
             how_met = excluded.how_met, food = excluded.food, last_contact = excluded.last_contact,
             last_contact_source = excluded.last_contact_source, stay_due = excluded.stay_due",
        params![
            account_id,
            resource_id,
            row.favorite,
            row.archived,
            tags,
            row.stay_days,
            row.stay_since,
            how_met,
            row.food,
            row.last_contact,
            row.last_contact_source,
            row.stay_due
        ],
    )?;
    Ok(())
}

fn server_values(resource_id: i64, row: &Row) -> [Value; 3] {
    let last = match (&row.last_contact, &row.last_contact_source) {
        (Some(date), Some(source)) => match source.strip_prefix("channel:").and_then(|id| id.parse().ok()) {
            Some(channel) => {
                json!({ "date": date, "source": "channel", "channelId": super::channels::channel_id(channel) })
            }
            None => json!({ "date": date, "source": source }),
        },
        _ => Value::Null,
    };
    [last, json!(row.stay_due), json!(format!("V{}", card_id(resource_id)))]
}

fn properties(resource_id: i64, row: &Row) -> Value {
    let [last, due, blob] = server_values(resource_id, row);
    json!({
        "uwuFavorite": row.favorite,
        "uwuArchived": row.archived,
        "uwuTags": row.tags,
        "uwuStayInTouchDays": row.stay_days,
        "uwuHowMet": row.how_met,
        "uwuFood": row.food,
        "uwuLastContact": last,
        "uwuStayInTouchDue": due,
        "uwuVcardBlobId": blob,
    })
}

/// The private properties of these cards for the account, defaults where nothing is stored.
pub(crate) fn card_properties(
    conn: &Connection,
    account_id: i64,
    resource_ids: &[i64],
) -> Result<BTreeMap<i64, Value>> {
    resource_ids.iter().map(|&id| Ok((id, properties(id, &row(conn, account_id, id)?.unwrap_or_default())))).collect()
}

fn tags(value: &Value) -> Result<Vec<String>> {
    let Value::Array(items) = value else { return Err(bad("uwuTags", "must be an array of strings")) };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let Some(tag) = text("uwuTags", Some(item), MAX_TAG_CHARS, false)? else {
            return Err(bad("uwuTags", "tags must not be empty"));
        };
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    if out.len() > MAX_TAGS {
        return Err(bad("uwuTags", format!("at most {MAX_TAGS} tags")));
    }
    Ok(out)
}

/// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.
fn partial_date(text: &str) -> bool {
    match text.len() {
        10 => parse_date(text).is_some(),
        7 => parse_date(&format!("{text}-01")).is_some(),
        4 => parse_date(&format!("{text}-01-01")).is_some(),
        _ => false,
    }
}

fn how_met(conn: &Connection, account_id: i64, resource_id: i64, value: &Value) -> Result<Option<Value>> {
    let object = match value {
        Value::Null => return Ok(None),
        Value::Object(object) => object,
        _ => return Err(bad("uwuHowMet", "must be an object or null")),
    };
    if let Some(key) =
        object.keys().find(|k| !["date", "context", "introducedBy", "introducedByName"].contains(&k.as_str()))
    {
        return Err(bad("uwuHowMet", format!("unknown property {key}")));
    }
    let date = text("uwuHowMet/date", object.get("date"), 10, false)?;
    if date.as_deref().is_some_and(|d| !partial_date(d)) {
        return Err(bad("uwuHowMet/date", "must be YYYY, YYYY-MM or YYYY-MM-DD"));
    }
    let context = text("uwuHowMet/context", object.get("context"), 500, true)?;
    let by = match object.get("introducedBy") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => {
            let found = parse_id('k', id).filter(|&id| id != resource_id);
            match found {
                Some(id) if visible_card(conn, account_id, id)? => Some(card_id(id)),
                _ => return Err(bad("uwuHowMet/introducedBy", "not a card you can see")),
            }
        }
        Some(_) => return Err(bad("uwuHowMet/introducedBy", "must be a card id or null")),
    };
    let by_name = text("uwuHowMet/introducedByName", object.get("introducedByName"), 200, false)?;
    if by.is_some() && by_name.is_some() {
        return Err(bad("uwuHowMet", "introducedBy and introducedByName exclude each other"));
    }
    if date.is_none() && context.is_none() && by.is_none() && by_name.is_none() {
        return Err(bad("uwuHowMet", "send null instead of an empty object"));
    }
    Ok(Some(json!({ "date": date, "context": context, "introducedBy": by, "introducedByName": by_name })))
}

/// Writes the `uwu*` properties of `patch` for the account (§4 rules) and logs the card for it
/// alone. The caller checked that the account sees the card.
pub(crate) fn write_card(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    resource_id: i64,
    patch: &Map<String, Value>,
    now: i64,
) -> Result<()> {
    let old = row(tx, account_id, resource_id)?.unwrap_or_default();
    let mut new = old.clone();
    let server = server_values(resource_id, &old);
    for (key, value) in patch {
        match key.as_str() {
            "uwuFavorite" | "uwuArchived" => {
                let Some(flag) = value.as_bool() else { return Err(bad(key, "must be a boolean")) };
                if key == "uwuFavorite" { new.favorite = flag } else { new.archived = flag }
            }
            "uwuTags" => new.tags = tags(value)?,
            "uwuStayInTouchDays" => {
                new.stay_days = match value {
                    Value::Null => None,
                    _ => match value.as_i64().filter(|d| (1..=730).contains(d)) {
                        Some(days) => Some(days),
                        None => return Err(bad(key, "must be 1 to 730 or null")),
                    },
                }
            }
            "uwuHowMet" => new.how_met = how_met(tx, account_id, resource_id, value)?,
            "uwuFood" => new.food = text(key, Some(value), 2000, true)?,
            "uwuLastContact" | "uwuStayInTouchDue" | "uwuVcardBlobId" => {
                let at = SERVER_KEYS.iter().position(|k| k == key).unwrap_or_default();
                if *value != server[at] {
                    return Err(bad(key, "is set by the server"));
                }
            }
            _ => return Err(bad(key, "unknown property")),
        }
    }
    let today = day_of(now, timezone(tx, account_id)?);
    new.stay_since = match (old.stay_days, new.stay_days) {
        (_, None) => None,
        (None, Some(_)) => Some(today.to_string()),
        (Some(_), Some(_)) => old.stay_since.clone().or_else(|| Some(today.to_string())),
    };
    if new == old {
        return Ok(());
    }
    store_row(tx, account_id, resource_id, &new)?;
    log.record_for(tx, account_id, CARD_TYPE, resource_id, "updated")?;
    let stay_moved = new.stay_days != old.stay_days || new.archived != old.archived;
    refresh(tx, log, account_id, &[resource_id], now, stay_moved)?;
    Ok(())
}

/// The latest contact of a card for the account: date and source.
fn last_contact(
    conn: &Connection,
    account_id: i64,
    resource_id: i64,
    now: i64,
    today: NaiveDate,
) -> Result<Option<(NaiveDate, String)>> {
    let tz = timezone(conn, account_id)?;
    let mail: Option<i64> = conn.query_row(
        "SELECT max(s.last_at) FROM prm_mail_seen s JOIN contact_emails ce ON ce.email = s.email
         WHERE s.account_id = ?1 AND ce.resource_id = ?2",
        [account_id, resource_id],
        |row| row.get(0),
    )?;
    let event: Option<i64> = conn.query_row(
        &format!(
            "SELECT max(p.starts_at) FROM prm_event_people p JOIN contact_emails ce ON ce.email = p.email
                 JOIN dav_collections c ON c.id = p.collection_id
             WHERE ce.resource_id = ?2 AND p.starts_at <= ?3 AND {VISIBLE} AND (p.private = 0 OR c.account_id = ?1)"
        ),
        [account_id, resource_id, now],
        |row| row.get(0),
    )?;
    let activity: Option<String> = conn.query_row(
        "SELECT max(e.date) FROM prm_entries e JOIN prm_entry_contacts ec ON ec.entry_id = e.id
         WHERE e.account_id = ?1 AND ec.resource_id = ?2 AND e.kind = 'activity' AND e.date <= ?3",
        params![account_id, resource_id, today.to_string()],
        |row| row.get(0),
    )?;
    let candidates = [
        (mail.map(|at| day_of(at, tz)), "mail"),
        (event.map(|at| day_of(at, tz)), "event"),
        (activity.as_deref().and_then(parse_date), "activity"),
    ];
    // Channel signals (prm-channels.md §3) last: on the same day the PRM 1 source stays.
    let signal = super::channels::last_signal(conn, account_id, resource_id, today)?
        .map(|(day, channel)| (Some(day), format!("channel:{channel}")));
    let candidates = candidates.into_iter().map(|(date, source)| (date, source.to_owned())).chain(signal);
    let mut best: Option<(NaiveDate, String)> = None;
    for (date, source) in candidates {
        if let Some(date) = date
            && best.as_ref().is_none_or(|(known, _)| date > *known)
        {
            best = Some((date, source));
        }
    }
    Ok(best)
}

/// Recomputes the last contact and the stay-in-touch due date of these cards for the account
/// (§6). Logs and rewrites the stay event of each card whose values changed; with `stay` also of
/// those that did not (the name or the archive flag may have changed).
pub(super) fn refresh(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    resource_ids: &[i64],
    now: i64,
    stay: bool,
) -> Result<()> {
    let today = day_of(now, timezone(tx, account_id)?);
    for &resource_id in resource_ids {
        if !visible_card(tx, account_id, resource_id)? {
            continue;
        }
        let old = row(tx, account_id, resource_id)?;
        let mut new = old.clone().unwrap_or_default();
        let last = last_contact(tx, account_id, resource_id, now, today)?;
        new.last_contact = last.as_ref().map(|(date, _)| date.to_string());
        new.last_contact_source = last.as_ref().map(|(_, source)| source.clone());
        new.stay_due = new.stay_days.map(|days| {
            let since = new.stay_since.as_deref().and_then(parse_date).unwrap_or(today);
            let from = last.as_ref().map_or(since, |(date, _)| (*date).max(since));
            (from + Duration::days(days)).to_string()
        });
        let old_due = old.as_ref().and_then(|row| row.stay_due.clone());
        let changed = old.as_ref() != Some(&new) && (old.is_some() || new != Row::default());
        if changed {
            store_row(tx, account_id, resource_id, &new)?;
            log.record_for(tx, account_id, CARD_TYPE, resource_id, "updated")?;
        }
        if (changed || stay) && (new.stay_due.is_some() || old_due.is_some()) {
            let due = new.stay_due.as_deref().and_then(parse_date).filter(|_| !new.archived);
            sync_stay(tx, log, account_id, resource_id, due)?;
        }
    }
    Ok(())
}

/// The cards the account sees that carry one of these addresses. One JSON parameter, however many
/// there are: SQLite takes at most 32,766 bound variables.
fn cards_with(conn: &Connection, account_id: i64, emails: &BTreeSet<String>) -> Result<Vec<i64>> {
    if emails.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT DISTINCT ce.resource_id FROM contact_emails ce JOIN dav_collections c ON c.id = ce.collection_id
         WHERE ce.email IN (SELECT value FROM json_each(?2)) AND {VISIBLE}"
    ))?;
    let emails = serde_json::to_string(emails).unwrap_or_default();
    Ok(stmt.query_map(params![account_id, emails], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

/// The addresses of one stored message PRM takes at most: a From may name thousands, and each is
/// a write inside the delivery's transaction.
const ADDRESSES_PER_MAIL: usize = 100;

/// The addresses a stored message counts for, with its time: `to`/`cc`/`bcc` in a sent mailbox,
/// `from` in any mailbox but junk, trash and drafts. `email_id` `None`: every message of the
/// account (the backfill).
const COUNTED: &str = "WITH roles(email_id, sent, other) AS (
         SELECT em.email_id, max(m.role = 'sent'),
             max(m.role IS NULL OR m.role NOT IN ('sent', 'junk', 'trash', 'drafts'))
         FROM email_mailboxes em JOIN mailboxes m ON m.id = em.mailbox_id JOIN emails e ON e.id = em.email_id
         WHERE e.account_id = ?1 AND (?2 IS NULL OR e.id = ?2) GROUP BY em.email_id),
     counted(email_id, addrs) AS (
         SELECT email_id, to_addr FROM roles JOIN emails ON emails.id = email_id WHERE sent
         UNION ALL SELECT email_id, cc_addr FROM roles JOIN emails ON emails.id = email_id WHERE sent
         UNION ALL SELECT email_id, bcc_addr FROM roles JOIN emails ON emails.id = email_id WHERE sent
         UNION ALL SELECT email_id, from_addr FROM roles JOIN emails ON emails.id = email_id WHERE other)
     SELECT lower(json_extract(j.value, '$.email')) AS address, max(e.received_at) FROM counted k
         JOIN emails e ON e.id = k.email_id,
         json_each(CASE WHEN json_valid(k.addrs) THEN k.addrs ELSE '[]' END) j
     WHERE json_type(j.value, '$.email') = 'text' GROUP BY address";

/// After a message was stored: moves `prm_mail_seen` and refreshes the cards of the addresses
/// whose day moved.
pub(crate) fn mail_stored(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    email_id: i64,
    now: i64,
) -> Result<()> {
    let mut stmt = tx.prepare_cached(COUNTED)?;
    let seen: Vec<(String, i64)> = stmt
        .query_map(params![account_id, email_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .take(ADDRESSES_PER_MAIL)
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    if seen.is_empty() {
        return Ok(());
    }
    let tz = timezone(tx, account_id)?;
    let mut moved = BTreeSet::new();
    for (email, at) in seen {
        let old: Option<i64> = tx
            .query_row(
                "SELECT last_at FROM prm_mail_seen WHERE account_id = ?1 AND email = ?2",
                params![account_id, email],
                |row| row.get(0),
            )
            .optional()?;
        if old.is_some_and(|old| old >= at) {
            continue;
        }
        tx.execute(
            "INSERT INTO prm_mail_seen (account_id, email, last_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (account_id, email) DO UPDATE SET last_at = excluded.last_at",
            params![account_id, email, at],
        )?;
        if old.is_none_or(|old| day_of(old, tz) != day_of(at, tz)) {
            moved.insert(email);
        }
    }
    let cards = cards_with(tx, account_id, &moved)?;
    refresh(tx, log, account_id, &cards, now, false)
}

/// The people of an event: organizer and attendees.
fn people(content: &str) -> BTreeSet<String> {
    let Some(calendar) = Component::parse(content) else { return BTreeSet::new() };
    let mut people: BTreeSet<String> = crate::itip::attendees(&calendar).into_iter().map(|a| a.address).collect();
    people.extend(crate::itip::organizer(&calendar));
    people
}

/// Keeps `prm_event_people` of a calendar entry and refreshes the cards of its people, before it
/// is deleted (`content` `None`) or after it was written.
pub(crate) fn event_changed(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    collection: &DavCollection,
    resource_id: i64,
    name: &str,
    written: Option<(&str, Option<i64>)>,
    now: i64,
) -> Result<()> {
    if collection.kind != DavKind::Calendar {
        return Ok(());
    }
    let mut stmt = tx.prepare_cached(
        "SELECT email, starts_at, private, collection_id FROM prm_event_people WHERE resource_id = ?1",
    )?;
    let old: BTreeSet<(String, i64, bool, i64)> = stmt
        .query_map([resource_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut new = BTreeSet::new();
    if let Some((content, Some(starts_at))) = written
        && !name.starts_with("prm-")
        && !collection.filled()
    {
        let private = crate::itip::has_private(content);
        for email in people(content) {
            new.insert((email, starts_at, private, collection.id));
        }
    }
    if old == new {
        return Ok(());
    }
    tx.execute("DELETE FROM prm_event_people WHERE resource_id = ?1", [resource_id])?;
    for (email, starts_at, private, collection_id) in &new {
        tx.execute(
            "INSERT INTO prm_event_people (resource_id, collection_id, email, starts_at, private) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![resource_id, collection_id, email, starts_at, private],
        )?;
    }
    // Only people of an event that has started count; one in the future changes nothing yet.
    let emails: BTreeSet<String> = old.iter().chain(&new).filter(|p| p.1 <= now).map(|p| p.0.clone()).collect();
    if emails.is_empty() {
        return Ok(());
    }
    // shortcut: the cards of the calendar's audience now; one that lost its share keeps the old date until the next refresh of the card. Upgrade when sharing changes refresh.
    for account_id in audience(tx, collection)? {
        let cards = cards_with(tx, account_id, &emails)?;
        refresh(tx, log, account_id, &cards, now, false)?;
    }
    Ok(())
}

/// After a card was written: its addresses may have changed, so every account that sees it
/// recomputes it; its name may have changed, so stay events are written again.
pub(crate) fn card_written(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    collection: &DavCollection,
    resource_id: i64,
    now: i64,
) -> Result<()> {
    if collection.kind != DavKind::Addressbook {
        return Ok(());
    }
    for account_id in audience(tx, collection)? {
        refresh(tx, log, account_id, &[resource_id], now, true)?;
    }
    Ok(())
}

/// Runs before cards are deleted (§5 "Card deletion"), in the same transaction.
pub(crate) fn cards_gone(tx: &Transaction<'_>, log: &mut ChangeLog, resource_ids: &[i64]) -> Result<()> {
    let gone: BTreeSet<i64> = resource_ids.iter().copied().collect();
    let now = crate::now();
    let mut names = BTreeMap::new();
    for &rid in &gone {
        names.insert(rid, card_name(tx, rid)?);
    }
    // 1. The entries of the cards.
    for &rid in &gone {
        let mut stmt = tx.prepare_cached(
            "SELECT e.id, e.account_id, e.kind, (SELECT count(*) FROM prm_entry_contacts x WHERE x.entry_id = e.id)
             FROM prm_entries e JOIN prm_entry_contacts ec ON ec.entry_id = e.id WHERE ec.resource_id = ?1",
        )?;
        let entries: Vec<(i64, i64, String, i64)> = stmt
            .query_map([rid], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for (id, owner, kind, links) in entries {
            if kind == "activity" && links > 1 {
                tx.execute("DELETE FROM prm_entry_contacts WHERE entry_id = ?1 AND resource_id = ?2", [id, rid])?;
                tx.execute("UPDATE prm_entries SET updated_at = ?1 WHERE id = ?2", [now, id])?;
                log.record_for(tx, owner, ENTRY_TYPE, id, "updated")?;
            } else {
                super::entries::destroy_one(tx, log, owner, id, &kind)?;
            }
        }
    }
    // 2. Mirrors on other cards become free text.
    for &rid in &gone {
        let mut stmt = tx.prepare_cached(
            "SELECT id, account_id, data FROM prm_entries WHERE kind = 'relationship'
             AND json_extract(data, '$.relatedContactId') = ?1",
        )?;
        let mirrors: Vec<(i64, i64, String)> = stmt
            .query_map([card_id(rid)], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for (id, owner, data) in mirrors {
            let mut data: Value = serde_json::from_str(&data).unwrap_or_else(|_| json!({}));
            data["relatedContactId"] = Value::Null;
            data["name"] = json!(fallback_name(&names[&rid]));
            tx.execute(
                "UPDATE prm_entries SET data = ?1, pair_id = NULL, updated_at = ?2 WHERE id = ?3",
                params![data.to_string(), now, id],
            )?;
            log.record_for(tx, owner, ENTRY_TYPE, id, "updated")?;
        }
    }
    // 3. "Introduced by" becomes a name.
    for &rid in &gone {
        let mut stmt = tx.prepare_cached(
            "SELECT account_id, resource_id FROM prm_cards WHERE json_extract(how_met, '$.introducedBy') = ?1",
        )?;
        let cards: Vec<(i64, i64)> =
            stmt.query_map([card_id(rid)], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for (owner, card) in cards.into_iter().filter(|(_, card)| !gone.contains(card)) {
            let Some(mut row) = row(tx, owner, card)? else { continue };
            if let Some(how_met) = row.how_met.as_mut() {
                how_met["introducedBy"] = Value::Null;
                how_met["introducedByName"] = json!(fallback_name(&names[&rid]));
            }
            store_row(tx, owner, card, &row)?;
            log.record_for(tx, owner, CARD_TYPE, card, "updated")?;
        }
    }
    // 4. Chat handles go back to the assignment list (prm-channels.md §3).
    super::channels::cards_gone(tx, log, &gone.iter().copied().collect::<Vec<_>>())?;
    // 5. Stay events; the rows themselves go with the card (cascade).
    for &rid in &gone {
        drop_stays(tx, log, rid)?;
    }
    Ok(())
}

/// A card's name for free text: at most 200 characters, never empty.
fn fallback_name(name: &str) -> String {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).take(200).collect();
    if name.is_empty() { "?".to_owned() } else { name }
}

const SWEEP_AT: &str = "prm.sweep_at";
const SWEEP_DAY: &str = "prm.sweep_day";
pub(crate) const BACKFILL: &str = "prm.backfill";

/// Refreshes the cards of events that started since the last sweep, and once per UTC day writes
/// stay events that are due but missing (§6 "Sweep").
pub(crate) fn sweep(tx: &Transaction<'_>, log: &mut ChangeLog, now: i64) -> Result<()> {
    let since: i64 = crate::db::get_setting(tx, SWEEP_AT)?.and_then(|s| s.parse().ok()).unwrap_or(now);
    let mut stmt = tx.prepare(
        "SELECT DISTINCT p.collection_id, ce.resource_id FROM prm_event_people p JOIN contact_emails ce ON ce.email = p.email
         WHERE p.starts_at > ?1 AND p.starts_at <= ?2",
    )?;
    let found: Vec<(i64, i64)> =
        stmt.query_map([since, now], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut per_account: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for (collection_id, rid) in found {
        let collection = crate::dav::collection_by_id(tx, collection_id)?;
        for account_id in audience(tx, &collection)? {
            per_account.entry(account_id).or_default().insert(rid);
        }
    }
    for (account_id, cards) in per_account {
        refresh(tx, log, account_id, &cards.into_iter().collect::<Vec<_>>(), now, false)?;
    }
    crate::db::set_setting(tx, SWEEP_AT, &now.to_string())?;
    let today = super::utc_date(now)[..10].to_owned();
    if crate::db::get_setting(tx, SWEEP_DAY)?.as_deref() != Some(today.as_str()) {
        let mut stmt = tx.prepare(
            "SELECT account_id, resource_id, stay_due FROM prm_cards WHERE stay_due IS NOT NULL AND stay_due <= ?1 AND NOT archived",
        )?;
        let due: Vec<(i64, i64, String)> = stmt
            .query_map([&today], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for (account_id, rid, date) in due {
            if !stay_written(tx, account_id, rid)? {
                sync_stay(tx, log, account_id, rid, parse_date(&date))?;
            }
        }
        crate::db::set_setting(tx, SWEEP_DAY, &today)?;
    }
    Ok(())
}

/// The accounts the backfill still has to do.
pub(crate) fn backfill_accounts(conn: &Connection) -> Result<Vec<i64>> {
    if crate::db::get_setting(conn, BACKFILL)?.as_deref() != Some("pending") {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT id FROM accounts ORDER BY id")?;
    Ok(stmt.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

/// Backfill steps 1 and 2 for one account: the mail it has seen and the people of the events in
/// its own calendars. Returns the cards it sees, for [`refresh`] in batches.
pub(crate) fn backfill_account(tx: &Transaction<'_>, account_id: i64) -> Result<Vec<i64>> {
    tx.execute(
        &format!(
            "INSERT INTO prm_mail_seen (account_id, email, last_at) SELECT ?1, address, at FROM ({}) WHERE true
             ON CONFLICT (account_id, email) DO UPDATE SET last_at = max(last_at, excluded.last_at)",
            COUNTED.replace("max(e.received_at)", "max(e.received_at) AS at")
        ),
        params![account_id, Option::<i64>::None],
    )?;
    let mut stmt = tx.prepare(
        "SELECT r.id, r.collection_id, r.name, r.content, r.starts_at FROM dav_resources r
         JOIN dav_collections c ON c.id = r.collection_id
         WHERE c.account_id = ?1 AND c.kind = 'calendar' AND r.component = 'VEVENT' AND r.starts_at IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM calendar_subscriptions s WHERE s.collection_id = c.id)
             AND NOT EXISTS (SELECT 1 FROM birthday_calendars b WHERE b.collection_id = c.id)
             AND NOT EXISTS (SELECT 1 FROM builtin_calendars g WHERE g.collection_id = c.id)
             AND substr(r.name, 1, 4) <> 'prm-'",
    )?;
    let events: Vec<(i64, i64, String, String, i64)> = stmt
        .query_map([account_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for (rid, collection_id, _, content, starts_at) in events {
        let private = crate::itip::has_private(&content);
        for email in people(&content) {
            tx.execute(
                "INSERT OR REPLACE INTO prm_event_people (resource_id, collection_id, email, starts_at, private)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![rid, collection_id, email, starts_at, private],
            )?;
        }
    }
    let mut stmt = tx.prepare(&format!(
        "SELECT r.id FROM dav_resources r JOIN dav_collections c ON c.id = r.collection_id
         WHERE c.kind = 'addressbook' AND r.component = 'VCARD' AND {VISIBLE} ORDER BY r.id"
    ))?;
    let cards = stmt.query_map([account_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(cards)
}

/// Ends the backfill: from now on the sweep picks up events as they start.
pub(crate) fn backfill_done(tx: &Transaction<'_>, now: i64) -> Result<()> {
    crate::db::set_setting(tx, BACKFILL, "done")?;
    crate::db::set_setting(tx, SWEEP_AT, &now.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_trimmed_and_unique() {
        assert_eq!(tags(&json!([" Uni ", "Familie", "Uni"])).unwrap(), vec!["Uni", "Familie"]);
        assert!(tags(&json!(["  "])).is_err());
        assert!(tags(&json!(["a\u{7}"])).is_err());
        assert!(tags(&json!([1])).is_err());
        assert!(tags(&json!(["x".repeat(65)])).is_err());
        let many: Vec<String> = (0..51).map(|i| i.to_string()).collect();
        assert!(tags(&json!(many)).is_err());
    }

    #[test]
    fn how_met_dates_may_be_partial() {
        for ok in ["2019", "2019-05", "2019-05-01"] {
            assert!(partial_date(ok), "{ok}");
        }
        for wrong in ["2019-13", "19", "2019-5", "0000", "2019-02-30"] {
            assert!(!partial_date(wrong), "{wrong}");
        }
    }

    #[test]
    fn free_text_names_are_never_empty() {
        assert_eq!(fallback_name("  "), "?");
        assert_eq!(fallback_name(&"a".repeat(300)).len(), 200);
    }
}
