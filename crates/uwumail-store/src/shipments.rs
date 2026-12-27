//! Parcels on their way to a person: found in their mail when it arrives or by a look back through
//! earlier mail, added or followed by an app (docs/jmap-shipments.md). Kept per account; the
//! carrier is asked by number only when the admin and the person allow it (`uwumail_smtp::parcels`).

use chrono::{DateTime, Datelike, Duration, NaiveDate};
use chrono_tz::{Europe::Berlin, Tz};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uwumail_labels::{Carrier, Day, Pickup, ShipmentFacts, ShipmentStatus};

use crate::db::{next_modseq, record_change};
use crate::mail::MailboxRole;
use crate::mutate::{Batch, EmailUpdate, MailboxesChange, update_one};
use crate::objects::{EMAIL_COLUMNS, EmailRecord, email_from_row};
use crate::{BlobHash, Result, Store, StoreError, now};

/// Delivered, returned and cancelled shipments go this long after their last status.
pub const SHIPMENT_DONE_SECS: i64 = 30 * 86_400;
/// Shipments that never arrived go this long after their last event.
pub const SHIPMENT_STALE_SECS: i64 = 60 * 86_400;
/// Events one shipment keeps; more are dropped.
pub const SHIPMENT_MAX_EVENTS: i64 = 200;
/// Shipments one account may have.
const MAX_PER_ACCOUNT: i64 = 2000;
/// At the limit, a shipment without news this long gives way to a new one.
const ROOM_STALE_SECS: i64 = 7 * 86_400;
/// How long a deleted card's mails, numbers and order make no card again: longer than any
/// shipment keeps writing.
const IGNORED_SECS: i64 = 90 * 86_400;
/// Shipments merged or taken out again in one `Shipment/set` update.
const MERGE_MAX: usize = 50;
/// A look back reaches this far at most, in days.
pub const SHIPMENT_RESCAN_MAX_DAYS: i64 = 90;
/// What a look back reaches when the person switches shipments on.
pub const SHIPMENT_RESCAN_DEFAULT_DAYS: i64 = 14;
const TEXT_MAX_CHARS: usize = 500;
/// How much of a mail is read to tell whether it is an invoice.
const MAX_INVOICE_BYTES: usize = 4 * 1024 * 1024;
const SHOP_URL_MAX_BYTES: usize = 2048;
const LOCATION_MAX_CHARS: usize = 200;
const TITLE_MAX_CHARS: usize = 200;
const NUMBER_MAX_CHARS: usize = 40;
const CLIENT_MAX_CHARS: usize = 100;
/// The preference that switches it (`"on"`, the default, or `"off"`).
const PREFERENCE: &str = "shipments";
/// The preference that lets the server ask carriers (`"on"`, the default, or `"off"`).
const LOOKUP_PREFERENCE: &str = "shipmentLookup";
/// The preference that keeps tracking mail in the Archive once its shipment is gone (`"on"`, the
/// default, or `"off"`, which moves it to the Trash then).
const ARCHIVE_PREFERENCE: &str = "shipmentArchive";
/// Carriers are asked until this long after the last mail about a parcel, in days.
pub const SHIPMENT_LOOKUP_DAYS: i64 = 30;
/// An app may ask for one parcel by hand this often at most (`Shipment/refresh`).
pub const SHIPMENT_REFRESH_SECS: i64 = 300;
const LOOKUP_EVERY_SECS: i64 = 2 * 3600;
const LOOKUP_OUT_FOR_DELIVERY_SECS: i64 = 30 * 60;

/// Where a shipment waits to be picked up; `until` is a day like `2026-11-22`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentPickup {
    pub kind: String,
    pub name: Option<String>,
    pub address: Option<String>,
    pub until: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShipmentEvent {
    pub at: i64,
    pub status: ShipmentStatus,
    pub text: Option<String>,
    pub location: Option<String>,
    /// `mail`, `ai`, `client` or `carrier`.
    pub source: String,
    pub email_id: Option<i64>,
    pub client_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shipment {
    pub id: i64,
    /// A [`Carrier::id`].
    pub carrier: String,
    pub number: Option<String>,
    pub tracking_url: Option<String>,
    /// The shop's own tracking page, from authenticated mail only.
    pub shop_tracking_url: Option<String>,
    pub title: Option<String>,
    pub merchant: Option<String>,
    pub order_ref: Option<String>,
    pub status: ShipmentStatus,
    pub status_at: i64,
    /// The wall clock in Germany as the mail wrote it: `2026-11-15`, `10:15`, `12:15`.
    pub expected_day: Option<String>,
    pub expected_from: Option<String>,
    pub expected_to: Option<String>,
    pub delivered_at: Option<i64>,
    pub pickup: Option<ShipmentPickup>,
    pub hidden: bool,
    pub created_at: i64,
    pub updated_at: i64,
    /// When the carrier was last asked, and what went wrong then: `notFound`, `unavailable` or
    /// `rateLimited`.
    pub looked_up_at: Option<i64>,
    pub lookup_error: Option<String>,
    /// Oldest first; with the events of the shipments merged into this one.
    pub events: Vec<ShipmentEvent>,
    /// The shipments a person put into this one (`mergeIds`), oldest first.
    pub merged: Vec<MergedShipment>,
}

/// A shipment shown inside another: what tells it apart, to take it out again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedShipment {
    pub id: i64,
    pub carrier: String,
    pub number: Option<String>,
    pub tracking_url: Option<String>,
    pub merchant: Option<String>,
    pub order_ref: Option<String>,
}

/// A sender whose mail makes no shipments (`Shipment/ignored`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredSender {
    pub id: i64,
    pub sender: String,
}

impl Shipment {
    /// The mails it was found in, oldest first, each once.
    pub fn email_ids(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = Vec::new();
        for id in self.events.iter().filter_map(|event| event.email_id) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }
}

/// An event an app adds (`Shipment/set` `addEvents`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewShipmentEvent {
    pub at: i64,
    pub status: ShipmentStatus,
    pub text: Option<String>,
    pub location: Option<String>,
}

/// A change an app makes; `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShipmentUpdate {
    pub title: Option<Option<String>>,
    pub hidden: Option<bool>,
    pub add_events: Vec<NewShipmentEvent>,
    /// Events an app added before, by `at` and status, to take back (`removeEvents`).
    pub remove_events: Vec<(i64, ShipmentStatus)>,
    /// Other shipments to show inside this one, and merged ones to take out again.
    pub merge: Vec<i64>,
    pub unmerge: Vec<i64>,
}

/// A parcel to ask its carrier about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShipmentLookup {
    pub id: i64,
    pub account_id: i64,
    /// A [`Carrier::id`].
    pub carrier: String,
    pub number: String,
}

/// When a carrier expects to deliver: instants, `day_only` when it named only the day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShipmentExpected {
    pub from: i64,
    pub to: Option<i64>,
    pub day_only: bool,
}

/// What a carrier said: its events and expected delivery, or an `error` (`notFound`,
/// `unavailable`, `rateLimited`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShipmentLookupResult {
    pub events: Vec<NewShipmentEvent>,
    pub expected: Option<ShipmentExpected>,
    pub error: Option<&'static str>,
}

/// Whether an app may have a parcel asked about now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShipmentRefresh {
    Go(ShipmentLookup),
    /// Asked by hand less than [`SHIPMENT_REFRESH_SECS`] ago.
    TooSoon,
    /// No number, a carrier nobody asks, or already delivered, returned or cancelled.
    NotSupported,
}

/// A look back through earlier mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShipmentRescan {
    pub since: i64,
    pub started_at: i64,
    /// Shipments it found or moved on so far.
    pub found: i64,
    pub running: bool,
}

/// A look back waiting for the worker: where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShipmentRescanJob {
    pub account_id: i64,
    pub since: i64,
    pub after_id: i64,
}

fn limited(value: Option<&str>, max: usize, what: &str) -> Result<Option<String>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else { return Ok(None) };
    if value.chars().count() > max {
        return Err(StoreError::Invalid(format!("{what} may have at most {max} characters")));
    }
    if value.chars().any(char::is_control) {
        return Err(StoreError::Invalid(format!("{what} may not contain control characters")));
    }
    Ok(Some(value.to_owned()))
}

/// Cut to `max` characters, for what comes from mail and must not refuse the mail.
pub(crate) fn clipped(value: &str, max: usize) -> Option<String> {
    let value: String = value.chars().filter(|c| !c.is_control()).take(max).collect();
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Whether shipments are switched on for an account (they are unless the person said no).
pub(crate) fn enabled(conn: &Connection, account_id: i64) -> Result<bool> {
    preference_on(conn, account_id, PREFERENCE)
}

fn preference_on(conn: &Connection, account_id: i64, key: &str) -> Result<bool> {
    let raw: Option<String> =
        conn.query_row("SELECT preferences FROM accounts WHERE id = ?1", [account_id], |row| row.get(0)).optional()?;
    let preferences: Value = raw.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
    Ok(preferences.get(key).and_then(Value::as_str) != Some("off"))
}

/// After the preferences changed: switched off deletes every shipment and the look back, switched
/// on again looks back over the last two weeks. Returns the last modseq it used, if any.
pub(crate) fn follow_setting(tx: &Transaction<'_>, account_id: i64, was_on: bool) -> Result<Option<i64>> {
    let on = enabled(tx, account_id)?;
    if on == was_on {
        return Ok(None);
    }
    if on {
        queue_rescan(tx, account_id, SHIPMENT_RESCAN_DEFAULT_DAYS)?;
        return Ok(None);
    }
    tx.execute("DELETE FROM shipment_rescans WHERE account_id = ?1", [account_id])?;
    let ids: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM shipments WHERE account_id = ?1 AND merged_into IS NULL")?;
        stmt.query_map([account_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    let mut last = None;
    for id in ids {
        last = Some(destroy(tx, account_id, id)?);
    }
    Ok(last)
}

fn queue_rescan(conn: &Connection, account_id: i64, days: i64) -> Result<ShipmentRescan> {
    let now = now();
    let since = now - days.clamp(1, SHIPMENT_RESCAN_MAX_DAYS) * 86_400;
    conn.execute(
        "INSERT INTO shipment_rescans (account_id, since, after_id, found, started_at) VALUES (?1, ?2, 0, 0, ?3)
         ON CONFLICT (account_id) DO UPDATE SET since = excluded.since, after_id = 0, found = 0,
                                                started_at = excluded.started_at",
        params![account_id, since, now],
    )?;
    Ok(ShipmentRescan { since, started_at: now, found: 0, running: true })
}

/// Records a change of a shipment for the owner's JMAP state.
/// A shipment merged into another is not an object of its own: its change is the other's.
pub(crate) fn changed(conn: &Connection, account_id: i64, id: i64, change: &str) -> Result<i64> {
    let (id, change) = match parent_of(conn, id)? {
        Some(parent) => (parent, "updated"),
        None => (id, change),
    };
    let modseq = next_modseq(conn, account_id)?;
    let column = if change == "created" { "created_modseq = ?1, updated_modseq = ?1" } else { "updated_modseq = ?1" };
    conn.execute(&format!("UPDATE shipments SET {column} WHERE id = ?2"), params![modseq, id])?;
    record_change(conn, account_id, modseq, "Shipment", id, change)?;
    Ok(modseq)
}

fn role_mailbox(conn: &Connection, account_id: i64, role: MailboxRole) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM mailboxes WHERE account_id = ?1 AND role = ?2",
            params![account_id, role.as_str()],
            |row| row.get(0),
        )
        .optional()?)
}

/// The mails of a shipment (and of those merged into it) in the tracking mailbox, without those
/// another shipment still needs: they leave with the last one. `shared` takes those along too.
fn tracking_mails(conn: &Connection, id: i64, shared: bool) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT e.email_id FROM shipment_events e
         JOIN shipments s ON s.id = e.shipment_id
         JOIN email_mailboxes em ON em.email_id = e.email_id
         JOIN mailboxes mb ON mb.id = em.mailbox_id AND mb.role = 'shipments'
         WHERE (s.id = ?1 OR s.merged_into = ?1)
           AND (?2 OR NOT EXISTS (
                SELECT 1 FROM shipment_events o JOIN shipments os ON os.id = o.shipment_id
                WHERE o.email_id = e.email_id AND os.id != ?1 AND coalesce(os.merged_into, 0) != ?1))",
    )?;
    Ok(stmt.query_map(params![id, shared], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

/// Moves tracking mails ([`tracking_mails`]) out of the tracking mailbox into `to`. Returns the
/// modseq it used, if it moved any.
fn move_tracking_mails(tx: &Transaction<'_>, account_id: i64, mails: Vec<i64>, to: Option<i64>) -> Result<Option<i64>> {
    let (Some(from), Some(to)) = (role_mailbox(tx, account_id, MailboxRole::Shipments)?, to) else {
        return Ok(None);
    };
    let mut batch = Batch { by_hand: false, by_server: true, ..Batch::new(account_id) };
    for email in mails {
        let mailboxes = MailboxesChange::Patch(vec![(from, false), (to, true)]);
        update_one(tx, &mut batch, &EmailUpdate { id: email, mailboxes, ..Default::default() })?;
    }
    Ok(batch.modseq)
}

/// Shipments whose time is up (see [`Store::prune_shipments`]), with their account. A card with
/// merged ones goes when each of them would.
fn stale_shipments(conn: &Connection, now: i64) -> Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare(
        "WITH stale AS (
             SELECT s.id, s.account_id, s.merged_into FROM shipments s
             WHERE (s.status IN ('delivered', 'returned', 'cancelled') AND s.status_at < ?1)
                OR coalesce((SELECT max(e.at) FROM shipment_events e
                             WHERE e.shipment_id = s.id AND e.at <= ?3),
                            s.updated_at) < ?2)
         SELECT id, account_id FROM stale
         WHERE merged_into IS NULL
           AND NOT EXISTS (SELECT 1 FROM shipments c WHERE c.merged_into = stale.id
                             AND c.id NOT IN (SELECT id FROM stale))",
    )?;
    let limits = params![now - SHIPMENT_DONE_SECS, now - SHIPMENT_STALE_SECS, now];
    let rows = stmt.query_map(limits, |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The folder "Pakete" in the Archive that keeps tracking mail once its parcel is gone; made when
/// first needed. Returns its id and, when it was made, the modseq.
fn archive_folder(tx: &Transaction<'_>, account_id: i64) -> Result<(Option<i64>, Option<i64>)> {
    let Some(archive) = role_mailbox(tx, account_id, MailboxRole::Archive)? else { return Ok((None, None)) };
    let name = MailboxRole::Shipments.default_name();
    let found = tx
        .query_row(
            "SELECT id FROM mailboxes WHERE account_id = ?1 AND parent_id = ?2 AND name = ?3 COLLATE NOCASE",
            params![account_id, archive, name],
            |row| row.get(0),
        )
        .optional()?;
    if found.is_some() {
        return Ok((found, None));
    }
    let (id, modseq) = crate::mutate::insert_mailbox(tx, account_id, name, Some(archive), None, 0, true)?;
    Ok((Some(id), Some(modseq)))
}

fn parent_of(conn: &Connection, id: i64) -> Result<Option<i64>> {
    Ok(conn.query_row("SELECT merged_into FROM shipments WHERE id = ?1", [id], |row| row.get(0)).optional()?.flatten())
}

/// Deletes a shipment with those merged into it; a merged one only leaves the one it is in.
fn destroy(conn: &Connection, account_id: i64, id: i64) -> Result<i64> {
    let parent = parent_of(conn, id)?;
    conn.execute("DELETE FROM shipments WHERE id = ?1", [id])?;
    if let Some(parent) = parent {
        return changed(conn, account_id, parent, "updated");
    }
    let modseq = next_modseq(conn, account_id)?;
    record_change(conn, account_id, modseq, "Shipment", id, "destroyed")?;
    Ok(modseq)
}

/// The same shop under two names: „Amazon“ and „Amazon.de“, „Apple“ and „Apple Store GmbH“. The
/// words of one are all among the other's, legal forms and „shop“ aside.
pub(crate) fn same_merchant(a: &str, b: &str) -> bool {
    const FILLER: [&str; 16] = [
        "gmbh",
        "ag",
        "kg",
        "co",
        "ug",
        "inc",
        "ltd",
        "se",
        "shop",
        "onlineshop",
        "store",
        "de",
        "com",
        "eu",
        "der",
        "team",
    ];
    let words = |name: &str| -> Vec<String> {
        let name = name.to_lowercase();
        let all = name.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty());
        let kept: Vec<String> = all.clone().filter(|word| !FILLER.contains(word)).map(str::to_owned).collect();
        if kept.is_empty() { all.map(str::to_owned).collect() } else { kept }
    };
    let (a, b) = (words(a), words(b));
    !a.is_empty() && !b.is_empty() && (a.iter().all(|word| b.contains(word)) || b.iter().all(|word| a.contains(word)))
}

pub(crate) fn ignored(conn: &Connection, account_id: i64, kind: &str, value: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM shipment_ignored WHERE account_id = ?1 AND kind = ?2 AND value = ?3")?
        .exists(params![account_id, kind, value])?)
}

/// Whether it was not noted before.
pub(crate) fn ignore(conn: &Connection, account_id: i64, kind: &str, value: &str) -> Result<bool> {
    Ok(conn.execute(
        "INSERT OR IGNORE INTO shipment_ignored (account_id, kind, value, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![account_id, kind, value, now()],
    )? == 1)
}

/// What a card shows that a mail may change, to tell whether reading the mail changed it.
fn print(conn: &Connection, id: i64) -> Result<String> {
    Ok(conn.query_row(
        "SELECT quote(carrier) || quote(number) || quote(tracking_url) || quote(merchant) || quote(order_ref)
             || quote(status) || quote(expected_day) || quote(expected_from) || quote(expected_to)
             || quote(pickup_json) || quote(shop_tracking_url)
         FROM shipments WHERE id = ?1",
        [id],
        |row| row.get(0),
    )?)
}

/// A person filed `email_id` as spam: what it told of shipments goes. A shipment only that mail (or
/// the model reading it) made is deleted; one with a name, hidden, or with other events only loses
/// the mail's events and has its status played again.
pub(crate) fn forget_junk_mail(tx: &Connection, account_id: i64, email_id: i64) -> Result<()> {
    let ids: Vec<i64> = {
        let mut stmt = tx.prepare_cached(
            "SELECT DISTINCT e.shipment_id FROM shipment_events e JOIN shipments s ON s.id = e.shipment_id
             WHERE e.email_id = ?1 AND s.account_id = ?2 AND e.source IN ('mail', 'ai')",
        )?;
        stmt.query_map(params![email_id, account_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    for id in ids {
        tx.execute(
            "DELETE FROM shipment_events WHERE shipment_id = ?1 AND email_id = ?2 AND source IN ('mail', 'ai')",
            params![id, email_id],
        )?;
        let keep: bool = tx.query_row(
            "SELECT title IS NOT NULL OR hidden OR EXISTS (SELECT 1 FROM shipment_events WHERE shipment_id = ?1)
             FROM shipments WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?;
        if keep {
            replay(tx, id)?;
            changed(tx, account_id, id, "updated")?;
        } else {
            destroy(tx, account_id, id)?;
        }
    }
    Ok(())
}

/// The person's time zone: the one of their default calendar, else Europe/Berlin.
pub(crate) fn timezone(conn: &Connection, account_id: i64) -> Result<Tz> {
    let text: Option<String> = conn
        .query_row(
            "SELECT timezone FROM dav_collections WHERE account_id = ?1 AND kind = 'calendar' AND is_default",
            [account_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(text.as_deref().and_then(crate::ical::timezone_id).and_then(|id| id.parse().ok()).unwrap_or(Berlin))
}

/// The local day a mail meant, from the day it came.
pub(crate) fn resolve(day: Day, received_at: i64, tz: Tz) -> Option<NaiveDate> {
    let base = DateTime::from_timestamp(received_at, 0)?.with_timezone(&tz).date_naive();
    match day {
        Day::InDays(days) if days <= 60 => base.checked_add_signed(Duration::days(days.into())),
        Day::InDays(_) => None,
        Day::On { year: Some(year), month, day } => NaiveDate::from_ymd_opt(year, month, day),
        Day::On { year: None, month, day } => {
            let date = NaiveDate::from_ymd_opt(base.year(), month, day)?;
            // "am 3. Januar" in a mail from late December is next year.
            if date < base - Duration::days(60) {
                NaiveDate::from_ymd_opt(base.year() + 1, month, day)
            } else {
                Some(date)
            }
        }
    }
}

fn pickup_of(pickup: &Pickup, received_at: i64, tz: Tz) -> ShipmentPickup {
    ShipmentPickup {
        kind: pickup.kind.id().to_owned(),
        name: pickup.name.as_deref().and_then(|name| clipped(name, TITLE_MAX_CHARS)),
        address: pickup.address.as_deref().and_then(|address| clipped(address, TITLE_MAX_CHARS)),
        until: pickup.until.and_then(|day| resolve(day, received_at, tz)).map(|date| date.to_string()),
    }
}

fn status_of(value: &str) -> rusqlite::Result<ShipmentStatus> {
    ShipmentStatus::from_id(value).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, format!("status {value}").into())
    })
}

const COLUMNS: &str = "id, carrier, number, tracking_url, title, merchant, order_ref, status, status_at, expected_day,
     expected_from, expected_to, delivered_at, pickup_json, hidden, created_at, updated_at, shop_tracking_url,
     looked_up_at, lookup_error";

fn from_row(row: &Row<'_>) -> rusqlite::Result<Shipment> {
    let pickup: Option<String> = row.get(13)?;
    Ok(Shipment {
        id: row.get(0)?,
        carrier: row.get(1)?,
        number: row.get(2)?,
        tracking_url: row.get(3)?,
        shop_tracking_url: row.get(17)?,
        title: row.get(4)?,
        merchant: row.get(5)?,
        order_ref: row.get(6)?,
        status: status_of(&row.get::<_, String>(7)?)?,
        status_at: row.get(8)?,
        expected_day: row.get(9)?,
        expected_from: row.get(10)?,
        expected_to: row.get(11)?,
        delivered_at: row.get(12)?,
        pickup: pickup.and_then(|raw| serde_json::from_str(&raw).ok()),
        hidden: row.get(14)?,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
        looked_up_at: row.get(18)?,
        lookup_error: row.get(19)?,
        events: Vec::new(),
        merged: Vec::new(),
    })
}

/// Adds an event and moves the status on if it may: only forward (see [`ShipmentStatus::moves_to`])
/// and never by an event older than the current status. The same event twice, or one past
/// [`SHIPMENT_MAX_EVENTS`], is dropped. Returns whether anything changed.
fn add_event(tx: &Connection, id: i64, event: &ShipmentEvent) -> Result<bool> {
    let (count, known): (i64, bool) = tx.query_row(
        "SELECT count(*),
                coalesce(sum(CASE WHEN (?2 IS NOT NULL AND email_id = ?2)
                                    OR (at = ?3 AND status = ?4 AND source = ?5) THEN 1 ELSE 0 END), 0) > 0
         FROM shipment_events WHERE shipment_id = ?1",
        params![id, event.email_id, event.at, event.status.id(), event.source],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if known || count >= SHIPMENT_MAX_EVENTS {
        return Ok(false);
    }
    tx.execute(
        "INSERT INTO shipment_events (shipment_id, at, status, text, location, source, email_id, client_name)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            id,
            event.at,
            event.status.id(),
            event.text,
            event.location,
            event.source,
            event.email_id,
            event.client_name
        ],
    )?;
    let (status, status_at): (String, i64) =
        tx.query_row("SELECT status, status_at FROM shipments WHERE id = ?1", [id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    let current = status_of(&status)?;
    // An event ahead of now counts as now, so it cannot hold the status against later news.
    let at = event.at.min(now());
    if at >= status_at && current.moves_to(event.status) {
        let delivered = (event.status == ShipmentStatus::Delivered).then_some(at);
        tx.execute(
            "UPDATE shipments SET status = ?2, status_at = ?3, delivered_at = coalesce(?4, delivered_at) WHERE id = ?1",
            params![id, event.status.id(), at, delivered],
        )?;
    }
    tx.execute("UPDATE shipments SET updated_at = ?2 WHERE id = ?1", params![id, now()])?;
    Ok(true)
}

fn count(tx: &Connection, account_id: i64) -> Result<i64> {
    Ok(tx.query_row("SELECT count(*) FROM shipments WHERE account_id = ?1", [account_id], |row| row.get(0))?)
}

/// Whether a shipment from mail fits: at [`MAX_PER_ACCOUNT`] the oldest done shipment, or else
/// the oldest without news for [`ROOM_STALE_SECS`], makes room, so a flood of mail cannot keep
/// new parcels out until pruning.
fn room(tx: &Transaction<'_>, account_id: i64) -> Result<bool> {
    if count(tx, account_id)? < MAX_PER_ACCOUNT {
        return Ok(true);
    }
    let oldest: Option<i64> = tx
        .query_row(
            "SELECT id FROM shipments s WHERE account_id = ?1 AND merged_into IS NULL
               AND NOT EXISTS (SELECT 1 FROM shipments c WHERE c.merged_into = s.id)
               AND (status IN ('delivered', 'returned', 'cancelled') OR updated_at < ?2)
             ORDER BY status IN ('delivered', 'returned', 'cancelled') DESC, updated_at, id LIMIT 1",
            params![account_id, now() - ROOM_STALE_SECS],
            |row| row.get(0),
        )
        .optional()?;
    match oldest {
        Some(id) => destroy(tx, account_id, id).map(|_| true),
        None => Ok(false),
    }
}

#[allow(clippy::too_many_arguments)]
fn insert(
    tx: &Connection,
    account_id: i64,
    carrier: &str,
    number: Option<&str>,
    tracking_url: Option<&str>,
    merchant: Option<&str>,
    order_ref: Option<&str>,
    status: ShipmentStatus,
    at: i64,
    title: Option<&str>,
) -> Result<i64> {
    let now = now();
    tx.execute(
        "INSERT INTO shipments (account_id, carrier, number, tracking_url, merchant, order_ref, status, status_at,
                                title, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
        params![account_id, carrier, number, tracking_url, merchant, order_ref, status.id(), at, title, now],
    )?;
    Ok(tx.last_insert_rowid())
}

/// The status, when it was reached and when delivered, after events in the order they came.
fn play(events: impl IntoIterator<Item = (i64, ShipmentStatus)>) -> Option<(ShipmentStatus, i64, Option<i64>)> {
    let mut state: Option<(ShipmentStatus, i64, Option<i64>)> = None;
    for (at, status) in events {
        let at = at.min(now());
        let delivered = (status == ShipmentStatus::Delivered).then_some(at);
        state = match state {
            None => Some((status, at, delivered)),
            Some((current, current_at, done)) if at >= current_at && current.moves_to(status) => {
                Some((status, at, delivered.or(done)))
            }
            keep => keep,
        };
    }
    state
}

/// Works the status out again from the events left, in the order they came, by the rules of
/// [`add_event`]. With none left the status stays.
fn replay(tx: &Connection, id: i64) -> Result<()> {
    let mut stmt = tx.prepare_cached("SELECT at, status FROM shipment_events WHERE shipment_id = ?1 ORDER BY id")?;
    let events: Vec<(i64, String)> =
        stmt.query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let events = events.into_iter().map(|(at, status)| Ok((at, status_of(&status)?)));
    let events: Vec<(i64, ShipmentStatus)> = events.collect::<rusqlite::Result<_>>()?;
    if let Some((status, at, delivered)) = play(events) {
        tx.execute(
            "UPDATE shipments SET status = ?2, status_at = ?3, delivered_at = ?4 WHERE id = ?1",
            params![id, status.id(), at, delivered],
        )?;
    }
    Ok(())
}

/// The shipments of an account whose events name `email_id`, oldest first.
fn mail_shipments(conn: &Connection, account_id: i64, email_id: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT e.shipment_id FROM shipment_events e JOIN shipments s ON s.id = e.shipment_id
         WHERE e.email_id = ?1 AND s.account_id = ?2 ORDER BY e.shipment_id",
    )?;
    Ok(stmt.query_map(params![email_id, account_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

/// Moves one mail from the tracking mailbox back to `to` (the Inbox). Returns the modseq it used.
fn move_mail_back(tx: &Transaction<'_>, account_id: i64, email_id: i64, to: Option<i64>) -> Result<Option<i64>> {
    let (Some(from), Some(to)) = (role_mailbox(tx, account_id, MailboxRole::Shipments)?, to) else {
        return Ok(None);
    };
    let there: bool = tx
        .prepare_cached("SELECT 1 FROM email_mailboxes WHERE email_id = ?1 AND mailbox_id = ?2")?
        .exists(params![email_id, from])?;
    if !there {
        return Ok(None);
    }
    let mut batch = Batch { by_hand: false, by_server: true, ..Batch::new(account_id) };
    let mailboxes = MailboxesChange::Patch(vec![(from, false), (to, true)]);
    update_one(tx, &mut batch, &EmailUpdate { id: email_id, mailboxes, ..Default::default() })?;
    Ok(batch.modseq)
}

/// What [`Store::record_shipment_asked`] did: the shipment the mail is about now (`None` when it
/// names no number and no order), whether it is new, and the sender it learned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedShipment {
    pub id: Option<i64>,
    pub created: bool,
    pub learned_sender: Option<String>,
}

/// Other orders of one mail looked at for a shared parcel.
const MAX_MORE_ORDERS: usize = 10;

/// Puts what one mail tells into the account's shipments. Returns the last modseq it used, if any.
#[allow(clippy::too_many_arguments)]
fn record_mail(
    tx: &Transaction<'_>,
    account_id: i64,
    email_id: i64,
    received_at: i64,
    subject: &str,
    facts: &ShipmentFacts,
    source: &str,
    authenticated: bool,
) -> Result<Option<i64>> {
    if !enabled(tx, account_id)? {
        return Ok(None);
    }
    let carrier = facts.carrier.as_ref().map(Carrier::id);
    let merchant = facts.merchant.as_deref().and_then(|merchant| clipped(merchant, TITLE_MAX_CHARS));
    let order_ref = facts.order_ref.as_deref().and_then(|order| clipped(order, NUMBER_MAX_CHARS));
    let mut numbers: Vec<&str> =
        facts.numbers.iter().map(String::as_str).filter(|number| number.chars().count() <= NUMBER_MAX_CHARS).collect();
    if numbers.is_empty() && order_ref.is_none() {
        return Ok(None);
    }
    // What the person said is no parcel stays none: the mail, its sender, the order, the number.
    let sender: Option<String> = tx
        .query_row("SELECT lower(json_extract(from_addr, '$[0].email')) FROM emails WHERE id = ?1", [email_id], |row| {
            row.get(0)
        })
        .optional()?
        .flatten();
    let named = numbers.len();
    for number in std::mem::take(&mut numbers) {
        if !ignored(tx, account_id, "number", number)? {
            numbers.push(number);
        }
    }
    if ignored(tx, account_id, "email", &email_id.to_string())?
        || sender.as_deref().is_some_and(|sender| ignored(tx, account_id, "sender", sender).unwrap_or(false))
        || order_ref.as_deref().is_some_and(|order| ignored(tx, account_id, "order", order).unwrap_or(false))
        || (named > 0 && numbers.is_empty())
    {
        return Ok(None);
    }
    let tz = timezone(tx, account_id)?;
    let status =
        facts.status.unwrap_or(if numbers.is_empty() { ShipmentStatus::Ordered } else { ShipmentStatus::Shipped });
    let event = ShipmentEvent {
        at: received_at,
        status,
        text: clipped(subject, TEXT_MAX_CHARS),
        location: None,
        source: source.into(),
        email_id: Some(email_id),
        client_name: None,
    };
    // Candidates of a query whose shop is the mail's ([`same_merchant`]); `open` lets a card or
    // a mail without a shop through.
    let of_shop = |rows: Vec<(i64, Option<String>)>, open: bool| -> Vec<i64> {
        let fits = |theirs: &Option<String>| match (theirs, &merchant) {
            (Some(theirs), Some(ours)) => same_merchant(theirs, ours),
            _ => open,
        };
        rows.into_iter().filter(|(_, theirs)| fits(theirs)).map(|(id, _)| id).collect()
    };
    let order_of = |tx: &Connection, number_is_null: bool| -> Result<Vec<i64>> {
        if let Some(order_ref) = &order_ref {
            let mut stmt = tx.prepare_cached(
                "SELECT id, merchant FROM shipments WHERE account_id = ?1 AND order_ref = ?2
               AND (?3 = 0 OR number IS NULL)
             ORDER BY id",
            )?;
            let rows =
                stmt.query_map(params![account_id, order_ref, number_is_null], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let ids = of_shop(rows.collect::<rusqlite::Result<_>>()?, true);
            if !ids.is_empty() {
                return Ok(ids);
            }
        }
        // A shop may split one order (Amazon, by seller) and name another number in the shipping
        // mail: the same quoted item in the subject of an open order of the last 30 days ties them.
        // Only authenticated mail: an item name is easier to guess than an order number.
        let Some(item) = quoted_item(subject).filter(|_| authenticated) else { return Ok(Vec::new()) };
        let mut stmt = tx.prepare_cached(
            "SELECT DISTINCT s.id, s.merchant FROM shipments s JOIN shipment_events e ON e.shipment_id = s.id
             WHERE s.account_id = ?1 AND (?2 = 0 OR s.number IS NULL)
               AND s.status NOT IN ('delivered', 'returned', 'cancelled') AND s.status_at >= ?3
               AND e.email_id IS NOT NULL AND instr(e.text, ?4) > 0
             ORDER BY s.id",
        )?;
        let since = received_at - 30 * 86_400;
        let rows =
            stmt.query_map(params![account_id, number_is_null, since, item], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(of_shop(rows.collect::<rusqlite::Result<_>>()?, false))
    };
    // A carrier's mail names the shop but no order („Ihre Beispielshop Sendung“): when exactly one
    // order of that shop from the last 30 days still waits for its number, it is that one.
    let waiting_order = |tx: &Connection| -> Result<Option<i64>> {
        // Only the rules on the carrier's own authenticated mail: anybody else could name a shop
        // and a number that checks out, and so take the order's card.
        let from_carrier = sender
            .as_deref()
            .and_then(|sender| sender.rsplit_once('@'))
            .is_some_and(|(_, host)| Carrier::of_host(host).is_some());
        if order_ref.is_some() || merchant.is_none() || !authenticated || source != "mail" || !from_carrier {
            return Ok(None);
        }
        let mut stmt = tx.prepare_cached(
            "SELECT id, merchant FROM shipments WHERE account_id = ?1 AND number IS NULL AND merchant IS NOT NULL
               AND status NOT IN ('delivered', 'returned', 'cancelled') AND status_at BETWEEN ?2 AND ?3",
        )?;
        let rows = stmt.query_map(params![account_id, received_at - 30 * 86_400, received_at], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        let ids = of_shop(rows.collect::<rusqlite::Result<_>>()?, false);
        Ok(if ids.len() == 1 { Some(ids[0]) } else { None })
    };

    // A mail read before (by the rules, the model, a look back) is about the cards it made then:
    // reading it again only fills what is missing there and never makes another card.
    let seen: Vec<i64> = {
        let mut stmt = tx.prepare_cached(
            "SELECT DISTINCT e.shipment_id FROM shipment_events e JOIN shipments s ON s.id = e.shipment_id
             WHERE e.email_id = ?1 AND s.account_id = ?2 ORDER BY e.shipment_id",
        )?;
        stmt.query_map(params![email_id, account_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    if let ([card], [number]) = (seen.as_slice(), numbers.as_slice()) {
        // The one number the rules missed, unless another card has it.
        tx.execute(
            "UPDATE shipments SET number = ?2, carrier = coalesce(?3, carrier), tracking_url = coalesce(?4, tracking_url)
             WHERE id = ?1 AND number IS NULL
               AND NOT EXISTS (SELECT 1 FROM shipments WHERE account_id = ?5 AND number = ?2)",
            params![card, number, carrier, carrier_tracking(facts, number, 1), account_id],
        )?;
    }

    // Which shipments the mail is about, and whether each is new.
    let mut targets: Vec<(i64, bool)> = seen.iter().map(|id| (*id, false)).collect();
    if !seen.is_empty() {
        numbers.clear();
    } else if numbers.is_empty() {
        targets.extend(order_of(tx, false)?.into_iter().map(|id| (id, false)));
    }
    for number in &numbers {
        // Rule 1: the same number of the same carrier, or of any carrier when the mail names none.
        let known: Option<i64> = tx
            .query_row(
                "SELECT id FROM shipments WHERE account_id = ?1 AND number = ?2 AND (?3 IS NULL OR carrier = ?3)
                 ORDER BY id LIMIT 1",
                params![account_id, number, carrier],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = known {
            targets.push((id, false));
            continue;
        }
        // Rules 2 and 3: the order confirmation becomes the shipment once its number comes.
        let order = match order_of(tx, true)?.into_iter().next() {
            Some(id) => Some(id),
            None => waiting_order(tx)?,
        };
        if let Some(id) = order {
            // The carrier's page replaces the shop's link the order had.
            tx.execute(
                "UPDATE shipments SET number = ?2, carrier = coalesce(?3, carrier), tracking_url = coalesce(?4, tracking_url)
                 WHERE id = ?1",
                params![id, number, carrier, carrier_tracking(facts, number, numbers.len())],
            )?;
            targets.push((id, false));
            continue;
        }
        if !room(tx, account_id)? {
            break;
        }
        let tracking = carrier_tracking(facts, number, numbers.len());
        let id = insert(
            tx,
            account_id,
            carrier.unwrap_or("other"),
            Some(number),
            tracking.as_deref(),
            merchant.as_deref(),
            order_ref.as_deref(),
            status,
            received_at,
            None,
        )?;
        targets.push((id, true));
    }
    if seen.is_empty() && numbers.is_empty() && targets.is_empty() && room(tx, account_id)? {
        let id = insert(
            tx,
            account_id,
            carrier.unwrap_or("other"),
            None,
            facts.tracking_url.as_deref(),
            merchant.as_deref(),
            order_ref.as_deref(),
            status,
            received_at,
            None,
        )?;
        targets.push((id, true));
    }

    let expected = facts.expected.and_then(|window| {
        let day = resolve(window.day, received_at, tz)?;
        let time = |time: Option<(u32, u32)>| time.map(|(hour, minute)| format!("{hour:02}:{minute:02}"));
        Some((day.to_string(), time(window.from), time(window.to)))
    });
    let pickup = facts.pickup.as_ref().map(|pickup| pickup_of(pickup, received_at, tz));
    let mut last = None;
    let first = targets.first().map(|(id, _)| *id);
    for (id, created) in targets {
        // Whoever knows a number could forge its end; only mail that proves its sender says so.
        if !created && !authenticated && status.is_done() {
            continue;
        }
        let before = print(tx, id)?;
        let added = add_event(tx, id, &event)?;
        // The model read a status in a mail the rules found none in.
        if !added && source == "ai" && facts.status.is_some() {
            tx.execute(
                "UPDATE shipment_events SET status = ?3 WHERE shipment_id = ?1 AND email_id = ?2 AND source != 'client'",
                params![id, email_id, status.id()],
            )?;
            replay(tx, id)?;
        }
        let number: Option<String> =
            tx.query_row("SELECT number FROM shipments WHERE id = ?1", [id], |row| row.get(0))?;
        let tracking = match number.as_deref() {
            Some(number) => carrier_tracking(facts, number, numbers.len()),
            // Without a number, only the shop's own tracker (Amazon delivering itself).
            None => facts.tracking_url.clone(),
        };
        // What the newest mail says wins; an older one only fills in what is missing.
        let newest: bool = added
            && tx.query_row(
                "SELECT status_at <= ?2 FROM shipments WHERE id = ?1",
                params![id, received_at],
                |row| row.get(0),
            )?;
        let (day, from, to) = match &expected {
            Some((day, from, to)) => (Some(day.clone()), from.clone(), to.clone()),
            None => (None, None, None),
        };
        let pickup_json = pickup.as_ref().map(|pickup| serde_json::to_string(pickup).unwrap_or_default());
        let shop = facts.shop_tracking_url.as_deref().filter(|url| authenticated && url.len() <= SHOP_URL_MAX_BYTES);
        tx.execute(
            "UPDATE shipments SET
                carrier = CASE WHEN carrier = 'other' AND ?2 IS NOT NULL THEN ?2 ELSE carrier END,
                tracking_url = coalesce(tracking_url, ?3),
                merchant = coalesce(merchant, ?4),
                order_ref = coalesce(order_ref, ?5),
                expected_day = CASE WHEN ?6 IS NOT NULL AND (?9 OR expected_day IS NULL) THEN ?6 ELSE expected_day END,
                expected_from = CASE WHEN ?6 IS NOT NULL AND (?9 OR expected_day IS NULL) THEN ?7 ELSE expected_from END,
                expected_to = CASE WHEN ?6 IS NOT NULL AND (?9 OR expected_day IS NULL) THEN ?8 ELSE expected_to END,
                pickup_json = CASE WHEN ?10 IS NOT NULL AND (?9 OR pickup_json IS NULL) THEN ?10 ELSE pickup_json END,
                shop_tracking_url = CASE WHEN ?11 IS NOT NULL AND (?9 OR shop_tracking_url IS NULL) THEN ?11
                                         ELSE shop_tracking_url END
             WHERE id = ?1",
            params![id, carrier, tracking, merchant, order_ref, day, from, to, newest, pickup_json, shop],
        )?;
        if !added && !created && print(tx, id)? == before {
            continue;
        }
        last = Some(changed(tx, account_id, id, if created { "created" } else { "updated" })?);
    }
    // One parcel can carry several orders (Amazon: the shipment of one order, the items of
    // another): the other order's one open card of the last 30 days goes into this one, as
    // `mergeIds` would. Only on the mail's first reading, only from authenticated mail (anyone can
    // name an order number), and never two cards the person took apart.
    if let (true, true, Some(first)) = (seen.is_empty(), authenticated, first) {
        let into = parent_of(tx, first)?.unwrap_or(first);
        let mut stmt = tx.prepare_cached(
            "SELECT id, merchant FROM shipments
             WHERE account_id = ?1 AND order_ref = ?2 AND merged_into IS NULL AND id != ?3
               AND status NOT IN ('delivered', 'returned', 'cancelled') AND status_at >= ?4
             ORDER BY id",
        )?;
        let mut merged = false;
        for order in facts.more_orders.iter().take(MAX_MORE_ORDERS) {
            if ignored(tx, account_id, "order", order)? {
                continue;
            }
            let rows = stmt.query_map(params![account_id, order, into, received_at - 30 * 86_400], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
            let [other] = of_shop(rows.collect::<rusqlite::Result<_>>()?, false)[..] else { continue };
            if ignored(tx, account_id, "apart", &format!("{into}:{other}"))?
                || ignored(tx, account_id, "apart", &format!("{other}:{into}"))?
            {
                continue;
            }
            tx.execute("UPDATE shipments SET merged_into = ?1 WHERE id = ?2", params![into, other])?;
            tx.execute("UPDATE shipments SET merged_into = ?1 WHERE merged_into = ?2", params![into, other])?;
            let modseq = next_modseq(tx, account_id)?;
            record_change(tx, account_id, modseq, "Shipment", other, "destroyed")?;
            merged = true;
        }
        if merged {
            last = Some(changed(tx, account_id, into, "updated")?);
        }
    }
    Ok(last)
}

/// The item a subject names in quotes („Wasserkocher“ or "Wasserkocher"), quotes included, when
/// it is long enough to tell one item from another.
fn quoted_item(subject: &str) -> Option<&str> {
    let (open, close) = [('„', '“'), ('"', '"'), ('“', '”')].into_iter().find(|(open, _)| subject.contains(*open))?;
    let start = subject.find(open)?;
    let inner = start + open.len_utf8();
    let end = inner + subject[inner..].find(close)? + close.len_utf8();
    (subject[inner..end - close.len_utf8()].chars().count() >= 4).then(|| &subject[start..end])
}

/// The link to follow a shipment: the carrier's own page, else the mail's (which `shipment` only
/// takes from the carrier's own domain) when it names one shipment.
fn carrier_tracking(facts: &ShipmentFacts, number: &str, numbers: usize) -> Option<String> {
    let own = facts.carrier.as_ref().and_then(|carrier| carrier.tracking_url(number));
    own.or_else(|| facts.tracking_url.clone().filter(|_| numbers == 1))
}

fn load(conn: &Connection, account_id: i64, ids: Option<&[i64]>) -> Result<Vec<Shipment>> {
    let ids_json = ids.map(|ids| serde_json::to_string(ids).unwrap_or_else(|_| "[]".into()));
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM shipments
         WHERE account_id = ?1 AND merged_into IS NULL AND (?2 IS NULL OR id IN (SELECT value FROM json_each(?2)))
         ORDER BY id"
    ))?;
    let mut shipments: Vec<Shipment> =
        stmt.query_map(params![account_id, ids_json], from_row)?.collect::<rusqlite::Result<_>>()?;
    let mut merged =
        conn.prepare_cached(&format!("SELECT {COLUMNS} FROM shipments WHERE merged_into = ?1 ORDER BY id"))?;
    // With their row id: the status is played in the order the events came, as `replay` does.
    let mut events = conn.prepare_cached(
        "SELECT at, status, text, location, source, email_id, client_name, id FROM shipment_events
         WHERE shipment_id = ?1 OR shipment_id IN (SELECT id FROM shipments WHERE merged_into = ?1)
         ORDER BY at, id",
    )?;
    for shipment in &mut shipments {
        let rows: Vec<(i64, ShipmentEvent)> = events
            .query_map([shipment.id], |row| {
                let event = ShipmentEvent {
                    at: row.get(0)?,
                    status: status_of(&row.get::<_, String>(1)?)?,
                    text: row.get(2)?,
                    location: row.get(3)?,
                    source: row.get(4)?,
                    email_id: row.get(5)?,
                    client_name: row.get(6)?,
                };
                Ok((row.get(7)?, event))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let parts: Vec<Shipment> = merged.query_map([shipment.id], from_row)?.collect::<rusqlite::Result<_>>()?;
        if !parts.is_empty() {
            let mut order: Vec<(i64, i64, ShipmentStatus)> =
                rows.iter().map(|(id, event)| (*id, event.at, event.status)).collect();
            order.sort_by_key(|(id, ..)| *id);
            if let Some((status, at, delivered)) = play(order.into_iter().map(|(_, at, status)| (at, status))) {
                (shipment.status, shipment.status_at, shipment.delivered_at) = (status, at, delivered);
            }
        }
        for part in parts {
            // One parcel under two cards: what this one lacks, the merged one fills in.
            if shipment.number.is_none() && part.number.is_some() {
                shipment.carrier = part.carrier.clone();
                shipment.number = part.number.clone();
                shipment.tracking_url = part.tracking_url.clone();
                shipment.looked_up_at = part.looked_up_at;
                shipment.lookup_error = part.lookup_error.clone();
            }
            if shipment.expected_day.is_none() {
                shipment.expected_day = part.expected_day;
                shipment.expected_from = part.expected_from;
                shipment.expected_to = part.expected_to;
            }
            shipment.merchant = shipment.merchant.take().or_else(|| part.merchant.clone());
            shipment.order_ref = shipment.order_ref.take().or_else(|| part.order_ref.clone());
            shipment.pickup = shipment.pickup.take().or(part.pickup);
            shipment.shop_tracking_url = shipment.shop_tracking_url.take().or(part.shop_tracking_url);
            shipment.updated_at = shipment.updated_at.max(part.updated_at);
            shipment.merged.push(MergedShipment {
                id: part.id,
                carrier: part.carrier,
                number: part.number,
                tracking_url: part.tracking_url,
                merchant: part.merchant,
                order_ref: part.order_ref,
            });
        }
        shipment.events = rows.into_iter().map(|(_, event)| event).collect();
    }
    Ok(shipments)
}

fn rescan_of(conn: &Connection, account_id: i64) -> Result<Option<ShipmentRescan>> {
    Ok(conn
        .query_row("SELECT since, started_at, found FROM shipment_rescans WHERE account_id = ?1", [account_id], |row| {
            Ok(ShipmentRescan { since: row.get(0)?, started_at: row.get(1)?, found: row.get(2)?, running: true })
        })
        .optional()?)
}

impl Store {
    /// Whether shipments are switched on for an account: on the server and by the person.
    pub async fn shipments_enabled(&self, account_id: i64) -> Result<bool> {
        if !self.shipments_allowed() {
            return Ok(false);
        }
        self.read(move |conn| enabled(conn, account_id)).await
    }

    /// Whether the admin allows shipments on this server. Off hides them everywhere but keeps
    /// what is stored, so switching on again brings them back.
    pub fn shipments_allowed(&self) -> bool {
        self.inner.shipments_allowed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The admin's switch for shipments on the whole server (`shipments.enabled`).
    pub fn set_shipments_allowed(&self, allowed: bool) {
        self.inner.shipments_allowed.store(allowed, std::sync::atomic::Ordering::Relaxed);
    }

    /// The time zone an account's shipment days and times are in.
    pub async fn shipment_timezone(&self, account_id: i64) -> Result<Tz> {
        self.read(move |conn| timezone(conn, account_id)).await
    }

    /// An account's shipments with their events, oldest first; `ids` narrows the list.
    pub async fn shipments(&self, account_id: i64, ids: Option<Vec<i64>>) -> Result<Vec<Shipment>> {
        self.read(move |conn| load(conn, account_id, ids.as_deref())).await
    }

    /// Puts what a mail tells about a shipment into the account's shipments, unless the person
    /// switched them off. `subject` becomes the event's text. Mail whose sender is not
    /// `authenticated` may add shipments but not mark a known one delivered, returned or cancelled.
    pub async fn record_shipment_mail(
        &self,
        account_id: i64,
        email_id: i64,
        received_at: i64,
        subject: String,
        facts: ShipmentFacts,
        authenticated: bool,
    ) -> Result<bool> {
        self.record_shipment(account_id, email_id, received_at, subject, facts, "mail", authenticated).await
    }

    /// [`Store::record_shipment_mail`] for what the model read in a mail the rules could not:
    /// its event's source is `ai`.
    pub async fn record_shipment_from_model(
        &self,
        account_id: i64,
        email_id: i64,
        received_at: i64,
        subject: String,
        facts: ShipmentFacts,
        authenticated: bool,
    ) -> Result<bool> {
        self.record_shipment(account_id, email_id, received_at, subject, facts, "ai", authenticated).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_shipment(
        &self,
        account_id: i64,
        email_id: i64,
        received_at: i64,
        subject: String,
        facts: ShipmentFacts,
        source: &'static str,
        authenticated: bool,
    ) -> Result<bool> {
        if !self.shipments_allowed() {
            return Ok(false);
        }
        let modseq = self
            .write(move |tx| {
                record_mail(tx, account_id, email_id, received_at, &subject, &facts, source, authenticated)
            })
            .await?;
        if let Some(modseq) = modseq {
            self.notify_change(account_id, modseq);
            self.hide_tracking_mail(account_id, email_id).await?;
        }
        Ok(modseq.is_some())
    }

    /// Takes a mail that made or moved a shipment out of the Inbox into the tracking mailbox, where
    /// apps show it with its shipment (docs/jmap-shipments.md, "Tracking mail"). A mail the
    /// person already filed elsewhere stays, and so does one in a shared Inbox (whoever shares it
    /// would lose the parcel) and one that is also an invoice.
    async fn hide_tracking_mail(&self, account_id: i64, email_id: i64) -> Result<bool> {
        let inbox = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT em.mailbox_id FROM email_mailboxes em JOIN mailboxes mb ON mb.id = em.mailbox_id
                         WHERE em.email_id = ?1 AND mb.account_id = ?2 AND mb.role = 'inbox'
                           AND NOT EXISTS (SELECT 1 FROM mailbox_acl a WHERE a.mailbox_id = em.mailbox_id)",
                        params![email_id, account_id],
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()?)
            })
            .await?;
        let Some(inbox) = inbox else { return Ok(false) };
        if self.reads_as_invoice(email_id).await? {
            return Ok(false);
        }
        let target = self.tracking_mailbox(account_id).await?;
        let mailboxes = MailboxesChange::Patch(vec![(inbox, false), (target, true)]);
        self.update_emails_by_server(account_id, vec![EmailUpdate { id: email_id, mailboxes, ..Default::default() }])
            .await?
            .pop()
            .unwrap_or(Ok(()))?;
        Ok(true)
    }

    /// Whether the label rules read a mail as an invoice. One that cannot be read counts as one:
    /// the answer decides whether it may leave the Inbox or go to the Trash with its parcel.
    async fn reads_as_invoice(&self, email_id: i64) -> Result<bool> {
        let hash: Option<String> = self
            .read(move |conn| {
                Ok(conn
                    .query_row("SELECT blob_hash FROM emails WHERE id = ?1", [email_id], |row| row.get(0))
                    .optional()?)
            })
            .await?;
        let Some(hash) = hash else { return Ok(true) };
        let raw = match self.blob_prefix(&BlobHash(hash), MAX_INVOICE_BYTES).await {
            Ok(raw) => raw,
            Err(err) => {
                tracing::warn!(%err, email = email_id, "a tracking mail could not be read and stays");
                return Ok(true);
            }
        };
        tokio::task::spawn_blocking(move || {
            // Unreadable counts as an invoice, see above.
            if crate::mime_limits::check(&raw).is_err() {
                return true;
            }
            let mut mail = uwumail_labels::Mail::parse(&raw);
            mail.from_trusted = true;
            let found = uwumail_labels::detect(uwumail_labels::Detector::Invoice, &mail);
            found.is_some_and(|found| found.confidence >= uwumail_labels::MAIN_THRESHOLD)
        })
        .await
        .map_err(|err| StoreError::Internal(err.to_string()))
    }

    /// Takes the tracking mail that came before tracking mail left the Inbox out of it, once per
    /// account (the accounts are listed by migration 0114). Returns how many mails moved.
    pub async fn hide_tracking_backlog(&self) -> Result<usize> {
        let due: Vec<(i64, Vec<i64>)> = self
            .read(|conn| {
                let accounts: Vec<i64> = conn
                    .prepare("SELECT account_id FROM shipment_mail_backlog ORDER BY account_id")?
                    .query_map([], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let mut stmt = conn.prepare(
                    "SELECT DISTINCT e.email_id FROM shipment_events e JOIN shipments s ON s.id = e.shipment_id
                     WHERE s.account_id = ?1 AND e.email_id IS NOT NULL",
                )?;
                let mut due = Vec::with_capacity(accounts.len());
                for account in accounts {
                    let mails = stmt.query_map([account], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
                    due.push((account, mails));
                }
                Ok(due)
            })
            .await?;
        let mut moved = 0;
        'accounts: for (account_id, mails) in due {
            for email_id in mails {
                match self.hide_tracking_mail(account_id, email_id).await {
                    Ok(hidden) => moved += usize::from(hidden),
                    // The account stays listed for the next round; the others go on.
                    Err(err) => {
                        tracing::warn!(%err, account = account_id, "moving an account's earlier tracking mail failed");
                        continue 'accounts;
                    }
                }
            }
            self.write(move |tx| {
                Ok(tx.execute("DELETE FROM shipment_mail_backlog WHERE account_id = ?1", [account_id])?)
            })
            .await?;
        }
        Ok(moved)
    }

    /// The person's tracking mailbox: the one with the role, else a folder "Pakete" in the Inbox
    /// without a role (which gets it), else a new one there (IMAP: `INBOX/Pakete`).
    pub async fn tracking_mailbox(&self, account_id: i64) -> Result<i64> {
        let role = MailboxRole::Shipments;
        // The mailbox found (with whether it has the role yet) and the Inbox it goes in.
        type Found = (Option<(i64, bool)>, Option<i64>);
        let find = move |conn: &Connection| -> Result<Found> {
            let archive = role_mailbox(conn, account_id, MailboxRole::Inbox)?;
            let found = conn
                .query_row(
                    "SELECT id, role IS NOT NULL FROM mailboxes WHERE account_id = ?1
                       AND (role = ?2 OR (role IS NULL AND parent_id IS ?3 AND name = ?4 COLLATE NOCASE))
                     ORDER BY role IS NULL, id LIMIT 1",
                    params![account_id, role.as_str(), archive, role.default_name()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            Ok((found, archive))
        };
        let archive = match self.read(find).await? {
            (Some((id, true)), _) => return Ok(id),
            (Some((id, false)), _) => {
                let update = crate::mutate::MailboxUpdate { role: Some(Some(role)), ..Default::default() };
                self.update_mailbox(account_id, id, update).await?;
                return Ok(id);
            }
            (None, archive) => archive,
        };
        match self.create_mailbox(account_id, role.default_name(), archive, Some(role), 8, true).await {
            Ok(id) => Ok(id),
            // Another delivery made it a moment ago.
            Err(err) => self.read(find).await?.0.map(|(id, _)| id).ok_or(err),
        }
    }

    /// A shipment an app adds by hand from its carrier and number.
    pub async fn create_shipment(
        &self,
        account_id: i64,
        carrier: Carrier,
        number: String,
        title: Option<String>,
        client_name: Option<String>,
        email_id: Option<i64>,
    ) -> Result<i64> {
        let number: String = number.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase();
        if number.is_empty()
            || number.chars().count() > NUMBER_MAX_CHARS
            || !number.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(StoreError::Invalid("a number has up to 40 letters, digits and -".into()));
        }
        let title = limited(title.as_deref(), TITLE_MAX_CHARS, "a title")?;
        let client_name = limited(client_name.as_deref(), CLIENT_MAX_CHARS, "the app")?;
        let (id, modseq) = self
            .write(move |tx| {
                if !enabled(tx, account_id)? {
                    return Err(StoreError::Rule {
                        code: "shipmentsOff",
                        message: "shipments are switched off for this account".into(),
                    });
                }
                let known: Option<i64> = tx
                    .query_row(
                        "SELECT id FROM shipments WHERE account_id = ?1 AND carrier = ?2 AND number = ?3",
                        params![account_id, carrier.id(), number],
                        |row| row.get(0),
                    )
                    .optional()?;
                // The mail the parcel was in („Als Paket erkennen“ found no number), the person's own.
                if let Some(email_id) = email_id {
                    let mine = tx
                        .prepare_cached("SELECT 1 FROM emails WHERE id = ?1 AND account_id = ?2")?
                        .exists(params![email_id, account_id])?;
                    if !mine {
                        return Err(StoreError::Invalid("emailId is no mail of this account".into()));
                    }
                    tx.execute(
                        "DELETE FROM shipment_ignored WHERE account_id = ?1 AND kind = 'email' AND value = ?2",
                        params![account_id, email_id.to_string()],
                    )?;
                }
                if known.is_some() {
                    return Err(StoreError::Rule {
                        code: "alreadyExists",
                        message: "this shipment is already there".into(),
                    });
                }
                if count(tx, account_id)? >= MAX_PER_ACCOUNT {
                    return Err(StoreError::Rule {
                        code: "overQuota",
                        message: format!("at most {MAX_PER_ACCOUNT} shipments"),
                    });
                }
                tx.execute(
                    "DELETE FROM shipment_ignored WHERE account_id = ?1 AND kind = 'number' AND value = ?2",
                    params![account_id, number],
                )?;
                let at = now();
                let tracking = carrier.tracking_url(&number);
                let id = insert(
                    tx,
                    account_id,
                    carrier.id(),
                    Some(&number),
                    tracking.as_deref(),
                    None,
                    None,
                    ShipmentStatus::Shipped,
                    at,
                    title.as_deref(),
                )?;
                let event = ShipmentEvent {
                    at,
                    status: ShipmentStatus::Shipped,
                    text: None,
                    location: None,
                    source: "client".into(),
                    email_id,
                    client_name,
                };
                add_event(tx, id, &event)?;
                Ok((id, changed(tx, account_id, id, "created")?))
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(id)
    }

    /// Changes the title or hidden flag of a shipment and adds the events an app reports.
    pub async fn update_shipment(
        &self,
        account_id: i64,
        id: i64,
        update: ShipmentUpdate,
        client_name: Option<String>,
    ) -> Result<()> {
        if update.add_events.len() > SHIPMENT_MAX_EVENTS as usize
            || update.remove_events.len() > SHIPMENT_MAX_EVENTS as usize
        {
            return Err(StoreError::Invalid(format!("at most {SHIPMENT_MAX_EVENTS} events at once")));
        }
        let title = match &update.title {
            Some(title) => Some(limited(title.as_deref(), TITLE_MAX_CHARS, "a title")?),
            None => None,
        };
        let client_name = limited(client_name.as_deref(), CLIENT_MAX_CHARS, "the app")?;
        let mut events = Vec::with_capacity(update.add_events.len());
        for event in &update.add_events {
            events.push(ShipmentEvent {
                at: event.at,
                status: event.status,
                text: limited(event.text.as_deref(), TEXT_MAX_CHARS, "an event's text")?,
                location: limited(event.location.as_deref(), LOCATION_MAX_CHARS, "a location")?,
                source: "client".into(),
                email_id: None,
                client_name: client_name.clone(),
            });
        }
        if update.merge.len() + update.unmerge.len() > MERGE_MAX || update.merge.contains(&id) {
            return Err(StoreError::Invalid(format!("at most {MERGE_MAX} other shipments at once")));
        }
        let hidden = update.hidden;
        let remove = update.remove_events;
        let (merge, unmerge) = (update.merge, update.unmerge);
        let modseq = self
            .write(move |tx| {
                let found: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM shipments WHERE id = ?1 AND account_id = ?2 AND merged_into IS NULL)",
                    params![id, account_id],
                    |row| row.get(0),
                )?;
                if !found {
                    return Err(StoreError::NotFound(format!("shipment {id}")));
                }
                for other in merge {
                    // The other card goes for the apps; its row, number and events stay inside this one.
                    let moved = tx.execute(
                        "UPDATE shipments SET merged_into = ?1 WHERE id = ?2 AND account_id = ?3 AND merged_into IS NULL",
                        params![id, other, account_id],
                    )?;
                    if moved == 0 {
                        return Err(StoreError::NotFound(format!("shipment {other}")));
                    }
                    tx.execute("UPDATE shipments SET merged_into = ?1 WHERE merged_into = ?2", params![id, other])?;
                    let modseq = next_modseq(tx, account_id)?;
                    record_change(tx, account_id, modseq, "Shipment", other, "destroyed")?;
                }
                for other in unmerge {
                    let moved = tx.execute(
                        "UPDATE shipments SET merged_into = NULL WHERE id = ?2 AND merged_into = ?1",
                        params![id, other],
                    )?;
                    if moved == 0 {
                        return Err(StoreError::NotFound(format!("shipment {other}")));
                    }
                    changed(tx, account_id, other, "created")?;
                    // Taken apart by the person: a later mail naming both orders does not merge them again.
                    ignore(tx, account_id, "apart", &format!("{id}:{other}"))?;
                }
                if let Some(title) = &title {
                    tx.execute("UPDATE shipments SET title = ?2 WHERE id = ?1", params![id, title])?;
                }
                if let Some(hidden) = hidden {
                    tx.execute("UPDATE shipments SET hidden = ?2 WHERE id = ?1", params![id, hidden])?;
                }
                let mut removed = 0;
                for (at, status) in &remove {
                    removed += tx.execute(
                        "DELETE FROM shipment_events
                         WHERE shipment_id = ?1 AND source = 'client' AND at = ?2 AND status = ?3",
                        params![id, at, status.id()],
                    )?;
                }
                if removed > 0 {
                    replay(tx, id)?;
                }
                // Oldest first, so the status moves on in order.
                let mut events = events;
                events.sort_by_key(|event| event.at);
                for event in &events {
                    add_event(tx, id, event)?;
                }
                tx.execute("UPDATE shipments SET updated_at = ?2 WHERE id = ?1", params![id, now()])?;
                changed(tx, account_id, id, "updated")
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    /// Deletes a shipment for good: its mails, numbers and order make no card again. With
    /// `ignore_senders` neither does any later mail of who sent them.
    pub async fn destroy_shipment(&self, account_id: i64, id: i64, ignore_senders: bool) -> Result<()> {
        let modseq = self
            .write(move |tx| {
                let cards: Vec<(Option<String>, Option<String>)> = {
                    let mut stmt = tx.prepare(
                        "SELECT number, order_ref FROM shipments
                         WHERE account_id = ?2 AND (id = ?1 OR merged_into = ?1)
                           AND EXISTS (SELECT 1 FROM shipments WHERE id = ?1 AND merged_into IS NULL)",
                    )?;
                    let rows = stmt.query_map(params![id, account_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
                    rows.collect::<rusqlite::Result<_>>()?
                };
                if cards.is_empty() {
                    return Err(StoreError::NotFound(format!("shipment {id}")));
                }
                for (number, order) in &cards {
                    if let Some(number) = number {
                        ignore(tx, account_id, "number", number)?;
                    }
                    if let Some(order) = order {
                        ignore(tx, account_id, "order", order)?;
                    }
                }
                let mails: Vec<(i64, Option<String>)> = {
                    let mut stmt = tx.prepare(
                        "SELECT DISTINCT e.email_id, lower(json_extract(m.from_addr, '$[0].email'))
                         FROM shipment_events e JOIN shipments s ON s.id = e.shipment_id JOIN emails m ON m.id = e.email_id
                         WHERE s.id = ?1 OR s.merged_into = ?1",
                    )?;
                    stmt.query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?
                };
                for (email, sender) in &mails {
                    ignore(tx, account_id, "email", &email.to_string())?;
                    // Never a carrier's address: that would hide every shop's parcels it carries.
                    let carrier = |sender: &&str| sender.rsplit_once('@').is_some_and(|(_, host)| Carrier::of_host(host).is_some());
                    if let Some(sender) = sender.as_deref().filter(|sender| ignore_senders && !carrier(sender)) {
                        ignore(tx, account_id, "sender", sender)?;
                        tx.execute(
                            "DELETE FROM shipment_ignored WHERE account_id = ?1 AND kind = 'learned' AND value = ?2",
                            params![account_id, sender],
                        )?;
                    }
                }
                // No parcel after all: its mail is the person's again.
                let inbox = role_mailbox(tx, account_id, MailboxRole::Inbox)?;
                let moved = move_tracking_mails(tx, account_id, tracking_mails(tx, id, false)?, inbox)?;
                Ok((moved, destroy(tx, account_id, id)?))
            })
            .await?;
        let (moved, modseq) = modseq;
        if let Some(moved) = moved {
            self.notify_change(account_id, moved);
        }
        self.notify_change(account_id, modseq);
        Ok(())
    }

    /// The senders whose mail makes no shipments for an account, oldest first.
    pub async fn shipment_ignored_senders(&self, account_id: i64) -> Result<Vec<IgnoredSender>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT id, value FROM shipment_ignored WHERE account_id = ?1 AND kind = 'sender' ORDER BY id",
            )?;
            let rows =
                stmt.query_map([account_id], |row| Ok(IgnoredSender { id: row.get(0)?, sender: row.get(1)? }))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Takes senders off that list again; unknown ids are passed over.
    pub async fn remove_shipment_ignored_senders(&self, account_id: i64, ids: Vec<i64>) -> Result<()> {
        self.write(move |tx| {
            for id in ids {
                tx.execute(
                    "DELETE FROM shipment_ignored WHERE id = ?1 AND account_id = ?2 AND kind = 'sender'",
                    params![id, account_id],
                )?;
            }
            Ok(())
        })
        .await
    }

    /// The senders the person taught that their mail is about parcels („Künftige Mails von diesem
    /// Absender auch erkennen“), oldest first (`Shipment/learned`).
    pub async fn shipment_learned_senders(&self, account_id: i64) -> Result<Vec<IgnoredSender>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT id, value FROM shipment_ignored WHERE account_id = ?1 AND kind = 'learned' ORDER BY id",
            )?;
            let rows =
                stmt.query_map([account_id], |row| Ok(IgnoredSender { id: row.get(0)?, sender: row.get(1)? }))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Takes taught senders off again; unknown ids are passed over.
    pub async fn remove_shipment_learned_senders(&self, account_id: i64, ids: Vec<i64>) -> Result<()> {
        self.write(move |tx| {
            for id in ids {
                tx.execute(
                    "DELETE FROM shipment_ignored WHERE id = ?1 AND account_id = ?2 AND kind = 'learned'",
                    params![id, account_id],
                )?;
            }
            Ok(())
        })
        .await
    }

    /// Whether the person taught that mail from `sender` is about parcels.
    pub async fn shipment_sender_learned(&self, account_id: i64, sender: String) -> Result<bool> {
        let sender = sender.to_lowercase();
        self.read(move |conn| ignored(conn, account_id, "learned", &sender)).await
    }

    /// Notes a parcel in one mail because the person says it is one („Als Paket erkennen“,
    /// docs/jmap-shipments.md, `Shipment/fromEmail`): what said otherwise before (the mail, its
    /// sender, the number or order put aside as „Kein Paket“) is lifted, and the event is the
    /// person's (`client`), so a look back or a later reading never takes it away. With
    /// `learn_sender` the sender's later mail passes as parcel mail too. `facts` without a number
    /// and an order make no shipment.
    pub async fn record_shipment_asked(
        &self,
        account_id: i64,
        email_id: i64,
        facts: ShipmentFacts,
        learn_sender: bool,
        client_name: Option<String>,
    ) -> Result<AskedShipment> {
        let client_name = limited(client_name.as_deref(), CLIENT_MAX_CHARS, "the app")?;
        let (asked, modseq) = self
            .write(move |tx| {
                if !enabled(tx, account_id)? {
                    return Err(StoreError::Rule {
                        code: "shipmentsOff",
                        message: "shipments are switched off for this account".into(),
                    });
                }
                let (received_at, subject, sender): (i64, String, Option<String>) = tx
                    .query_row(
                        "SELECT received_at, subject, lower(json_extract(from_addr, '$[0].email'))
                         FROM emails WHERE id = ?1 AND account_id = ?2",
                        params![email_id, account_id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()?
                    .ok_or_else(|| StoreError::NotFound(format!("email {email_id}")))?;
                let lift = |kind: &str, value: &str| {
                    tx.execute(
                        "DELETE FROM shipment_ignored WHERE account_id = ?1 AND kind = ?2 AND value = ?3",
                        params![account_id, kind, value],
                    )
                };
                lift("email", &email_id.to_string())?;
                for number in &facts.numbers {
                    lift("number", number)?;
                }
                if let Some(order) = &facts.order_ref {
                    lift("order", order)?;
                }
                let mut learned = None;
                if let Some(sender) = sender.as_deref().filter(|sender| sender.contains('@')) {
                    lift("sender", sender)?;
                    // Only a sender learned now: „Rückgängig“ with forgetSender must not forget one
                    // taught before (security review 0.62.0, S-L1).
                    if learn_sender && ignore(tx, account_id, "learned", sender)? {
                        learned = Some(sender.to_owned());
                    }
                }
                // New rows get ids above the highest one, so a card at or below it was there before.
                let newest: i64 = tx.query_row("SELECT coalesce(max(id), 0) FROM shipments", [], |row| row.get(0))?;
                let mut modseq = None;
                if !facts.numbers.is_empty() || facts.order_ref.is_some() {
                    // The person vouches for the mail, so it may also end a parcel.
                    modseq = record_mail(tx, account_id, email_id, received_at, &subject, &facts, "client", true)?;
                    tx.execute(
                        "UPDATE shipment_events SET client_name = ?2
                         WHERE email_id = ?1 AND source = 'client' AND client_name IS NULL",
                        params![email_id, client_name],
                    )?;
                }
                let after = mail_shipments(tx, account_id, email_id)?;
                let id = after.first().map(|id| parent_of(tx, *id).map(|parent| parent.unwrap_or(*id))).transpose()?;
                let created = id.is_some_and(|id| id > newest);
                Ok((AskedShipment { id, created, learned_sender: learned }, modseq))
            })
            .await?;
        if let Some(modseq) = modseq {
            self.notify_change(account_id, modseq);
            self.hide_tracking_mail(account_id, email_id).await?;
        }
        Ok(asked)
    }

    /// Takes back what [`Store::record_shipment_asked`] did with a mail (the app's „Rückgängig“):
    /// the events it noted from the mail go, a shipment left without events goes as if never found
    /// (no „Kein Paket“ is noted) and its mail returns to the Inbox; with `forget_sender` the sender
    /// is no longer taught. A parcel the person made by hand for the mail stays (S-L2).
    // shortcut: the „Kein Paket“ entries the recognising lifted are not noted again (nothing records
    // which were lifted); store them with the event if undo should restore them.
    pub async fn undo_shipment_asked(&self, account_id: i64, email_id: i64, forget_sender: bool) -> Result<()> {
        let modseqs = self
            .write(move |tx| {
                let mut modseqs = Vec::new();
                let mut undone = false;
                for id in mail_shipments(tx, account_id, email_id)? {
                    let removed = tx.execute(
                        // Recognising notes the event at the mail's arrival (`record_mail`), a parcel
                        // made by hand for the mail (`Shipment/set`) at the moment it was made.
                        "DELETE FROM shipment_events WHERE shipment_id = ?1 AND email_id = ?2 AND source = 'client'
                           AND at = (SELECT received_at FROM emails WHERE id = ?2)",
                        params![id, email_id],
                    )?;
                    if removed == 0 {
                        continue;
                    }
                    undone = true;
                    let left: i64 =
                        tx.query_row("SELECT count(*) FROM shipment_events WHERE shipment_id = ?1", [id], |row| {
                            row.get(0)
                        })?;
                    if left == 0 {
                        modseqs.push(destroy(tx, account_id, id)?);
                    } else {
                        replay(tx, id)?;
                        modseqs.push(changed(tx, account_id, id, "updated")?);
                    }
                }
                // A mail no shipment names any more leaves the tracking mailbox, also when the
                // shipment it joined lives on with other mail.
                if undone && mail_shipments(tx, account_id, email_id)?.is_empty() {
                    let inbox = role_mailbox(tx, account_id, MailboxRole::Inbox)?;
                    modseqs.extend(move_mail_back(tx, account_id, email_id, inbox)?);
                }
                if forget_sender {
                    tx.execute(
                        "DELETE FROM shipment_ignored WHERE account_id = ?1 AND kind = 'learned'
                           AND value = (SELECT lower(json_extract(from_addr, '$[0].email')) FROM emails
                                        WHERE id = ?2 AND account_id = ?1)",
                        params![account_id, email_id],
                    )?;
                }
                Ok(modseqs)
            })
            .await?;
        for modseq in modseqs {
            self.notify_change(account_id, modseq);
        }
        Ok(())
    }

    /// The other mails of the shipments a mail told of (merged ones included), newest first, at
    /// most 20: where a sending service's mail finds its shop (docs/sender-logos.md).
    pub async fn shipment_sibling_mails(&self, account_id: i64, email_id: i64) -> Result<Vec<i64>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT DISTINCT e2.email_id FROM shipment_events e1
                 JOIN shipments s1 ON s1.id = e1.shipment_id AND s1.account_id = ?1
                 JOIN shipments s2 ON coalesce(s2.merged_into, s2.id) = coalesce(s1.merged_into, s1.id)
                 JOIN shipment_events e2 ON e2.shipment_id = s2.id
                 WHERE e1.email_id = ?2 AND e2.email_id IS NOT NULL AND e2.email_id != ?2
                 ORDER BY e2.email_id DESC LIMIT 20",
            )?;
            Ok(stmt.query_map(params![account_id, email_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Deletes delivered, returned and cancelled shipments after [`SHIPMENT_DONE_SECS`] and the
    /// others after [`SHIPMENT_STALE_SECS`] without news. Returns how many went.
    pub async fn prune_shipments(&self) -> Result<usize> {
        let now = now();
        // Which mails may go to the Trash is read from their files, outside the write. A mail not
        // seen here is archived.
        let leaving: Vec<i64> = self
            .read(move |conn| {
                let mut mails = Vec::new();
                for (id, account_id) in stale_shipments(conn, now)? {
                    if !preference_on(conn, account_id, ARCHIVE_PREFERENCE)? {
                        // Shared ones too: the other shipment may go in this run as well.
                        mails.extend(tracking_mails(conn, id, true)?);
                    }
                }
                Ok(mails)
            })
            .await?;
        let mut for_trash = std::collections::HashSet::new();
        for email_id in leaving {
            if !self.reads_as_invoice(email_id).await? {
                for_trash.insert(email_id);
            }
        }
        let gone = self
            .write(move |tx| {
                let stale = stale_shipments(tx, now)?;
                tx.execute(
                    "DELETE FROM shipment_ignored WHERE kind NOT IN ('sender', 'learned') AND created_at < ?1",
                    [now - IGNORED_SECS],
                )?;
                let mut gone = Vec::with_capacity(stale.len());
                let mut moved = Vec::new();
                for (id, account_id) in stale {
                    // With the archive, the tracking mail goes to Archive/Pakete; without, to the
                    // Trash, which keeps it a while longer. An invoice is archived either way.
                    let archive = preference_on(tx, account_id, ARCHIVE_PREFERENCE)?;
                    let (trash, keep): (Vec<i64>, Vec<i64>) = tracking_mails(tx, id, false)?
                        .into_iter()
                        .partition(|mail| !archive && for_trash.contains(mail));
                    if !keep.is_empty() {
                        let (folder, made) = archive_folder(tx, account_id)?;
                        moved.extend(made.map(|modseq| (account_id, modseq)));
                        moved.extend(
                            move_tracking_mails(tx, account_id, keep, folder)?.map(|modseq| (account_id, modseq)),
                        );
                    }
                    let bin = role_mailbox(tx, account_id, MailboxRole::Trash)?;
                    moved.extend(move_tracking_mails(tx, account_id, trash, bin)?.map(|modseq| (account_id, modseq)));
                    gone.push((account_id, destroy(tx, account_id, id)?));
                }
                Ok((gone, moved))
            })
            .await?;
        let (gone, moved) = gone;
        for (account_id, modseq) in gone.iter().chain(&moved) {
            self.notify_change(*account_id, *modseq);
        }
        Ok(gone.len())
    }

    /// Whether the person lets the server ask carriers about their parcels (it does unless they
    /// said no, or switched shipments off). The admin's side is `uwumail_smtp::Parcels`.
    pub async fn shipment_lookup_enabled(&self, account_id: i64) -> Result<bool> {
        if !self.shipments_allowed() {
            return Ok(false);
        }
        self.read(move |conn| Ok(enabled(conn, account_id)? && preference_on(conn, account_id, LOOKUP_PREFERENCE)?))
            .await
    }

    /// Up to `limit` parcels of these `carriers` due to be asked about at `now`, the longest
    /// waiting first: open, with a number, of an account that allows it, and with a mail about
    /// them in the last [`SHIPMENT_LOOKUP_DAYS`].
    pub async fn shipment_lookups_due(
        &self,
        carriers: Vec<&'static str>,
        now: i64,
        limit: i64,
    ) -> Result<Vec<ShipmentLookup>> {
        if !self.shipments_allowed() || carriers.is_empty() {
            return Ok(Vec::new());
        }
        let carriers = serde_json::to_string(&carriers).unwrap_or_else(|_| "[]".into());
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT s.id, s.account_id, s.carrier, s.number FROM shipments s JOIN accounts a ON a.id = s.account_id
                 WHERE s.number IS NOT NULL AND s.carrier IN (SELECT value FROM json_each(?1))
                   AND s.status NOT IN ('delivered', 'returned', 'cancelled')
                   AND coalesce(s.lookup_due_at, 0) <= ?2
                   AND coalesce((SELECT max(e.at) FROM shipment_events e
                                 WHERE e.shipment_id = s.id AND e.source IN ('mail', 'ai')), s.created_at) >= ?3
                   AND a.deleted_at IS NULL
                   AND (NOT json_valid(a.preferences)
                        OR (coalesce(json_extract(a.preferences, '$.shipments'), '') != 'off'
                            AND coalesce(json_extract(a.preferences, '$.shipmentLookup'), '') != 'off'))
                 ORDER BY coalesce(s.lookup_due_at, 0), s.id LIMIT ?4",
            )?;
            let rows = stmt.query_map(params![carriers, now, now - SHIPMENT_LOOKUP_DAYS * 86_400, limit], |row| {
                Ok(ShipmentLookup {
                    id: row.get(0)?,
                    account_id: row.get(1)?,
                    carrier: row.get(2)?,
                    number: row.get(3)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Puts what a carrier said at `now` into a shipment: its events with source `carrier`, its
    /// expected delivery, and when to ask next (30 minutes when out for delivery, else 2 hours).
    /// A shipment deleted meanwhile is left alone.
    pub async fn record_shipment_lookup(
        &self,
        account_id: i64,
        id: i64,
        now: i64,
        result: ShipmentLookupResult,
    ) -> Result<()> {
        let modseq = self
            .write(move |tx| {
                let found: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM shipments WHERE id = ?1 AND account_id = ?2)",
                    params![id, account_id],
                    |row| row.get(0),
                )?;
                if !found {
                    return Ok(None);
                }
                let mut events = result.events;
                events.sort_by_key(|event| event.at);
                for event in &events {
                    let event = ShipmentEvent {
                        at: event.at,
                        status: event.status,
                        text: event.text.as_deref().and_then(|text| clipped(text, TEXT_MAX_CHARS)),
                        location: event.location.as_deref().and_then(|location| clipped(location, LOCATION_MAX_CHARS)),
                        source: "carrier".into(),
                        email_id: None,
                        client_name: None,
                    };
                    add_event(tx, id, &event)?;
                }
                if let Some(expected) = result.expected {
                    let tz = timezone(tx, account_id)?;
                    let local = |at: i64| DateTime::from_timestamp(at, 0).map(|at| at.with_timezone(&tz));
                    if let Some(from) = local(expected.from) {
                        let to = expected.to.and_then(local).filter(|to| to.date_naive() == from.date_naive());
                        let (from_time, to_time) = if expected.day_only {
                            (None, None)
                        } else {
                            (Some(from.format("%H:%M").to_string()), to.map(|to| to.format("%H:%M").to_string()))
                        };
                        tx.execute(
                            "UPDATE shipments SET expected_day = ?2, expected_from = ?3, expected_to = ?4 WHERE id = ?1",
                            params![id, from.date_naive().to_string(), from_time, to_time],
                        )?;
                    }
                }
                let status: String = tx.query_row("SELECT status FROM shipments WHERE id = ?1", [id], |row| row.get(0))?;
                let every = if status_of(&status)? == ShipmentStatus::OutForDelivery {
                    LOOKUP_OUT_FOR_DELIVERY_SECS
                } else {
                    LOOKUP_EVERY_SECS
                };
                tx.execute(
                    "UPDATE shipments SET looked_up_at = ?2, lookup_error = ?3, lookup_due_at = ?4 WHERE id = ?1",
                    params![id, now, result.error, now + every],
                )?;
                changed(tx, account_id, id, "updated").map(Some)
            })
            .await?;
        if let Some(modseq) = modseq {
            self.notify_change(account_id, modseq);
        }
        Ok(())
    }

    /// Claims a parcel for an app's `Shipment/refresh` at `now`, if its carrier is one of
    /// `carriers`: at most once per [`SHIPMENT_REFRESH_SECS`].
    pub async fn claim_shipment_refresh(
        &self,
        account_id: i64,
        id: i64,
        now: i64,
        carriers: Vec<&'static str>,
    ) -> Result<ShipmentRefresh> {
        self.write(move |tx| {
            let row: Option<(String, Option<String>, String, Option<i64>)> = tx
                .query_row(
                    "SELECT carrier, number, status, refreshed_at FROM shipments WHERE id = ?1 AND account_id = ?2",
                    params![id, account_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?;
            let Some((carrier, number, status, refreshed_at)) = row else {
                return Err(StoreError::NotFound(format!("shipment {id}")));
            };
            let done = status_of(&status)?.is_done();
            let Some(number) = number.filter(|_| carriers.contains(&carrier.as_str()) && !done) else {
                return Ok(ShipmentRefresh::NotSupported);
            };
            if refreshed_at.is_some_and(|at| at > now - SHIPMENT_REFRESH_SECS) {
                return Ok(ShipmentRefresh::TooSoon);
            }
            tx.execute("UPDATE shipments SET refreshed_at = ?2 WHERE id = ?1", params![id, now])?;
            Ok(ShipmentRefresh::Go(ShipmentLookup { id, account_id, carrier, number }))
        })
        .await
    }

    /// Starts a look back over the last `days` (1 to [`SHIPMENT_RESCAN_MAX_DAYS`]), from the start
    /// again if one is running.
    pub async fn start_shipment_rescan(&self, account_id: i64, days: i64) -> Result<ShipmentRescan> {
        self.write(move |tx| {
            if !enabled(tx, account_id)? {
                return Err(StoreError::Rule {
                    code: "shipmentsOff",
                    message: "shipments are switched off for this account".into(),
                });
            }
            queue_rescan(tx, account_id, days)
        })
        .await
    }

    /// The look back of an account that is still running, if any.
    pub async fn shipment_rescan(&self, account_id: i64) -> Result<Option<ShipmentRescan>> {
        self.read(move |conn| rescan_of(conn, account_id)).await
    }

    /// Every look back waiting for the worker.
    pub async fn shipment_rescan_jobs(&self) -> Result<Vec<ShipmentRescanJob>> {
        self.read(|conn| {
            let mut stmt =
                conn.prepare_cached("SELECT account_id, since, after_id FROM shipment_rescans ORDER BY started_at")?;
            let rows = stmt.query_map([], |row| {
                Ok(ShipmentRescanJob { account_id: row.get(0)?, since: row.get(1)?, after_id: row.get(2)? })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Up to `limit` mails of a look back after `after_id`, oldest first, not in Junk. Trash counts:
    /// people bin a shop's mail once read, the parcel is still on its way.
    pub async fn shipment_rescan_candidates(
        &self,
        account_id: i64,
        since: i64,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<EmailRecord>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {EMAIL_COLUMNS} FROM emails e
                 WHERE e.account_id = ?1 AND e.received_at >= ?2 AND e.id > ?3
                   AND NOT EXISTS (SELECT 1 FROM email_mailboxes em JOIN mailboxes m ON m.id = em.mailbox_id
                                   WHERE em.email_id = e.id AND m.role = 'junk')
                 ORDER BY e.id LIMIT ?4"
            ))?;
            let rows = stmt.query_map(params![account_id, since, after_id, limit], email_from_row)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Notes how far a look back got from where `job` stood; `done` ends it. One that was started
    /// again meanwhile is left alone.
    pub async fn shipment_rescan_progress(
        &self,
        job: ShipmentRescanJob,
        after_id: i64,
        found: i64,
        done: bool,
    ) -> Result<()> {
        self.write(move |tx| {
            if done {
                tx.execute(
                    "DELETE FROM shipment_rescans WHERE account_id = ?1 AND since = ?2 AND after_id = ?3",
                    params![job.account_id, job.since, job.after_id],
                )?;
            } else {
                tx.execute(
                    "UPDATE shipment_rescans SET after_id = ?4, found = found + ?5
                     WHERE account_id = ?1 AND since = ?2 AND after_id = ?3",
                    params![job.account_id, job.since, job.after_id, after_id, found],
                )?;
            }
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_read_in_the_persons_time() {
        // 2026-11-14 23:30 UTC is already the 15th in Germany.
        let at = 1_794_699_000;
        let resolve = |day| resolve(day, at, Berlin);
        assert_eq!(resolve(Day::InDays(0)), NaiveDate::from_ymd_opt(2026, 11, 15));
        assert_eq!(resolve(Day::InDays(1)), NaiveDate::from_ymd_opt(2026, 11, 16));
        assert_eq!(resolve(Day::InDays(61)), None);
        assert_eq!(resolve(Day::On { year: None, month: 1, day: 3 }), NaiveDate::from_ymd_opt(2027, 1, 3));
        assert_eq!(resolve(Day::On { year: None, month: 11, day: 2 }), NaiveDate::from_ymd_opt(2026, 11, 2));
        assert_eq!(resolve(Day::On { year: None, month: 2, day: 30 }), None);
        // ...and still the 14th in New York.
        let new_york = super::resolve(Day::InDays(0), at, chrono_tz::America::New_York);
        assert_eq!(new_york, NaiveDate::from_ymd_opt(2026, 11, 14));
    }

    #[tokio::test]
    async fn the_time_zone_comes_from_the_default_calendar() {
        let (store, _dir, account) = setup().await;
        assert_eq!(store.shipment_timezone(account).await.unwrap(), Berlin);
        let vtimezone = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:America/New_York\r\n\
BEGIN:STANDARD\r\nDTSTART:19701101T020000\r\nTZOFFSETFROM:-0400\r\nTZOFFSETTO:-0500\r\nEND:STANDARD\r\n\
END:VTIMEZONE\r\nEND:VCALENDAR\r\n";
        store
            .write(move |tx| {
                tx.execute(
                    "INSERT INTO dav_collections (account_id, kind, slug, created_at, timezone, is_default)
                     VALUES (?1, 'calendar', 'zone-test', 0, ?2, 1)",
                    params![account, vtimezone],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(store.shipment_timezone(account).await.unwrap(), chrono_tz::America::New_York);
    }

    use crate::test_support::store;
    use crate::{IngestRequest, MailboxRole, MailboxTarget, NewAccount, Role};
    use serde_json::{Map, json};
    use uwumail_labels::DateWindow;

    async fn setup() -> (Store, tempfile::TempDir, i64) {
        let (store, dir) = store().await;
        store.create_domain("example.org").await.unwrap();
        let account = store
            .create_account(NewAccount {
                address: "mini@example.org".into(),
                display_name: "Mini".into(),
                password: None,
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap()
            .id;
        (store, dir, account)
    }

    async fn mail(store: &Store, account: i64) -> i64 {
        mail_from(store, account, "shop@shop.example").await
    }

    async fn mail_from(store: &Store, account: i64, from: &str) -> i64 {
        let raw = format!("From: {from}\r\nTo: mini@example.org\r\nSubject: Paket\r\n\r\nUnterwegs\r\n");
        let request = IngestRequest {
            account_id: account,
            raw: raw.as_bytes().to_vec(),
            mailboxes: vec![MailboxTarget::Role(MailboxRole::Inbox)],
            keywords: vec![],
            received_at: None,
        };
        store.ingest(request).await.unwrap().id
    }

    fn facts(numbers: &[&str], status: Option<ShipmentStatus>, order: Option<&str>) -> ShipmentFacts {
        ShipmentFacts {
            carrier: (!numbers.is_empty()).then_some(Carrier::Dhl),
            numbers: numbers.iter().map(|number| number.to_string()).collect(),
            tracking_url: None,
            shop_tracking_url: None,
            status,
            expected: None,
            merchant: Some("Beispielshop".into()),
            order_ref: order.map(str::to_owned),
            more_orders: Vec::new(),
            pickup: None,
            confidence: 0.9,
        }
    }

    #[tokio::test]
    async fn rules_and_model_reading_one_mail_make_one_card() {
        let (store, _dir, account) = setup().await;
        let t = 1_794_699_000;
        // The rules read an order without a status; the model then finds number and status.
        let one = mail(&store, account).await;
        store
            .record_shipment_mail(account, one, t, "Bestellung".into(), facts(&[], None, Some("A-1")), true)
            .await
            .unwrap();
        let mut model = facts(&["00340434000000000001"], Some(ShipmentStatus::InTransit), None);
        model.merchant = Some("Beispielshop GmbH".into());
        assert!(
            store.record_shipment_from_model(account, one, t, "Bestellung".into(), model.clone(), true).await.unwrap()
        );
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].number.as_deref(), Some("00340434000000000001"));
        assert_eq!(all[0].status, ShipmentStatus::InTransit);
        assert_eq!(all[0].merchant.as_deref(), Some("Beispielshop"), "what the rules read stands");
        assert_eq!(all[0].events.len(), 1);
        assert!(!store.record_shipment_from_model(account, one, t, "Bestellung".into(), model, true).await.unwrap());

        // The model first, the rules after (a look back): still one card.
        let two = mail(&store, account).await;
        let found = facts(&["00340434000000000002"], Some(ShipmentStatus::Shipped), None);
        store.record_shipment_from_model(account, two, t, "Versandt".into(), found, true).await.unwrap();
        store
            .record_shipment_mail(account, two, t, "Versandt".into(), facts(&[], None, Some("B-2")), true)
            .await
            .unwrap();
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].order_ref.as_deref(), Some("B-2"));
    }

    #[tokio::test]
    async fn one_shop_under_two_names_and_the_carrier_naming_it() {
        assert!(same_merchant("Amazon", "Amazon.de"));
        assert!(same_merchant("Beispielshop GmbH", "beispielshop"));
        assert!(!same_merchant("Beispielshop", "Anderer Laden"));
        let (store, _dir, account) = setup().await;
        let t = 1_794_699_000;
        let order = mail(&store, account).await;
        store
            .record_shipment_mail(account, order, t, "Bestellung".into(), facts(&[], None, Some("A-1")), true)
            .await
            .unwrap();
        let mut sent = facts(&["00340434000000000001"], Some(ShipmentStatus::InTransit), None);
        sent.merchant = Some("Beispielshop.de".into());
        // Anybody can name the shop and a number: only the carrier's own mail takes the order's card.
        let stranger = mail(&store, account).await;
        let mut forged = sent.clone();
        forged.numbers = vec!["00340434000000000009".into()];
        store.record_shipment_mail(account, stranger, t + 30, "Sendung".into(), forged, true).await.unwrap();
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].number, None);
        store.destroy_shipment(account, all[1].id, false).await.unwrap();
        // The carrier writes „Ihre Beispielshop.de Sendung“ and knows no order number.
        let carrier = mail_from(&store, account, "noreply@dhl.example").await;
        store.record_shipment_mail(account, carrier, t + 60, "Sendung".into(), sent.clone(), true).await.unwrap();
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].email_ids(), vec![order, carrier]);
        // With two orders waiting nobody knows which: a card of its own.
        for order_ref in ["B-1", "B-2"] {
            let id = mail(&store, account).await;
            let waiting = facts(&[], None, Some(order_ref));
            store.record_shipment_mail(account, id, t + 120, "Bestellung".into(), waiting, true).await.unwrap();
        }
        let next = mail_from(&store, account, "noreply@dhl.example").await;
        sent.numbers = vec!["00340434000000000002".into()];
        store.record_shipment_mail(account, next, t + 180, "Sendung".into(), sent, true).await.unwrap();
        assert_eq!(store.shipments(account, None).await.unwrap().len(), 4);
    }

    #[tokio::test]
    async fn merged_cards_show_as_one_and_come_apart_again() {
        let (store, _dir, account) = setup().await;
        let t = 1_794_699_000;
        let order = mail(&store, account).await;
        let mut ordered = facts(&[], Some(ShipmentStatus::Ordered), Some("A-1"));
        ordered.merchant = Some("Laden".into());
        store.record_shipment_mail(account, order, t, "Bestellung".into(), ordered, true).await.unwrap();
        let sent = mail(&store, account).await;
        let mut shipped = facts(&["00340434000000000001"], Some(ShipmentStatus::Shipped), None);
        shipped.merchant = None;
        store.record_shipment_mail(account, sent, t + 60, "Versandt".into(), shipped, true).await.unwrap();
        let all = store.shipments(account, None).await.unwrap();
        let (card, parcel) = (all[0].id, all[1].id);

        let merge = ShipmentUpdate { merge: vec![parcel], ..Default::default() };
        store.update_shipment(account, card, merge.clone(), None).await.unwrap();
        assert!(store.update_shipment(account, card, merge, None).await.is_err(), "it is no card of its own now");
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].status, ShipmentStatus::Shipped);
        assert_eq!(all[0].number.as_deref(), Some("00340434000000000001"));
        assert_eq!(all[0].order_ref.as_deref(), Some("A-1"));
        assert_eq!(all[0].email_ids(), vec![order, sent]);
        assert_eq!(all[0].merged[0].id, parcel);
        assert!(store.shipments(account, Some(vec![parcel])).await.unwrap().is_empty());

        // Mail about the merged parcel moves the card the person sees.
        let state = store.shipments(account, None).await.unwrap()[0].updated_at;
        let done = mail(&store, account).await;
        let delivered = facts(&["00340434000000000001"], Some(ShipmentStatus::Delivered), None);
        store.record_shipment_mail(account, done, t + 120, "Zugestellt".into(), delivered, true).await.unwrap();
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!((all.len(), all[0].status, all[0].delivered_at), (1, ShipmentStatus::Delivered, Some(t + 120)));
        assert!(all[0].updated_at >= state);
        let changes: Vec<(i64, String)> = store
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT object_id, change FROM changes WHERE account_id = ?1 AND kind = 'Shipment' ORDER BY modseq",
                )?;
                Ok(stmt.query_map([account], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
            })
            .await
            .unwrap();
        assert_eq!(changes.last().unwrap(), &(card, "updated".to_string()));
        assert!(changes.contains(&(parcel, "destroyed".to_string())));

        let apart = ShipmentUpdate { unmerge: vec![parcel], ..Default::default() };
        store.update_shipment(account, card, apart, None).await.unwrap();
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].status, all[0].number.as_deref()), (ShipmentStatus::Ordered, None));
        assert_eq!(all[1].status, ShipmentStatus::Delivered);
    }

    #[tokio::test]
    async fn what_a_person_deleted_is_no_parcel_again() {
        let (store, _dir, account) = setup().await;
        let t = 1_794_699_000;
        let first = mail(&store, account).await;
        let sent = facts(&["00340434000000000001"], Some(ShipmentStatus::Shipped), Some("A-1"));
        store.record_shipment_mail(account, first, t, "Versandt".into(), sent.clone(), true).await.unwrap();
        let id = store.shipments(account, None).await.unwrap()[0].id;
        store.destroy_shipment(account, id, false).await.unwrap();
        // The mail again (a look back), another mail of the order, another with the number.
        let again = mail(&store, account).await;
        for (mail, facts) in [
            (first, sent.clone()),
            (again, facts(&[], Some(ShipmentStatus::InTransit), Some("A-1"))),
            (again, facts(&["00340434000000000001"], Some(ShipmentStatus::InTransit), None)),
        ] {
            assert!(!store.record_shipment_mail(account, mail, t + 60, "Paket".into(), facts, true).await.unwrap());
        }
        // Another order of the same shop is a parcel still, until the sender is ignored too.
        let other = facts(&["00340434000000000002"], Some(ShipmentStatus::Shipped), Some("B-2"));
        assert!(store.record_shipment_mail(account, again, t + 60, "Versandt".into(), other, true).await.unwrap());
        let id = store.shipments(account, None).await.unwrap()[0].id;
        store.destroy_shipment(account, id, true).await.unwrap();
        let senders = store.shipment_ignored_senders(account).await.unwrap();
        assert_eq!(senders.iter().map(|one| one.sender.as_str()).collect::<Vec<_>>(), ["shop@shop.example"]);
        let third = mail(&store, account).await;
        let new = facts(&["00340434000000000003"], Some(ShipmentStatus::Shipped), Some("C-3"));
        assert!(
            !store.record_shipment_mail(account, third, t + 120, "Versandt".into(), new.clone(), true).await.unwrap()
        );
        store.remove_shipment_ignored_senders(account, vec![senders[0].id]).await.unwrap();
        assert!(store.record_shipment_mail(account, third, t + 120, "Versandt".into(), new, true).await.unwrap());
        // A number added by hand is wanted again.
        store.create_shipment(account, Carrier::Dhl, "00340434000000000001".into(), None, None, None).await.unwrap();
        let late = mail(&store, account).await;
        let moved = facts(&["00340434000000000001"], Some(ShipmentStatus::InTransit), None);
        assert!(store.record_shipment_mail(account, late, t + 180, "Unterwegs".into(), moved, true).await.unwrap());
    }

    #[tokio::test]
    async fn mails_make_one_shipment_that_only_moves_forward() {
        let (store, _dir, account) = setup().await;
        let t = 1_794_699_000;
        // The order confirmation, then the shipping mail with two numbers.
        let order = mail(&store, account).await;
        assert!(
            store
                .record_shipment_mail(account, order, t, "Bestellung".into(), facts(&[], None, Some("A-1")), true)
                .await
                .unwrap()
        );
        let shipped = mail(&store, account).await;
        let two = facts(&["00340434000000000001", "00340434000000000002"], None, Some("A-1"));
        store.record_shipment_mail(account, shipped, t + 60, "Versandt".into(), two.clone(), true).await.unwrap();
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, all.iter().map(|s| s.id).min().unwrap());
        assert_eq!(all[0].email_ids(), vec![order, shipped]);
        assert_eq!(all[0].carrier, "dhl");
        assert!(all.iter().all(|s| s.status == ShipmentStatus::Shipped && s.order_ref.as_deref() == Some("A-1")));
        assert!(all[0].tracking_url.as_deref().unwrap().contains("00340434000000000001"));

        // The same mail again changes nothing.
        assert!(!store.record_shipment_mail(account, shipped, t + 60, "Versandt".into(), two, true).await.unwrap());

        // Out for delivery today between 10:15 and 12:15, then an older "in transit" mail.
        let today = mail(&store, account).await;
        let mut out = facts(&["00340434000000000001"], Some(ShipmentStatus::OutForDelivery), None);
        out.expected = Some(DateWindow { day: Day::InDays(0), from: Some((10, 15)), to: Some((12, 15)) });
        store.record_shipment_mail(account, today, t + 3600, "Heute".into(), out, true).await.unwrap();
        let late = mail(&store, account).await;
        let transit = facts(&["00340434000000000001"], Some(ShipmentStatus::InTransit), None);
        store.record_shipment_mail(account, late, t + 1800, "Unterwegs".into(), transit, true).await.unwrap();
        let first = &store.shipments(account, Some(vec![all[0].id])).await.unwrap()[0];
        assert_eq!(first.status, ShipmentStatus::OutForDelivery);
        assert_eq!(first.events.len(), 4);
        assert_eq!(first.expected_day.as_deref(), Some("2026-11-15"));
        assert_eq!(first.expected_from.as_deref(), Some("10:15"));
        assert_eq!(first.expected_to.as_deref(), Some("12:15"));

        // An app reports the delivery; its text is limited and too many events are refused.
        let delivered = NewShipmentEvent {
            at: t + 5400,
            status: ShipmentStatus::Delivered,
            text: Some("Zugestellt".into()),
            location: Some("Musterstadt".into()),
        };
        let update = ShipmentUpdate { add_events: vec![delivered.clone()], ..Default::default() };
        store.update_shipment(account, first.id, update, Some("Home Assistant".into())).await.unwrap();
        let first = &store.shipments(account, Some(vec![first.id])).await.unwrap()[0];
        assert_eq!(first.status, ShipmentStatus::Delivered);
        assert_eq!(first.delivered_at, Some(t + 5400));
        assert_eq!(first.events.last().unwrap().client_name.as_deref(), Some("Home Assistant"));
        let long = NewShipmentEvent { text: Some("x".repeat(501)), ..delivered.clone() };
        let update = ShipmentUpdate { add_events: vec![long], ..Default::default() };
        assert!(store.update_shipment(account, first.id, update, None).await.is_err());
        let many = ShipmentUpdate { add_events: vec![delivered.clone(); 201], ..Default::default() };
        assert!(store.update_shipment(account, first.id, many, None).await.is_err());

        // The person takes it back: out for delivery again, and mail cannot be taken back.
        let undo = ShipmentUpdate {
            remove_events: vec![(t + 5400, ShipmentStatus::Delivered), (t + 3600, ShipmentStatus::OutForDelivery)],
            ..Default::default()
        };
        store.update_shipment(account, first.id, undo, None).await.unwrap();
        let first = &store.shipments(account, Some(vec![first.id])).await.unwrap()[0];
        assert_eq!(first.status, ShipmentStatus::OutForDelivery);
        assert_eq!(first.status_at, t + 3600);
        assert_eq!(first.delivered_at, None);
        assert_eq!(first.events.len(), 4);
    }

    #[tokio::test]
    async fn a_split_order_follows_its_item() {
        let (store, _dir, account) = setup().await;
        let t = 1_794_699_000;
        let order = mail(&store, account).await;
        let subject = "Bestellt: „Pulsgurt M-XXL…“ und 1 mehr Artikel";
        store
            .record_shipment_mail(account, order, t, subject.into(), facts(&[], None, Some("A-1")), true)
            .await
            .unwrap();
        // Shipped under the second order number of the split: the same item still ties it.
        let shipped = mail(&store, account).await;
        let facts_b = facts(&[], Some(ShipmentStatus::Shipped), Some("B-2"));
        store
            .record_shipment_mail(account, shipped, t + 60, "Versendet: „Pulsgurt M-XXL…“".into(), facts_b, true)
            .await
            .unwrap();
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].status, ShipmentStatus::Shipped);
        // Another item of another order stays apart.
        let other = mail(&store, account).await;
        let facts_c = facts(&[], Some(ShipmentStatus::Shipped), Some("C-3"));
        store
            .record_shipment_mail(account, other, t + 120, "Versendet: „Wasserkocher“".into(), facts_c, true)
            .await
            .unwrap();
        assert_eq!(store.shipments(account, None).await.unwrap().len(), 2);
        // An unauthenticated mail naming the same item does not join it.
        let forged = mail(&store, account).await;
        let facts_d = facts(&[], Some(ShipmentStatus::Shipped), Some("D-4"));
        store
            .record_shipment_mail(account, forged, t + 180, "Versendet: „Pulsgurt M-XXL…“".into(), facts_d, false)
            .await
            .unwrap();
        assert_eq!(store.shipments(account, None).await.unwrap().len(), 3);
        assert_eq!(quoted_item("Ein \"Ab\""), None, "too short to tell items apart");
    }

    #[tokio::test]
    async fn one_shop_under_two_names_and_its_own_tracker() {
        let (store, _dir, account) = setup().await;
        let t = 1_794_699_000;
        let link = "https://www.amazon.example/progress-tracker/package?orderId=A-2";
        // „Apple“ confirms the order, „Apple Store“ ships it: one shipment. „Applesauce“ is another shop.
        let mut order = facts(&[], None, Some("A-2"));
        order.merchant = Some("Beispiel".into());
        let first = mail(&store, account).await;
        store.record_shipment_mail(account, first, t, "Bestellung".into(), order.clone(), true).await.unwrap();
        let mut shipped = facts(&[], Some(ShipmentStatus::Shipped), Some("A-2"));
        shipped.merchant = Some("Beispiel Store".into());
        shipped.tracking_url = Some(link.into());
        let second = mail(&store, account).await;
        store.record_shipment_mail(account, second, t + 60, "Versendet".into(), shipped, true).await.unwrap();
        let mut other = order;
        other.merchant = Some("Beispielsaft".into());
        let third = mail(&store, account).await;
        store.record_shipment_mail(account, third, t + 120, "Bestellung".into(), other, true).await.unwrap();
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].email_ids(), vec![first, second]);
        assert_eq!(all[0].status, ShipmentStatus::Shipped);
        assert_eq!(all[0].tracking_url.as_deref(), Some(link));

        // Once the number comes, the carrier's page replaces the shop's.
        let numbered = mail(&store, account).await;
        let mut dhl = facts(&["00340434000000000003"], None, Some("A-2"));
        dhl.merchant = Some("Beispiel".into());
        store.record_shipment_mail(account, numbered, t + 180, "Versandt".into(), dhl, true).await.unwrap();
        let first = &store.shipments(account, Some(vec![all[0].id])).await.unwrap()[0];
        assert_eq!(first.number.as_deref(), Some("00340434000000000003"));
        assert!(first.tracking_url.as_deref().unwrap().contains("00340434000000000003"));
    }

    #[tokio::test]
    async fn switching_off_deletes_and_on_looks_back() {
        let (store, _dir, account) = setup().await;
        let id = store
            .create_shipment(account, Carrier::Ups, "1z 999 aa1 0123456784".into(), None, None, None)
            .await
            .unwrap();
        assert_eq!(store.shipments(account, None).await.unwrap()[0].number.as_deref(), Some("1Z999AA10123456784"));
        assert!(
            store.create_shipment(account, Carrier::Ups, "1Z999AA10123456784".into(), None, None, None).await.is_err()
        );

        let mut off = Map::new();
        off.insert("shipments".into(), json!("off"));
        store.update_preferences(account, off).await.unwrap();
        assert!(store.shipments(account, None).await.unwrap().is_empty());
        assert!(store.shipment_rescan(account).await.unwrap().is_none());
        assert!(store.destroy_shipment(account, id, false).await.is_err());
        let email = mail(&store, account).await;
        let found = facts(&["00340434000000000001"], None, None);
        assert!(!store.record_shipment_mail(account, email, now(), "Versandt".into(), found, true).await.unwrap());

        let mut on = Map::new();
        on.insert("shipments".into(), json!("on"));
        store.update_preferences(account, on).await.unwrap();
        let rescan = store.shipment_rescan(account).await.unwrap().unwrap();
        assert!(rescan.since <= now() - 13 * 86_400);
        let jobs = store.shipment_rescan_jobs().await.unwrap();
        assert_eq!(jobs.len(), 1);
        // Binned mail is read again, junk is not.
        let mut binned = Vec::new();
        for role in [MailboxRole::Trash, MailboxRole::Junk] {
            let request = IngestRequest {
                account_id: account,
                raw: b"From: shop@shop.example\r\nSubject: Paket\r\n\r\nUnterwegs\r\n".to_vec(),
                mailboxes: vec![MailboxTarget::Role(role)],
                keywords: vec![],
                received_at: None,
            };
            binned.push(store.ingest(request).await.unwrap().id);
        }
        let candidates = store.shipment_rescan_candidates(account, jobs[0].since, 0, 10).await.unwrap();
        assert_eq!(candidates.iter().map(|record| record.id).collect::<Vec<_>>(), vec![email, binned[0]]);

        // Asked for again while a batch was read: that batch neither moves nor ends the new one.
        let old = ShipmentRescanJob { since: jobs[0].since - 86_400, ..jobs[0] };
        store.shipment_rescan_progress(old, email, 1, false).await.unwrap();
        store.shipment_rescan_progress(old, email, 1, true).await.unwrap();
        assert_eq!(store.shipment_rescan_jobs().await.unwrap()[0].after_id, 0);
        store.shipment_rescan_progress(jobs[0], email, 1, false).await.unwrap();
        assert_eq!(store.shipment_rescan_jobs().await.unwrap()[0].after_id, email);
        store.shipment_rescan_progress(jobs[0], email, 0, true).await.unwrap();
        assert_eq!(store.shipment_rescan_jobs().await.unwrap().len(), 1, "it stands further on");
    }

    #[tokio::test]
    async fn old_shipments_are_pruned() {
        let (store, _dir, account) = setup().await;
        let old = now() - SHIPMENT_DONE_SECS - 60;
        let email = mail(&store, account).await;
        let done = facts(&["00340434000000000001"], Some(ShipmentStatus::Delivered), None);
        store.record_shipment_mail(account, email, old, "Zugestellt".into(), done, true).await.unwrap();
        let fresh = facts(&["00340434000000000002"], None, None);
        let second = mail(&store, account).await;
        store.record_shipment_mail(account, second, now(), "Versandt".into(), fresh, true).await.unwrap();
        assert_eq!(store.prune_shipments().await.unwrap(), 1);
        let left = store.shipments(account, None).await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].number.as_deref(), Some("00340434000000000002"));
    }

    #[tokio::test]
    async fn tracking_mail_leaves_the_inbox_and_goes_with_its_parcel() {
        let (store, _dir, account) = setup().await;
        let role = |role| {
            let store = store.clone();
            async move {
                let all = store.mailboxes(account).await.unwrap();
                all.into_iter().find(|m| m.role == Some(role)).unwrap()
            }
        };
        let inbox = role(MailboxRole::Inbox).await.id;
        let old = now() - SHIPMENT_DONE_SECS - 60;
        let delivered = |n: &str| facts(&[n], Some(ShipmentStatus::Delivered), None);

        // Archive on (the default): out of the Inbox into Archive/Pakete, and kept there.
        let kept = mail(&store, account).await;
        store
            .record_shipment_mail(account, kept, old, "Zugestellt".into(), delivered("00340434000000000001"), true)
            .await
            .unwrap();
        let tracking = role(MailboxRole::Shipments).await;
        assert_eq!(tracking.parent_id, Some(inbox), "INBOX/Pakete");
        assert_eq!(store.email(account, kept).await.unwrap().mailbox_ids, vec![tracking.id]);
        assert_eq!(store.prune_shipments().await.unwrap(), 1);
        let archive = role(MailboxRole::Archive).await.id;
        let archived = store.mailboxes(account).await.unwrap();
        let archived = archived.iter().find(|m| m.parent_id == Some(archive)).unwrap();
        assert_eq!(archived.name, "Pakete");
        assert_eq!(store.email(account, kept).await.unwrap().mailbox_ids, vec![archived.id], "Archive/Pakete");

        // Archive off: the Trash once the parcel goes.
        let mut off = Map::new();
        off.insert("shipmentArchive".into(), json!("off"));
        store.update_preferences(account, off).await.unwrap();
        let binned = mail(&store, account).await;
        store
            .record_shipment_mail(account, binned, old, "Zugestellt".into(), delivered("00340434000000000002"), true)
            .await
            .unwrap();
        assert_eq!(store.prune_shipments().await.unwrap(), 1);
        assert_eq!(store.email(account, binned).await.unwrap().mailbox_ids, vec![role(MailboxRole::Trash).await.id]);

        // "No parcel": the mail is back in the Inbox.
        let wrong = mail(&store, account).await;
        store
            .record_shipment_mail(
                account,
                wrong,
                now(),
                "Versandt".into(),
                facts(&["00340434000000000003"], None, None),
                true,
            )
            .await
            .unwrap();
        assert_eq!(store.email(account, wrong).await.unwrap().mailbox_ids, vec![tracking.id]);
        let id = store.shipments(account, None).await.unwrap()[0].id;
        store.destroy_shipment(account, id, false).await.unwrap();
        assert_eq!(store.email(account, wrong).await.unwrap().mailbox_ids, vec![inbox]);

        // Earlier tracking mail, here put back by hand: the one-time look moves it once, then never.
        let early = mail(&store, account).await;
        store
            .record_shipment_mail(
                account,
                early,
                now(),
                "Versandt".into(),
                facts(&["00340434000000000004"], None, None),
                true,
            )
            .await
            .unwrap();
        let back = EmailUpdate { id: early, mailboxes: MailboxesChange::Replace(vec![inbox]), ..Default::default() };
        store.update_emails(account, vec![back.clone()]).await.unwrap();
        assert_eq!(store.hide_tracking_backlog().await.unwrap(), 0, "only accounts from before");
        // As migration 0114 lists the accounts there were.
        store
            .write(move |tx| Ok(tx.execute("INSERT INTO shipment_mail_backlog VALUES (?1)", [account])?))
            .await
            .unwrap();
        assert_eq!(store.hide_tracking_backlog().await.unwrap(), 1);
        assert_eq!(store.email(account, early).await.unwrap().mailbox_ids, vec![tracking.id]);
        store.update_emails(account, vec![back]).await.unwrap();
        assert_eq!(store.hide_tracking_backlog().await.unwrap(), 0, "once per account");
    }

    /// A shipping mail that is also the invoice stays in the Inbox, and in the tracking folder it
    /// never goes to the Trash. A mail of two parcels leaves with the last one.
    #[tokio::test]
    async fn invoices_and_mails_of_two_parcels_do_not_leave_with_the_first() {
        let (store, _dir, account) = setup().await;
        let role = |role| {
            let store = store.clone();
            async move {
                let all = store.mailboxes(account).await.unwrap();
                all.into_iter().find(|m| m.role == Some(role)).unwrap().id
            }
        };
        let mut off = Map::new();
        off.insert("shipmentArchive".into(), json!("off"));
        store.update_preferences(account, off).await.unwrap();
        let inbox = role(MailboxRole::Inbox).await;
        let old = now() - SHIPMENT_DONE_SECS - 60;
        let delivered = |n: &str| facts(&[n], Some(ShipmentStatus::Delivered), None);

        let request = IngestRequest {
            account_id: account,
            raw: b"From: Shop <rechnung@shop.example>\r\nTo: mini@uwu.example\r\n\
                   Subject: Ihre Rechnung RE-2026-1001 und Versandinformation\r\n\r\n\
                   Ihre Bestellung ist unterwegs.\r\nRechnungsnummer: RE-2026-1001\r\n\
                   Rechnungsbetrag: 49,90 EUR\r\nZahlbar bis 01.12.2026\r\n"
                .to_vec(),
            mailboxes: vec![MailboxTarget::Role(MailboxRole::Inbox)],
            keywords: vec![],
            received_at: None,
        };
        let invoice = store.ingest(request).await.unwrap().id;
        store
            .record_shipment_mail(account, invoice, old, "Rechnung".into(), delivered("00340434000000000001"), true)
            .await
            .unwrap();
        assert_eq!(store.email(account, invoice).await.unwrap().mailbox_ids, vec![inbox]);
        let tracking = store.tracking_mailbox(account).await.unwrap();
        let filed = MailboxesChange::Replace(vec![tracking]);
        let update = EmailUpdate { id: invoice, mailboxes: filed, ..Default::default() };
        store.update_emails(account, vec![update]).await.unwrap().pop().unwrap().unwrap();
        assert_eq!(store.prune_shipments().await.unwrap(), 1);
        let now_in = store.email(account, invoice).await.unwrap().mailbox_ids;
        let folder = store.mailboxes(account).await.unwrap().into_iter().find(|m| vec![m.id] == now_in).unwrap();
        assert_eq!(folder.parent_id, Some(role(MailboxRole::Archive).await), "Archive/Pakete, not the Trash");

        let both = mail(&store, account).await;
        let two = facts(&["00340434000000000002", "00340434000000000003"], None, None);
        store.record_shipment_mail(account, both, old - 60, "Versandt".into(), two, true).await.unwrap();
        let arrived = mail(&store, account).await;
        store
            .record_shipment_mail(account, arrived, old, "Zugestellt".into(), delivered("00340434000000000002"), true)
            .await
            .unwrap();
        assert_eq!(store.prune_shipments().await.unwrap(), 1);
        assert_eq!(store.email(account, both).await.unwrap().mailbox_ids, vec![tracking], "the second still runs");
        let left = store.shipments(account, None).await.unwrap()[0].id;
        store.destroy_shipment(account, left, false).await.unwrap();
        assert_eq!(store.email(account, both).await.unwrap().mailbox_ids, vec![inbox]);

        // Both parcels go in the same run: the mail still goes to the Trash.
        let both = mail(&store, account).await;
        let two = facts(&["00340434000000000004", "00340434000000000005"], Some(ShipmentStatus::Delivered), None);
        store.record_shipment_mail(account, both, old, "Zugestellt".into(), two, true).await.unwrap();
        assert_eq!(store.email(account, both).await.unwrap().mailbox_ids, vec![tracking]);
        assert_eq!(store.prune_shipments().await.unwrap(), 2);
        assert_eq!(store.email(account, both).await.unwrap().mailbox_ids, vec![role(MailboxRole::Trash).await]);
    }

    #[tokio::test]
    async fn forged_ends_future_times_and_deleted_mail() {
        let (store, _dir, account) = setup().await;
        let number = "00340434000000000001";
        let email = mail(&store, account).await;
        store
            .record_shipment_mail(account, email, now() - 60, "Versandt".into(), facts(&[number], None, None), true)
            .await
            .unwrap();
        // Unauthenticated mail cannot mark the parcel delivered.
        let forged = mail(&store, account).await;
        let done = facts(&[number], Some(ShipmentStatus::Delivered), None);
        assert!(!store.record_shipment_mail(account, forged, now(), "Zugestellt".into(), done, false).await.unwrap());
        let shipment = &store.shipments(account, None).await.unwrap()[0];
        assert_eq!(shipment.status, ShipmentStatus::Shipped);
        assert_eq!(shipment.events.len(), 1);

        // An event far ahead counts as now: later news still moves the status.
        let ahead = NewShipmentEvent {
            at: now() + 300 * 86_400,
            status: ShipmentStatus::InTransit,
            text: None,
            location: None,
        };
        let update = ShipmentUpdate { add_events: vec![ahead], ..Default::default() };
        store.update_shipment(account, shipment.id, update, None).await.unwrap();
        let later = mail(&store, account).await;
        let out = facts(&[number], Some(ShipmentStatus::OutForDelivery), None);
        store.record_shipment_mail(account, later, now() + 5, "Heute".into(), out, true).await.unwrap();
        let shipment = &store.shipments(account, None).await.unwrap()[0];
        assert_eq!(shipment.status, ShipmentStatus::OutForDelivery);

        // Deleting the mail takes its subject out of the event.
        store.destroy_emails(account, vec![email]).await.unwrap();
        let shipment = &store.shipments(account, None).await.unwrap()[0];
        let first = shipment.events.iter().find(|event| event.status == ShipmentStatus::Shipped).unwrap();
        assert_eq!((first.text.as_deref(), first.email_id), (None, None));
        assert!(shipment.events.iter().any(|event| event.text.as_deref() == Some("Heute")));
    }

    #[tokio::test]
    async fn a_full_account_makes_room_for_new_parcels() {
        let (store, _dir, account) = setup().await;
        let stale = now() - 8 * 86_400;
        store
            .write(move |tx| {
                tx.execute(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?2)
                     INSERT INTO shipments (account_id, carrier, number, status, status_at, created_at, updated_at)
                     SELECT ?1, 'dhl', 'X' || i, 'shipped', ?3, ?3, ?3 + i FROM n",
                    params![account, MAX_PER_ACCOUNT, stale],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let email = mail(&store, account).await;
        let new = facts(&["00340434000000000009"], None, None);
        assert!(store.record_shipment_mail(account, email, now(), "Versandt".into(), new, true).await.unwrap());
        let all = store.shipments(account, None).await.unwrap();
        assert_eq!(all.len() as i64, MAX_PER_ACCOUNT);
        assert!(all.iter().all(|s| s.number.as_deref() != Some("X1")), "the oldest gave way");
        assert!(all.iter().any(|s| s.number.as_deref() == Some("00340434000000000009")));
    }

    #[tokio::test]
    async fn spam_takes_its_shipments_along() {
        use crate::{EmailUpdate, KeywordsChange, MailboxesChange};
        let (store, _dir, account) = setup().await;
        let t = 1_794_699_000;
        let junk = |id: i64| EmailUpdate {
            id,
            keywords: KeywordsChange::Patch(vec![("$junk".into(), true)]),
            mailboxes: MailboxesChange::Keep,
        };
        // Only the fake mail knew this one: it goes.
        let fake = mail(&store, account).await;
        let mut lone = facts(&["00340434000000000011"], None, None);
        lone.shop_tracking_url = Some("https://www.shop.example/sendungsverfolgung/?order=1".into());
        store.record_shipment_mail(account, fake, t, "Paket".into(), lone, true).await.unwrap();
        assert_eq!(
            store.shipments(account, None).await.unwrap()[0].shop_tracking_url.as_deref(),
            Some("https://www.shop.example/sendungsverfolgung/?order=1")
        );
        // Two mails tell of this one: it stays with the other's status.
        let real = mail(&store, account).await;
        let both = facts(&["00340434000000000012"], None, None);
        store.record_shipment_mail(account, real, t, "Versandt".into(), both, true).await.unwrap();
        let second = mail(&store, account).await;
        let out = facts(&["00340434000000000012"], Some(ShipmentStatus::OutForDelivery), None);
        store.record_shipment_mail(account, second, t + 60, "Heute".into(), out, true).await.unwrap();

        for result in store.update_emails(account, vec![junk(fake), junk(second)]).await.unwrap() {
            result.unwrap();
        }
        let left = store.shipments(account, None).await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].number.as_deref(), Some("00340434000000000012"));
        assert_eq!(left[0].status, ShipmentStatus::Shipped);
        assert_eq!(left[0].email_ids(), vec![real]);
    }

    #[tokio::test]
    async fn undo_takes_back_only_what_recognising_did() {
        let (store, _dir, account) = setup().await;
        let one = mail_from(&store, account, "news@shop.example").await;
        let two = mail_from(&store, account, "news@shop.example").await;
        // The mails arrived before the person looks at them.
        store.write(|tx| Ok(tx.execute("UPDATE emails SET received_at = received_at - 3600", [])?)).await.unwrap();
        let taught = store.record_shipment_asked(account, one, facts(&[], None, None), true, None).await.unwrap();
        assert_eq!(taught.learned_sender.as_deref(), Some("news@shop.example"));
        // S-L1: the sender was taught before, so this recognising learned none to forget.
        let by_hand = store
            .create_shipment(account, Carrier::Dhl, "00340434000000000029".into(), None, None, Some(two))
            .await
            .unwrap();
        let asked = store
            .record_shipment_asked(account, two, facts(&["00340434000000000036"], None, None), true, None)
            .await
            .unwrap();
        assert_eq!(asked.learned_sender, None);
        // S-L2: undo takes the recognised parcel back, not the one made by hand for the mail.
        store.undo_shipment_asked(account, two, asked.learned_sender.is_some()).await.unwrap();
        let left = store.shipments(account, None).await.unwrap();
        assert_eq!(left.iter().map(|shipment| shipment.id).collect::<Vec<_>>(), vec![by_hand]);
        assert!(store.shipment_sender_learned(account, "news@shop.example".into()).await.unwrap());
    }

    #[tokio::test]
    async fn a_taught_sender_outlives_the_daily_sweep() {
        let (store, _dir, account) = setup().await;
        let one = mail_from(&store, account, "news@shop.example").await;
        let asked = store.record_shipment_asked(account, one, facts(&[], None, None), true, None).await.unwrap();
        assert_eq!(asked.learned_sender.as_deref(), Some("news@shop.example"));
        // As if taught 91 days ago.
        store
            .write(|tx| Ok(tx.execute("UPDATE shipment_ignored SET created_at = created_at - 91 * 86400", [])?))
            .await
            .unwrap();
        store.prune_shipments().await.unwrap();
        assert!(store.shipment_sender_learned(account, "news@shop.example".into()).await.unwrap());
    }
}
