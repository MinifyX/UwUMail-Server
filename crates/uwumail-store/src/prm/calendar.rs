//! The calendar events derived from PRM items (docs/plans/prm.md section 7): activities, reminders
//! and "stay in touch" due dates. Written by the server alone, like the birthdays calendar; the
//! names start with `prm-` and nobody else may write them.

use chrono::{Duration, NaiveDate, NaiveTime, TimeZone};
use chrono_tz::Tz;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::Value;

use super::{ENTRY_TYPE, calendars_on, card_id, card_name, entry_id, forbidden, parse_id, timezone};
use crate::birthdays::{escape, language_code_of, stamped, unstamped};
use crate::dav::{
    ChangeLog, DavCollection, DavKind, DavPrecondition, DavWrite, NewDavCollection, delete_entry_unchecked,
    insert_collection, own_collection, put_entry_unchecked,
};
use crate::itip::{Component, Property};
use crate::{Result, StoreError, now};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cal {
    Activities,
    Reminders,
}

impl Cal {
    pub(crate) const ALL: [Cal; 2] = [Cal::Activities, Cal::Reminders];

    pub(crate) fn setting(self) -> &'static str {
        match self {
            Cal::Activities => "prm.activitiesCalendar",
            Cal::Reminders => "prm.remindersCalendar",
        }
    }

    fn kind(self) -> &'static str {
        match self {
            Cal::Activities => "activities",
            Cal::Reminders => "reminders",
        }
    }

    fn entry_kind(self) -> &'static str {
        match self {
            Cal::Activities => "activity",
            Cal::Reminders => "reminder",
        }
    }

    fn color(self) -> &'static str {
        match self {
            Cal::Activities => "#4A90E2FF",
            Cal::Reminders => "#E0569BFF",
        }
    }

    fn name(self, language: &str) -> &'static str {
        match (self, language) {
            (Cal::Activities, "de") => "Aktivitäten",
            (Cal::Activities, "fr") => "Activités",
            (Cal::Activities, "nl") => "Activiteiten",
            (Cal::Activities, "ja") => "アクティビティ",
            (Cal::Activities, "zh") => "活动",
            (Cal::Activities, _) => "Activities",
            (Cal::Reminders, "de") => "Erinnerungen an Personen",
            (Cal::Reminders, "fr") => "Rappels de contacts",
            (Cal::Reminders, "nl") => "Herinneringen aan personen",
            (Cal::Reminders, "ja") => "人のリマインダー",
            (Cal::Reminders, "zh") => "联系人提醒",
            (Cal::Reminders, _) => "People reminders",
        }
    }
}

fn stay_title(language: &str, name: &str) -> String {
    match language {
        "de" => format!("Bei {name} melden"),
        "fr" => format!("Prendre des nouvelles de {name}"),
        "nl" => format!("Contact opnemen met {name}"),
        "ja" => format!("{name}さんに連絡する"),
        "zh" => format!("联系{name}"),
        _ => format!("Get in touch with {name}"),
    }
}

/// Refuses writing, deleting, moving or copying a PRM event by hand.
pub(crate) fn check_writable_name(name: &str) -> Result<()> {
    if name.starts_with("prm-") { Err(forbidden("Written from the contact; change it there.")) } else { Ok(()) }
}

/// The form of a `prm.*Calendar` setting; whether the calendar may hold the events is checked
/// when the setting is applied.
pub(crate) fn validate_setting_value(value: &Value) -> std::result::Result<(), String> {
    match value.as_str() {
        Some("auto" | "off") => Ok(()),
        Some(id) if parse_id('c', id).is_some() => Ok(()),
        _ => Err("must be \"auto\", \"off\" or a Calendar id".into()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Auto,
    Off,
    Calendar(i64),
}

fn choice(tx: &Transaction<'_>, account_id: i64, cal: Cal) -> Result<Choice> {
    let raw: Option<String> = tx
        .query_row(
            "SELECT value FROM user_settings WHERE account_id = ?1 AND key = ?2",
            params![account_id, cal.setting()],
            |row| row.get(0),
        )
        .optional()?;
    let value = raw.and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    Ok(match value.as_ref().and_then(Value::as_str) {
        Some("off") => Choice::Off,
        Some(id) => parse_id('c', id).map_or(Choice::Auto, Choice::Calendar),
        None => Choice::Auto,
    })
}

/// One of the account's own calendars that may hold PRM events.
fn chosen_calendar(tx: &Transaction<'_>, account_id: i64, id: i64) -> Result<Option<DavCollection>> {
    match own_collection(tx, account_id, id) {
        Ok(found) => Ok((found.kind == DavKind::Calendar && !found.filled()).then_some(found)),
        Err(StoreError::NotFound(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

/// The auto calendar of `cal`, made when `create` and there is none yet. `None` when it cannot be
/// made (the 100-collection limit): the events are left out, as with the birthdays calendar.
fn auto_calendar(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    cal: Cal,
    create: bool,
) -> Result<Option<DavCollection>> {
    let found: Option<i64> = tx
        .query_row(
            "SELECT collection_id FROM prm_calendars WHERE account_id = ?1 AND kind = ?2",
            params![account_id, cal.kind()],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = found {
        return chosen_calendar(tx, account_id, id);
    }
    if !create {
        return Ok(None);
    }
    let language = language_code_of(tx, account_id)?;
    let base = match cal {
        Cal::Activities => "activities",
        Cal::Reminders => "people-reminders",
    };
    let taken: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM dav_collections WHERE account_id = ?1 AND kind = 'calendar' AND slug = ?2)",
        params![account_id, base],
        |row| row.get(0),
    )?;
    let slug = if taken { format!("{base}-{}", hex::encode(crate::random_bytes::<4>())) } else { base.to_owned() };
    let new = NewDavCollection {
        slug,
        display_name: cal.name(language).into(),
        color: Some(cal.color().into()),
        components: vec!["VEVENT".into()],
        ..Default::default()
    };
    let id = match insert_collection(tx, log, account_id, DavKind::Calendar, &new) {
        Ok(id) => id,
        Err(StoreError::Rule { .. }) => return Ok(None),
        Err(err) => return Err(err),
    };
    tx.execute("UPDATE dav_collections SET is_default = 0 WHERE id = ?1", [id])?;
    tx.execute(
        "UPDATE dav_collections SET timezone = (SELECT timezone FROM dav_collections
             WHERE account_id = ?1 AND kind = 'calendar' AND is_default)
         WHERE id = ?2",
        params![account_id, id],
    )?;
    tx.execute(
        "INSERT INTO prm_calendars (account_id, kind, collection_id, language) VALUES (?1, ?2, ?3, ?4)",
        params![account_id, cal.kind(), id, language],
    )?;
    Ok(Some(own_collection(tx, account_id, id)?))
}

/// Where the events of `cal` go; `None` for none at all.
fn target(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, cal: Cal) -> Result<Option<DavCollection>> {
    if !calendars_on(tx, account_id)? {
        return Ok(None);
    }
    match choice(tx, account_id, cal)? {
        Choice::Off => Ok(None),
        Choice::Calendar(id) => chosen_calendar(tx, account_id, id),
        Choice::Auto => auto_calendar(tx, log, account_id, cal, true),
    }
}

/// An event as it should be, without DTSTAMP.
struct Event {
    body: Component,
    starts_at: Option<i64>,
    ends_at: Option<i64>,
}

fn vevent_of(calendar: &Component) -> Option<&Component> {
    calendar.components.iter().find(|c| c.name == "VEVENT")
}

/// Brings the event `name` of the account to `wanted` in the calendar of `cal`, deleting it
/// wherever else it is. The id of the stored event; `None` when there is none (off, no room).
fn sync(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    cal: Cal,
    name: &str,
    wanted: Option<Event>,
) -> Result<Option<i64>> {
    let mut stmt = tx.prepare_cached(
        "SELECT r.id, r.collection_id, r.content FROM dav_resources r JOIN dav_collections c ON c.id = r.collection_id
         WHERE c.account_id = ?1 AND c.kind = 'calendar' AND r.name = ?2",
    )?;
    let existing: Vec<(i64, i64, String)> = stmt
        .query_map(params![account_id, name], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    // The calendar follows the contacts: nobody who sees it is told as if a person had written it.
    let author = log.author.take();
    let result = (|| {
        let target = if wanted.is_some() { target(tx, log, account_id, cal)? } else { None };
        let mut unchanged = None;
        for (id, collection_id, content) in &existing {
            if target.as_ref().is_some_and(|target| target.id == *collection_id) {
                let stored = unstamped(content);
                let same = wanted.as_ref().is_some_and(|wanted| {
                    stored.as_ref().and_then(vevent_of).is_some()
                        && stored.as_ref().and_then(vevent_of) == vevent_of(&wanted.body)
                });
                if same {
                    unchanged = Some(*id);
                }
                continue;
            }
            delete_entry_unchecked(tx, log, &own_collection(tx, account_id, *collection_id)?, name, None)?;
        }
        let (Some(target), Some(wanted)) = (target, wanted) else { return Ok(None) };
        if unchanged.is_some() {
            return Ok(unchanged);
        }
        let write = DavWrite {
            name: name.to_owned(),
            content: stamped(&wanted.body, now()),
            uid: uid_of(name),
            component: "VEVENT".into(),
            starts_at: wanted.starts_at,
            ends_at: wanted.ends_at,
        };
        match put_entry_unchecked(tx, log, &target, &write, &DavPrecondition::default()) {
            Ok((_, id)) => Ok(id),
            // A full calendar (50 000 entries) leaves the event out, not the item.
            Err(StoreError::QuotaExceeded) => Ok(None),
            Err(err) => Err(err),
        }
    })();
    log.author = author;
    result
}

fn uid_of(name: &str) -> String {
    format!("{}@uwumail", name.trim_end_matches(".ics"))
}

fn entry_name(kind: &str, id: i64) -> String {
    format!("prm-{kind}-{}.ics", entry_id(id))
}

fn stay_name(account_id: i64, resource_id: i64) -> String {
    format!("prm-touch-{}-{account_id}.ics", card_id(resource_id))
}

fn day(date: NaiveDate) -> String {
    date.format("%Y%m%d").to_string()
}

fn midnight(date: NaiveDate) -> i64 {
    date.and_time(NaiveTime::MIN).and_utc().timestamp()
}

/// The VCALENDAR around one event, with the VTIMEZONE a timed one needs.
fn wrap(vevent: Component, tz: Option<Tz>) -> Component {
    let mut calendar = Component::new("VCALENDAR");
    calendar.properties.push(Property::new("VERSION", "2.0"));
    calendar.properties.push(Property::new("PRODID", "-//UwUMail//PRM//EN"));
    calendar.properties.push(Property::new("CALSCALE", "GREGORIAN"));
    if let Some(zone) =
        tz.and_then(|tz| crate::ical::timezone_calendar(tz.name(), now())).and_then(|text| Component::parse(&text))
    {
        calendar.components.extend(zone.components.into_iter().filter(|c| c.name == "VTIMEZONE"));
    }
    calendar.components.push(vevent);
    calendar
}

fn alarm(action: &str, trigger: &str, title: &str) -> Component {
    let mut alarm = Component::new("VALARM");
    alarm.properties.push(Property::new("ACTION", action));
    alarm.properties.push(Property::new("DESCRIPTION", escape(title)));
    if action == "EMAIL" {
        alarm.properties.push(Property::new("SUMMARY", escape(title)));
    }
    let mut trigger = Property::new("TRIGGER", trigger);
    trigger.set_param("RELATED", "START");
    alarm.properties.push(trigger);
    alarm
}

/// What a PRM event is made of; `time` makes it timed, else it is all-day.
struct Spec<'a> {
    name: String,
    marker: String,
    title: &'a str,
    text: Option<&'a str>,
    date: NaiveDate,
    time: Option<NaiveTime>,
    minutes: i64,
    opaque: bool,
    rule: Option<String>,
    alarms: Vec<&'static str>,
}

fn build(spec: Spec<'_>, tz: Tz) -> Event {
    let mut vevent = Component::new("VEVENT");
    vevent.properties.push(Property::new("UID", uid_of(&spec.name)));
    let utc = tz == Tz::UTC || tz == Tz::Etc__UTC;
    let (starts_at, ends_at, zone) = match spec.time {
        Some(time) => {
            let local = spec.date.and_time(time);
            let start = tz
                .from_local_datetime(&local)
                .earliest()
                .map_or_else(|| local.and_utc().timestamp(), |at| at.timestamp());
            let dtstart = if utc {
                Property::new("DTSTART", local.format("%Y%m%dT%H%M%SZ").to_string())
            } else {
                let mut p = Property::new("DTSTART", local.format("%Y%m%dT%H%M%S").to_string());
                p.set_param("TZID", tz.name());
                p
            };
            vevent.properties.push(dtstart);
            vevent.properties.push(Property::new("DURATION", format!("PT{}M", spec.minutes)));
            (Some(start), Some(start + spec.minutes * 60), (!utc).then_some(tz))
        }
        None => {
            let mut start = Property::new("DTSTART", day(spec.date));
            start.set_param("VALUE", "DATE");
            let next = spec.date + Duration::days(1);
            let mut end = Property::new("DTEND", day(next));
            end.set_param("VALUE", "DATE");
            vevent.properties.push(start);
            vevent.properties.push(end);
            (Some(midnight(spec.date)), Some(midnight(next)), None)
        }
    };
    let timed = spec.time.is_some();
    // A series never ends, as in the birthdays calendar.
    let ends_at = if spec.rule.is_some() { None } else { ends_at };
    if let Some(rule) = spec.rule {
        vevent.properties.push(Property::new("RRULE", rule));
    }
    vevent.properties.push(Property::new("SUMMARY", escape(spec.title)));
    if let Some(text) = spec.text {
        vevent.properties.push(Property::new("DESCRIPTION", escape(text)));
    }
    vevent.properties.push(Property::new("TRANSP", if spec.opaque { "OPAQUE" } else { "TRANSPARENT" }));
    vevent.properties.push(Property::new("CLASS", "PRIVATE"));
    vevent.properties.push(Property::new("X-UWUMAIL-PRM", spec.marker));
    let trigger = if timed { "PT0S" } else { "PT9H" };
    for action in spec.alarms {
        vevent.components.push(alarm(action, trigger, spec.title));
    }
    Event { body: wrap(vevent, zone), starts_at, ends_at }
}

/// The event of an activity or reminder entry with the stored `data`; `None` for other kinds or
/// entries without the date and title an event needs.
fn entry_event(id: i64, kind: &str, date: Option<&str>, data: &Value, tz: Tz) -> Option<Event> {
    let date = date.and_then(super::parse_date)?;
    let title = data.get("title").and_then(Value::as_str)?;
    let text = data.get("text").and_then(Value::as_str);
    let time = data.get("time").and_then(Value::as_str).and_then(|t| NaiveTime::parse_from_str(t, "%H:%M").ok());
    let marker_kind = match kind {
        "activity" => "activity",
        "reminder" => "reminder",
        _ => return None,
    };
    let mut spec = Spec {
        name: entry_name(marker_kind, id),
        marker: format!("{marker_kind};{}", entry_id(id)),
        title,
        text,
        date,
        time,
        minutes: 15,
        opaque: false,
        rule: None,
        alarms: Vec::new(),
    };
    if kind == "activity" {
        spec.minutes = data.get("durationMinutes").and_then(Value::as_i64).unwrap_or(60);
        spec.opaque = time.is_some();
    } else {
        spec.rule = data.get("repeat").filter(|r| r.is_object()).and_then(|repeat| {
            let frequency = match repeat.get("frequency")?.as_str()? {
                "week" => "WEEKLY",
                "month" => "MONTHLY",
                "year" => "YEARLY",
                _ => return None,
            };
            Some(format!("FREQ={frequency};INTERVAL={}", repeat.get("interval")?.as_i64()?))
        });
        spec.alarms.push("DISPLAY");
        if data.get("emailAlert").and_then(Value::as_bool) == Some(true) {
            spec.alarms.push("EMAIL");
        }
    }
    Some(build(spec, tz))
}

fn cal_of(kind: &str) -> Option<Cal> {
    match kind {
        "activity" => Some(Cal::Activities),
        "reminder" => Some(Cal::Reminders),
        _ => None,
    }
}

/// Writes (or, with `data` `None`, deletes) the event of entry `id` and stores its id on the
/// entry. Whether the event id changed.
pub(super) fn sync_entry(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    id: i64,
    kind: &str,
    date: Option<&str>,
    data: Option<&Value>,
) -> Result<bool> {
    let Some(cal) = cal_of(kind) else { return Ok(false) };
    let tz = timezone(tx, account_id)?;
    let wanted = data.and_then(|data| entry_event(id, kind, date, data, tz));
    let event = sync(tx, log, account_id, cal, &entry_name(kind, id), wanted)?;
    if data.is_none() {
        return Ok(false);
    }
    let old: Option<i64> = tx
        .query_row("SELECT calendar_resource_id FROM prm_entries WHERE id = ?1", [id], |row| row.get(0))
        .optional()?
        .flatten();
    if old == event {
        return Ok(false);
    }
    tx.execute("UPDATE prm_entries SET calendar_resource_id = ?1 WHERE id = ?2", params![event, id])?;
    Ok(true)
}

/// Writes the "stay in touch" event of a card for the account, or deletes it with `due` `None`.
pub(super) fn sync_stay(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    resource_id: i64,
    due: Option<NaiveDate>,
) -> Result<()> {
    let name = stay_name(account_id, resource_id);
    let wanted = match due {
        Some(due) => {
            let language = language_code_of(tx, account_id)?;
            let title = stay_title(language, &card_name(tx, resource_id)?);
            Some(build(
                Spec {
                    name: name.clone(),
                    marker: format!("stayInTouch;{}", card_id(resource_id)),
                    title: &title,
                    text: None,
                    date: due,
                    time: None,
                    minutes: 0,
                    opaque: false,
                    rule: None,
                    alarms: vec!["DISPLAY"],
                },
                Tz::UTC,
            ))
        }
        None => None,
    };
    sync(tx, log, account_id, Cal::Reminders, &name, wanted)?;
    Ok(())
}

/// Whether the account's stay event of a card exists.
pub(super) fn stay_written(conn: &rusqlite::Connection, account_id: i64, resource_id: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM dav_resources r JOIN dav_collections c ON c.id = r.collection_id
             WHERE c.account_id = ?1 AND c.kind = 'calendar' AND r.name = ?2)",
        params![account_id, stay_name(account_id, resource_id)],
        |row| row.get(0),
    )?)
}

/// Deletes every stay event of a card, of every account (the card is gone).
pub(super) fn drop_stays(tx: &Transaction<'_>, log: &mut ChangeLog, resource_id: i64) -> Result<()> {
    let prefix = format!("prm-touch-{}-", card_id(resource_id));
    let mut stmt = tx.prepare(
        "SELECT c.account_id, r.collection_id, r.name FROM dav_resources r JOIN dav_collections c ON c.id = r.collection_id
         WHERE c.kind = 'calendar' AND r.component = 'VEVENT' AND substr(r.name, 1, length(?1)) = ?1",
    )?;
    let found: Vec<(i64, i64, String)> = stmt
        .query_map([&prefix], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let author = log.author.take();
    let result = found.into_iter().try_for_each(|(account_id, collection_id, name)| {
        delete_entry_unchecked(tx, log, &own_collection(tx, account_id, collection_id)?, &name, None).map(|_| ())
    });
    log.author = author;
    result
}

/// Writes all events of `cal` where the setting now points: after the setting changed, a calendar
/// was deleted or the language changed.
pub(super) fn rewrite(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, cal: Cal) -> Result<()> {
    let mut stmt =
        tx.prepare("SELECT id, date, data FROM prm_entries WHERE account_id = ?1 AND kind = ?2 ORDER BY id")?;
    let entries: Vec<(i64, Option<String>, String)> = stmt
        .query_map(params![account_id, cal.entry_kind()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for (id, date, data) in entries {
        let data: Value = serde_json::from_str(&data).unwrap_or_default();
        if sync_entry(tx, log, account_id, id, cal.entry_kind(), date.as_deref(), Some(&data))? {
            log.record(tx, ENTRY_TYPE, id, "updated")?;
        }
    }
    if cal == Cal::Reminders {
        let mut stmt = tx.prepare(
            "SELECT resource_id, stay_due FROM prm_cards WHERE account_id = ?1 AND stay_due IS NOT NULL AND NOT archived",
        )?;
        let stays: Vec<(i64, String)> =
            stmt.query_map([account_id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for (resource_id, due) in stays {
            sync_stay(tx, log, account_id, resource_id, super::parse_date(&due))?;
        }
    }
    Ok(())
}

/// Applies a written `prm.*Calendar` setting: a chosen calendar must be one of the account's own
/// that it may write to; then the events move.
pub(crate) fn apply_setting(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, key: &str) -> Result<()> {
    let Some(cal) = Cal::ALL.into_iter().find(|cal| cal.setting() == key) else { return Ok(()) };
    if let Choice::Calendar(id) = choice(tx, account_id, cal)?
        && chosen_calendar(tx, account_id, id)?.is_none()
    {
        return Err(StoreError::Invalid(format!("{key}: not a calendar of your own that can hold events")));
    }
    rewrite(tx, log, account_id, cal)
}

/// After a calendar of the account was deleted: a chosen one falls back to "auto", the auto one
/// turns the setting "off"; then the events go where the setting now points.
pub(crate) fn calendar_deleted(tx: &Transaction<'_>, log: &mut ChangeLog, collection: &DavCollection) -> Result<()> {
    if collection.kind != DavKind::Calendar {
        return Ok(());
    }
    let account_id = collection.account_id;
    for cal in Cal::ALL {
        let was_auto: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM prm_calendars WHERE account_id = ?1 AND kind = ?2 AND collection_id = ?3)",
            params![account_id, cal.kind(), collection.id],
            |row| row.get(0),
        )?;
        let changed = if was_auto && choice(tx, account_id, cal)? == Choice::Auto {
            tx.execute(
                "DELETE FROM prm_calendars WHERE account_id = ?1 AND kind = ?2",
                params![account_id, cal.kind()],
            )?;
            tx.execute(
                "INSERT INTO user_settings (account_id, key, value) VALUES (?1, ?2, '\"off\"')
                 ON CONFLICT (account_id, key) DO UPDATE SET value = excluded.value",
                params![account_id, cal.setting()],
            )?;
            true
        } else if choice(tx, account_id, cal)? == Choice::Calendar(collection.id) {
            tx.execute(
                "DELETE FROM user_settings WHERE account_id = ?1 AND key = ?2",
                params![account_id, cal.setting()],
            )?;
            true
        } else {
            false
        };
        if changed {
            crate::user_settings::bump_settings_state(tx, account_id)?;
            rewrite(tx, log, account_id, cal)?;
        }
    }
    Ok(())
}

/// When the person chose another language: renames the auto calendars they did not rename and
/// writes the stay events with the new title.
///
/// shortcut: the language is remembered with the auto reminders calendar only, so with a chosen
/// reminders calendar the stay titles follow at the card's next refresh; upgrade to a language
/// column per account if people notice.
pub(crate) fn follow_language(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64) -> Result<()> {
    let wanted = language_code_of(tx, account_id)?;
    for cal in Cal::ALL {
        let found: Option<(i64, String)> = tx
            .query_row(
                "SELECT collection_id, language FROM prm_calendars WHERE account_id = ?1 AND kind = ?2",
                params![account_id, cal.kind()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((collection_id, language)) = found else { continue };
        if language == wanted {
            continue;
        }
        tx.execute(
            "UPDATE prm_calendars SET language = ?1 WHERE account_id = ?2 AND kind = ?3",
            params![wanted, account_id, cal.kind()],
        )?;
        let calendar = own_collection(tx, account_id, collection_id)?;
        if calendar.display_name == cal.name(&language) {
            tx.execute(
                "UPDATE dav_collections SET display_name = ?1, change = change + 1 WHERE id = ?2",
                params![cal.name(wanted), calendar.id],
            )?;
            log.collection(tx, &calendar, "updated")?;
        }
        if cal == Cal::Reminders {
            rewrite(tx, log, account_id, cal)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(event: &Event) -> String {
        stamped(&event.body, 0)
    }

    #[test]
    fn a_timed_activity_is_local_and_busy() {
        let data = serde_json::json!({"title": "Kaffee", "text": "im Café", "time": "14:30", "durationMinutes": 90});
        let tz: Tz = "Europe/Berlin".parse().unwrap();
        let event = entry_event(12, "activity", Some("2026-07-01"), &data, tz).unwrap();
        let ics = text(&event);
        assert!(ics.contains("DTSTART;TZID=Europe/Berlin:20260701T143000"), "{ics}");
        assert!(ics.contains("DURATION:PT90M") && ics.contains("TRANSP:OPAQUE") && ics.contains("BEGIN:VTIMEZONE"));
        assert!(ics.contains("X-UWUMAIL-PRM:activity;y12") && ics.contains("UID:prm-activity-y12@uwumail"));
        assert!(ics.contains("CLASS:PRIVATE") && !ics.contains("VALARM"));
        // 14:30 in Berlin in summer is 12:30 UTC.
        assert_eq!(event.starts_at, Some(1_782_909_000));
        assert_eq!(event.ends_at, Some(1_782_909_000 + 90 * 60));
    }

    #[test]
    fn an_all_day_reminder_repeats_and_rings_at_nine() {
        let data =
            serde_json::json!({"title": "Blumen", "repeat": {"frequency": "month", "interval": 2}, "emailAlert": true});
        let event = entry_event(13, "reminder", Some("2026-07-01"), &data, Tz::UTC).unwrap();
        let ics = text(&event);
        assert!(ics.contains("DTSTART;VALUE=DATE:20260701") && ics.contains("RRULE:FREQ=MONTHLY;INTERVAL=2"), "{ics}");
        assert!(
            ics.contains("TRIGGER;RELATED=START:PT9H")
                && ics.contains("ACTION:EMAIL")
                && ics.contains("ACTION:DISPLAY")
        );
        assert!(ics.contains("TRANSP:TRANSPARENT"));
        assert_eq!(event.ends_at, None);
        assert!(entry_event(14, "note", Some("2026-07-01"), &data, Tz::UTC).is_none());
        assert!(entry_event(14, "reminder", None, &data, Tz::UTC).is_none());
    }

    #[test]
    fn strings_are_localized() {
        assert_eq!(stay_title("ja", "Mia"), "Miaさんに連絡する");
        assert_eq!(Cal::Reminders.name("xx"), "People reminders");
        assert!(check_writable_name("prm-touch-k1-2.ics").is_err());
        assert!(check_writable_name("a.ics").is_ok());
        assert!(validate_setting_value(&Value::from("c12")).is_ok());
        assert!(validate_setting_value(&Value::from("c012")).is_err());
    }
}
