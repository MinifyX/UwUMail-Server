//! PRM 2 suggestions (docs/plans/prm-channels.md §10): what the rules and the AI propose and the
//! person accepts or dismisses. Nothing here changes a card or an entry on its own; only
//! `PrmSuggestion/set` with `state: "accepted"` does.
//!
//! The same proposal (kind + card + key) is made once: a row stays as long as the account, so
//! `never`, `dismissed` and expired ones are not proposed again.

use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate, Timelike};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use super::{bad, card_id, card_name, entries, entry_id, forbidden, parse_id, timezone, utc_date, visible_card};
use crate::dav::ChangeLog;
use crate::{Result, StoreError};

pub const SUGGESTION_TYPE: &str = "PrmSuggestion";
/// Open suggestions one account keeps; the oldest go first (§13).
pub const MAX_OPEN: i64 = 500;
/// Open suggestions older than this are dropped (§10).
const KEEP_SECS: i64 = 30 * 86_400;
/// Kinds a suggestion has.
pub const KINDS: [&str; 10] =
    ["payment", "rhythm", "fact", "lifeEvent", "task", "gift", "askAbout", "cheatSheet", "howWas", "digest"];
/// The AI kinds and the ContactEntry kind each becomes.
pub const AI_KINDS: [(&str, &str); 5] =
    [("fact", "note"), ("lifeEvent", "lifeEvent"), ("task", "task"), ("gift", "gift"), ("askAbout", "note")];
/// Rhythms a weekly digest proposes, in days.
const RHYTHM_STEPS: [i64; 9] = [7, 14, 21, 30, 45, 60, 90, 180, 365];
/// Real contacts before a rhythm is proposed (§1 decisions).
const RHYTHM_MIN_DAYS: usize = 4;

pub(crate) fn suggestion_id(id: i64) -> String {
    format!("ps{id}")
}

/// One more suggestion, unless the same was made before. Returns its id when it is new.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    kind: &str,
    card: Option<i64>,
    key: &str,
    payload: &Value,
    source: &str,
    expires_at: Option<i64>,
    now: i64,
) -> Result<Option<i64>> {
    let inserted = tx.execute(
        "INSERT INTO prm_suggestions (account_id, kind, resource_id, key, payload, source, expires_at, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT DO NOTHING",
        params![account_id, kind, card, key, payload.to_string(), source, expires_at, now],
    )?;
    if inserted == 0 {
        return Ok(None);
    }
    let id = tx.last_insert_rowid();
    log.record_for(tx, account_id, SUGGESTION_TYPE, id, "created")?;
    let mut stmt = tx.prepare_cached(
        "SELECT id FROM prm_suggestions WHERE account_id = ?1 AND state = 'open' ORDER BY created_at DESC, id DESC
         LIMIT -1 OFFSET ?2",
    )?;
    let over: Vec<i64> =
        stmt.query_map(params![account_id, MAX_OPEN], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for old in over {
        expire(tx, log, account_id, old)?;
    }
    Ok(Some(id))
}

/// Drops a suggestion for clients, keeping the row so it is not made again.
fn expire(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, id: i64) -> Result<()> {
    tx.execute("UPDATE prm_suggestions SET state = 'expired', payload = '{}' WHERE id = ?1", [id])?;
    log.record_for(tx, account_id, SUGGESTION_TYPE, id, "destroyed")
}

fn suggestion_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let payload: String = row.get(3)?;
    let card: Option<i64> = row.get(2)?;
    let decided: Option<i64> = row.get(8)?;
    let expires: Option<i64> = row.get(6)?;
    Ok(json!({
        "id": suggestion_id(row.get(0)?),
        "kind": row.get::<_, String>(1)?,
        "contactId": card.map(card_id),
        "payload": serde_json::from_str::<Value>(&payload).unwrap_or_default(),
        "source": row.get::<_, String>(4)?,
        "state": row.get::<_, String>(5)?,
        "expiresAt": expires.map(utc_date),
        "createdAt": utc_date(row.get(7)?),
        "decidedAt": decided.map(utc_date),
    }))
}

const COLUMNS: &str = "id, kind, resource_id, payload, source, state, expires_at, created_at, decided_at";

pub(crate) fn get(conn: &Connection, account_id: i64, ids: Option<&[i64]>) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM prm_suggestions WHERE account_id = ?1 AND state <> 'expired'
             AND (?2 IS NULL OR id IN (SELECT value FROM json_each(?2))) ORDER BY created_at DESC, id DESC"
    ))?;
    let ids = ids.map(|ids| serde_json::to_string(ids).unwrap_or_default());
    Ok(stmt.query_map(params![account_id, ids], suggestion_json)?.collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Clone, Default)]
pub struct SuggestionFilter {
    pub contact: Option<i64>,
    pub kind: Option<String>,
    /// `open` when not given.
    pub state: Option<String>,
}

pub(crate) fn query(conn: &Connection, account_id: i64, filter: &SuggestionFilter) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM prm_suggestions WHERE account_id = ?1 AND state = ?2 AND state <> 'expired'
             AND (?3 IS NULL OR resource_id = ?3) AND (?4 IS NULL OR kind = ?4)
         ORDER BY created_at DESC, id DESC",
    )?;
    let state = filter.state.as_deref().unwrap_or("open");
    Ok(stmt
        .query_map(params![account_id, state, filter.contact, filter.kind], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

struct Row {
    kind: String,
    card: Option<i64>,
    payload: Value,
    state: String,
}

fn load(conn: &Connection, account_id: i64, id: i64) -> Result<Option<Row>> {
    Ok(conn
        .query_row(
            "SELECT kind, resource_id, payload, state FROM prm_suggestions WHERE id = ?1 AND account_id = ?2
             AND state <> 'expired'",
            params![id, account_id],
            |row| {
                let payload: String = row.get(2)?;
                Ok(Row {
                    kind: row.get(0)?,
                    card: row.get(1)?,
                    payload: serde_json::from_str(&payload).unwrap_or_default(),
                    state: row.get(3)?,
                })
            },
        )
        .optional()?)
}

/// `PrmSuggestion/set` update: `state` to `accepted`, `dismissed` or `never`, with `accept`
/// for what accepting does. Answers what was created or changed.
pub(crate) fn decide(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    id: i64,
    patch: &Map<String, Value>,
    now: i64,
) -> Result<Value> {
    if let Some(key) = patch.keys().find(|key| !matches!(key.as_str(), "state" | "accept")) {
        return Err(forbidden(format!("{key} cannot be changed")));
    }
    let Some(row) = load(tx, account_id, id)? else { return Err(StoreError::NotFound(suggestion_id(id))) };
    let state = match patch.get("state").and_then(Value::as_str) {
        Some(state @ ("accepted" | "dismissed" | "never")) => state,
        _ => return Err(bad("state", "must be accepted, dismissed or never")),
    };
    let reopen_never = row.state == "dismissed" && state == "never";
    if row.state != "open" && !reopen_never {
        return Err(forbidden("only open suggestions can be decided"));
    }
    let accept = match patch.get("accept") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(accept)) if state == "accepted" => accept.clone(),
        Some(_) => return Err(bad("accept", "is an object, only with state accepted")),
    };
    let done = if state == "accepted" { apply(tx, log, account_id, &row, &accept, now)? } else { json!({}) };
    tx.execute("UPDATE prm_suggestions SET state = ?1, decided_at = ?2 WHERE id = ?3", params![state, now, id])?;
    log.record_for(tx, account_id, SUGGESTION_TYPE, id, "updated")?;
    Ok(done)
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn created(value: &Value) -> Vec<String> {
    value["id"].as_str().map(str::to_owned).into_iter().collect()
}

/// What accepting does (§10).
fn apply(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    row: &Row,
    accept: &Map<String, Value>,
    now: i64,
) -> Result<Value> {
    let today = super::day_of(now, timezone(tx, account_id)?).to_string();
    match row.kind.as_str() {
        "payment" => payment_accept(tx, log, account_id, row, accept, &today, now),
        "rhythm" => {
            let card = row.card.ok_or_else(|| forbidden("the card is gone"))?;
            let days = row.payload["days"].clone();
            super::cards::write_card(tx, log, account_id, card, &object(json!({ "uwuStayInTouchDays": days })), now)?;
            Ok(json!({ "updatedContactIds": [card_id(card)] }))
        }
        "howWas" => {
            let mut entry = json!({
                "kind": "activity",
                "contactIds": row.payload["contactIds"],
                "date": row.payload["date"],
                "title": row.payload["title"],
            });
            if let Some(text) = accept.get("text").filter(|t| !t.is_null()) {
                entry["text"] = text.clone();
            }
            let made = entries::create(tx, log, account_id, &object(entry), now)?;
            Ok(json!({ "createdEntryIds": created(&made) }))
        }
        kind if AI_KINDS.iter().any(|(k, _)| *k == kind) => {
            let made = entries::create(tx, log, account_id, &object(row.payload["entry"].clone()), now)?;
            Ok(json!({ "createdEntryIds": created(&made) }))
        }
        // A cheat sheet or a digest is only read.
        _ => Ok(json!({})),
    }
}

fn debt(tx: &Transaction<'_>, account_id: i64, value: Option<&Value>) -> Result<Value> {
    let id = value
        .and_then(Value::as_str)
        .and_then(|id| parse_id('y', id))
        .ok_or_else(|| bad("accept", "debtId must be an entry id"))?;
    let found = entries::get(tx, account_id, Some(&[id]))?.pop().filter(|e| e["kind"] == "debt");
    found.ok_or_else(|| bad("accept", "debtId is no debt of this account"))
}

/// Cents of a ContactEntry amount (`12.50`), at most four decimals.
fn cents(amount: &str) -> Option<i128> {
    let (whole, fraction) = amount.split_once('.').unwrap_or((amount, ""));
    let fraction = format!("{fraction:0<4}");
    (fraction.len() == 4).then_some(())?;
    Some(whole.parse::<i128>().ok()? * 10_000 + fraction.parse::<i128>().ok()?)
}

fn amount_text(units: i128) -> String {
    let (whole, fraction) = (units / 10_000, units % 10_000);
    let fraction = format!("{fraction:04}");
    // Cents always, more places only where the debt had them.
    format!("{whole}.{:0<2}", fraction.trim_end_matches('0'))
}

/// Accepting a payment (§10): `settle` a debt, `subtract` it from one (partial payment), or
/// `create` a new debt for the card.
fn payment_accept(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    row: &Row,
    accept: &Map<String, Value>,
    today: &str,
    now: i64,
) -> Result<Value> {
    let paid = &row.payload["amount"];
    match accept.get("action").and_then(Value::as_str) {
        Some("settle") => {
            let debt = debt(tx, account_id, accept.get("debtId"))?;
            let id = parse_id('y', debt["id"].as_str().unwrap_or_default()).unwrap_or_default();
            entries::update(tx, log, account_id, id, &object(json!({ "settled": true })), now)?;
            Ok(json!({ "updatedEntryIds": [entry_id(id)] }))
        }
        Some("subtract") => {
            let debt = debt(tx, account_id, accept.get("debtId"))?;
            if debt["amount"]["currency"] != paid["currency"] {
                return Err(bad("accept", "the debt is in another currency"));
            }
            let (Some(owed), Some(part)) =
                (debt["amount"]["amount"].as_str().and_then(cents), paid["amount"].as_str().and_then(cents))
            else {
                return Err(bad("accept", "the amounts cannot be read"));
            };
            let id = parse_id('y', debt["id"].as_str().unwrap_or_default()).unwrap_or_default();
            if part >= owed {
                entries::update(tx, log, account_id, id, &object(json!({ "settled": true })), now)?;
                return Ok(json!({ "updatedEntryIds": [entry_id(id)] }));
            }
            let rest = json!({ "amount": amount_text(owed - part), "currency": paid["currency"] });
            entries::update(tx, log, account_id, id, &object(json!({ "amount": rest })), now)?;
            // The part paid stays as a settled debt of its own, so the history adds up.
            let part = json!({
                "kind": "debt",
                "contactIds": debt["contactIds"],
                "title": debt["title"],
                "date": today,
                "direction": debt["direction"],
                "amount": paid,
                "settled": true,
            });
            let made = entries::create(tx, log, account_id, &object(part), now)?;
            Ok(json!({ "updatedEntryIds": [entry_id(id)], "createdEntryIds": created(&made) }))
        }
        Some("create") => {
            let card = match accept.get("contactId").and_then(Value::as_str) {
                Some(id) => parse_id('k', id).ok_or_else(|| bad("accept", "contactId must be a card id"))?,
                None => row.card.ok_or_else(|| bad("accept", "contactId is required"))?,
            };
            // Money sent without a debt is lent; money received is owed back.
            let direction = if row.payload["direction"] == "out" { "owesMe" } else { "iOwe" };
            let title = accept
                .get("title")
                .and_then(Value::as_str)
                .or_else(|| row.payload["note"].as_str())
                .or_else(|| row.payload["counterparty"]["name"].as_str())
                .unwrap_or("–");
            let new = json!({
                "kind": "debt",
                "contactIds": [card_id(card)],
                "title": title.chars().take(200).collect::<String>(),
                "date": today,
                "direction": direction,
                "amount": paid,
            });
            let made = entries::create(tx, log, account_id, &object(new), now)?;
            Ok(json!({ "createdEntryIds": created(&made) }))
        }
        _ => Err(bad("accept", "action must be settle, subtract or create")),
    }
}

/// Drops open suggestions older than 30 days and those whose time is over (§10).
pub(crate) fn sweep(tx: &Transaction<'_>, log: &mut ChangeLog, now: i64) -> Result<()> {
    let mut stmt = tx.prepare(
        "SELECT id, account_id FROM prm_suggestions WHERE state = 'open' AND (created_at < ?1 OR expires_at <= ?2)",
    )?;
    let old: Vec<(i64, i64)> = stmt
        .query_map([now - KEEP_SECS, now], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for (id, account_id) in old {
        expire(tx, log, account_id, id)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Settings

/// A PRM option of the account: what is stored, else the `balanced` preset's value.
pub(crate) fn option(conn: &Connection, account_id: i64, key: &str) -> Result<Value> {
    let stored: Option<String> = conn
        .query_row(
            "SELECT value FROM user_settings WHERE account_id = ?1 AND key = ?2",
            params![account_id, key],
            |row| row.get(0),
        )
        .optional()?;
    Ok(stored
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter(|v| super::presets::validate(key, v) == Some(Ok(())))
        .or_else(|| super::presets::default_value(key))
        .unwrap_or(Value::Null))
}

/// Whether the account has PRM on and the boolean option `key` set.
fn on(conn: &Connection, account_id: i64, key: &str) -> Result<bool> {
    Ok(super::channels::enabled(conn, account_id)? && option(conn, account_id, key)? == Value::Bool(true))
}

/// The accounts with PRM on.
pub(crate) fn enabled_accounts(conn: &Connection) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT u.account_id FROM user_settings u JOIN accounts a ON a.id = u.account_id
         WHERE u.key = ?1 AND u.value = 'true' AND NOT a.disabled AND a.deleted_at IS NULL ORDER BY u.account_id",
    )?;
    Ok(stmt.query_map([super::presets::ENABLED_KEY], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

// ---------------------------------------------------------------------------------------------
// Payments (§10)

/// A payment notice the mail pipeline read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentIn {
    /// `true`: the account sent money; `false`: it received money.
    pub out: bool,
    /// `12.50`.
    pub amount: String,
    /// ISO 4217, upper case.
    pub currency: String,
    pub counterparty_name: Option<String>,
    pub counterparty_email: Option<String>,
    pub note: Option<String>,
}

/// The card of the payment's other side: its e-mail, then its name.
fn payment_card(conn: &Connection, account_id: i64, payment: &PaymentIn) -> Result<Option<i64>> {
    let cards = super::channels::cards_for_suggestions(conn, account_id)?;
    if let Some(email) = &payment.counterparty_email {
        let email = email.to_lowercase();
        if let Some(card) = cards.iter().find(|c| c.emails.contains(&email)) {
            return Ok(Some(card.id));
        }
    }
    let Some(name) = payment.counterparty_name.as_deref().map(crate::birthday_import::fold) else { return Ok(None) };
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.is_empty() {
        return Ok(None);
    }
    let exact = cards.iter().find(|c| c.names.contains(&name));
    let all_words = || cards.iter().find(|c| words.iter().all(|w| c.words.contains(*w)));
    Ok(exact.or_else(all_words).map(|c| c.id))
}

/// The open debts of `card` in the direction a payment settles, best match first: same amount,
/// then the note in the title, then the oldest.
fn matching_debts(conn: &Connection, account_id: i64, card: i64, payment: &PaymentIn) -> Result<Vec<String>> {
    let direction = if payment.out { "iOwe" } else { "owesMe" };
    let mut stmt = conn.prepare_cached(
        "SELECT e.id FROM prm_entries e JOIN prm_entry_contacts c ON c.entry_id = e.id
         WHERE e.account_id = ?1 AND c.resource_id = ?2 AND e.kind = 'debt' ORDER BY e.created_at, e.id",
    )?;
    let ids: Vec<i64> = stmt.query_map([account_id, card], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let debts = entries::get(conn, account_id, Some(&ids))?;
    let note = payment.note.as_deref().map(crate::birthday_import::fold).unwrap_or_default();
    let paid = cents(&payment.amount);
    let mut ranked: Vec<(u8, usize, String)> = debts
        .iter()
        .enumerate()
        .filter(|(_, d)| d["direction"] == direction && d["settled"] != true)
        .filter(|(_, d)| d["amount"]["currency"] == payment.currency.as_str())
        .map(|(order, d)| {
            let same = d["amount"]["amount"].as_str().and_then(cents) == paid && paid.is_some();
            let title = crate::birthday_import::fold(d["title"].as_str().unwrap_or_default());
            let noted = !note.is_empty() && !title.is_empty() && (note.contains(&title) || title.contains(&note));
            let rank = if same {
                0
            } else if noted {
                1
            } else {
                2
            };
            (rank, order, d["id"].as_str().unwrap_or_default().to_owned())
        })
        .collect();
    ranked.sort();
    Ok(ranked.into_iter().map(|(_, _, id)| id).collect())
}

/// A payment mail (§10): a `payment` suggestion when the account has PRM and payment
/// suggestions on. `email` is the JMAP id of the mail, for the client to show it.
pub(crate) fn payment_mail(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    email: &str,
    payment: &PaymentIn,
    now: i64,
) -> Result<Option<i64>> {
    if !on(tx, account_id, "prm.payments")? {
        return Ok(None);
    }
    let card = payment_card(tx, account_id, payment)?;
    let debts = match card {
        Some(card) => matching_debts(tx, account_id, card, payment)?,
        None => Vec::new(),
    };
    let payload = json!({
        "direction": if payment.out { "out" } else { "in" },
        "amount": { "amount": payment.amount, "currency": payment.currency },
        "counterparty": { "name": payment.counterparty_name, "email": payment.counterparty_email },
        "note": payment.note,
        "emailId": email,
        "debtIds": debts,
    });
    add(tx, log, account_id, "payment", card, email, &payload, "rule", None, now)
}

// ---------------------------------------------------------------------------------------------
// Weekly digest and rhythm (§9.3, §10)

/// The days with real contact of the account's cards in the last year: signals and activities.
fn contact_days(conn: &Connection, account_id: i64, since: &str) -> Result<Vec<(i64, Vec<NaiveDate>)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT resource_id, day FROM (
             SELECT resource_id, day FROM prm_signals WHERE account_id = ?1 AND day >= ?2
             UNION SELECT c.resource_id, e.date FROM prm_entries e JOIN prm_entry_contacts c ON c.entry_id = e.id
             WHERE e.account_id = ?1 AND e.kind = 'activity' AND e.date >= ?2)
         ORDER BY resource_id, day",
    )?;
    let mut out: Vec<(i64, Vec<NaiveDate>)> = Vec::new();
    for row in
        stmt.query_map(params![account_id, since], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?
    {
        let (card, day) = row?;
        let Some(day) = super::parse_date(&day) else { continue };
        match out.last_mut() {
            Some((last, days)) if *last == card => days.push(day),
            _ => out.push((card, vec![day])),
        }
    }
    Ok(out)
}

/// The usual gap between contact days, rounded to a rhythm step; `None` below 4 days.
pub fn rhythm_of(days: &[NaiveDate]) -> Option<i64> {
    if days.len() < RHYTHM_MIN_DAYS {
        return None;
    }
    let mut gaps: Vec<i64> = days.windows(2).map(|w| (w[1] - w[0]).num_days()).filter(|g| *g > 0).collect();
    if gaps.len() + 1 < RHYTHM_MIN_DAYS {
        return None;
    }
    gaps.sort_unstable();
    let median = gaps[gaps.len() / 2];
    RHYTHM_STEPS.iter().copied().min_by_key(|step| (step - median).abs())
}

/// The weekly digest of one account, once per ISO week, from Sunday 18:00 local time: rhythm
/// proposals (when `prm.rhythm` is `weekly`) and the people drifting apart.
pub(crate) fn digest(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, now: i64) -> Result<()> {
    let tz = timezone(tx, account_id)?;
    let local = chrono::DateTime::from_timestamp(now, 0).unwrap_or_default().with_timezone(&tz);
    if local.weekday() != chrono::Weekday::Sun || local.hour() < 18 {
        return Ok(());
    }
    let week = local.iso_week();
    let key = format!("{}-W{:02}", week.year(), week.week());
    let done: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM prm_suggestions WHERE account_id = ?1 AND kind = 'digest' AND key = ?2)",
        params![account_id, key],
        |row| row.get(0),
    )?;
    if done {
        return Ok(());
    }
    let today = local.date_naive();
    let since = (today - chrono::Duration::days(365)).to_string();
    let rhythm = option(tx, account_id, "prm.rhythm")? == "weekly";
    let (mut proposed, mut drifting) = (Vec::new(), Vec::new());
    for (card, mut days) in contact_days(tx, account_id, &since)? {
        days.retain(|day| *day <= today);
        let Some(step) = rhythm_of(&days) else { continue };
        if !visible_card(tx, account_id, card)? {
            continue;
        }
        let (stay, archived): (Option<i64>, bool) = tx
            .query_row(
                "SELECT stay_days, archived FROM prm_cards WHERE account_id = ?1 AND resource_id = ?2",
                [account_id, card],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .unwrap_or((None, false));
        if archived {
            continue;
        }
        let last = days.last().copied().unwrap_or(today);
        if (today - last).num_days() >= 2 * stay.unwrap_or(step) {
            drifting.push(card_id(card));
        }
        if rhythm && stay.is_none() {
            let payload = json!({ "days": step, "contacts": days.len(), "name": card_name(tx, card)? });
            if add(tx, log, account_id, "rhythm", Some(card), "rhythm", &payload, "rule", None, now)?.is_some() {
                proposed.push(card_id(card));
            }
        }
    }
    let payload = json!({ "week": key, "rhythm": proposed, "drifting": drifting });
    let expires = now + 7 * 86_400;
    if let Some(id) = add(tx, log, account_id, "digest", None, &key, &payload, "rule", Some(expires), now)?
        && proposed.is_empty()
        && drifting.is_empty()
    {
        // Nothing to tell: kept only so the week counts as done.
        expire(tx, log, account_id, id)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Meetings (§9.3): the cheat sheet before, "Wie war …?" after

/// An event in the account's own calendars with people of its cards.
#[derive(Debug, Clone)]
pub struct Meeting {
    pub event: i64,
    pub starts_at: i64,
    pub ends_at: i64,
    pub title: String,
    pub cards: Vec<i64>,
}

impl Meeting {
    pub(crate) fn key(&self) -> String {
        format!("{}:{}", self.event, self.starts_at)
    }
}

/// Meetings starting in `from..=to`.
pub(crate) fn meetings(conn: &Connection, account_id: i64, from: i64, to: i64) -> Result<Vec<Meeting>> {
    let mut stmt = conn.prepare_cached(
        "SELECT p.resource_id, p.starts_at, ifnull(r.ends_at, p.starts_at + 3600), r.content, ce.resource_id
         FROM prm_event_people p JOIN dav_collections c ON c.id = p.collection_id
         JOIN dav_resources r ON r.id = p.resource_id
         JOIN contact_emails ce ON ce.email = p.email
         WHERE c.account_id = ?1 AND c.kind = 'calendar' AND p.starts_at >= ?2 AND p.starts_at <= ?3
         ORDER BY p.starts_at, p.resource_id",
    )?;
    let mut out: Vec<Meeting> = Vec::new();
    let rows = stmt.query_map(params![account_id, from, to], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?, row.get::<_, String>(3)?, row.get(4)?))
    })?;
    let mut seen = BTreeSet::new();
    for row in rows {
        let (event, starts_at, ends_at, content, card) = row?;
        if !seen.insert((event, card)) || !visible_card(conn, account_id, card)? {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.event == event => last.cards.push(card),
            _ => {
                let title =
                    crate::itip::Component::parse(&content).map(|c| crate::itip::summary(&c).title).unwrap_or_default();
                out.push(Meeting { event, starts_at, ends_at, title, cards: vec![card] });
            }
        }
    }
    Ok(out)
}

/// "Wie war …?" (§9.3): for meetings that ended 15 minutes to a day ago, when the account has
/// the after-meeting notification on.
pub(crate) fn after_meetings(tx: &Transaction<'_>, log: &mut ChangeLog, account_id: i64, now: i64) -> Result<()> {
    if !on(tx, account_id, "prm.afterMeeting")? {
        return Ok(());
    }
    let tz = timezone(tx, account_id)?;
    for meeting in meetings(tx, account_id, now - 3 * 86_400, now)? {
        let ended = meeting.ends_at + 15 * 60;
        if ended > now || ended < now - 86_400 {
            continue;
        }
        let payload = json!({
            "eventStart": utc_date(meeting.starts_at),
            "title": if meeting.title.is_empty() { "–".to_owned() } else { meeting.title.chars().take(200).collect() },
            "date": super::day_of(meeting.starts_at, tz).to_string(),
            "contactIds": meeting.cards.iter().map(|c| card_id(*c)).collect::<Vec<_>>(),
        });
        let expires = Some(meeting.ends_at + 3 * 86_400);
        add(
            tx,
            log,
            account_id,
            "howWas",
            meeting.cards.first().copied(),
            &meeting.key(),
            &payload,
            "rule",
            expires,
            now,
        )?;
    }
    Ok(())
}

/// Meetings in the next two hours that have no cheat sheet yet, when the account wants them.
pub(crate) fn cheat_sheets_due(conn: &Connection, account_id: i64, now: i64) -> Result<Vec<Meeting>> {
    if !on(conn, account_id, "prm.cheatSheet")? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for meeting in meetings(conn, account_id, now, now + 2 * 3600)? {
        let done: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM prm_suggestions WHERE account_id = ?1 AND kind = 'cheatSheet' AND key = ?2)",
            params![account_id, meeting.key()],
            |row| row.get(0),
        )?;
        if !done {
            out.push(meeting);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn rhythm_is_the_rounded_median_gap() {
        let weekly = ["2026-11-01", "2026-11-08", "2026-11-16", "2026-11-22"].map(day);
        assert_eq!(rhythm_of(&weekly), Some(7));
        assert_eq!(rhythm_of(&weekly[..3]), None, "at least four contacts");
        let monthly = ["2026-06-01", "2026-07-03", "2026-08-01", "2026-09-02", "2026-10-01"].map(day);
        assert_eq!(rhythm_of(&monthly), Some(30));
    }

    #[test]
    fn amounts_are_counted_in_cents() {
        assert_eq!(cents("12.5"), Some(125_000));
        assert_eq!(amount_text(cents("40").unwrap() - cents("12.50").unwrap()), "27.50");
        assert_eq!(amount_text(cents("40").unwrap() - cents("10").unwrap()), "30.00");
        assert_eq!(cents("1.12345"), None);
    }
}
