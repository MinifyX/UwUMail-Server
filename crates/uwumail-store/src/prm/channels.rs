//! PRM 2 (docs/plans/prm-channels.md §2–§7): channels, handles, conversations, chat messages and
//! signals. Bridges and the apps feed messages and calls in; signals ("contact with card C on day
//! D via channel K") feed the last contact. Everything here is private to the account.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{bad, card_id, day_of, forbidden, over_quota, parse_date, text, timezone, utc_date, visible_card};
use crate::dav::ChangeLog;
use crate::sharing::VISIBLE;
use crate::{Result, StoreError};

pub const CHANNEL_TYPE: &str = "PrmChannel";
pub const HANDLE_TYPE: &str = "PrmHandle";
pub const MESSAGE_TYPE: &str = "PrmMessage";

/// §13.
pub const MAX_CUSTOM_CHANNELS: i64 = 20;
pub const MAX_HANDLES_PER_CHANNEL: i64 = 5_000;
pub const MAX_MESSAGES_PER_CALL: usize = 500;
pub const MAX_MESSAGES_PER_DAY: i64 = 50_000;
pub const MAX_MESSAGE_CHARS: usize = 20_000;
pub const MAX_IMPORT_LINES: usize = 200_000;
/// Messages of an import stored per write.
const IMPORT_BATCH: usize = 2_000;
/// Contacts one check-in names.
pub const MAX_CHECK_IN_CONTACTS: usize = 20;
/// Calls one call-log upload carries.
pub const MAX_CALLS_PER_UPLOAD: usize = 500;
const MAX_REF_CHARS: usize = 256;
const MAX_NAME_CHARS: usize = 100;
const MAX_TEMPLATE_CHARS: usize = 500;
const MAX_ATTACHMENTS: usize = 50;
const MAX_SUGGESTIONS: usize = 5;
/// Cards larger than this are not read for assignment suggestions.
const MAX_CARD_BYTES: i64 = 256 * 1024;

/// The built-in channels every account has (§2), with their name and icon.
pub const BUILTIN: [(&str, &str, &str); 4] = [
    ("mail", "Mail", "mail"),
    ("calendar", "Kalender", "users"),
    ("call", "Anrufe", "phone"),
    ("manual", "Gemeldet", "heart"),
];

/// The neutral icons a channel may use, the keys of `CHANNEL_ICON_KEYS` in @uwusuite/design
/// (docs/icons.md there): only ever added to, never renamed. No service logos, ever.
pub const ICONS: [&str; 19] = [
    "message",
    "chat",
    "send",
    "phone",
    "video",
    "mic",
    "headphones",
    "camera",
    "users",
    "globe",
    "mail",
    "at",
    "hash",
    "gamepad",
    "music",
    "heart",
    "home",
    "work",
    "school",
];

const TOKEN_PREFIX: &str = "uwub_";

pub(crate) fn channel_id(id: i64) -> String {
    format!("pc{id}")
}
fn handle_id(id: i64) -> String {
    format!("ph{id}")
}
fn message_id(id: i64) -> String {
    format!("pm{id}")
}
fn conversation_id(id: i64) -> String {
    format!("pv{id}")
}

/// An id with a two-letter prefix, as the JMAP layer writes them.
pub fn parse_prefixed(prefix: &str, value: &str) -> Option<i64> {
    let digits = value.strip_prefix(prefix)?;
    let plain = !digits.is_empty()
        && digits.len() <= 18
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !digits.starts_with('0');
    if plain { digits.parse().ok() } else { None }
}

fn token_hash(token: &str) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(b"bridge:");
    hasher.update(token.trim().as_bytes());
    hasher.finalize().to_vec()
}

fn new_token() -> String {
    format!("{TOKEN_PREFIX}{}", hex::encode(crate::random_bytes::<24>()))
}

/// A handle as the channel compares it: lower case, phone numbers in E.164 when they look like
/// one (`+` and digits; `00` becomes `+`), national numbers as their digits.
pub fn normalize_handle(value: &str) -> String {
    phone(value).unwrap_or_else(|| value.trim().to_lowercase())
}

/// A phone number in E.164 (`+49170…`) or, without a country code, its digits; `None` when
/// `value` is not a phone number.
fn phone(value: &str) -> Option<String> {
    let value = value.trim();
    let value = value.strip_prefix("tel:").unwrap_or(value);
    if value.is_empty() || !value.chars().all(|c| c.is_ascii_digit() || " +-()/.".contains(c)) {
        return None;
    }
    let plus = value.starts_with('+');
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    if !(6..=15).contains(&digits.len()) || value.chars().skip(1).any(|c| c == '+') {
        return None;
    }
    Some(match digits.strip_prefix("00") {
        _ if plus => format!("+{digits}"),
        Some(rest) => format!("+{rest}"),
        None => digits,
    })
}

/// Whether two numbers from [`phone`] are the same: equal, or a national one (leading 0) is the
/// end of an international one.
fn same_phone(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let national = |n: &str, i: &str| {
        n.strip_prefix('0').is_some_and(|rest| rest.len() >= 6 && i.starts_with('+') && i.ends_with(rest))
    };
    national(a, b) || national(b, a)
}

fn rule(code: &'static str, message: impl Into<String>) -> StoreError {
    StoreError::Rule { code, message: message.into() }
}

// ---------------------------------------------------------------------------------------------
// Channels

/// Makes the built-in channels of the account if they are missing.
pub(crate) fn ensure_builtins(tx: &Transaction<'_>, account_id: i64) -> Result<()> {
    let now = crate::now();
    for (kind, name, icon) in BUILTIN {
        tx.execute(
            "INSERT INTO prm_channels (account_id, kind, name, icon, created_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT DO NOTHING",
            params![account_id, kind, name, icon, now],
        )?;
    }
    Ok(())
}

fn builtins_missing(conn: &Connection, account_id: i64) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM prm_channels WHERE account_id = ?1 AND kind IN ('mail', 'calendar', 'call', 'manual')",
        [account_id],
        |row| row.get(0),
    )?;
    Ok(n < BUILTIN.len() as i64)
}

fn builtin_channel(tx: &Transaction<'_>, account_id: i64, kind: &str) -> Result<i64> {
    ensure_builtins(tx, account_id)?;
    Ok(tx.query_row(
        "SELECT id FROM prm_channels WHERE account_id = ?1 AND kind = ?2",
        params![account_id, kind],
        |row| row.get(0),
    )?)
}

const CHANNEL_COLUMNS: &str = "id, kind, name, icon, color, link_template, bridge_token_hash IS NOT NULL, bridge_name,
    bridge_seen_at, bridge_status, bridge_detail, store_text, created_at";

fn channel_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let seen: Option<i64> = row.get(8)?;
    Ok(json!({
        "id": channel_id(row.get(0)?),
        "kind": row.get::<_, String>(1)?,
        "name": row.get::<_, String>(2)?,
        "icon": row.get::<_, String>(3)?,
        "color": row.get::<_, Option<String>>(4)?,
        "linkTemplate": row.get::<_, Option<String>>(5)?,
        "bridge": {
            "hasToken": row.get::<_, bool>(6)?,
            "name": row.get::<_, Option<String>>(7)?,
            "seenAt": seen.map(utc_date),
            "state": row.get::<_, Option<String>>(9)?,
            "detail": row.get::<_, Option<String>>(10)?,
        },
        "storeText": row.get::<_, bool>(11)?,
        "createdAt": utc_date(row.get(12)?),
    }))
}

pub(crate) fn channels(conn: &Connection, account_id: i64, ids: Option<&[i64]>) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {CHANNEL_COLUMNS} FROM prm_channels WHERE account_id = ?1
             AND (?2 IS NULL OR id IN (SELECT value FROM json_each(?2))) ORDER BY kind = 'custom', id"
    ))?;
    let ids = ids.map(|ids| serde_json::to_string(ids).unwrap_or_default());
    Ok(stmt.query_map(params![account_id, ids], channel_json)?.collect::<rusqlite::Result<_>>()?)
}

fn channel_one(tx: &Transaction<'_>, account_id: i64, id: i64) -> Result<Value> {
    channels(tx, account_id, Some(&[id]))?.pop().ok_or_else(|| StoreError::NotFound(channel_id(id)))
}

/// `color`: `#rrggbb` in lower or upper case.
fn color(value: Option<&Value>) -> Result<Option<String>> {
    let Some(text) = text("color", value, 7, false)? else { return Ok(None) };
    let ok = text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|b| b.is_ascii_hexdigit());
    if ok { Ok(Some(text.to_ascii_lowercase())) } else { Err(bad("color", "must be #rrggbb")) }
}

/// `linkTemplate`: an http(s) URL, `{handle}` where the handle goes.
fn link_template(value: Option<&Value>) -> Result<Option<String>> {
    let Some(text) = text("linkTemplate", value, MAX_TEMPLATE_CHARS, false)? else { return Ok(None) };
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://"));
    let host = rest.map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default());
    let ok = host.is_some_and(|host| !host.is_empty() && !host.contains('{'))
        && !text.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '\\'));
    if ok { Ok(Some(text)) } else { Err(bad("linkTemplate", "must be an http or https URL")) }
}

fn icon(value: Option<&Value>) -> Result<String> {
    match value.and_then(Value::as_str) {
        Some(icon) if ICONS.contains(&icon) => Ok(icon.to_owned()),
        None if value.is_none() => Ok("chat".into()),
        _ => Err(bad("icon", format!("must be one of {}", ICONS.join(", ")))),
    }
}

fn check_keys(object: &Map<String, Value>, allowed: &[&str]) -> Result<()> {
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(bad(key, "unknown or server-set property")),
        None => Ok(()),
    }
}

const CHANNEL_KEYS: [&str; 6] = ["name", "icon", "color", "linkTemplate", "storeText", "rotateToken"];

/// Creates a custom channel; the answer carries `bridgeToken` once.
pub(crate) fn create_channel(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    object: &Map<String, Value>,
) -> Result<Value> {
    check_keys(object, &CHANNEL_KEYS[..5])?;
    ensure_builtins(tx, account_id)?;
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM prm_channels WHERE account_id = ?1 AND kind = 'custom'",
        [account_id],
        |row| row.get(0),
    )?;
    if count >= MAX_CUSTOM_CHANNELS {
        return Err(over_quota(format!("at most {MAX_CUSTOM_CHANNELS} channels")));
    }
    let name = text("name", object.get("name"), MAX_NAME_CHARS, false)?.ok_or_else(|| bad("name", "is required"))?;
    let store_text = match object.get("storeText") {
        None => true,
        Some(Value::Bool(on)) => *on,
        Some(_) => return Err(bad("storeText", "must be true or false")),
    };
    let token = new_token();
    tx.execute(
        "INSERT INTO prm_channels (account_id, kind, name, icon, color, link_template, bridge_token_hash, store_text,
             created_at) VALUES (?1, 'custom', ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            account_id,
            name,
            icon(object.get("icon"))?,
            color(object.get("color"))?,
            link_template(object.get("linkTemplate"))?,
            token_hash(&token),
            store_text,
            crate::now()
        ],
    )?;
    let id = tx.last_insert_rowid();
    log.record_for(tx, account_id, CHANNEL_TYPE, id, "created")?;
    let mut channel = channel_one(tx, account_id, id)?;
    channel["bridgeToken"] = json!(token);
    Ok(channel)
}

/// Changes a custom channel; with `rotateToken: true` the answer carries the new `bridgeToken`.
pub(crate) fn update_channel(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    id: i64,
    patch: &Map<String, Value>,
) -> Result<Value> {
    check_keys(patch, &CHANNEL_KEYS)?;
    let kind: String = tx
        .query_row("SELECT kind FROM prm_channels WHERE id = ?1 AND account_id = ?2", [id, account_id], |row| {
            row.get(0)
        })
        .optional()?
        .ok_or_else(|| StoreError::NotFound(channel_id(id)))?;
    if kind != "custom" {
        return Err(forbidden("built-in channels cannot be changed"));
    }
    if patch.contains_key("name") {
        let name = text("name", patch.get("name"), MAX_NAME_CHARS, false)?.ok_or_else(|| bad("name", "is required"))?;
        tx.execute("UPDATE prm_channels SET name = ?1 WHERE id = ?2", params![name, id])?;
    }
    if patch.contains_key("icon") {
        tx.execute("UPDATE prm_channels SET icon = ?1 WHERE id = ?2", params![icon(patch.get("icon"))?, id])?;
    }
    if patch.contains_key("color") {
        tx.execute("UPDATE prm_channels SET color = ?1 WHERE id = ?2", params![color(patch.get("color"))?, id])?;
    }
    if patch.contains_key("linkTemplate") {
        let template = link_template(patch.get("linkTemplate"))?;
        tx.execute("UPDATE prm_channels SET link_template = ?1 WHERE id = ?2", params![template, id])?;
    }
    if let Some(value) = patch.get("storeText") {
        let Value::Bool(on) = value else { return Err(bad("storeText", "must be true or false")) };
        tx.execute("UPDATE prm_channels SET store_text = ?1 WHERE id = ?2", params![on, id])?;
    }
    let token = match patch.get("rotateToken") {
        None | Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => {
            let token = new_token();
            tx.execute(
                "UPDATE prm_channels SET bridge_token_hash = ?1, bridge_status = NULL, bridge_detail = NULL
                 WHERE id = ?2",
                params![token_hash(&token), id],
            )?;
            Some(token)
        }
        Some(_) => return Err(bad("rotateToken", "must be true or false")),
    };
    log.record_for(tx, account_id, CHANNEL_TYPE, id, "updated")?;
    let mut channel = channel_one(tx, account_id, id)?;
    if let Some(token) = token {
        channel["bridgeToken"] = json!(token);
    }
    Ok(channel)
}

/// Deletes a custom channel with its handles, conversations, messages and signals, and so its
/// bridge token. The cards that had signals there get their last contact again.
pub(crate) fn destroy_channel(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, id: i64) -> Result<()> {
    let kind: String = tx
        .query_row("SELECT kind FROM prm_channels WHERE id = ?1 AND account_id = ?2", [id, account_id], |row| {
            row.get(0)
        })
        .optional()?
        .ok_or_else(|| StoreError::NotFound(channel_id(id)))?;
    if kind != "custom" {
        return Err(forbidden("built-in channels cannot be deleted"));
    }
    let cards = column(tx, "SELECT DISTINCT resource_id FROM prm_signals WHERE channel_id = ?1", id)?;
    for handle in column(tx, "SELECT id FROM prm_handles WHERE channel_id = ?1", id)? {
        log.record_for(tx, account_id, HANDLE_TYPE, handle, "destroyed")?;
    }
    // Messages are not logged one by one: a client drops those of a destroyed channel itself.
    tx.execute("DELETE FROM prm_channels WHERE id = ?1", [id])?;
    log.record_for(tx, account_id, CHANNEL_TYPE, id, "destroyed")?;
    super::cards::refresh(tx, log, account_id, &cards, crate::now(), false)
}

fn column(conn: &Connection, sql: &str, id: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(sql)?;
    Ok(stmt.query_map([id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

// ---------------------------------------------------------------------------------------------
// Bridges

/// The channel a bridge token belongs to.
#[derive(Debug, Clone)]
pub struct BridgeChannel {
    pub id: i64,
    pub account_id: i64,
    pub name: String,
    pub store_text: bool,
}

pub(crate) fn bridge_channel(conn: &Connection, token: &str) -> Result<Option<BridgeChannel>> {
    if !token.trim().starts_with(TOKEN_PREFIX) {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT id, account_id, name, store_text FROM prm_channels WHERE bridge_token_hash = ?1 AND kind = 'custom'",
            [token_hash(token)],
            |row| Ok(BridgeChannel { id: row.get(0)?, account_id: row.get(1)?, name: row.get(2)?, store_text: row.get(3)? }),
        )
        .optional()?)
}

/// The newest `sent_at` stored in the channel, for backfill.
pub(crate) fn since(conn: &Connection, channel: i64) -> Result<Option<String>> {
    let at: Option<i64> = conn.query_row(
        "SELECT max(m.sent_at) FROM prm_messages m JOIN prm_conversations v ON v.id = m.conversation_id
         WHERE v.channel_id = ?1",
        [channel],
        |row| row.get(0),
    )?;
    Ok(at.map(utc_date))
}

pub(crate) fn bridge_status(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    channel: &BridgeChannel,
    body: &Value,
) -> Result<()> {
    let bridge = text("bridge", body.get("bridge"), MAX_NAME_CHARS, false)?;
    let state = match body.get("state").and_then(Value::as_str) {
        Some(state @ ("ok" | "needsLogin" | "error")) => state,
        _ => return Err(bad("state", "must be ok, needsLogin or error")),
    };
    let detail = text("detail", body.get("detail"), 500, false)?;
    tx.execute(
        "UPDATE prm_channels SET bridge_name = ?1, bridge_status = ?2, bridge_detail = ?3, bridge_seen_at = ?4
         WHERE id = ?5",
        params![bridge, state, detail, crate::now(), channel.id],
    )?;
    log.record_for(tx, channel.account_id, CHANNEL_TYPE, channel.id, "updated")
}

fn seen(tx: &Transaction<'_>, channel: i64) -> Result<()> {
    tx.execute("UPDATE prm_channels SET bridge_seen_at = ?1 WHERE id = ?2", params![crate::now(), channel])?;
    Ok(())
}

/// `POST /handles`: names and phone numbers of handles, for the assignment suggestions.
pub(crate) fn bridge_handles(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    channel: &BridgeChannel,
    body: &Value,
) -> Result<Value> {
    let Some(list) = body.get("handles").and_then(Value::as_array) else {
        return Err(bad("handles", "must be an array"));
    };
    if list.len() > MAX_MESSAGES_PER_CALL {
        return Err(bad("handles", format!("at most {MAX_MESSAGES_PER_CALL} per call")));
    }
    seen(tx, channel.id)?;
    let (mut updated, mut rejected) = (0, Vec::new());
    let now = crate::now();
    for item in list {
        let result = (|| {
            let value =
                text("value", item.get("value"), MAX_REF_CHARS, false)?.ok_or_else(|| bad("value", "is required"))?;
            let name = text("displayName", item.get("displayName"), MAX_NAME_CHARS, false)?;
            let phone_text = text("phone", item.get("phone"), 40, false)?;
            let phone =
                phone_text.as_deref().map(|p| self::phone(p).ok_or_else(|| bad("phone", "is not a phone number")));
            let phone = phone.transpose()?;
            let id = handle_for(tx, log, channel, &value, now)?;
            tx.execute(
                "UPDATE prm_handles SET display_name = coalesce(?1, display_name), phone = coalesce(?2, phone)
                 WHERE id = ?3",
                params![name, phone, id],
            )?;
            log.record_for(tx, channel.account_id, HANDLE_TYPE, id, "updated")?;
            Ok::<_, StoreError>(())
        })();
        match result {
            Ok(()) => updated += 1,
            Err(err) => rejected.push(json!({ "value": item.get("value"), "reason": reason(&err) })),
        }
    }
    Ok(json!({ "updated": updated, "rejected": rejected }))
}

fn reason(err: &StoreError) -> String {
    match err {
        StoreError::Rule { code: "invalidProperties", message } => message.clone(),
        StoreError::Rule { code, .. } => (*code).to_owned(),
        other => other.to_string(),
    }
}

/// The handle of `value` in the channel, made unassigned if it is new.
fn handle_for(tx: &Transaction<'_>, log: &mut ChangeLog, channel: &BridgeChannel, value: &str, at: i64) -> Result<i64> {
    let norm = normalize_handle(value);
    if norm.is_empty() {
        return Err(bad("handle", "is required"));
    }
    if let Some(id) = tx
        .query_row(
            "SELECT id FROM prm_handles WHERE channel_id = ?1 AND value_norm = ?2",
            params![channel.id, norm],
            |row| row.get(0),
        )
        .optional()?
    {
        return Ok(id);
    }
    let count: i64 =
        tx.query_row("SELECT count(*) FROM prm_handles WHERE channel_id = ?1", [channel.id], |row| row.get(0))?;
    if count >= MAX_HANDLES_PER_CHANNEL {
        return Err(rule("tooManyHandles", format!("at most {MAX_HANDLES_PER_CHANNEL} handles per channel")));
    }
    tx.execute(
        "INSERT INTO prm_handles (account_id, channel_id, value, value_norm, first_seen, last_seen)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        params![channel.account_id, channel.id, value, norm, at],
    )?;
    let id = tx.last_insert_rowid();
    log.record_for(tx, channel.account_id, HANDLE_TYPE, id, "created")?;
    Ok(id)
}

// ---------------------------------------------------------------------------------------------
// Messages

/// One message as a bridge or an import sends it (§5.3), checked.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageIn {
    pub conversation_ref: String,
    pub external_id: String,
    pub handle: String,
    pub out: bool,
    pub sent_at: i64,
    pub text: Option<String>,
    pub attachments: Option<String>,
    pub call: bool,
    pub duration_seconds: Option<i64>,
    pub edited_at: Option<i64>,
    pub deleted: bool,
}

fn timestamp(property: &str, value: Option<&Value>) -> Result<Option<i64>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => DateTime::parse_from_rfc3339(text)
            .map(|at| Some(at.timestamp()))
            .map_err(|_| bad(property, "must be an RFC 3339 date-time")),
        Some(_) => Err(bad(property, "must be a date-time string")),
    }
}

fn required(property: &str, value: Option<&Value>) -> Result<String> {
    text(property, value, MAX_REF_CHARS, false)?.ok_or_else(|| bad(property, "is required"))
}

/// Checks one message of the Bridge API (§5.3). `now` bounds `sentAt` (at most a day ahead).
pub fn parse_message(value: &Value, now: i64) -> Result<MessageIn> {
    let Some(object) = value.as_object() else { return Err(bad("message", "must be an object")) };
    let call = match object.get("kind") {
        None | Some(Value::Null) => false,
        Some(Value::String(kind)) if kind == "message" => false,
        Some(Value::String(kind)) if kind == "call" => true,
        _ => return Err(bad("kind", "must be message or call")),
    };
    let out = match object.get("direction").and_then(Value::as_str) {
        Some("in") => false,
        Some("out") => true,
        _ => return Err(bad("direction", "must be in or out")),
    };
    let sent_at = timestamp("sentAt", object.get("sentAt"))?.ok_or_else(|| bad("sentAt", "is required"))?;
    if sent_at > now + 86_400 {
        return Err(rule("sentAtInFuture", "sentAt is more than a day ahead"));
    }
    let text = match object.get("text") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            if text.chars().count() > MAX_MESSAGE_CHARS {
                return Err(rule("textTooLong", format!("text has more than {MAX_MESSAGE_CHARS} characters")));
            }
            // Control characters other than line breaks and tabs have no business in a chat line.
            let clean: String =
                text.replace("\r\n", "\n").chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').collect();
            (!clean.trim().is_empty()).then_some(clean)
        }
        Some(_) => return Err(bad("text", "must be a string")),
    };
    if call && text.is_some() {
        return Err(bad("text", "a call has no text"));
    }
    let duration_seconds = match object.get("durationSeconds") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_i64() {
            Some(seconds) if call && (0..=7 * 86_400).contains(&seconds) => Some(seconds),
            _ => return Err(bad("durationSeconds", "only calls have one, in whole seconds")),
        },
    };
    let attachments = match object.get("attachments") {
        None | Some(Value::Null) => None,
        Some(Value::Array(list)) if list.len() <= MAX_ATTACHMENTS => {
            let mut clean = Vec::with_capacity(list.len());
            for item in list {
                let kind = super::text("attachments", item.get("kind"), 32, false)?.unwrap_or_else(|| "file".into());
                let name = super::text("attachments", item.get("name"), 255, false)?;
                let size = match item.get("size") {
                    None | Some(Value::Null) => None,
                    Some(size) => Some(size.as_u64().ok_or_else(|| bad("attachments", "size must be a number"))?),
                };
                clean.push(json!({ "kind": kind, "name": name, "size": size }));
            }
            (!clean.is_empty()).then(|| Value::Array(clean).to_string())
        }
        Some(_) => return Err(bad("attachments", format!("must be an array of at most {MAX_ATTACHMENTS}"))),
    };
    let deleted = match object.get("deleted") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(deleted)) => *deleted,
        Some(_) => return Err(bad("deleted", "must be true or false")),
    };
    Ok(MessageIn {
        conversation_ref: required("conversationRef", object.get("conversationRef"))?,
        external_id: required("externalId", object.get("externalId"))?,
        handle: required("handle", object.get("handle"))?,
        out,
        sent_at,
        text,
        attachments,
        call,
        duration_seconds,
        edited_at: timestamp("editedAt", object.get("editedAt"))?,
        deleted,
    })
}

/// What a batch of messages did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IngestResult {
    pub accepted: usize,
    pub duplicates: usize,
    pub rejected: Vec<(String, String)>,
}

impl IngestResult {
    pub fn to_json(&self) -> Value {
        let rejected: Vec<Value> =
            self.rejected.iter().map(|(id, why)| json!({ "externalId": id, "reason": why })).collect();
        json!({ "accepted": self.accepted, "duplicates": self.duplicates, "rejected": rejected })
    }
}

fn direction(out: bool) -> &'static str {
    if out { "out" } else { "in" }
}

/// Adds one to the signal of the card's day.
pub(crate) fn add_signal(
    tx: &Transaction<'_>,
    account_id: i64,
    card: i64,
    day: NaiveDate,
    channel: i64,
    dir: &str,
) -> Result<()> {
    tx.prepare_cached(
        "INSERT INTO prm_signals (account_id, resource_id, day, channel_id, direction) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT DO UPDATE SET count = count + 1",
    )?
    .execute(params![account_id, card, day.to_string(), channel, dir])?;
    Ok(())
}

/// Stores messages in a custom channel (§5.3, §5.4). `daily_limit`: bridges count against §13's
/// messages per day; an import of history does not.
pub(crate) fn ingest(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    channel: &BridgeChannel,
    messages: Vec<std::result::Result<MessageIn, (String, String)>>,
    daily_limit: bool,
) -> Result<IngestResult> {
    let account_id = channel.account_id;
    let now = crate::now();
    let tz = timezone(tx, account_id)?;
    let today = Utc::now().date_naive().to_string();
    let (day, day_count): (Option<String>, i64) =
        tx.query_row("SELECT day, day_count FROM prm_channels WHERE id = ?1", [channel.id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    let mut counted = if day.as_deref() == Some(today.as_str()) { day_count } else { 0 };
    let mut result = IngestResult::default();
    let mut cards = BTreeSet::new();
    for message in messages {
        let message = match message {
            Ok(message) => message,
            Err(rejected) => {
                result.rejected.push(rejected);
                continue;
            }
        };
        if daily_limit && counted >= MAX_MESSAGES_PER_DAY {
            result.rejected.push((message.external_id, "dailyLimit".into()));
            continue;
        }
        match ingest_one(tx, log, channel, message.clone()) {
            Ok(Stored::New(card)) => {
                result.accepted += 1;
                counted += 1;
                if let Some(card) = card {
                    let dir = direction(message.out);
                    add_signal(tx, account_id, card, day_of(message.sent_at, tz), channel.id, dir)?;
                    cards.insert(card);
                }
            }
            // Edits count too, or a bridge could rewrite text without end (security audit 0.60.0, B-4).
            Ok(Stored::Changed) => {
                result.accepted += 1;
                counted += 1;
            }
            Ok(Stored::Duplicate) => result.duplicates += 1,
            Err(err @ (StoreError::Rule { .. } | StoreError::Invalid(_))) => {
                result.rejected.push((message.external_id, reason(&err)));
            }
            Err(err) => return Err(err),
        }
    }
    tx.execute("UPDATE prm_channels SET day = ?1, day_count = ?2 WHERE id = ?3", params![today, counted, channel.id])?;
    let cards: Vec<i64> = cards.into_iter().collect();
    super::cards::refresh(tx, log, account_id, &cards, now, false)?;
    Ok(result)
}

enum Stored {
    /// A new message; the card of its handle, if assigned.
    New(Option<i64>),
    Changed,
    Duplicate,
}

fn ingest_one(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    channel: &BridgeChannel,
    message: MessageIn,
) -> Result<Stored> {
    let account_id = channel.account_id;
    // Checked before any handle is made, so a group message leaves nothing behind.
    let conversation: Option<(i64, i64, String)> = tx
        .prepare_cached(
            "SELECT v.id, v.handle_id, h.value_norm FROM prm_conversations v JOIN prm_handles h ON h.id = v.handle_id
             WHERE v.channel_id = ?1 AND v.conversation_ref = ?2",
        )?
        .query_row(params![channel.id, message.conversation_ref], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .optional()?;
    let (conversation, handle) = match conversation {
        Some((_, _, norm)) if norm != normalize_handle(&message.handle) => {
            return Err(rule("groupNotAllowed", "a conversation has exactly one other side"));
        }
        Some((id, handle, _)) => (id, handle),
        None => {
            let handle = handle_for(tx, log, channel, &message.handle, message.sent_at)?;
            tx.execute(
                "INSERT INTO prm_conversations (channel_id, conversation_ref, handle_id, last_at) VALUES (?1, ?2, ?3, ?4)",
                params![channel.id, message.conversation_ref, handle, message.sent_at],
            )?;
            (tx.last_insert_rowid(), handle)
        }
    };
    let text = if channel.store_text && !message.deleted { message.text.clone() } else { None };
    let existing: Option<(i64, Option<i64>, bool)> = tx
        .prepare_cached(
            "SELECT id, edited_at, deleted FROM prm_messages WHERE conversation_id = ?1 AND external_id = ?2",
        )?
        .query_row(params![conversation, message.external_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .optional()?;
    let stored = match existing {
        None => {
            tx.prepare_cached(
                "INSERT INTO prm_messages (conversation_id, external_id, kind, direction, sent_at, text, attachments,
                     duration_seconds, edited_at, deleted) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?
            .execute(params![
                conversation,
                message.external_id,
                if message.call { "call" } else { "message" },
                direction(message.out),
                message.sent_at,
                text,
                message.attachments,
                message.duration_seconds,
                message.edited_at,
                message.deleted
            ])?;
            let id = tx.last_insert_rowid();
            index_text(tx, id, text.as_deref())?;
            log.record_for(tx, account_id, MESSAGE_TYPE, id, "created")?;
            let card: Option<i64> =
                tx.query_row("SELECT resource_id FROM prm_handles WHERE id = ?1", [handle], |row| row.get(0))?;
            Stored::New(card)
        }
        Some((id, _, false)) if message.deleted => {
            tx.execute("UPDATE prm_messages SET text = NULL, attachments = NULL, deleted = 1 WHERE id = ?1", [id])?;
            index_text(tx, id, None)?;
            log.record_for(tx, account_id, MESSAGE_TYPE, id, "updated")?;
            Stored::Changed
        }
        Some((id, edited, false)) if message.edited_at.is_some_and(|at| edited.is_none_or(|old| at > old)) => {
            tx.execute(
                "UPDATE prm_messages SET text = ?1, attachments = ?2, edited_at = ?3 WHERE id = ?4",
                params![text, message.attachments, message.edited_at, id],
            )?;
            index_text(tx, id, text.as_deref())?;
            log.record_for(tx, account_id, MESSAGE_TYPE, id, "updated")?;
            Stored::Changed
        }
        Some(_) => Stored::Duplicate,
    };
    if matches!(stored, Stored::New(_)) {
        tx.prepare_cached(
            "UPDATE prm_handles SET last_seen = max(last_seen, ?1), first_seen = min(first_seen, ?1) WHERE id = ?2",
        )?
        .execute(params![message.sent_at, handle])?;
        tx.prepare_cached("UPDATE prm_conversations SET last_at = max(last_at, ?1) WHERE id = ?2")?
            .execute(params![message.sent_at, conversation])?;
    }
    Ok(stored)
}

fn index_text(tx: &Transaction<'_>, id: i64, text: Option<&str>) -> Result<()> {
    tx.prepare_cached("DELETE FROM prm_messages_fts WHERE rowid = ?1")?.execute([id])?;
    if let Some(text) = text {
        tx.prepare_cached("INSERT INTO prm_messages_fts (rowid, text) VALUES (?1, ?2)")?.execute(params![id, text])?;
    }
    Ok(())
}

const MESSAGE_COLUMNS: &str = "m.id, v.channel_id, m.conversation_id, v.handle_id, h.resource_id, m.kind, m.direction,
    m.sent_at, m.text, m.attachments, m.duration_seconds, m.edited_at, m.deleted";
const MESSAGE_FROM: &str = "prm_messages m JOIN prm_conversations v ON v.id = m.conversation_id
    JOIN prm_handles h ON h.id = v.handle_id";

fn message_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let attachments: Option<String> = row.get(9)?;
    let edited: Option<i64> = row.get(11)?;
    Ok(json!({
        "id": message_id(row.get(0)?),
        "channelId": channel_id(row.get(1)?),
        "conversationId": conversation_id(row.get(2)?),
        "handleId": handle_id(row.get(3)?),
        "contactId": row.get::<_, Option<i64>>(4)?.map(card_id),
        "kind": row.get::<_, String>(5)?,
        "direction": row.get::<_, String>(6)?,
        "sentAt": utc_date(row.get(7)?),
        "text": row.get::<_, Option<String>>(8)?,
        "attachments": attachments.and_then(|a| serde_json::from_str::<Value>(&a).ok()).unwrap_or_else(|| json!([])),
        "durationSeconds": row.get::<_, Option<i64>>(10)?,
        "editedAt": edited.map(utc_date),
        "deleted": row.get::<_, bool>(12)?,
    }))
}

pub(crate) fn messages(conn: &Connection, account_id: i64, ids: &[i64]) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {MESSAGE_COLUMNS} FROM {MESSAGE_FROM} JOIN prm_channels c ON c.id = v.channel_id
         WHERE c.account_id = ?1 AND m.id IN (SELECT value FROM json_each(?2))"
    ))?;
    let ids = serde_json::to_string(ids).unwrap_or_default();
    Ok(stmt.query_map(params![account_id, ids], message_json)?.collect::<rusqlite::Result<_>>()?)
}

/// The filter of `PrmMessage/query`, checked by the JMAP layer.
#[derive(Debug, Clone, Default)]
pub struct MessageFilter {
    pub contact: Option<i64>,
    pub channel: Option<i64>,
    pub conversation: Option<i64>,
    pub before: Option<i64>,
    pub after: Option<i64>,
    pub text: Option<String>,
}

pub(crate) fn query_messages(
    conn: &Connection,
    account_id: i64,
    filter: &MessageFilter,
    ascending: bool,
) -> Result<Vec<i64>> {
    let fts = filter.text.as_deref().and_then(|text| crate::query::fts_terms(text, None));
    if filter.text.is_some() && fts.is_none() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT m.id FROM {MESSAGE_FROM} JOIN prm_channels c ON c.id = v.channel_id
         WHERE c.account_id = ?1 AND (?2 IS NULL OR h.resource_id = ?2) AND (?3 IS NULL OR v.channel_id = ?3)
             AND (?4 IS NULL OR m.conversation_id = ?4) AND (?5 IS NULL OR m.sent_at < ?5)
             AND (?6 IS NULL OR m.sent_at >= ?6)
             AND (?7 IS NULL OR m.id IN (SELECT rowid FROM prm_messages_fts WHERE prm_messages_fts MATCH ?7))
         ORDER BY m.sent_at {order}, m.id {order}",
        order = if ascending { "ASC" } else { "DESC" }
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(
        params![account_id, filter.contact, filter.channel, filter.conversation, filter.before, filter.after, fts],
        |row| row.get(0),
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// ---------------------------------------------------------------------------------------------
// Handles

const HANDLE_COLUMNS: &str =
    "id, channel_id, value, value_norm, display_name, phone, resource_id, first_seen, last_seen, ignored";

struct HandleRow {
    id: i64,
    channel: i64,
    value: String,
    norm: String,
    name: Option<String>,
    phone: Option<String>,
    card: Option<i64>,
    first: i64,
    last: i64,
    ignored: bool,
}

fn handle_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HandleRow> {
    Ok(HandleRow {
        id: row.get(0)?,
        channel: row.get(1)?,
        value: row.get(2)?,
        norm: row.get(3)?,
        name: row.get(4)?,
        phone: row.get(5)?,
        card: row.get(6)?,
        first: row.get(7)?,
        last: row.get(8)?,
        ignored: row.get(9)?,
    })
}

/// A card as the assignment suggestions see it.
pub(crate) struct CardKeys {
    pub(crate) id: i64,
    pub(crate) names: Vec<String>,
    pub(crate) words: BTreeSet<String>,
    phones: Vec<String>,
    pub(crate) emails: Vec<String>,
}

pub(crate) fn cards_for_suggestions(conn: &Connection, account_id: i64) -> Result<Vec<CardKeys>> {
    use calcard::vcard::{VCard, VCardProperty, VCardValue};
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT r.id, r.content FROM dav_resources r JOIN dav_collections c ON c.id = r.collection_id
         WHERE {VISIBLE} AND c.kind = 'addressbook' AND r.component = 'VCARD' AND r.size <= ?2"
    ))?;
    let rows = stmt
        .query_map(params![account_id, MAX_CARD_BYTES], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
    let mut cards = Vec::new();
    for row in rows {
        let (id, content) = row?;
        let Ok(card) = VCard::parse(content) else { continue };
        let text = |value: &VCardValue| match value {
            VCardValue::Text(text) => text.clone(),
            VCardValue::Component(parts) => parts.join(" "),
            _ => String::new(),
        };
        let mut names = vec![crate::birthday_import::fold(&crate::birthdays::card_name(&card))];
        let (mut phones, mut emails) = (Vec::new(), Vec::new());
        for entry in &card.entries {
            match entry.name {
                VCardProperty::Nickname => {
                    names.extend(entry.values.iter().map(|v| crate::birthday_import::fold(&text(v))))
                }
                VCardProperty::Tel => phones.extend(entry.values.iter().filter_map(|v| phone(&text(v)))),
                VCardProperty::Email => emails.extend(entry.values.iter().map(|v| text(v).trim().to_lowercase())),
                _ => {}
            }
        }
        names.retain(|name| !name.is_empty());
        let words = names.iter().flat_map(|name| name.split_whitespace().map(str::to_owned)).collect();
        cards.push(CardKeys { id, names, words, phones, emails });
    }
    Ok(cards)
}

/// §6.1: the cards a handle may belong to, best first.
fn suggest(conn: &Connection, account_id: i64, handle: &HandleRow, cards: &[CardKeys]) -> Result<Vec<String>> {
    let mut found: Vec<i64> = Vec::new();
    let mut add = |id: i64| {
        if !found.contains(&id) {
            found.push(id);
        }
    };
    let phone = handle.phone.clone().or_else(|| self::phone(&handle.norm));
    if let Some(phone) = &phone {
        cards.iter().filter(|c| c.phones.iter().any(|p| same_phone(p, phone))).for_each(|c| add(c.id));
    }
    if handle.norm.contains('@') {
        cards.iter().filter(|c| c.emails.contains(&handle.norm)).for_each(|c| add(c.id));
    }
    let name = crate::birthday_import::fold(handle.name.as_deref().unwrap_or(&handle.value));
    let words: Vec<&str> = name.split_whitespace().collect();
    if !words.is_empty() {
        cards.iter().filter(|c| c.names.contains(&name)).for_each(|c| add(c.id));
        cards.iter().filter(|c| words.iter().all(|w| c.words.contains(*w))).for_each(|c| add(c.id));
        if words.len() > 1 {
            cards
                .iter()
                .filter(|c| words.iter().filter(|w| c.words.contains(**w)).count() >= 2)
                .for_each(|c| add(c.id));
        }
    }
    if let Some(name) = &handle.name {
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT resource_id FROM prm_handles WHERE account_id = ?1 AND channel_id <> ?2
             AND resource_id IS NOT NULL AND display_name = ?3",
        )?;
        let chosen: Vec<i64> = stmt
            .query_map(params![account_id, handle.channel, name], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in chosen {
            if visible_card(conn, account_id, id)? {
                add(id);
            }
        }
    }
    Ok(found.into_iter().take(MAX_SUGGESTIONS).map(card_id).collect())
}

pub(crate) fn handles(conn: &Connection, account_id: i64, ids: Option<&[i64]>) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {HANDLE_COLUMNS} FROM prm_handles WHERE account_id = ?1
             AND (?2 IS NULL OR id IN (SELECT value FROM json_each(?2))) ORDER BY id"
    ))?;
    let ids = ids.map(|ids| serde_json::to_string(ids).unwrap_or_default());
    let rows: Vec<HandleRow> =
        stmt.query_map(params![account_id, ids], handle_row)?.collect::<rusqlite::Result<_>>()?;
    let mut cards = None;
    let mut list = Vec::with_capacity(rows.len());
    for handle in rows {
        let suggested = if handle.card.is_none() && !handle.ignored {
            let cards = match &cards {
                Some(cards) => cards,
                None => cards.insert(cards_for_suggestions(conn, account_id)?),
            };
            suggest(conn, account_id, &handle, cards)?
        } else {
            Vec::new()
        };
        list.push(json!({
            "id": handle_id(handle.id),
            "channelId": channel_id(handle.channel),
            "value": handle.value,
            "displayName": handle.name,
            "phone": handle.phone,
            "contactId": handle.card.map(card_id),
            "firstSeen": utc_date(handle.first),
            "lastSeen": utc_date(handle.last),
            "ignored": handle.ignored,
            "suggestedContactIds": suggested,
        }));
    }
    Ok(list)
}

/// The filter of `PrmHandle/query`.
#[derive(Debug, Clone, Default)]
pub struct HandleFilter {
    pub channel: Option<i64>,
    pub contact: Option<i64>,
    pub unassigned: Option<bool>,
    pub ignored: Option<bool>,
}

pub(crate) fn query_handles(conn: &Connection, account_id: i64, filter: &HandleFilter) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM prm_handles WHERE account_id = ?1 AND (?2 IS NULL OR channel_id = ?2)
             AND (?3 IS NULL OR resource_id = ?3) AND (?4 IS NULL OR (resource_id IS NULL) = ?4)
             AND (?5 IS NULL OR ignored = ?5)
         ORDER BY last_seen DESC, id DESC",
    )?;
    let rows = stmt
        .query_map(params![account_id, filter.channel, filter.contact, filter.unassigned, filter.ignored], |row| {
            row.get(0)
        })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Rebuilds the signals of a card in a channel from its messages there (after an assignment
/// changed).
fn rebuild_signals(tx: &Transaction<'_>, account_id: i64, card: i64, channel: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM prm_signals WHERE account_id = ?1 AND resource_id = ?2 AND channel_id = ?3",
        [account_id, card, channel],
    )?;
    let tz = timezone(tx, account_id)?;
    let mut stmt = tx.prepare_cached(
        "SELECT m.sent_at, m.direction FROM prm_messages m JOIN prm_conversations v ON v.id = m.conversation_id
         JOIN prm_handles h ON h.id = v.handle_id WHERE h.resource_id = ?1 AND v.channel_id = ?2 AND h.account_id = ?3",
    )?;
    let mut days: BTreeMap<(NaiveDate, String), i64> = BTreeMap::new();
    for row in
        stmt.query_map([card, channel, account_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?
    {
        let (at, dir) = row?;
        *days.entry((day_of(at, tz), dir)).or_default() += 1;
    }
    drop(stmt);
    for ((day, dir), count) in days {
        tx.execute(
            "INSERT INTO prm_signals (account_id, resource_id, day, channel_id, direction, count) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![account_id, card, day.to_string(), channel, dir, count],
        )?;
    }
    Ok(())
}

/// `PrmHandle/set` update: only `contactId` and `ignored`.
pub(crate) fn update_handle(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    id: i64,
    patch: &Map<String, Value>,
) -> Result<Value> {
    check_keys(patch, &["contactId", "ignored"])?;
    let (channel, old): (i64, Option<i64>) = tx
        .query_row(
            "SELECT channel_id, resource_id FROM prm_handles WHERE id = ?1 AND account_id = ?2",
            [id, account_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(handle_id(id)))?;
    if let Some(ignored) = patch.get("ignored") {
        let Value::Bool(ignored) = ignored else { return Err(bad("ignored", "must be true or false")) };
        tx.execute("UPDATE prm_handles SET ignored = ?1 WHERE id = ?2", params![ignored, id])?;
    }
    if let Some(contact) = patch.get("contactId") {
        let new = match contact {
            Value::Null => None,
            Value::String(text) => {
                let card = super::parse_id('k', text).ok_or_else(|| bad("contactId", "is not a card id"))?;
                if !visible_card(tx, account_id, card)? {
                    return Err(bad("contactId", "no such card"));
                }
                Some(card)
            }
            _ => return Err(bad("contactId", "must be a card id or null")),
        };
        if new != old {
            tx.execute("UPDATE prm_handles SET resource_id = ?1, ignored = 0 WHERE id = ?2", params![new, id])?;
            let touched: Vec<i64> = old.into_iter().chain(new).collect();
            for &card in &touched {
                rebuild_signals(tx, account_id, card, channel)?;
            }
            super::cards::refresh(tx, log, account_id, &touched, crate::now(), false)?;
        }
    }
    log.record_for(tx, account_id, HANDLE_TYPE, id, "updated")?;
    Ok(handles(tx, account_id, Some(&[id]))?.pop().unwrap_or(Value::Null))
}

/// Before cards are deleted: their handles go back to the assignment list (the foreign key
/// clears `resource_id`), so clients hear of them.
pub(crate) fn cards_gone(tx: &Transaction<'_>, log: &mut ChangeLog, resource_ids: &[i64]) -> Result<()> {
    for &card in resource_ids {
        let mut stmt = tx.prepare_cached("SELECT id, account_id FROM prm_handles WHERE resource_id = ?1")?;
        let handles: Vec<(i64, i64)> =
            stmt.query_map([card], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for (handle, account_id) in handles {
            log.record_for(tx, account_id, HANDLE_TYPE, handle, "updated")?;
        }
        let mut stmt = tx.prepare_cached(
            "SELECT id, account_id, 'PrmSuggestion' FROM prm_suggestions WHERE resource_id = ?1 AND state <> 'expired'
             UNION ALL SELECT id, account_id, 'PrmPhotoPerson' FROM prm_photo_people WHERE resource_id = ?1",
        )?;
        let others: Vec<(i64, i64, String)> = stmt
            .query_map([card], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for (id, account_id, kind) in others {
            // Suggestions go with the card; photo people go back to the unassigned list.
            let change = if kind == "PrmSuggestion" { "destroyed" } else { "updated" };
            log.record_for(tx, account_id, &kind, id, change)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Signals, check-ins and calls

/// `PrmSignal/query`: a card's signals, newest day first.
pub(crate) fn signals(
    conn: &Connection,
    account_id: i64,
    card: i64,
    after: Option<NaiveDate>,
    before: Option<NaiveDate>,
    limit: usize,
) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare_cached(
        "SELECT day, channel_id, direction, count FROM prm_signals WHERE account_id = ?1 AND resource_id = ?2
             AND (?3 IS NULL OR day >= ?3) AND (?4 IS NULL OR day < ?4)
         ORDER BY day DESC, channel_id, direction LIMIT ?5",
    )?;
    let rows = stmt.query_map(
        params![account_id, card, after.map(|d| d.to_string()), before.map(|d| d.to_string()), limit as i64],
        |row| {
            Ok(json!({
                "contactId": card_id(card),
                "day": row.get::<_, String>(0)?,
                "channelId": channel_id(row.get(1)?),
                "direction": row.get::<_, String>(2)?,
                "count": row.get::<_, i64>(3)?,
            }))
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `Prm/checkIn`: a signal for the cards on `date` (today by default) in the `manual` channel
/// or the one given.
pub(crate) fn check_in(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    cards: &[i64],
    channel: Option<i64>,
    date: Option<&str>,
) -> Result<String> {
    if cards.is_empty() || cards.len() > MAX_CHECK_IN_CONTACTS {
        return Err(bad("contactIds", format!("1 to {MAX_CHECK_IN_CONTACTS} cards")));
    }
    let now = crate::now();
    let today = day_of(now, timezone(tx, account_id)?);
    let day = match date {
        None => today,
        Some(text) => parse_date(text).filter(|d| *d <= today).ok_or_else(|| bad("date", "a day up to today"))?,
    };
    let channel = match channel {
        None => builtin_channel(tx, account_id, "manual")?,
        Some(id) => {
            let mine: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM prm_channels WHERE id = ?1 AND account_id = ?2)",
                [id, account_id],
                |row| row.get(0),
            )?;
            if !mine {
                return Err(bad("channelId", "no such channel"));
            }
            id
        }
    };
    for &card in cards {
        if !visible_card(tx, account_id, card)? {
            return Err(bad("contactIds", format!("no such card {}", card_id(card))));
        }
        add_signal(tx, account_id, card, day, channel, "out")?;
    }
    super::cards::refresh(tx, log, account_id, cards, now, false)?;
    Ok(day.to_string())
}

/// `Prm/callLog`: the Android call log (§7). Calls whose number belongs to a card (its phone,
/// or an assigned handle) become signals in the built-in `call` channel; the rest is dropped.
pub(crate) fn call_log(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, calls: &[Value]) -> Result<Value> {
    if calls.len() > MAX_CALLS_PER_UPLOAD {
        return Err(bad("calls", format!("at most {MAX_CALLS_PER_UPLOAD} per upload")));
    }
    let channel = builtin_channel(tx, account_id, "call")?;
    let tz = timezone(tx, account_id)?;
    let now = crate::now();
    let cards = cards_for_suggestions(tx, account_id)?;
    let mut by_handle = tx.prepare_cached(
        "SELECT DISTINCT resource_id FROM prm_handles WHERE account_id = ?1 AND value_norm = ?2 AND resource_id IS NOT NULL",
    )?;
    let (mut matched, mut unmatched) = (0, 0);
    let mut touched = BTreeSet::new();
    for call in calls {
        let number = call
            .get("number")
            .and_then(Value::as_str)
            .and_then(phone)
            .ok_or_else(|| bad("number", "is not a phone number"))?;
        let dir = match call.get("direction").and_then(Value::as_str) {
            Some(dir @ ("in" | "out")) => dir,
            _ => return Err(bad("direction", "must be in or out")),
        };
        let at = timestamp("startedAt", call.get("startedAt"))?.ok_or_else(|| bad("startedAt", "is required"))?;
        if at > now + 86_400 {
            return Err(bad("startedAt", "is in the future"));
        }
        let mut owners: BTreeSet<i64> =
            cards.iter().filter(|c| c.phones.iter().any(|p| same_phone(p, &number))).map(|c| c.id).collect();
        for card in by_handle.query_map(params![account_id, number], |row| row.get::<_, i64>(0))? {
            owners.insert(card?);
        }
        if owners.is_empty() {
            unmatched += 1;
            continue;
        }
        matched += 1;
        for card in owners {
            add_signal(tx, account_id, card, day_of(at, tz), channel, dir)?;
            touched.insert(card);
        }
    }
    drop(by_handle);
    let touched: Vec<i64> = touched.into_iter().collect();
    super::cards::refresh(tx, log, account_id, &touched, now, false)?;
    Ok(json!({ "matched": matched, "unmatched": unmatched }))
}

/// The newest signal of a card up to `today`: day and channel.
pub(crate) fn last_signal(
    conn: &Connection,
    account_id: i64,
    card: i64,
    today: NaiveDate,
) -> Result<Option<(NaiveDate, i64)>> {
    let row: Option<(String, i64)> = conn
        .prepare_cached(
            "SELECT day, channel_id FROM prm_signals WHERE account_id = ?1 AND resource_id = ?2 AND day <= ?3
             ORDER BY day DESC LIMIT 1",
        )?
        .query_row(params![account_id, card, today.to_string()], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    Ok(row.and_then(|(day, channel)| parse_date(&day).map(|day| (day, channel))))
}

// ---------------------------------------------------------------------------------------------
// Chat export import (§6.2)

/// One line-format chat export, parsed: who wrote what when. Pure, for tests on fake data.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedLine {
    pub at: chrono::NaiveDateTime,
    pub name: String,
    pub text: String,
}

/// `lines-v1`: `[date, time] name: text` (or `date, time - name: text`), lines without such a
/// head continue the message before. Dates `d.m.y`, `m/d/y` (`d/m/y` when the first part is
/// over 12) or `y-m-d`; times `H:M[:S]` with an optional AM/PM.
pub fn parse_lines_v1(text: &str) -> Result<Vec<ParsedLine>> {
    let mut out: Vec<ParsedLine> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if n >= MAX_IMPORT_LINES {
            return Err(rule("tooLarge", format!("at most {MAX_IMPORT_LINES} lines")));
        }
        let line: String = line
            .chars()
            .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{feff}' | '\u{202a}' | '\u{202c}'))
            .collect();
        match head(&line) {
            Some((at, name, text)) => out.push(ParsedLine { at, name: name.trim().to_owned(), text: text.to_owned() }),
            None => {
                if let Some(last) = out.last_mut() {
                    last.text.push('\n');
                    last.text.push_str(&line);
                }
            }
        }
    }
    Ok(out)
}

fn head(line: &str) -> Option<(chrono::NaiveDateTime, &str, &str)> {
    let (stamp, rest) = if let Some(rest) = line.strip_prefix('[') {
        let (stamp, rest) = rest.split_once(']')?;
        (stamp, rest.strip_prefix(' ')?)
    } else {
        let (stamp, rest) = line.split_once(" - ")?;
        (stamp, rest)
    };
    let (date, time) = stamp.split_once(", ").or_else(|| stamp.split_once(' '))?;
    let at = parse_date_part(date.trim())?.and_time(parse_time_part(time.trim())?);
    let (name, text) = rest.split_once(": ")?;
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return None;
    }
    Some((at, name, text))
}

fn parse_date_part(text: &str) -> Option<NaiveDate> {
    let year = |y: i32| if y < 100 { 2000 + y } else { y };
    if let Some(date) = parse_date(text) {
        return Some(date);
    }
    let (sep, day_first) = if text.contains('.') {
        ('.', true)
    } else if text.contains('/') {
        ('/', false)
    } else {
        return None;
    };
    let parts: Vec<i32> = text.split(sep).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let [a, b, y] = parts[..] else { return None };
    let (day, month) = if day_first || a > 12 { (a, b) } else { (b, a) };
    NaiveDate::from_ymd_opt(year(y), u32::try_from(month).ok()?, u32::try_from(day).ok()?)
}

fn parse_time_part(text: &str) -> Option<chrono::NaiveTime> {
    let text = text.replace('\u{202f}', " ");
    let (clock, half) = match text.rsplit_once(' ') {
        Some((clock, half)) if half.eq_ignore_ascii_case("am") || half.eq_ignore_ascii_case("pm") => {
            (clock.to_owned(), Some(half.eq_ignore_ascii_case("pm")))
        }
        _ => (text.clone(), None),
    };
    let parts: Vec<u32> = clock.split(':').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let (mut h, m, s) = match parts[..] {
        [h, m] => (h, m, 0),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    match half {
        Some(pm) if (1..=12).contains(&h) => h = h % 12 + if pm { 12 } else { 0 },
        Some(_) => return None,
        None => {}
    }
    chrono::NaiveTime::from_hms_opt(h, m, s)
}

/// Turns parsed lines into messages for `channel`. `own` is the person's own name in the export;
/// any line by a third name makes it a group export, refused.
pub fn import_messages(lines: &[ParsedLine], own: &str, tz: chrono_tz::Tz) -> Result<Vec<MessageIn>> {
    use chrono::TimeZone;
    let other: BTreeSet<&str> = lines.iter().map(|l| l.name.as_str()).filter(|n| *n != own).collect();
    let other = match other.len() {
        0 => return Ok(Vec::new()),
        1 => other.into_iter().next().unwrap_or_default().to_owned(),
        _ => return Err(rule("groupNotAllowed", "the export has more than one other person")),
    };
    let reference = format!("import:{}", other.to_lowercase());
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let at = tz
            .from_local_datetime(&line.at)
            .earliest()
            .map_or_else(|| line.at.and_utc().timestamp(), |at| at.timestamp());
        let out_dir = line.name == own;
        // As from a bridge: no control characters other than line breaks and tabs.
        let text: String =
            line.text.chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').take(MAX_MESSAGE_CHARS).collect();
        let key = hex::encode(&Sha256::digest(format!("{at}|{out_dir}|{text}").as_bytes())[..12]);
        let n = seen.entry(key.clone()).or_default();
        *n += 1;
        out.push(MessageIn {
            conversation_ref: reference.clone(),
            external_id: format!("{key}-{n}"),
            handle: other.clone(),
            out: out_dir,
            sent_at: at,
            text: (!text.trim().is_empty()).then_some(text),
            attachments: None,
            call: false,
            duration_seconds: None,
            edited_at: None,
            deleted: false,
        });
    }
    Ok(out)
}

/// The names of an export, most lines first.
pub fn import_names(lines: &[ParsedLine]) -> Vec<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for line in lines {
        *counts.entry(&line.name).or_default() += 1;
    }
    let mut names: Vec<(&str, usize)> = counts.into_iter().collect();
    names.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    names.into_iter().map(|(name, _)| name.to_owned()).collect()
}

/// The custom channel `id` of the account, as a bridge would write into it.
pub(crate) fn own_channel(conn: &Connection, account_id: i64, id: i64) -> Result<BridgeChannel> {
    conn.query_row(
        "SELECT id, account_id, name, store_text, kind FROM prm_channels WHERE id = ?1 AND account_id = ?2",
        [id, account_id],
        |row| {
            Ok((
                BridgeChannel { id: row.get(0)?, account_id: row.get(1)?, name: row.get(2)?, store_text: row.get(3)? },
                row.get::<_, String>(4)?,
            ))
        },
    )
    .optional()?
    .ok_or_else(|| bad("channelId", "no such channel"))
    .and_then(
        |(channel, kind)| {
            if kind == "custom" { Ok(channel) } else { Err(bad("channelId", "must be a custom channel")) }
        },
    )
}

// ---------------------------------------------------------------------------------------------
// The store's API

impl crate::Store {
    /// Whether the account switched PRM on (§11.1; off by default).
    pub async fn prm_enabled(&self, account_id: i64) -> Result<bool> {
        self.read(move |conn| enabled(conn, account_id)).await
    }

    /// PrmChannel objects, the built-in ones made on first use; all with `ids` `None`.
    pub async fn prm_channels(&self, account_id: i64, ids: Option<Vec<i64>>) -> Result<Vec<Value>> {
        if self.read(move |conn| builtins_missing(conn, account_id)).await? {
            self.prm_write(account_id, move |tx, _| ensure_builtins(tx, account_id)).await?;
        }
        self.read(move |conn| channels(conn, account_id, ids.as_deref())).await
    }

    pub async fn prm_create_channel(&self, account_id: i64, object: Map<String, Value>) -> Result<Value> {
        self.prm_write(account_id, move |tx, log| create_channel(tx, log, account_id, &object)).await
    }

    pub async fn prm_update_channel(&self, account_id: i64, id: i64, patch: Map<String, Value>) -> Result<Value> {
        self.prm_write(account_id, move |tx, log| update_channel(tx, log, account_id, id, &patch)).await
    }

    pub async fn prm_destroy_channel(&self, account_id: i64, id: i64) -> Result<()> {
        self.prm_write(account_id, move |tx, log| destroy_channel(tx, log, account_id, id)).await
    }

    /// PrmHandle objects with their assignment suggestions (§6.1).
    pub async fn prm_handles(&self, account_id: i64, ids: Option<Vec<i64>>) -> Result<Vec<Value>> {
        self.read(move |conn| handles(conn, account_id, ids.as_deref())).await
    }

    pub async fn prm_query_handles(&self, account_id: i64, filter: HandleFilter) -> Result<Vec<i64>> {
        self.read(move |conn| query_handles(conn, account_id, &filter)).await
    }

    pub async fn prm_update_handle(&self, account_id: i64, id: i64, patch: Map<String, Value>) -> Result<Value> {
        self.prm_write(account_id, move |tx, log| update_handle(tx, log, account_id, id, &patch)).await
    }

    pub async fn prm_messages(&self, account_id: i64, ids: Vec<i64>) -> Result<Vec<Value>> {
        self.read(move |conn| messages(conn, account_id, &ids)).await
    }

    pub async fn prm_query_messages(
        &self,
        account_id: i64,
        filter: MessageFilter,
        ascending: bool,
    ) -> Result<Vec<i64>> {
        self.read(move |conn| query_messages(conn, account_id, &filter, ascending)).await
    }

    pub async fn prm_signals(
        &self,
        account_id: i64,
        card: i64,
        after: Option<NaiveDate>,
        before: Option<NaiveDate>,
        limit: usize,
    ) -> Result<Vec<Value>> {
        self.read(move |conn| signals(conn, account_id, card, after, before, limit)).await
    }

    /// `Prm/checkIn`; the day it was written for.
    pub async fn prm_check_in(
        &self,
        account_id: i64,
        cards: Vec<i64>,
        channel: Option<i64>,
        date: Option<String>,
    ) -> Result<String> {
        self.prm_write(account_id, move |tx, log| check_in(tx, log, account_id, &cards, channel, date.as_deref())).await
    }

    pub async fn prm_call_log(&self, account_id: i64, calls: Vec<Value>) -> Result<Value> {
        self.prm_write(account_id, move |tx, log| call_log(tx, log, account_id, &calls)).await
    }

    /// The account's time zone, for parsing exports in local time.
    pub async fn prm_timezone(&self, account_id: i64) -> Result<chrono_tz::Tz> {
        self.read(move |conn| timezone(conn, account_id)).await
    }

    /// `Prm/importChat`: parsed messages into one of the account's custom channels.
    /// Stored in writes of [`IMPORT_BATCH`] messages, so a long export does not hold the database
    /// for everyone else (security audit 0.60.0, I-1). Stopped half way, the next import finds the
    /// stored part as duplicates.
    pub async fn prm_import(&self, account_id: i64, channel: i64, messages: Vec<MessageIn>) -> Result<IngestResult> {
        let mut total = IngestResult::default();
        let mut messages = messages.into_iter().peekable();
        // At least one write, so an empty import still checks the channel.
        loop {
            let batch: Vec<_> = messages.by_ref().take(IMPORT_BATCH).map(Ok).collect();
            let done = self
                .prm_write(account_id, move |tx, log| {
                    let channel = own_channel(tx, account_id, channel)?;
                    ingest(tx, log, &channel, batch, false)
                })
                .await?;
            total.accepted += done.accepted;
            total.duplicates += done.duplicates;
            total.rejected.extend(done.rejected);
            if messages.peek().is_none() {
                return Ok(total);
            }
        }
    }

    /// The channel of a bridge token, if any.
    pub async fn prm_bridge_channel(&self, token: String) -> Result<Option<BridgeChannel>> {
        self.read(move |conn| bridge_channel(conn, &token)).await
    }

    /// `GET /api/bridge/v1/config`.
    pub async fn prm_bridge_config(&self, channel: BridgeChannel) -> Result<Value> {
        let id = channel.id;
        let since = self.read(move |conn| since(conn, id)).await?;
        Ok(
            json!({ "channelId": channel_id(id), "name": channel.name, "storeText": channel.store_text, "since": since }),
        )
    }

    pub async fn prm_bridge_status(&self, channel: BridgeChannel, body: Value) -> Result<()> {
        self.prm_write(channel.account_id, move |tx, log| bridge_status(tx, log, &channel, &body)).await
    }

    pub async fn prm_bridge_handles(&self, channel: BridgeChannel, body: Value) -> Result<Value> {
        self.prm_write(channel.account_id, move |tx, log| bridge_handles(tx, log, &channel, &body)).await
    }

    /// `POST /api/bridge/v1/messages`: each message checked on its own, then stored in one write.
    pub async fn prm_bridge_messages(&self, channel: BridgeChannel, body: Value) -> Result<IngestResult> {
        let Some(list) = body.get("messages").and_then(Value::as_array) else {
            return Err(bad("messages", "must be an array"));
        };
        if list.len() > MAX_MESSAGES_PER_CALL {
            return Err(bad("messages", format!("at most {MAX_MESSAGES_PER_CALL} per call")));
        }
        let now = crate::now();
        let parsed: Vec<_> = list
            .iter()
            .map(|item| {
                parse_message(item, now).map_err(|err| {
                    let id = item.get("externalId").and_then(Value::as_str).unwrap_or_default();
                    (id.chars().take(MAX_REF_CHARS).collect(), reason(&err))
                })
            })
            .collect();
        self.prm_write(channel.account_id, move |tx, log| {
            seen(tx, channel.id)?;
            ingest(tx, log, &channel, parsed, true)
        })
        .await
    }
}

/// The PRM switch of an account.
pub(crate) fn enabled(conn: &Connection, account_id: i64) -> Result<bool> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM user_settings WHERE account_id = ?1 AND key = ?2",
            params![account_id, super::presets::ENABLED_KEY],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.as_deref() == Some("true"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_normalize() {
        assert_eq!(normalize_handle(" Nyu_42 "), "nyu_42");
        assert_eq!(normalize_handle("+49 170 1234567"), "+491701234567");
        assert_eq!(normalize_handle("0049 (170) 1234567"), "+491701234567");
        assert_eq!(normalize_handle("0170 1234567"), "01701234567");
        assert_eq!(normalize_handle("12+34"), "12+34");
        assert!(same_phone("01701234567", "+491701234567"));
        assert!(!same_phone("01701234567", "+491701234568"));
    }

    #[test]
    fn messages_are_checked() {
        let now = 1_800_000_000;
        let ok = json!({ "conversationRef": "c1", "externalId": "e1", "handle": "nyu", "direction": "in",
            "sentAt": "2026-12-14T22:10:00Z", "text": "Hallo\r\nda\u{7}" });
        let message = parse_message(&ok, now).unwrap();
        assert_eq!(message.text.as_deref(), Some("Hallo\nda"));
        assert!(!message.call);
        let call = json!({ "conversationRef": "c1", "externalId": "e2", "handle": "nyu", "direction": "out",
            "sentAt": "2026-12-14T22:10:00Z", "kind": "call", "durationSeconds": 60 });
        assert!(parse_message(&call, now).unwrap().call);
        for (key, value) in [
            ("direction", json!("both")),
            ("sentAt", json!("gestern")),
            ("kind", json!("group")),
            ("text", json!("x".repeat(MAX_MESSAGE_CHARS + 1))),
            ("durationSeconds", json!(5)),
            ("conversationRef", json!("")),
            ("attachments", json!("x")),
        ] {
            let mut wrong = ok.clone();
            wrong[key] = value;
            assert!(parse_message(&wrong, now).is_err(), "{key}");
        }
        let mut future = ok.clone();
        future["sentAt"] = json!("2030-01-01T00:00:00Z");
        assert!(parse_message(&future, now).is_err());
    }

    #[test]
    fn line_exports_parse() {
        let text = "\u{200e}[14.12.26, 22:10:05] Nyu: Schick mir die mal\nbitte\n\
                    [14.12.26, 22:11:00] Mini: Mach ich\n\
                    12/15/26, 9:05 PM - Nyu: Danke!\n\
                    Kopfzeile ohne Namen\n";
        let lines = parse_lines_v1(text).unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "Schick mir die mal\nbitte");
        assert_eq!(lines[2].at.to_string(), "2026-12-15 21:05:00");
        assert_eq!(lines[2].text, "Danke!\nKopfzeile ohne Namen");
        assert_eq!(import_names(&lines), ["Nyu", "Mini"]);
        let messages = import_messages(&lines, "Mini", chrono_tz::Tz::UTC).unwrap();
        assert_eq!(messages.iter().filter(|m| m.out).count(), 1);
        assert!(messages.iter().all(|m| m.handle == "Nyu" && m.conversation_ref == "import:nyu"));
        let group = [lines.clone(), vec![ParsedLine { name: "Leni".into(), ..lines[0].clone() }]].concat();
        assert!(import_messages(&group, "Mini", chrono_tz::Tz::UTC).is_err());
        // The same export twice gives the same ids.
        assert_eq!(messages, import_messages(&lines, "Mini", chrono_tz::Tz::UTC).unwrap());
        // Control characters go, as from a bridge.
        let bell = parse_lines_v1("[14.12.26, 22:10:05] Nyu: a\u{7}b\tc").unwrap();
        let bell = import_messages(&bell, "Mini", chrono_tz::Tz::UTC).unwrap();
        assert_eq!(bell[0].text.as_deref(), Some("ab\tc"));
    }
}

#[cfg(test)]
mod migration_tests {
    /// The switch in migration 0117: accounts that use PRM keep it, the others start with it off.
    #[tokio::test]
    async fn prm_users_keep_prm_on() {
        let (store, _dir) = crate::test_support::store().await;
        store.create_domain("example.org").await.unwrap();
        let mut ids = Vec::new();
        for address in ["mini@example.org", "nyu@example.org"] {
            let new = crate::NewAccount {
                address: address.into(),
                display_name: String::new(),
                password: None,
                role: crate::Role::User,
                quota_bytes: 0,
                protocols: None,
            };
            ids.push(store.create_account(new).await.unwrap().id);
        }
        let (mini, nyu) = (ids[0], ids[1]);
        let sql = include_str!("../migrations/0117_prm_channels.sql");
        let switch = &sql[sql.find("-- PRM is off by default").unwrap()..];
        let switch = switch.to_owned();
        store
            .write(move |tx| {
                tx.execute(
                    "INSERT INTO prm_entries (account_id, kind, data, created_at, updated_at) VALUES (?1, 'note', '{}', 0, 0)",
                    [mini],
                )?;
                tx.execute_batch(&switch)?;
                Ok(())
            })
            .await
            .unwrap();
        assert!(store.prm_enabled(mini).await.unwrap());
        assert!(!store.prm_enabled(nyu).await.unwrap());
    }

    /// A long import is stored in several writes and adds up (security audit 0.60.0, I-1).
    #[tokio::test]
    async fn long_imports_go_in_batches() {
        let (store, _dir) = crate::test_support::store().await;
        store.create_domain("example.org").await.unwrap();
        let new = crate::NewAccount {
            address: "mini@example.org".into(),
            display_name: String::new(),
            password: None,
            role: crate::Role::User,
            quota_bytes: 0,
            protocols: None,
        };
        let mini = store.create_account(new).await.unwrap().id;
        let object = serde_json::json!({ "name": "Chat" }).as_object().cloned().unwrap();
        let channel = store.prm_create_channel(mini, object).await.unwrap();
        let channel = super::parse_prefixed("pc", channel["id"].as_str().unwrap()).unwrap();
        let messages: Vec<super::MessageIn> = (0..super::IMPORT_BATCH + 1)
            .map(|n| super::MessageIn {
                conversation_ref: "import:nyu".into(),
                external_id: format!("m{n}"),
                handle: "Nyu".into(),
                out: false,
                sent_at: 1_765_000_000 + n as i64,
                text: Some(format!("Zeile {n}")),
                attachments: None,
                call: false,
                duration_seconds: None,
                edited_at: None,
                deleted: false,
            })
            .collect();
        let done = store.prm_import(mini, channel, messages.clone()).await.unwrap();
        assert_eq!((done.accepted, done.duplicates), (super::IMPORT_BATCH + 1, 0));
        let again = store.prm_import(mini, channel, messages).await.unwrap();
        assert_eq!((again.accepted, again.duplicates), (0, super::IMPORT_BATCH + 1));
        assert!(
            store.prm_import(mini, channel + 1000, Vec::new()).await.is_err(),
            "an empty import checks the channel"
        );
    }
}
