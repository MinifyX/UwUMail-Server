//! Calendar tools (docs/mcp.md, "Tools → Calendar"): calendars, events and free/busy times through
//! JMAP Calendars as the person. Invitations, answers and cancellations go out as mail, so they
//! follow the rules of sending (docs/mcp.md, "Approvals").

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::{Map, Value, json};

use super::{
    AVAILABILITY, CALENDARS, CORE, Call, FENCE_NOTE, Output, PRINCIPALS, Tool, ToolError, ToolResult, UndoResult,
    Undone, account_id, boolean, jmap_error, number, required, schema, string, strings,
};

const READ: &str = "mcp:calendar.read";
const WRITE: &str = "mcp:calendar.write";
const INVITE: &str = "mcp:calendar.invite";

/// Events per page of `search_events`, by default and at most.
const DEFAULT_LIMIT: u64 = 50;
const MAX_LIMIT: u64 = 200;
/// The longest window `search_events` and `get_free_busy` look at, as JMAP allows.
const MAX_DAYS: i64 = 400;
/// How much of a description a search result shows.
const SEARCH_DESCRIPTION: usize = 500;
/// People one `get_free_busy` asks about, and attendees one `invite_to_event` adds.
const MAX_PEOPLE: usize = 20;
const MAX_INVITED: usize = 50;

/// The properties a search result needs.
const LIST_PROPERTIES: &[&str] = &[
    "id",
    "calendarIds",
    "title",
    "description",
    "locations",
    "virtualLocations",
    "start",
    "duration",
    "timeZone",
    "showWithoutTime",
    "utcStart",
    "utcEnd",
    "isOrigin",
    "organizerCalendarAddress",
    "participants",
    "recurrenceRule",
    "recurrenceId",
    "baseEventId",
    "status",
    "privacy",
];

/// What the server keeps up by itself; left out when comparing an event for undo.
const SERVER_FIELDS: &[&str] = &["updated", "sequence", "utcStart", "utcEnd", "iCalendar"];

/// What can't be written back when an event is put back as it was.
const FIXED: &[&str] = &["id", "uid", "@type", "isOrigin", "baseEventId", "isDraft", "updated", "sequence", "created"];

pub(crate) fn tools() -> Vec<Tool> {
    let when = "A date (2026-12-24), a local time in the person's time zone (2026-12-24T18:00) or an RFC 3339 time.";
    let event_fields = json!({
        "title": { "type": "string" },
        "start": { "type": "string", "description": when },
        "end": { "type": "string", "description": "When it ends; for all-day events the last day. Or give duration." },
        "duration": { "type": "string", "description": "ISO 8601 duration, e.g. PT1H30M or P2D." },
        "allDay": { "type": "boolean" },
        "timeZone": { "type": "string", "description": "IANA time zone; the person's by default." },
        "description": { "type": "string" },
        "location": { "type": "string" },
        "calendarId": { "type": "string", "description": "From list_calendars; the default calendar if left out." },
        "reminderMinutes": { "type": "integer", "minimum": 0, "description": "A reminder this many minutes before." },
        "recurrenceRule": {
            "type": "object",
            "description": "JSCalendar RecurrenceRule, e.g. {\"frequency\":\"weekly\",\"count\":5}.",
        },
    });
    let mut update_fields = event_fields.clone();
    update_fields["id"] =
        json!({ "type": "string", "description": "Event id (v12, or an occurrence v12_20261027T090000)." });
    update_fields["calendarId"] = json!({ "type": "string", "description": "Moves the event to this calendar." });
    update_fields["description"] = json!({ "type": "string", "description": "Empty removes it." });
    update_fields["location"] = json!({ "type": "string", "description": "Empty removes it." });
    vec![
        Tool::read(
            "list_calendars",
            "List calendars",
            READ,
            "The person's own calendars and those others share with them, with what may be done in each.",
            schema(json!({}), &[]),
        ),
        Tool::read(
            "search_events",
            "Search events",
            READ,
            &format!(
                "Events between two dates, repeating events as single occurrences, earliest first; optionally \
                 with words. Both dates are included; without them the next 30 days. {FENCE_NOTE}"
            ),
            schema(
                json!({
                    "after": { "type": "string", "description": when },
                    "before": { "type": "string", "description": when },
                    "text": { "type": "string", "description": "Words in title, description, location or people." },
                    "calendarId": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT },
                    "cursor": { "type": "string", "description": "nextCursor of the previous page." },
                }),
                &[],
            ),
        ),
        Tool::read(
            "get_event",
            "Get an event",
            READ,
            &format!("One event with its attendees and their answers. {FENCE_NOTE}"),
            schema(json!({ "id": { "type": "string" } }), &["id"]),
        ),
        Tool::read(
            "get_free_busy",
            "Get free/busy times",
            READ,
            "When the person, or people on the same server who share their calendars, are busy. Busy times only, \
             no details.",
            schema(
                json!({
                    "after": { "type": "string", "description": when },
                    "before": { "type": "string", "description": when },
                    "people": {
                        "type": "array",
                        "items": { "type": "string" },
                        "maxItems": MAX_PEOPLE,
                        "description": "Addresses; the person if left out.",
                    },
                }),
                &["after", "before"],
            ),
        ),
        Tool::write(
            "create_event",
            "Create an event",
            WRITE,
            "An event in the person's calendar without other attendees (invite_to_event adds them).",
            schema(event_fields, &["title", "start"]),
        ),
        Tool::write(
            "update_event",
            "Change an event",
            WRITE,
            "Changes the given fields of an event, or of one occurrence by its id. Events with other attendees \
             need the calendar.invite scope; the attendees get the change by mail, which may wait for the \
             person's yes.",
            schema(update_fields, &["id"]),
        ),
        Tool::write(
            "delete_event",
            "Delete an event",
            WRITE,
            "Deletes an event, or one occurrence by its id. An event the person organizes with other attendees \
             becomes a cancellation for them (calendar.invite), which may wait for the person's yes.",
            schema(json!({ "id": { "type": "string" } }), &["id"]),
        )
        .destructive(),
        Tool::write(
            "invite_to_event",
            "Invite people",
            INVITE,
            "Adds attendees to an event the person organizes and sends them invitations by mail. Waits for the \
             person's yes unless every attendee is known.",
            schema(
                json!({
                    "id": { "type": "string" },
                    "attendees": {
                        "type": "array",
                        "maxItems": MAX_INVITED,
                        "items": {
                            "type": "object",
                            "properties": { "email": { "type": "string" }, "name": { "type": "string" } },
                            "required": ["email"],
                        },
                    },
                }),
                &["id", "attendees"],
            ),
        )
        .destructive()
        .open_world(),
        Tool::write(
            "respond_to_invitation",
            "Answer an invitation",
            INVITE,
            "Accepts, declines or tentatively accepts an invitation, with an optional note to the organizer. Waits \
             for the person's yes unless the organizer is known.",
            schema(
                json!({
                    "id": { "type": "string" },
                    "answer": { "type": "string", "enum": ["accepted", "declined", "tentative"] },
                    "note": { "type": "string" },
                }),
                &["id", "answer"],
            ),
        )
        .destructive()
        .open_world(),
    ]
}

pub(crate) async fn run(call: &mut Call<'_>, name: &str, args: &Value) -> Option<ToolResult> {
    Some(match name {
        "list_calendars" => list_calendars(call).await,
        "search_events" => search_events(call, args).await,
        "get_event" => get_event(call, args).await,
        "get_free_busy" => get_free_busy(call, args).await,
        "create_event" => create_event(call, args).await,
        "update_event" => update_event(call, args).await,
        "delete_event" => delete_event(call, args).await,
        "invite_to_event" => invite_to_event(call, args).await,
        "respond_to_invitation" => respond_to_invitation(call, args).await,
        _ => return None,
    })
}

/// Undoes one of this module's actions (`undo.kind` names which).
pub(crate) async fn undo(call: &mut Call<'_>, kind: &str, undo: &Value) -> Option<UndoResult> {
    Some(match kind {
        "calendar.created" => undo_created(call, undo).await,
        "calendar.updated" => undo_updated(call, undo).await,
        "calendar.deleted" => undo_deleted(call, undo).await,
        _ => return None,
    })
}

// ------------------------------------------------------------------------------------------------
// Times

/// A time as the model gives it.
#[derive(Debug, Clone, Copy)]
enum When {
    Date(NaiveDate),
    Local(NaiveDateTime),
    Exact(DateTime<Utc>),
}

fn when(field: &str, text: &str) -> Result<When, ToolError> {
    let text = text.trim();
    if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Ok(When::Date(date));
    }
    if let Ok(exact) = DateTime::parse_from_rfc3339(text) {
        return Ok(When::Exact(exact.with_timezone(&Utc)));
    }
    for format in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(local) = NaiveDateTime::parse_from_str(text, format) {
            return Ok(When::Local(local));
        }
    }
    Err(ToolError::invalid(field, "must be a date (2026-12-24), a local time (2026-12-24T18:00) or RFC 3339"))
}

/// A local time in `tz` as UTC; one in the gap of summer time moves forward.
fn local_to_utc(local: NaiveDateTime, tz: Tz) -> DateTime<Utc> {
    tz.from_local_datetime(&local)
        .earliest()
        .or_else(|| tz.from_local_datetime(&(local + chrono::Duration::hours(1))).earliest())
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(|| local.and_utc())
}

/// The midnight after a day.
fn day_end(date: NaiveDate, tz: Tz) -> DateTime<Utc> {
    local_to_utc((date + chrono::Duration::days(1)).and_time(NaiveTime::MIN), tz)
}

impl When {
    fn utc(self, tz: Tz) -> DateTime<Utc> {
        match self {
            When::Date(date) => local_to_utc(date.and_time(NaiveTime::MIN), tz),
            When::Local(local) => local_to_utc(local, tz),
            When::Exact(exact) => exact,
        }
    }

    fn date(self, tz: Tz) -> NaiveDate {
        match self {
            When::Date(date) => date,
            When::Local(local) => local.date(),
            When::Exact(exact) => exact.with_timezone(&tz).date_naive(),
        }
    }
}

fn utc_text(time: DateTime<Utc>) -> String {
    time.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn local_text(time: DateTime<Utc>, tz: Tz) -> String {
    time.with_timezone(&tz).format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// A JMAP UTCDate in the person's time zone, RFC 3339.
fn shown(utc: &str, tz: Tz) -> Option<String> {
    DateTime::parse_from_rfc3339(utc)
        .ok()
        .map(|t| t.with_timezone(&tz).to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
}

/// The window of a search: both dates included, the next 30 days by default.
fn window(args: &Value, tz: Tz) -> Result<(DateTime<Utc>, DateTime<Utc>), ToolError> {
    let after = match string(args, "after")? {
        Some(text) => when("after", &text)?.utc(tz),
        None => Utc::now(),
    };
    let before = match string(args, "before")? {
        // A date means the whole day.
        Some(text) => match when("before", &text)? {
            When::Date(date) => day_end(date, tz),
            other => other.utc(tz),
        },
        None => after + chrono::Duration::days(30),
    };
    if before <= after {
        return Err(ToolError::invalid("before", "must be after `after`"));
    }
    if before - after > chrono::Duration::days(MAX_DAYS) {
        return Err(ToolError::invalid("before", format!("at most {MAX_DAYS} days after `after`")));
    }
    Ok((after, before))
}

// ------------------------------------------------------------------------------------------------
// Helpers

fn scope_missing(scope: &str) -> ToolError {
    ToolError::new("scope_missing", format!("This connection lacks the scope {scope}.")).with("scope", json!(scope))
}

/// The answer of call `n` of a request; a method error becomes the tool's error.
fn answer(responses: &[(String, Value)], n: usize) -> Result<&Value, ToolError> {
    let (name, output) = responses.get(n).ok_or_else(ToolError::internal)?;
    if name == "error" {
        return Err(jmap_error(output));
    }
    Ok(output)
}

fn check_event_id(id: &str) -> Result<(), ToolError> {
    if id.len() > 1 && id.starts_with('v') {
        Ok(())
    } else {
        Err(ToolError::invalid("id", "must be an event id (v12)"))
    }
}

/// An address without `mailto:`, lower case.
fn address(calendar_address: &str) -> String {
    let text = calendar_address.trim();
    let text = match text.get(..7) {
        Some(head) if head.eq_ignore_ascii_case("mailto:") => &text[7..],
        _ => text,
    };
    text.to_lowercase()
}

/// The person's own addresses: the login and every address they have.
async fn own_addresses(call: &Call<'_>) -> HashSet<String> {
    let mut own = HashSet::from([call.account.login.to_lowercase()]);
    if let Ok(found) = call.store().own_addresses(call.account.id).await {
        own.extend(found.addresses.into_iter().map(|a| a.address.to_lowercase()));
    }
    own
}

/// Which of these addresses are known (mail both ways, docs/mcp.md).
async fn known(call: &Call<'_>, list: Vec<String>) -> HashSet<String> {
    if list.is_empty() {
        return HashSet::new();
    }
    let known = call.store().known_addresses(call.account.id, list).await.unwrap_or_default();
    known.into_iter().map(|a| a.to_lowercase()).collect()
}

/// A participant of an event.
struct Person {
    key: String,
    email: String,
    name: String,
    answer: String,
    organizer: bool,
}

fn people(event: &Value) -> Vec<Person> {
    let organizer = event["organizerCalendarAddress"].as_str().map(address);
    let Some(map) = event["participants"].as_object() else { return Vec::new() };
    map.iter()
        .map(|(key, p)| {
            let email = p["calendarAddress"].as_str().map(address).unwrap_or_default();
            let owner = p["roles"]["owner"].as_bool().unwrap_or(false);
            Person {
                key: key.clone(),
                organizer: organizer.as_deref() == Some(email.as_str()) || (organizer.is_none() && owner),
                email,
                name: p["name"].as_str().unwrap_or_default().to_owned(),
                answer: p["participationStatus"].as_str().unwrap_or("needs-action").to_owned(),
            }
        })
        .collect()
}

/// The participants who are not the person.
fn others(event: &Value, own: &HashSet<String>) -> Vec<Person> {
    people(event).into_iter().filter(|p| !p.email.is_empty() && !own.contains(&p.email)).collect()
}

/// The calendars the person sees, by id.
async fn calendars(call: &Call<'_>) -> Result<HashMap<String, Value>, ToolError> {
    let output = call
        .method(
            &[CALENDARS],
            "Calendar/get",
            json!({
                "accountId": account_id(call.account.id),
                "properties": ["id", "name", "color", "isDefault", "myRights", "uwuSharedBy", "uwuBirthdays",
                               "uwuBuiltin"],
            }),
        )
        .await?;
    Ok(calendar_map(&output))
}

fn calendar_map(output: &Value) -> HashMap<String, Value> {
    output["list"]
        .as_array()
        .map(|list| list.iter().filter_map(|c| Some((c["id"].as_str()?.to_owned(), c.clone()))).collect())
        .unwrap_or_default()
}

/// Who wrote the events of a calendar, when it is not the person: the one who shares it, or a
/// subscribed feed.
fn calendar_source(calendar: &Value) -> Option<String> {
    if let Some(email) = calendar["uwuSharedBy"]["email"].as_str() {
        return Some(email.to_lowercase());
    }
    let read_only = calendar["myRights"]["mayWriteAll"] == json!(false);
    let server_made = calendar["uwuBirthdays"] == json!(true) || !calendar["uwuBuiltin"].is_null();
    (read_only && !server_made).then(|| "subscribed calendar".to_owned())
}

fn calendar_of(event: &Value) -> Option<String> {
    event["calendarIds"].as_object().and_then(|m| m.keys().next().cloned())
}

/// Who wrote an event's text, when it is not the person: the organizer of an invitation, or the
/// source of its calendar.
fn source(event: &Value, calendars: &HashMap<String, Value>) -> Option<String> {
    if event["isOrigin"] == json!(false) {
        return Some(event["organizerCalendarAddress"].as_str().map(address).unwrap_or_else(|| "unknown".into()));
    }
    calendar_of(event).and_then(|id| calendars.get(&id)).and_then(calendar_source)
}

fn location(event: &Value) -> Option<String> {
    let mut names: Vec<String> = Vec::new();
    for key in ["locations", "virtualLocations"] {
        if let Some(map) = event[key].as_object() {
            for place in map.values() {
                if let Some(text) = place["name"].as_str().or_else(|| place["uri"].as_str())
                    && !text.trim().is_empty()
                {
                    names.push(text.to_owned());
                }
            }
        }
    }
    (!names.is_empty()).then(|| names.join("; "))
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

/// What showing events needs besides the event.
struct Context<'a> {
    tz: Tz,
    calendars: &'a HashMap<String, Value>,
    own: &'a HashSet<String>,
    known: &'a HashSet<String>,
}

/// An event as the model gets it: structured, and as text with what others wrote fenced.
fn show_event(
    call: &Call<'_>,
    event: &Value,
    utc: Option<(&str, &str)>,
    cx: &Context<'_>,
    description_max: Option<usize>,
) -> (Value, String) {
    let tz = cx.tz;
    let id = event["id"].as_str().unwrap_or_default();
    let all_day = event["showWithoutTime"].as_bool().unwrap_or(false);
    let calendar_id = calendar_of(event);
    let calendar_name = calendar_id
        .as_ref()
        .and_then(|c| cx.calendars.get(c))
        .and_then(|c| c["name"].as_str())
        .unwrap_or("")
        .to_owned();
    let (mut start, mut end) = (None, None);
    if let Some((utc_start, utc_end)) = utc {
        if all_day {
            start = event["start"].as_str().map(|s| s.chars().take(10).collect::<String>());
            // The day before the exclusive end; floating times were read in the person's zone.
            end = DateTime::parse_from_rfc3339(utc_end).ok().map(|t| {
                (t.with_timezone(&tz) - chrono::Duration::seconds(1)).date_naive().format("%Y-%m-%d").to_string()
            });
        } else {
            start = shown(utc_start, tz);
            end = shown(utc_end, tz);
        }
    }
    let invitation = event["isOrigin"] == json!(false);
    let from = source(event, cx.calendars);
    let organizer = event["organizerCalendarAddress"].as_str().map(address);
    let everyone = people(event);
    let my_answer = everyone.iter().find(|p| cx.own.contains(&p.email)).map(|p| p.answer.clone());
    let attendees: Vec<Value> = everyone
        .iter()
        .map(|p| {
            json!({
                "email": p.email,
                "name": if p.name.is_empty() { Value::Null } else { json!(p.name) },
                "answer": p.answer,
                "organizer": p.organizer,
                "self": cx.own.contains(&p.email),
            })
        })
        .collect();
    let title = event["title"].as_str().unwrap_or("").to_owned();
    let description = event["description"].as_str().map(|d| match description_max {
        Some(max) => cut(d, max),
        None => d.to_owned(),
    });
    let place = location(event);
    let repeats = event["recurrenceRule"].is_object() || event["baseEventId"].is_string();
    let structured = json!({
        "id": id,
        "calendarId": calendar_id,
        "calendar": calendar_name,
        "title": title,
        "start": start,
        "end": end,
        "allDay": all_day,
        "timeZone": event["timeZone"],
        "duration": event["duration"],
        "location": place,
        "description": description,
        "recurring": repeats,
        "recurrenceRule": event["recurrenceRule"],
        "status": event["status"].as_str().unwrap_or("confirmed"),
        "privacy": event["privacy"].as_str().unwrap_or("public"),
        "invitation": invitation,
        "organizer": organizer,
        "myAnswer": my_answer,
        "attendees": attendees,
        "writtenBy": from,
    });

    let mut head = format!("{id}: {} – {}", start.as_deref().unwrap_or("?"), end.as_deref().unwrap_or("?"));
    if all_day {
        head.push_str(" (all day)");
    }
    if !calendar_name.is_empty() {
        head.push_str(&format!(" [{calendar_name}]"));
    }
    if repeats {
        head.push_str(", repeats");
    }
    if let Some(status) = event["status"].as_str().filter(|s| *s != "confirmed") {
        head.push_str(&format!(", {status}"));
    }
    if invitation {
        head.push_str(&format!(", invitation from {}", organizer.as_deref().unwrap_or("someone")));
    }
    if let Some(answer) = &my_answer {
        head.push_str(&format!(", your answer: {answer}"));
    }
    let mut body = format!("Title: {title}");
    if let Some(place) = &place {
        body.push_str(&format!("\nLocation: {place}"));
    }
    if let Some(description) = description.as_deref().filter(|d| !d.trim().is_empty()) {
        body.push_str(&format!("\nDescription: {description}"));
    }
    if !everyone.is_empty() {
        let list: Vec<String> = everyone
            .iter()
            .map(|p| {
                let name = if p.name.is_empty() { String::new() } else { format!("{} ", p.name) };
                format!("{name}<{}> {}{}", p.email, p.answer, if p.organizer { " (organizer)" } else { "" })
            })
            .collect();
        body.push_str(&format!("\nAttendees: {}", list.join(", ")));
    }
    let text = match &from {
        Some(from) => {
            let known = cx.known.contains(from);
            // Text from someone the person doesn't know reached the model: no writes without a
            // question from here on (security-audit-0.42.0 MCP-3). Whether the invitation mail was
            // authenticated is not kept with the event, so a known organizer is taken at its word.
            if !known {
                call.lock();
            }
            let trust = if known { "known" } else { "unknown" };
            format!("{head}\n{}", call.fence(&body, &[("from", from), ("trust", trust)]))
        }
        None => format!("{head}\n{}", body.lines().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")),
    };
    (structured, text)
}

/// Fetches an event (or an occurrence) whole, and its UTC start and end, with floating times in
/// the person's time zone.
async fn fetch(call: &mut Call<'_>, id: &str) -> Result<(Value, Option<(String, String)>), ToolError> {
    let tz = call.tz().await;
    let account = account_id(call.account.id);
    let responses = call
        .jmap(
            &[CALENDARS],
            vec![
                ("CalendarEvent/get", json!({ "accountId": account, "ids": [id], "timeZone": tz.name() })),
                (
                    "CalendarEvent/get",
                    json!({ "accountId": account, "ids": [id], "timeZone": tz.name(),
                            "properties": ["utcStart", "utcEnd"] }),
                ),
            ],
        )
        .await?;
    let event = answer(&responses, 0)?["list"][0].clone();
    if !event.is_object() {
        return Err(ToolError::not_found("The event"));
    }
    let times = answer(&responses, 1)?["list"][0].clone();
    let utc = match (times["utcStart"].as_str(), times["utcEnd"].as_str()) {
        (Some(a), Some(b)) => Some((a.to_owned(), b.to_owned())),
        _ => None,
    };
    Ok((event, utc))
}

/// An event as the model gets it after a change, fetched anew.
async fn show_fresh(call: &mut Call<'_>, id: &str) -> Result<(Value, String), ToolError> {
    let tz = call.tz().await;
    let (event, utc) = fetch(call, id).await?;
    let calendars = calendars(call).await?;
    let own = own_addresses(call).await;
    let known = known(call, source(&event, &calendars).into_iter().collect()).await;
    let cx = Context { tz, calendars: &calendars, own: &own, known: &known };
    let utc = utc.as_ref().map(|(a, b)| (a.as_str(), b.as_str()));
    let (structured, mut text) = show_event(call, &event, utc, &cx, None);
    if source(&event, &calendars).is_some() {
        text.push('\n');
        text.push_str(FENCE_NOTE);
    }
    Ok((structured, text))
}

/// The stored event an id names: the series of an occurrence.
fn base_id(event: &Value, id: &str) -> String {
    event["baseEventId"].as_str().map(str::to_owned).unwrap_or_else(|| id.to_owned())
}

/// The stored event whole, for undo.
async fn snapshot(call: &Call<'_>, id: &str) -> Result<Option<Value>, ToolError> {
    let output = call
        .method(&[CALENDARS], "CalendarEvent/get", json!({ "accountId": account_id(call.account.id), "ids": [id] }))
        .await?;
    Ok(output["list"].get(0).filter(|e| e.is_object()).cloned())
}

/// An event without what the server keeps up by itself.
fn comparable(event: &Value) -> Value {
    let mut event = event.clone();
    if let Some(map) = event.as_object_mut() {
        for key in SERVER_FIELDS {
            map.remove(*key);
        }
        if let Some(Value::Object(overrides)) = map.get_mut("recurrenceOverrides") {
            for patch in overrides.values_mut().filter_map(Value::as_object_mut) {
                for key in SERVER_FIELDS {
                    patch.remove(*key);
                }
            }
        }
    }
    event
}

/// The patch that turns `now` into `before` at the top level, leaving `fixed` alone.
fn restore_patch(now: &Value, before: &Value, fixed: &[&str]) -> Map<String, Value> {
    let mut patch = Map::new();
    let empty = Map::new();
    let (now, before) = (now.as_object().unwrap_or(&empty), before.as_object().unwrap_or(&empty));
    for (key, value) in before {
        if !fixed.contains(&key.as_str()) && now.get(key) != Some(value) {
            patch.insert(key.clone(), value.clone());
        }
    }
    for key in now.keys() {
        if !fixed.contains(&key.as_str()) && !before.contains_key(key) {
            patch.insert(key.clone(), Value::Null);
        }
    }
    patch
}

// ------------------------------------------------------------------------------------------------
// Reading

async fn list_calendars(call: &mut Call<'_>) -> ToolResult {
    let calendars = calendars(call).await?;
    let mut list: Vec<&Value> = calendars.values().collect();
    let order = |c: &Value| {
        (
            !c["isDefault"].as_bool().unwrap_or(false),
            c["uwuSharedBy"].is_object(),
            c["name"].as_str().map(str::to_owned),
        )
    };
    list.sort_by_key(|c| order(c));
    let mut lines = Vec::new();
    let mut out = Vec::new();
    for calendar in list {
        let rights = &calendar["myRights"];
        let may_write =
            rights["mayWriteAll"].as_bool().unwrap_or(false) || rights["mayWriteOwn"].as_bool().unwrap_or(false);
        let shared_by = calendar["uwuSharedBy"]["email"].as_str();
        let kind = if calendar["uwuBirthdays"] == json!(true) {
            "birthdays"
        } else if let Some(builtin) = calendar["uwuBuiltin"].as_str() {
            builtin
        } else if shared_by.is_some() {
            "shared"
        } else if !may_write {
            "subscribed"
        } else {
            "own"
        };
        let name = calendar["name"].as_str().unwrap_or_default();
        let id = calendar["id"].as_str().unwrap_or_default();
        let mut line = format!("{id}: {name} ({kind}, {})", if may_write { "read and write" } else { "read only" });
        if let Some(by) = shared_by {
            line.push_str(&format!(", shared by {by}"));
        }
        if calendar["isDefault"] == json!(true) {
            line.push_str(", default");
        }
        lines.push(line);
        out.push(json!({
            "id": id,
            "name": name,
            "kind": kind,
            "color": calendar["color"],
            "isDefault": calendar["isDefault"],
            "mayWrite": may_write,
            "mayRSVP": rights["mayRSVP"],
            "sharedBy": calendar["uwuSharedBy"],
        }));
    }
    let text = if lines.is_empty() { "No calendars.".to_owned() } else { lines.join("\n") };
    Ok(Output::new(text, json!({ "calendars": out })))
}

async fn search_events(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let tz = call.tz().await;
    let (after, before) = window(args, tz)?;
    let limit = number(args, "limit")?.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let position: u64 = match string(args, "cursor")? {
        Some(cursor) => cursor.parse().map_err(|_| ToolError::invalid("cursor", "is not a cursor of this tool"))?,
        None => 0,
    };
    let mut filter = json!({ "after": local_text(after, tz), "before": local_text(before, tz) });
    if let Some(text) = string(args, "text")?.filter(|t| !t.trim().is_empty()) {
        filter["text"] = json!(text);
    }
    if let Some(calendar) = string(args, "calendarId")? {
        filter["inCalendar"] = json!(calendar);
    }
    let account = account_id(call.account.id);
    let responses = call
        .jmap(
            &[CALENDARS],
            vec![
                (
                    "Calendar/get",
                    json!({ "accountId": account,
                            "properties": ["id", "name", "myRights", "uwuSharedBy", "uwuBirthdays", "uwuBuiltin"] }),
                ),
                (
                    "CalendarEvent/query",
                    json!({ "accountId": account, "filter": filter, "expandRecurrences": true, "timeZone": tz.name(),
                            "position": position, "limit": limit, "calculateTotal": true }),
                ),
                (
                    "CalendarEvent/get",
                    json!({ "accountId": account, "timeZone": tz.name(), "properties": LIST_PROPERTIES,
                            "#ids": { "resultOf": "c1", "name": "CalendarEvent/query", "path": "/ids" } }),
                ),
            ],
        )
        .await?;
    let calendars = calendar_map(answer(&responses, 0)?);
    let query = answer(&responses, 1)?;
    let got = answer(&responses, 2)?;
    let total = query["total"].as_u64().unwrap_or(0);
    let ids: Vec<&str> =
        query["ids"].as_array().map(|l| l.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let by_id: HashMap<&str, &Value> = got["list"]
        .as_array()
        .map(|l| l.iter().filter_map(|e| Some((e["id"].as_str()?, e))).collect())
        .unwrap_or_default();
    let own = own_addresses(call).await;
    let sources: Vec<String> = by_id.values().filter_map(|e| source(e, &calendars)).collect();
    let known = known(call, sources).await;
    let cx = Context { tz, calendars: &calendars, own: &own, known: &known };
    let mut events = Vec::new();
    let mut texts = Vec::new();
    for id in &ids {
        let Some(event) = by_id.get(id) else { continue };
        let utc = match (event["utcStart"].as_str(), event["utcEnd"].as_str()) {
            (Some(a), Some(b)) => Some((a, b)),
            _ => None,
        };
        let (structured, text) = show_event(call, event, utc, &cx, Some(SEARCH_DESCRIPTION));
        events.push(structured);
        texts.push(text);
    }
    let next = position + ids.len() as u64;
    let next_cursor = (next < total && !ids.is_empty()).then(|| next.to_string());
    let mut text = format!(
        "{} of {total} events between {} and {}.",
        ids.len(),
        shown(&utc_text(after), tz).unwrap_or_default(),
        shown(&utc_text(before), tz).unwrap_or_default()
    );
    if !texts.is_empty() {
        text.push_str("\n\n");
        text.push_str(&texts.join("\n\n"));
    }
    if let Some(cursor) = &next_cursor {
        text.push_str(&format!("\n\nMore with cursor {cursor}."));
    }
    Ok(Output::new(text, json!({ "events": events, "total": total, "nextCursor": next_cursor })))
}

async fn get_event(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "id")?;
    check_event_id(&id)?;
    let tz = call.tz().await;
    let (event, utc) = fetch(call, &id).await?;
    let calendars = calendars(call).await?;
    let own = own_addresses(call).await;
    let known = known(call, source(&event, &calendars).into_iter().collect()).await;
    let cx = Context { tz, calendars: &calendars, own: &own, known: &known };
    let utc = utc.as_ref().map(|(a, b)| (a.as_str(), b.as_str()));
    let (structured, text) = show_event(call, &event, utc, &cx, None);
    Ok(Output::new(text, json!({ "event": structured })))
}

async fn get_free_busy(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let tz = call.tz().await;
    let (after, before) = window(args, tz)?;
    let mut asked: Vec<String> = Vec::new();
    for one in strings(args, "people")? {
        let one = address(&one);
        if !one.is_empty() && !asked.contains(&one) {
            asked.push(one);
        }
    }
    if asked.len() > MAX_PEOPLE {
        return Err(ToolError::invalid("people", format!("at most {MAX_PEOPLE} at once")));
    }
    let own = own_addresses(call).await;
    let account = account_id(call.account.id);
    // A principal id is `p` and the account number.
    let me = format!("p{}", call.account.id);
    let mut targets: Vec<(String, Option<String>)> = Vec::new();
    if asked.is_empty() {
        targets.push((call.account.login.to_lowercase(), Some(me.clone())));
    }
    for email in asked {
        if own.contains(&email) {
            targets.push((email, Some(me.clone())));
            continue;
        }
        let found = call
            .method(
                &[PRINCIPALS],
                "Principal/query",
                json!({ "accountId": account, "filter": { "calendarAddress": format!("mailto:{email}") } }),
            )
            .await?;
        let principal = found["ids"].as_array().and_then(|l| l.first()).and_then(Value::as_str).map(str::to_owned);
        targets.push((email, principal));
    }
    let mut out = Vec::new();
    let mut lines = Vec::new();
    for (email, principal) in targets {
        let Some(principal) = principal else {
            lines.push(format!("{email}: not a person on this server."));
            out.push(json!({ "email": email, "error": "not_found" }));
            continue;
        };
        let busy = call
            .method(
                &[PRINCIPALS, AVAILABILITY, CALENDARS],
                "Principal/getAvailability",
                json!({ "accountId": account, "id": principal, "utcStart": utc_text(after), "utcEnd": utc_text(before) }),
            )
            .await;
        let busy = match busy {
            Ok(busy) => busy,
            Err(error) if error.code == "forbidden" || error.code == "not_found" => {
                lines.push(format!("{email}: does not share when they are busy."));
                out.push(json!({ "email": email, "error": "forbidden" }));
                continue;
            }
            Err(error) => return Err(error),
        };
        let periods: Vec<Value> = busy["list"]
            .as_array()
            .map(|list| {
                list.iter()
                    .map(|p| {
                        json!({
                            "start": p["utcStart"].as_str().and_then(|t| shown(t, tz)),
                            "end": p["utcEnd"].as_str().and_then(|t| shown(t, tz)),
                            "status": p["busyStatus"],
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if periods.is_empty() {
            lines.push(format!("{email}: free the whole time."));
        } else {
            let list: Vec<String> = periods
                .iter()
                .map(|p| {
                    format!(
                        "{} – {} ({})",
                        p["start"].as_str().unwrap_or("?"),
                        p["end"].as_str().unwrap_or("?"),
                        p["status"].as_str().unwrap_or("confirmed")
                    )
                })
                .collect();
            lines.push(format!("{email}: busy {}", list.join(", ")));
        }
        out.push(json!({ "email": email, "busy": periods }));
    }
    let text = format!(
        "Between {} and {}:\n{}",
        shown(&utc_text(after), tz).unwrap_or_default(),
        shown(&utc_text(before), tz).unwrap_or_default(),
        lines.join("\n")
    );
    Ok(Output::new(text, json!({ "people": out })))
}

// ------------------------------------------------------------------------------------------------
// Writing

/// The fields of `create_event` and `update_event` as a JSCalendar patch; `current` is the event
/// before for an update.
fn event_patch(args: &Value, tz: Tz, current: Option<&Value>) -> Result<Map<String, Value>, ToolError> {
    let mut patch = Map::new();
    if let Some(title) = string(args, "title")? {
        if title.trim().is_empty() {
            return Err(ToolError::invalid("title", "must not be empty"));
        }
        patch.insert("title".into(), json!(title));
    }
    if let Some(text) = string(args, "description")? {
        if !text.is_empty() {
            patch.insert("description".into(), json!(text));
        } else if current.is_some() {
            patch.insert("description".into(), Value::Null);
        }
    }
    if let Some(place) = string(args, "location")? {
        if !place.trim().is_empty() {
            patch.insert("locations".into(), json!({ "l1": { "@type": "Location", "name": place } }));
        } else if current.is_some() {
            patch.insert("locations".into(), Value::Null);
        }
    }
    if let Some(minutes) = number(args, "reminderMinutes")? {
        patch.insert(
            "alerts".into(),
            json!({ "a1": { "@type": "Alert",
                            "trigger": { "@type": "OffsetTrigger", "offset": format!("-PT{minutes}M") } } }),
        );
        patch.insert("useDefaultAlerts".into(), json!(false));
    }
    match args.get("recurrenceRule") {
        None | Some(Value::Null) => {}
        Some(rule @ Value::Object(_)) => {
            let mut rule = rule.clone();
            rule["@type"] = json!("RecurrenceRule");
            patch.insert("recurrenceRule".into(), rule);
        }
        Some(_) => return Err(ToolError::invalid("recurrenceRule", "must be a JSCalendar RecurrenceRule object")),
    }
    let zone = match string(args, "timeZone")? {
        Some(name) => Some(name.parse::<Tz>().map_err(|_| ToolError::invalid("timeZone", "is not an IANA time zone"))?),
        None => None,
    };

    let start = string(args, "start")?.map(|s| when("start", &s)).transpose()?;
    let end = string(args, "end")?.map(|s| when("end", &s)).transpose()?;
    let duration = string(args, "duration")?;
    if end.is_some() && duration.is_some() {
        return Err(ToolError::invalid("end", "give end or duration, not both"));
    }
    let was_all_day = current.is_some_and(|e| e["showWithoutTime"].as_bool().unwrap_or(false));
    let all_day = boolean(args, "allDay")?.unwrap_or(match (current, start) {
        (Some(_), _) => was_all_day,
        (None, Some(When::Date(_))) => true,
        _ => false,
    });
    let switching = current.is_some() && all_day != was_all_day;
    if switching && start.is_none() {
        return Err(ToolError::invalid("start", "is needed to switch between all-day and timed"));
    }

    if all_day {
        let day_zone = zone.unwrap_or(tz);
        let first = match start {
            Some(start) => {
                let first = start.date(day_zone);
                patch.insert("start".into(), json!(format!("{}T00:00:00", first.format("%Y-%m-%d"))));
                patch.insert("showWithoutTime".into(), json!(true));
                patch.insert("timeZone".into(), Value::Null);
                Some(first)
            }
            None => current
                .and_then(|e| e["start"].as_str())
                .and_then(|s| NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()),
        };
        if let Some(end) = end {
            let first = first.ok_or_else(|| ToolError::invalid("end", "the event has no start"))?;
            let days = (end.date(day_zone) - first).num_days() + 1;
            if days < 1 {
                return Err(ToolError::invalid("end", "must not be before start"));
            }
            patch.insert("duration".into(), json!(format!("P{days}D")));
        } else if let Some(duration) = duration {
            patch.insert("duration".into(), json!(duration));
        } else if current.is_none() || switching {
            patch.insert("duration".into(), json!("P1D"));
        }
        return Ok(patch);
    }

    // Timed: the server turns UTC times into the event's own zone.
    let event_zone =
        zone.or_else(|| current.and_then(|e| e["timeZone"].as_str()).and_then(|n| n.parse::<Tz>().ok())).unwrap_or(tz);
    if zone.is_some() || current.is_none() || switching {
        patch.insert("timeZone".into(), json!(event_zone.name()));
    }
    if switching {
        patch.insert("showWithoutTime".into(), json!(false));
    }
    // Times without an offset are in the zone given, else the person's.
    let input_zone = zone.unwrap_or(tz);
    let start_utc = start.map(|s| s.utc(input_zone));
    if let Some(start) = start_utc {
        patch.insert("utcStart".into(), json!(utc_text(start)));
    }
    if let Some(end) = end {
        let end = match end {
            // An end date alone means the end of that day.
            When::Date(date) => day_end(date, input_zone),
            other => other.utc(input_zone),
        };
        if start_utc.is_some_and(|s| end < s) {
            return Err(ToolError::invalid("end", "must not be before start"));
        }
        patch.insert("utcEnd".into(), json!(utc_text(end)));
    } else if let Some(duration) = duration {
        patch.insert("duration".into(), json!(duration));
    } else if current.is_none() || switching {
        patch.insert("duration".into(), json!("PT1H"));
    }
    Ok(patch)
}

async fn create_event(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let tz = call.tz().await;
    let mut event = event_patch(args, tz, None)?;
    event.insert("@type".into(), json!("Event"));
    let calendar = match string(args, "calendarId")? {
        Some(id) => id,
        None => calendars(call)
            .await?
            .values()
            .find(|c| c["isDefault"] == json!(true))
            .and_then(|c| c["id"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| ToolError::not_found("A default calendar"))?,
    };
    event.insert("calendarIds".into(), json!({ calendar: true }));
    let output = call
        .set(
            &[CALENDARS],
            "CalendarEvent/set",
            json!({ "accountId": account_id(call.account.id), "create": { "e": event } }),
        )
        .await?;
    let id = output["created"]["e"]["id"].as_str().map(str::to_owned).ok_or_else(ToolError::internal)?;
    let after = snapshot(call, &id).await?.unwrap_or(Value::Null);
    let (structured, text) = show_fresh(call, &id).await?;
    Ok(Output::new(format!("Created {id}.\n{text}"), json!({ "event": structured }))
        .ids(vec![id.clone()])
        .undo(json!({ "kind": "calendar.created", "account": call.account.id, "id": id, "after": after })))
}

/// A change the attendees hear of by mail. It goes at once when every recipient is known and the
/// person says yes in the client; else it waits as an approval in UwUMail.
struct Scheduled<'a> {
    kind: &'static str,
    recipients: Vec<(String, String)>,
    /// The title the attendees get: the new one for a change.
    title: &'a str,
    answer: Option<&'a str>,
    note: Option<&'a str>,
    /// For a change: the start (RFC 3339 or local) and duration it will have, and every property
    /// that changes with its old and new value.
    after: Option<Shape>,
    set: Value,
    done: String,
    asked: String,
}

/// What a change makes of an event, for the approval.
struct Shape {
    start: Option<String>,
    duration: Option<String>,
    changes: Vec<Value>,
}

async fn schedule(call: &mut Call<'_>, event: &Value, utc_start: Option<&str>, job: Scheduled<'_>) -> ToolResult {
    let tz = call.tz().await;
    let id = event["id"].as_str().unwrap_or_default().to_owned();
    let emails: Vec<String> = job.recipients.iter().map(|(_, e)| e.clone()).collect();
    if emails.is_empty() {
        return Err(ToolError::invalid("id", "the event has nobody to tell"));
    }
    let known = known(call, emails.clone()).await;
    let language = call.store().language_of(call.account.id).await.unwrap_or("en");
    let to = emails.join(", ");
    let summary = super::summary::text(
        language,
        job.kind,
        &[("c", &call.connection.name), ("to", &to), ("title", job.title), ("answer", job.answer.unwrap_or(""))],
    );
    // The question names the change itself, not only the event (MCP-4).
    let mut question = summary.clone();
    if let Some(after) = &job.after {
        for change in &after.changes {
            let value = |v: &Value| match v {
                Value::Null => "(none)".to_owned(),
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            question.push_str(&format!(
                "\n{}: {} → {}",
                change["property"].as_str().unwrap_or_default(),
                value(&change["old"]),
                value(&change["new"])
            ));
        }
    }
    if emails.iter().all(|e| known.contains(e)) && call.ask_yes(&question).await? {
        call.set(&[CALENDARS], "CalendarEvent/set", job.set).await?;
        return Ok(Output::new(job.done, json!({ "status": "sent", "id": id })).ids(vec![id]));
    }
    let mut start = utc_start.and_then(|t| shown(t, tz)).or_else(|| event["start"].as_str().map(str::to_owned));
    let mut duration = event["duration"].as_str().unwrap_or("PT0S").to_owned();
    if let Some(after) = &job.after {
        start = after.start.clone().or(start);
        duration = after.duration.clone().unwrap_or(duration);
    }
    let attendees: Vec<Value> = job
        .recipients
        .iter()
        .map(|(name, email)| {
            json!({
                "name": if name.is_empty() { Value::Null } else { json!(name) },
                "email": email,
                "known": known.contains(email),
            })
        })
        .collect();
    let mut details = json!({
        "title": job.title,
        "start": start,
        "duration": duration,
        "attendees": attendees,
    });
    if let Some(after) = &job.after {
        details["changes"] = json!(after.changes);
    }
    if let Some(answer) = job.answer {
        details["participation"] = json!(answer);
    }
    if let Some(note) = job.note {
        details["note"] = json!(note);
    }
    // The yes holds for the event as it is now: changed meanwhile, it ends as `changed`.
    let bind: Vec<Value> = match event_etag(call, event, &id).await {
        Some((number, etag)) => vec![json!({ "account": call.account.id, "event": number, "etag": etag })],
        None => return Err(ToolError::not_found("The event")),
    };
    let action = json!({ "using": [CORE, CALENDARS], "calls": [["CalendarEvent/set", job.set, "c0"]], "bind": bind });
    let approval = call.approval(job.kind, summary, details, action).await?;
    let mut output = call.pending(&approval, &job.asked).await;
    output.ids = vec![id];
    Ok(output)
}

/// The stored event behind an id (the series of an occurrence): its database id and ETag now.
async fn event_etag(call: &Call<'_>, event: &Value, id: &str) -> Option<(i64, String)> {
    let number = super::parse_id('v', &base_id(event, id))?;
    let found = call.store().calendar_events(call.account.id, Some(vec![number])).await.ok()?;
    found.into_iter().find(|r| r.id == number).map(|r| (number, r.etag))
}

/// An ISO 8601 duration of whole minutes or days.
fn iso_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs > 0 && secs % 86_400 == 0 {
        return format!("P{}D", secs / 86_400);
    }
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (hours, minutes) = (rest / 3600, (rest % 3600) / 60);
    let mut text = if days > 0 { format!("P{days}DT") } else { "PT".to_owned() };
    if hours > 0 {
        text.push_str(&format!("{hours}H"));
    }
    if minutes > 0 || hours == 0 {
        text.push_str(&format!("{minutes}M"));
    }
    text
}

/// What `patch` makes of `event`: its new start and duration, and each property it changes with
/// the old and the new value (security-audit-0.42.0 MCP-4).
fn shape(event: &Value, utc: Option<(&str, &str)>, patch: &Map<String, Value>, tz: Tz) -> Shape {
    let changes: Vec<Value> = patch
        .iter()
        .map(|(key, new)| {
            let old = match (key.as_str(), utc) {
                ("utcStart", Some((start, _))) => json!(start),
                ("utcEnd", Some((_, end))) => json!(end),
                _ => event.get(key).cloned().unwrap_or(Value::Null),
            };
            (key, old, new)
        })
        .filter(|(_, old, new)| old != *new)
        .map(|(key, old, new)| json!({ "property": key, "old": old, "new": new }))
        .collect();
    let utc_start = patch.get("utcStart").and_then(Value::as_str).or(utc.map(|(a, _)| a));
    let start = match patch.get("utcStart").and_then(Value::as_str) {
        Some(new) => shown(new, tz),
        None => patch.get("start").and_then(Value::as_str).map(str::to_owned),
    };
    let duration = match (patch.get("duration").and_then(Value::as_str), patch.get("utcEnd").and_then(Value::as_str)) {
        (Some(duration), _) => Some(duration.to_owned()),
        (None, Some(end)) => {
            let parse = |t: &str| DateTime::parse_from_rfc3339(t).ok().map(|t| t.timestamp());
            match (utc_start.and_then(parse), parse(end)) {
                (Some(a), Some(b)) => Some(iso_duration(b - a)),
                _ => None,
            }
        }
        (None, None) => None,
    };
    Shape { start, duration, changes }
}

async fn update_event(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "id")?;
    check_event_id(&id)?;
    let tz = call.tz().await;
    let (event, utc) = fetch(call, &id).await?;
    let own = own_addresses(call).await;
    let others = others(&event, &own);
    let mut patch = event_patch(args, tz, Some(&event))?;
    if let Some(calendar) = string(args, "calendarId")? {
        patch.insert("calendarIds".into(), json!({ calendar: true }));
    }
    if patch.is_empty() {
        return Err(ToolError::invalid("id", "nothing to change was given"));
    }
    let account = account_id(call.account.id);
    if !others.is_empty() {
        if !call.scopes.has(INVITE) {
            return Err(scope_missing(INVITE));
        }
        // The person organizes it: the attendees get the change by mail.
        if event["isOrigin"] != json!(false) {
            let title = patch
                .get("title")
                .and_then(Value::as_str)
                .or_else(|| event["title"].as_str())
                .unwrap_or_default()
                .to_owned();
            let after = shape(&event, utc.as_ref().map(|(a, b)| (a.as_str(), b.as_str())), &patch, tz);
            let set = json!({ "accountId": account, "update": { &id: patch }, "sendSchedulingMessages": true });
            let job = Scheduled {
                kind: "invite",
                recipients: others.into_iter().map(|p| (p.name, p.email)).collect(),
                title: &title,
                answer: None,
                note: None,
                after: Some(after),
                set,
                done: format!("Changed {id}; the attendees were told."),
                asked: format!("The change of {id} goes to its attendees."),
            };
            return schedule(call, &event, utc.as_ref().map(|(a, _)| a.as_str()), job).await;
        }
    }
    // Only the person's own copy changes, and nobody hears of it: it can be undone.
    let base = base_id(&event, &id);
    let before = snapshot(call, &base).await?.ok_or_else(|| ToolError::not_found("The event"))?;
    call.set(&[CALENDARS], "CalendarEvent/set", json!({ "accountId": account, "update": { &id: patch } })).await?;
    let after = snapshot(call, &base).await?.unwrap_or(Value::Null);
    let (structured, text) = show_fresh(call, &id).await?;
    Ok(Output::new(format!("Changed {id}.\n{text}"), json!({ "event": structured })).ids(vec![id.clone()]).undo(
        json!({ "kind": "calendar.updated", "account": call.account.id, "id": base, "before": before, "after": after }),
    ))
}

async fn delete_event(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "id")?;
    check_event_id(&id)?;
    let (event, utc) = fetch(call, &id).await?;
    let own = own_addresses(call).await;
    let others = others(&event, &own);
    let account = account_id(call.account.id);
    if !others.is_empty() {
        if !call.scopes.has(INVITE) {
            return Err(scope_missing(INVITE));
        }
        if event["isOrigin"] != json!(false) {
            let title = event["title"].as_str().unwrap_or_default().to_owned();
            let set = json!({ "accountId": account, "destroy": [&id], "sendSchedulingMessages": true });
            let job = Scheduled {
                kind: "cancel",
                recipients: others.into_iter().map(|p| (p.name, p.email)).collect(),
                title: &title,
                answer: None,
                note: None,
                after: None,
                set,
                done: format!("Deleted {id}; the attendees got a cancellation."),
                asked: format!("Deleting {id} cancels it for its attendees."),
            };
            return schedule(call, &event, utc.as_ref().map(|(a, _)| a.as_str()), job).await;
        }
    }
    // Nobody hears of it: an own event, or the person's copy of an invitation.
    let base = base_id(&event, &id);
    let before = snapshot(call, &base).await?.ok_or_else(|| ToolError::not_found("The event"))?;
    call.set(&[CALENDARS], "CalendarEvent/set", json!({ "accountId": account, "destroy": [&id] })).await?;
    let undo = if base == id {
        json!({ "kind": "calendar.deleted", "account": call.account.id, "id": base, "before": before })
    } else {
        // One occurrence: the series lost it.
        let after = snapshot(call, &base).await?.unwrap_or(Value::Null);
        json!({ "kind": "calendar.updated", "account": call.account.id, "id": base, "before": before, "after": after })
    };
    Ok(Output::new(format!("Deleted {id}."), json!({ "deleted": id })).ids(vec![id.clone()]).undo(undo))
}

fn new_attendees(args: &Value) -> Result<Vec<(String, String)>, ToolError> {
    let Some(Value::Array(list)) = args.get("attendees") else {
        return Err(ToolError::invalid("attendees", "is required"));
    };
    if list.is_empty() {
        return Err(ToolError::invalid("attendees", "is required"));
    }
    if list.len() > MAX_INVITED {
        return Err(ToolError::invalid("attendees", format!("at most {MAX_INVITED} at once")));
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for one in list {
        let (name, email) = match one {
            Value::String(email) => (String::new(), address(email)),
            Value::Object(o) => (
                o.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_owned(),
                o.get("email").and_then(Value::as_str).map(address).unwrap_or_default(),
            ),
            _ => return Err(ToolError::invalid("attendees", "must be a list of {email, name}")),
        };
        let fine = email.split_once('@').is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
            && !email.chars().any(|c| c.is_whitespace() || c.is_control() || "<>\",;".contains(c));
        if !fine {
            return Err(ToolError::invalid("attendees", format!("{email} is not an email address")));
        }
        if !out.iter().any(|(_, e)| *e == email) {
            out.push((name, email));
        }
    }
    Ok(out)
}

async fn invite_to_event(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "id")?;
    check_event_id(&id)?;
    let wanted = new_attendees(args)?;
    let (event, utc) = fetch(call, &id).await?;
    if event["isOrigin"] == json!(false) {
        return Err(ToolError::new("forbidden", "Only the organizer can invite people to this event."));
    }
    let calendars = calendars(call).await?;
    if calendar_of(&event).and_then(|c| calendars.get(&c)).is_some_and(|c| calendar_source(c).is_some()) {
        return Err(ToolError::new("forbidden", "Invitations go out only for events in the person's own calendars."));
    }
    let own = own_addresses(call).await;
    let present: HashSet<String> = people(&event).into_iter().map(|p| p.email).collect();
    let new: Vec<(String, String)> =
        wanted.into_iter().filter(|(_, e)| !present.contains(e) && !own.contains(e)).collect();
    if new.is_empty() {
        return Err(ToolError::invalid("attendees", "they are all on the event already"));
    }
    let participant = |name: &str, email: &str| {
        let mut p = json!({ "@type": "Participant", "calendarAddress": format!("mailto:{email}"),
                            "roles": { "attendee": true }, "participationStatus": "needs-action",
                            "expectReply": true });
        if !name.is_empty() {
            p["name"] = json!(name);
        }
        p
    };
    let existing = event["participants"].as_object().filter(|m| !m.is_empty());
    let mut taken: HashSet<String> = existing.map(|m| m.keys().cloned().collect()).unwrap_or_default();
    let mut next_key = || {
        let mut n = 1;
        while taken.contains(&format!("mcp{n}")) {
            n += 1;
        }
        taken.insert(format!("mcp{n}"));
        format!("mcp{n}")
    };
    let mut patch = Map::new();
    if existing.is_some() {
        for (name, email) in &new {
            patch.insert(format!("participants/{}", next_key()), participant(name, email));
        }
    } else {
        // The first attendees: the person becomes the organizer.
        let login = call.account.login.to_lowercase();
        let mut all = Map::new();
        all.insert(
            next_key(),
            json!({ "@type": "Participant", "calendarAddress": format!("mailto:{login}"),
                    "name": call.account.display_name, "roles": { "owner": true, "attendee": true },
                    "participationStatus": "accepted" }),
        );
        for (name, email) in &new {
            all.insert(next_key(), participant(name, email));
        }
        patch.insert("participants".into(), Value::Object(all));
        if event["organizerCalendarAddress"].is_null() {
            patch.insert("organizerCalendarAddress".into(), json!(format!("mailto:{login}")));
        }
    }
    // Everyone on the event gets the new version.
    let mut recipients: Vec<(String, String)> = others(&event, &own).into_iter().map(|p| (p.name, p.email)).collect();
    recipients.extend(new.iter().cloned());
    let title = event["title"].as_str().unwrap_or_default().to_owned();
    let new_list = new.iter().map(|(_, e)| e.as_str()).collect::<Vec<_>>().join(", ");
    let set =
        json!({ "accountId": account_id(call.account.id), "update": { &id: patch }, "sendSchedulingMessages": true });
    let job = Scheduled {
        kind: "invite",
        recipients,
        title: &title,
        answer: None,
        note: None,
        after: None,
        set,
        done: format!("Invited {new_list} to {id}."),
        asked: format!("The invitation of {new_list} to {id} is ready."),
    };
    schedule(call, &event, utc.as_ref().map(|(a, _)| a.as_str()), job).await
}

async fn respond_to_invitation(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "id")?;
    check_event_id(&id)?;
    let answer = match required(args, "answer")?.trim().to_lowercase().as_str() {
        "accepted" | "accept" | "yes" => "accepted",
        "declined" | "decline" | "no" => "declined",
        "tentative" | "maybe" => "tentative",
        _ => return Err(ToolError::invalid("answer", "must be accepted, declined or tentative")),
    };
    let note = string(args, "note")?.filter(|n| !n.trim().is_empty());
    if note.as_ref().is_some_and(|n| n.chars().count() > 2000) {
        return Err(ToolError::invalid("note", "at most 2000 characters"));
    }
    let (event, utc) = fetch(call, &id).await?;
    if event["isOrigin"] != json!(false) {
        return Err(ToolError::invalid("id", "this is not an invitation from someone else"));
    }
    let own = own_addresses(call).await;
    let everyone = people(&event);
    let me = everyone
        .iter()
        .find(|p| own.contains(&p.email))
        .ok_or_else(|| ToolError::invalid("id", "the person is not among the attendees"))?;
    let organizer = event["organizerCalendarAddress"]
        .as_str()
        .map(address)
        .ok_or_else(|| ToolError::invalid("id", "the invitation has no organizer to answer"))?;
    let organizer_name = everyone.iter().find(|p| p.email == organizer).map(|p| p.name.clone()).unwrap_or_default();
    let mut patch = Map::new();
    patch.insert(format!("participants/{}/participationStatus", me.key), json!(answer));
    // A note from an earlier answer goes when there is none now.
    if note.is_some() || !event["participants"][&me.key]["participationComment"].is_null() {
        patch.insert(format!("participants/{}/participationComment", me.key), json!(note));
    }
    let title = event["title"].as_str().unwrap_or_default().to_owned();
    let set =
        json!({ "accountId": account_id(call.account.id), "update": { &id: patch }, "sendSchedulingMessages": true });
    let job = Scheduled {
        kind: "respond",
        recipients: vec![(organizer_name, organizer.clone())],
        title: &title,
        answer: Some(answer),
        note: note.as_deref(),
        after: None,
        set,
        done: format!("Answered {id} with {answer}; {organizer} was told."),
        asked: format!("The answer {answer} to {id} is ready."),
    };
    schedule(call, &event, utc.as_ref().map(|(a, _)| a.as_str()), job).await
}

// ------------------------------------------------------------------------------------------------
// Undo

fn undo_id(undo: &Value) -> Result<String, ToolError> {
    undo["id"].as_str().map(str::to_owned).ok_or_else(ToolError::internal)
}

fn changed_since() -> Undone {
    Undone::Left("changed since".into())
}

async fn undo_created(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let id = undo_id(undo)?;
    let Some(now) = snapshot(call, &id).await? else { return Ok(Undone::Left("gone".into())) };
    if comparable(&now) != comparable(&undo["after"]) {
        return Ok(changed_since());
    }
    call.set(&[CALENDARS], "CalendarEvent/set", json!({ "accountId": account_id(call.account.id), "destroy": [&id] }))
        .await?;
    Ok(Undone::Done)
}

async fn undo_updated(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let id = undo_id(undo)?;
    let Some(now) = snapshot(call, &id).await? else { return Ok(Undone::Left("gone".into())) };
    if comparable(&now) != comparable(&undo["after"]) {
        return Ok(changed_since());
    }
    let patch = restore_patch(&comparable(&now), &comparable(&undo["before"]), FIXED);
    if !patch.is_empty() {
        call.set(
            &[CALENDARS],
            "CalendarEvent/set",
            json!({ "accountId": account_id(call.account.id), "update": { &id: patch } }),
        )
        .await?;
    }
    Ok(Undone::Done)
}

async fn undo_deleted(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let mut event = comparable(&undo["before"]);
    let Some(map) = event.as_object_mut() else { return Err(ToolError::internal()) };
    for key in ["id", "isOrigin", "baseEventId", "isDraft"] {
        map.remove(key);
    }
    let output = call
        .method(
            &[CALENDARS],
            "CalendarEvent/set",
            json!({ "accountId": account_id(call.account.id), "create": { "e": event } }),
        )
        .await?;
    let refused = &output["notCreated"]["e"];
    if refused.is_object() {
        return match refused["type"].as_str() {
            // Its uid is taken again: something was put in its place since.
            Some("alreadyExists") => Ok(changed_since()),
            _ => Err(jmap_error(refused)),
        };
    }
    Ok(Undone::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_times() {
        assert_eq!(address("MAILTO:Sam@Example.NET"), "sam@example.net");
        assert_eq!(address("sam@example.net"), "sam@example.net");
        let berlin: Tz = "Europe/Berlin".parse().unwrap();
        assert!(matches!(when("x", "2026-12-24").unwrap(), When::Date(_)));
        assert_eq!(utc_text(when("x", "2026-12-24T18:00").unwrap().utc(berlin)), "2026-12-24T17:00:00Z");
        assert_eq!(utc_text(when("x", "2026-12-24T18:00:00Z").unwrap().utc(berlin)), "2026-12-24T18:00:00Z");
        assert!(when("x", "tomorrow").is_err());
    }

    #[test]
    fn patches_put_back_what_was() {
        let before = json!({ "title": "A", "description": "d", "updated": "1", "uid": "u" });
        let now = json!({ "title": "B", "locations": {}, "updated": "2", "uid": "u" });
        let patch = restore_patch(&comparable(&now), &comparable(&before), FIXED);
        assert_eq!(Value::Object(patch), json!({ "title": "A", "description": "d", "locations": null }));
    }

    #[test]
    fn all_day_and_timed_patches() {
        let berlin: Tz = "Europe/Berlin".parse().unwrap();
        let patch =
            event_patch(&json!({ "title": "Urlaub", "start": "2026-12-24", "end": "2026-12-26" }), berlin, None)
                .unwrap();
        assert_eq!(patch["start"], "2026-12-24T00:00:00");
        assert_eq!(patch["duration"], "P3D");
        assert_eq!(patch["showWithoutTime"], true);
        let patch = event_patch(&json!({ "title": "Tierarzt", "start": "2026-10-20T09:00" }), berlin, None).unwrap();
        assert_eq!(patch["utcStart"], "2026-10-20T07:00:00Z");
        assert_eq!(patch["duration"], "PT1H");
        assert_eq!(patch["timeZone"], "Europe/Berlin");
    }
}
