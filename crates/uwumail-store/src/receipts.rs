//! Receipts read from payment and invoice mail (docs/jmap-receipts.md): one mail is one receipt at
//! most, a shop's invoice and the payment for the same order are one receipt, and a receipt joins
//! the order's shipment. A receipt keeps its mails' message blobs (and so their PDFs) until it goes
//! itself; a business receipt waits [`RECEIPT_GRACE_DAYS`] in the trash first.

use chrono::{DateTime, Duration, NaiveDate};
use mail_parser::{MimeHeaders, PartType};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use uwumail_labels::{Provider, ReceiptFacts, ReceiptKind};

use crate::blobs::BlobHash;
use crate::db::{next_modseq, record_change};
use crate::shipments::{self, clipped, same_merchant};
use crate::{Result, Store, StoreError, now};

/// How long a destroyed business receipt waits in the trash, in days.
pub const RECEIPT_GRACE_DAYS: i64 = 30;
/// How long business receipts must be kept (GoBD); apps say so, the server does not lock them.
pub const RECEIPT_RETENTION_YEARS: i64 = 10;
/// Receipts one account may have; mail beyond makes none (each keeps its message).
const MAX_PER_ACCOUNT: i64 = 20_000;
/// PDF documents taken from one mail.
const MAX_DOCUMENTS: usize = 20;
/// A receipt and a shipment are one order when this close (days) without an order number.
const JOIN_DAYS: i64 = 3;
/// Receipts without a shipment look for one this long after they came (shipments live shorter),
/// the newest [`OPEN_MAX`] of them: each shipment mail looks for them, so a flood of receipts
/// must not make every delivery slow.
const OPEN_SECS: i64 = 90 * 86_400;
const OPEN_MAX: i64 = 50;
const NAME_MAX_CHARS: usize = 200;
const REF_MAX_CHARS: usize = 100;
/// The kind of `shipment_ignored` for the mails of a destroyed receipt: they make none again
/// while a look back may still reach them.
const IGNORED_EMAIL: &str = "receiptEmail";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub id: i64,
    /// `payment`, `invoice` or `refund`.
    pub kind: String,
    /// Minor units, negative for a refund.
    pub amount_minor: i64,
    pub currency: String,
    pub payee: Option<String>,
    pub payee_address: Option<String>,
    pub provider: Option<String>,
    pub method: Option<String>,
    pub transaction_id: Option<String>,
    pub order_ref: Option<String>,
    pub invoice_ref: Option<String>,
    /// `YYYY-MM-DD`.
    pub date: String,
    pub business: bool,
    pub merchant_remembered: bool,
    /// The shipment it belongs to (the one shown, when it was merged into another).
    pub shipment_id: Option<i64>,
    /// Oldest first.
    pub mails: Vec<ReceiptMail>,
    pub documents: Vec<ReceiptDocument>,
    pub trashed_at: Option<i64>,
    pub purge_after: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    /// The registrable domain of its first mail's sender.
    pub sender_domain: Option<String>,
}

/// A mail of a receipt; `email_id` is `None` once the mail itself was deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptMail {
    pub email_id: Option<i64>,
    pub blob: BlobHash,
    pub subject: Option<String>,
    pub received_at: i64,
}

/// A PDF of a receipt: MIME part `part` of the message `blob`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptDocument {
    pub email_id: Option<i64>,
    pub blob: BlobHash,
    pub part: usize,
    pub name: Option<String>,
    pub media_type: String,
    pub size: i64,
}

/// What a shipment shows of its receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptSummary {
    pub id: i64,
    pub kind: String,
    pub amount_minor: i64,
    pub currency: String,
    /// The payment service, else the receipt's method.
    pub method: Option<String>,
    /// Whether it has a PDF.
    pub invoice: bool,
}

/// `Receipt/set` update; `None` leaves a property as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReceiptUpdate {
    pub business: Option<bool>,
    pub merchant_remembered: Option<bool>,
    pub shipment_id: Option<Option<i64>>,
    pub restore: bool,
}

impl Receipt {
    /// Its mails that are still there, oldest first.
    pub fn email_ids(&self) -> Vec<i64> {
        self.mails.iter().filter_map(|mail| mail.email_id).collect()
    }
}

/// A PDF found in a message, before it belongs to a receipt.
#[derive(Debug, Clone)]
struct Document {
    part: usize,
    name: Option<String>,
    size: i64,
}

/// The PDF attachments of a message, by the part numbers JMAP downloads them by.
fn documents_of(raw: &[u8]) -> Vec<Document> {
    let Some(message) = crate::mime_limits::parse_message(raw) else { return Vec::new() };
    let mut found = Vec::new();
    for (index, part) in message.parts.iter().enumerate() {
        let (PartType::Binary(bytes) | PartType::InlineBinary(bytes)) = &part.body else { continue };
        // By its content, not by what the mail calls it.
        if !bytes.starts_with(b"%PDF-") {
            continue;
        }
        found.push(Document {
            part: index,
            name: part.attachment_name().and_then(|name| clipped(name, NAME_MAX_CHARS)),
            size: bytes.len() as i64,
        });
        if found.len() == MAX_DOCUMENTS {
            break;
        }
    }
    found
}

/// The forms an order number is compared in: upper case, letters and digits only, and each part
/// of a number with `/`. Parts shorter than four are too common to tell orders apart.
pub(crate) fn order_keys(order: &str) -> Vec<String> {
    let normal = |text: &str| text.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase();
    let mut keys = vec![normal(order)];
    if order.contains('/') {
        keys.extend(order.split('/').map(normal));
    }
    keys.retain(|key| key.len() >= 4);
    keys.dedup();
    let mut unique = Vec::with_capacity(keys.len());
    for key in keys {
        if !unique.contains(&key) {
            unique.push(key);
        }
    }
    unique
}

fn keys_column(keys: &[String]) -> Option<String> {
    (!keys.is_empty()).then(|| format!(" {} ", keys.join(" ")))
}

/// Who a receipt was paid to, as „für Händler merken“ remembers them: the payee's name with the
/// domain that vouches for it (the payee address's, else the sender's). Any sender can call itself
/// „Amazon“; only Amazon's domain makes its receipts business by themselves (RC-2).
fn merchant_key(payee: Option<&str>, address: Option<&str>, sender_domain: Option<&str>) -> Option<String> {
    let words = |text: &str| {
        text.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let domain = address
        .and_then(domain_of)
        .and_then(|domain| crate::verification::registrable_domain(&domain))
        .or_else(|| sender_domain.map(str::to_owned));
    match (payee.map(words).filter(|key| !key.is_empty()), domain) {
        (Some(name), Some(domain)) => Some(format!("{name} @{domain}")),
        (Some(name), None) => Some(name),
        (None, _) => address.map(str::to_lowercase),
    }
}

fn domain_of(address: &str) -> Option<String> {
    address.rsplit_once('@').map(|(_, domain)| domain.trim_end_matches('.').to_ascii_lowercase())
}

/// One domain is the other or under it: `shop.example` and `mail.shop.example`.
fn same_domain(a: &str, b: &str) -> bool {
    let under = |a: &str, b: &str| a.strip_suffix(b).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
    !a.is_empty() && !b.is_empty() && (under(a, b) || under(b, a))
}

/// The receipt's day: the one the mail names when it is a sensible one, else the day it came.
fn day_of(facts: &ReceiptFacts, received_at: i64, tz: chrono_tz::Tz) -> String {
    let base = DateTime::from_timestamp(received_at, 0).unwrap_or_default().with_timezone(&tz).date_naive();
    let named = facts.date.and_then(|day| shipments::resolve(day, received_at, tz));
    // An invoice dated later than its mail, or more than a year back, is misread.
    let day =
        named.filter(|day| *day <= base + Duration::days(1) && *day >= base - Duration::days(400)).unwrap_or(base);
    day.format("%Y-%m-%d").to_string()
}

/// Records a change of a receipt for the account's JMAP state.
fn changed(conn: &Connection, account_id: i64, id: i64, change: &str) -> Result<i64> {
    let modseq = next_modseq(conn, account_id)?;
    let column = if change == "created" { "created_modseq = ?1, updated_modseq = ?1" } else { "updated_modseq = ?1" };
    conn.execute(&format!("UPDATE receipts SET {column}, updated_at = ?3 WHERE id = ?2"), params![modseq, id, now()])?;
    record_change(conn, account_id, modseq, "Receipt", id, change)?;
    Ok(modseq)
}

/// The shipment shows its receipts: it changed with them.
fn shipment_changed(conn: &Connection, account_id: i64, shipment: Option<i64>) -> Result<Option<i64>> {
    let Some(shipment) = shipment else { return Ok(None) };
    let exists = conn.prepare_cached("SELECT 1 FROM shipments WHERE id = ?1")?.exists([shipment])?;
    if !exists {
        return Ok(None);
    }
    shipments::changed(conn, account_id, shipment, "updated").map(Some)
}

fn linked(conn: &Connection, shipment: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM receipts WHERE shipment_id = ?1 OR shipment_id IN (SELECT id FROM shipments WHERE merged_into = ?1)",
    )?;
    Ok(stmt.query_map([shipment], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

/// Before a shipment goes: its receipts lose it, and apps learn so.
pub(crate) fn shipment_gone(conn: &Connection, account_id: i64, shipment: i64) -> Result<()> {
    for id in linked(conn, shipment)? {
        conn.execute("UPDATE receipts SET shipment_id = NULL WHERE id = ?1", [id])?;
        changed(conn, account_id, id, "updated")?;
    }
    Ok(())
}

/// After a shipment was merged into another or taken out: its receipts show another `shipmentId`.
pub(crate) fn shipment_moved(conn: &Connection, account_id: i64, shipment: i64) -> Result<()> {
    for id in linked(conn, shipment)? {
        changed(conn, account_id, id, "updated")?;
    }
    Ok(())
}

/// The shipment a receipt belongs to by the rules (docs/jmap-receipts.md, "Joining a shipment"):
/// one with its order number, else one of its shop (by name or the payee address's domain) whose
/// first mail is at most [`JOIN_DAYS`] from the receipt's day. Two candidates are none.
fn shipment_for(conn: &Connection, account_id: i64, receipt: i64) -> Result<Option<i64>> {
    let (keys, payee, address, date): (Option<String>, Option<String>, Option<String>, String) = conn.query_row(
        "SELECT order_keys, payee, payee_address, date FROM receipts WHERE id = ?1",
        [receipt],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let keys: Vec<&str> = keys.as_deref().unwrap_or("").split_whitespace().collect();
    if !keys.is_empty() {
        let mut stmt = conn.prepare_cached(
            "SELECT coalesce(merged_into, id), order_ref FROM shipments WHERE account_id = ?1 AND order_ref IS NOT NULL",
        )?;
        let rows = stmt.query_map([account_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
        let mut found: Vec<i64> = Vec::new();
        for row in rows {
            let (id, order) = row?;
            if order_keys(&order).iter().any(|key| keys.contains(&key.as_str())) && !found.contains(&id) {
                found.push(id);
            }
        }
        match found.as_slice() {
            [one] => return Ok(Some(*one)),
            [] => {}
            _ => return Ok(None),
        }
    }
    let Ok(date) = NaiveDate::parse_from_str(&date, "%Y-%m-%d") else { return Ok(None) };
    let domain = address.as_deref().and_then(domain_of);
    if payee.is_none() && domain.is_none() {
        return Ok(None);
    }
    let tz = shipments::timezone(conn, account_id)?;
    let mut stmt = conn.prepare_cached(
        "SELECT s.id, s.merchant,
                (SELECT min(e.at) FROM shipment_events e
                 WHERE e.shipment_id = s.id OR e.shipment_id IN (SELECT c.id FROM shipments c WHERE c.merged_into = s.id))
         FROM shipments s WHERE s.account_id = ?1 AND s.merged_into IS NULL",
    )?;
    let rows: Vec<(i64, Option<String>, Option<i64>)> = stmt
        .query_map([account_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut senders = conn.prepare_cached(
        "SELECT DISTINCT lower(json_extract(m.from_addr, '$[0].email')) FROM shipment_events e
         JOIN shipments s ON s.id = e.shipment_id JOIN emails m ON m.id = e.email_id
         WHERE s.id = ?1 OR s.merged_into = ?1",
    )?;
    let mut found = Vec::new();
    for (id, merchant, first) in rows {
        let Some(first) = first.and_then(|at| DateTime::from_timestamp(at, 0)) else { continue };
        if (first.with_timezone(&tz).date_naive() - date).num_days().abs() > JOIN_DAYS {
            continue;
        }
        let by_name = matches!((&payee, &merchant), (Some(payee), Some(merchant)) if same_merchant(payee, merchant));
        let mut by_domain = || -> Result<bool> {
            let Some(domain) = &domain else { return Ok(false) };
            let mails: Vec<Option<String>> =
                senders.query_map([id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
            Ok(mails.iter().flatten().filter_map(|sender| domain_of(sender)).any(|theirs| same_domain(&theirs, domain)))
        };
        if by_name || by_domain()? {
            found.push(id);
        }
    }
    Ok(if found.len() == 1 { Some(found[0]) } else { None })
}

/// Joins a receipt to its shipment when the rules find one and the person did not choose.
/// Returns the last modseq it used.
fn link(conn: &Connection, account_id: i64, receipt: i64) -> Result<Option<i64>> {
    let open: bool = conn.query_row(
        "SELECT shipment_id IS NULL AND shipment_manual = 0 AND trashed_at IS NULL FROM receipts WHERE id = ?1",
        [receipt],
        |row| row.get(0),
    )?;
    if !open {
        return Ok(None);
    }
    let Some(shipment) = shipment_for(conn, account_id, receipt)? else { return Ok(None) };
    conn.execute("UPDATE receipts SET shipment_id = ?2 WHERE id = ?1", params![receipt, shipment])?;
    changed(conn, account_id, receipt, "updated")?;
    shipment_changed(conn, account_id, Some(shipment))
}

/// After a shipment came or moved on from mail: the receipts of the last months still without one
/// look for theirs. Returns the last modseq it used.
pub(crate) fn link_open(conn: &Connection, account_id: i64) -> Result<Option<i64>> {
    let open: Vec<i64> = {
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM receipts WHERE account_id = ?1 AND shipment_id IS NULL AND shipment_manual = 0
               AND trashed_at IS NULL AND created_at >= ?2 ORDER BY id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![account_id, now() - OPEN_SECS, OPEN_MAX], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut last = None;
    for id in open {
        last = link(conn, account_id, id)?.or(last);
    }
    Ok(last)
}

/// What a receipt shows that a mail may change, to tell whether reading the mail changed it.
fn print(conn: &Connection, id: i64) -> Result<String> {
    Ok(conn.query_row(
        "SELECT quote(kind) || quote(amount_minor) || quote(currency) || quote(payee) || quote(payee_address)
             || quote(provider) || quote(method) || quote(transaction_id) || quote(order_ref) || quote(invoice_ref)
             || quote(business) || quote(shipment_id)
             || (SELECT count(*) FROM receipt_mails WHERE receipt_id = ?1)
             || '/' || (SELECT count(*) FROM receipt_documents WHERE receipt_id = ?1)
         FROM receipts WHERE id = ?1",
        [id],
        |row| row.get(0),
    )?)
}

/// The receipt a new mail belongs to: the same transaction, or the other side (payment or invoice)
/// of the same order. A refund is always its own.
fn same_receipt(
    conn: &Connection,
    account_id: i64,
    kind: ReceiptKind,
    transaction: Option<&str>,
    keys: &[String],
) -> Result<Option<i64>> {
    if kind == ReceiptKind::Refund {
        return Ok(None);
    }
    if let Some(transaction) = transaction {
        let found = conn
            .query_row(
                "SELECT id FROM receipts WHERE account_id = ?1 AND transaction_id = ?2 AND kind != 'refund'
                   AND trashed_at IS NULL ORDER BY id LIMIT 1",
                params![account_id, transaction],
                |row| row.get(0),
            )
            .optional()?;
        if found.is_some() {
            return Ok(found);
        }
    }
    let other = if kind == ReceiptKind::Payment { "invoice" } else { "payment" };
    for key in keys {
        let found = conn
            .query_row(
                "SELECT id FROM receipts WHERE account_id = ?1 AND kind = ?2 AND trashed_at IS NULL
                   AND instr(order_keys, ' ' || ?3 || ' ') > 0 ORDER BY id LIMIT 1",
                params![account_id, other, key],
                |row| row.get(0),
            )
            .optional()?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// Puts what one mail tells into the account's receipts. Returns the last modseq it used, if any.
#[allow(clippy::too_many_arguments)]
fn record_mail(
    tx: &Transaction<'_>,
    account_id: i64,
    email_id: i64,
    received_at: i64,
    blob: &str,
    subject: &str,
    sender_domain: Option<&str>,
    facts: &ReceiptFacts,
    documents: &[Document],
) -> Result<Option<i64>> {
    if !shipments::enabled(tx, account_id)? || shipments::ignored(tx, account_id, IGNORED_EMAIL, &email_id.to_string())?
    {
        return Ok(None);
    }
    let tz = shipments::timezone(tx, account_id)?;
    let text = |value: &Option<String>, max: usize| value.as_deref().and_then(|value| clipped(value, max));
    let payee = text(&facts.payee, NAME_MAX_CHARS);
    let address = text(&facts.payee_address, NAME_MAX_CHARS).map(|address| address.to_lowercase());
    let method = text(&facts.method, NAME_MAX_CHARS);
    let transaction = text(&facts.transaction_id, REF_MAX_CHARS).map(|id| id.to_uppercase());
    let order = text(&facts.order_ref, REF_MAX_CHARS).map(|order| order.to_uppercase());
    let invoice = text(&facts.invoice_ref, REF_MAX_CHARS).map(|invoice| invoice.to_uppercase());
    let keys = order.as_deref().map(order_keys).unwrap_or_default();
    let keys_text = keys_column(&keys);
    let provider = facts.provider.map(Provider::id);
    let kind = facts.kind.id();

    let seen: Option<i64> = tx
        .query_row(
            "SELECT m.receipt_id FROM receipt_mails m JOIN receipts r ON r.id = m.receipt_id
             WHERE m.email_id = ?1 AND r.account_id = ?2",
            params![email_id, account_id],
            |row| row.get(0),
        )
        .optional()?;
    // The same message in another folder (another email, the same blob) is the same receipt.
    let copy: Option<i64> = match seen {
        Some(_) => None,
        None => tx
            .query_row(
                "SELECT m.receipt_id FROM receipt_mails m JOIN receipts r ON r.id = m.receipt_id
                 WHERE m.blob_hash = ?1 AND r.account_id = ?2 ORDER BY m.id LIMIT 1",
                params![blob, account_id],
                |row| row.get(0),
            )
            .optional()?,
    };
    let target = match seen.or(copy) {
        Some(id) => Some(id),
        None => same_receipt(tx, account_id, facts.kind, transaction.as_deref(), &keys)?,
    };
    let (id, before, created) = match target {
        Some(id) => {
            let before = print(tx, id)?;
            // The payment's amount and method win over an invoice's; anything else only fills gaps.
            tx.execute(
                "UPDATE receipts SET
                    amount_minor = CASE WHEN ?2 = 'payment' AND kind = 'invoice' THEN ?3 ELSE amount_minor END,
                    currency = CASE WHEN ?2 = 'payment' AND kind = 'invoice' THEN ?4 ELSE currency END,
                    method = CASE WHEN ?2 = 'payment' AND kind = 'invoice' THEN coalesce(?8, method)
                                  ELSE coalesce(method, ?8) END,
                    kind = CASE WHEN ?2 = 'payment' AND kind = 'invoice' THEN 'payment' ELSE kind END,
                    payee = coalesce(payee, ?5), payee_address = coalesce(payee_address, ?6),
                    provider = coalesce(provider, ?7), transaction_id = coalesce(transaction_id, ?9),
                    order_ref = coalesce(order_ref, ?10), order_keys = coalesce(order_keys, ?11),
                    invoice_ref = coalesce(invoice_ref, ?12), sender_domain = coalesce(sender_domain, ?13)
                 WHERE id = ?1",
                params![
                    id,
                    kind,
                    facts.amount_minor,
                    facts.currency,
                    payee,
                    address,
                    provider,
                    method,
                    transaction,
                    order,
                    keys_text,
                    invoice,
                    sender_domain
                ],
            )?;
            (id, Some(before), false)
        }
        None => {
            let count: i64 =
                tx.query_row("SELECT count(*) FROM receipts WHERE account_id = ?1", [account_id], |row| row.get(0))?;
            if count >= MAX_PER_ACCOUNT {
                return Ok(None);
            }
            let business = merchant_key(payee.as_deref(), address.as_deref(), sender_domain)
                .map(|key| remembered(tx, account_id, &key))
                .transpose()?
                .unwrap_or(false);
            let now = now();
            tx.execute(
                "INSERT INTO receipts (account_id, kind, amount_minor, currency, payee, payee_address, provider, method,
                                       transaction_id, order_ref, order_keys, invoice_ref, date, business,
                                       created_at, updated_at, sender_domain)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15, ?16)",
                params![
                    account_id,
                    kind,
                    facts.amount_minor,
                    facts.currency,
                    payee,
                    address,
                    provider,
                    method,
                    transaction,
                    order,
                    keys_text,
                    invoice,
                    day_of(facts, received_at, tz),
                    business,
                    now,
                    sender_domain
                ],
            )?;
            (tx.last_insert_rowid(), None, true)
        }
    };
    if seen.is_none() {
        tx.execute(
            "INSERT INTO receipt_mails (receipt_id, email_id, blob_hash, subject, received_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, email_id, blob, clipped(subject, NAME_MAX_CHARS), received_at],
        )?;
    }
    for document in documents {
        tx.execute(
            "INSERT OR IGNORE INTO receipt_documents (receipt_id, email_id, blob_hash, part, name, type, size)
             VALUES (?1, ?2, ?3, ?4, ?5, 'application/pdf', ?6)",
            params![id, email_id, blob, document.part as i64, document.name, document.size],
        )?;
    }
    if before.is_some_and(|before| print(tx, id).is_ok_and(|after| after == before)) {
        return Ok(None);
    }
    let mut last = changed(tx, account_id, id, if created { "created" } else { "updated" })?;
    let shipment: Option<i64> =
        tx.query_row("SELECT shipment_id FROM receipts WHERE id = ?1", [id], |row| row.get(0))?;
    if let Some(modseq) = shipment_changed(tx, account_id, shipment)? {
        last = modseq;
    }
    Ok(Some(link(tx, account_id, id)?.unwrap_or(last)))
}

fn remembered(conn: &Connection, account_id: i64, key: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM receipt_merchants WHERE account_id = ?1 AND merchant = ?2")?
        .exists(params![account_id, key])?)
}

/// Deletes a receipt for good: its blobs are let go, its mails make no receipt again.
fn delete(conn: &Connection, account_id: i64, id: i64) -> Result<i64> {
    let mails: Vec<i64> = {
        let mut stmt =
            conn.prepare_cached("SELECT email_id FROM receipt_mails WHERE receipt_id = ?1 AND email_id IS NOT NULL")?;
        stmt.query_map([id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    for mail in mails {
        shipments::ignore(conn, account_id, IGNORED_EMAIL, &mail.to_string())?;
    }
    let shipment: Option<i64> =
        conn.query_row("SELECT shipment_id FROM receipts WHERE id = ?1", [id], |row| row.get(0)).optional()?.flatten();
    // The kept messages of deleted mail no longer count against the quota (RC-1).
    conn.execute(
        "UPDATE accounts SET used_bytes = max(0, used_bytes - (SELECT coalesce(sum(kept_size), 0) FROM receipt_mails
                                                               WHERE receipt_id = ?2 AND email_id IS NULL))
         WHERE id = ?1",
        params![account_id, id],
    )?;
    conn.execute("DELETE FROM receipts WHERE id = ?1", [id])?;
    let modseq = next_modseq(conn, account_id)?;
    record_change(conn, account_id, modseq, "Receipt", id, "destroyed")?;
    Ok(shipment_changed(conn, account_id, shipment)?.unwrap_or(modseq))
}

/// Deletes the receipts whose time in the trash is over. Returns the accounts and modseqs.
pub(crate) fn purge(conn: &Connection, now: i64) -> Result<Vec<(i64, i64)>> {
    let due: Vec<(i64, i64)> = {
        let mut stmt =
            conn.prepare("SELECT id, account_id FROM receipts WHERE purge_after IS NOT NULL AND purge_after <= ?1")?;
        stmt.query_map([now], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let mut gone = Vec::with_capacity(due.len());
    for (id, account_id) in due {
        gone.push((account_id, delete(conn, account_id, id)?));
    }
    Ok(gone)
}

/// What a shipment shows of its receipts (and those of the shipments merged into it).
pub(crate) fn summaries(conn: &Connection, shipment: i64) -> Result<Vec<ReceiptSummary>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, kind, amount_minor, currency, provider, method,
                EXISTS (SELECT 1 FROM receipt_documents d WHERE d.receipt_id = r.id)
         FROM receipts r
         WHERE trashed_at IS NULL
           AND (shipment_id = ?1 OR shipment_id IN (SELECT id FROM shipments WHERE merged_into = ?1))
         ORDER BY date, id",
    )?;
    let rows = stmt.query_map([shipment], |row| {
        let provider: Option<String> = row.get(4)?;
        let method: Option<String> = row.get(5)?;
        Ok(ReceiptSummary {
            id: row.get(0)?,
            kind: row.get(1)?,
            amount_minor: row.get(2)?,
            currency: row.get(3)?,
            method: provider.as_deref().map(provider_name).map(str::to_owned).or(method),
            invoice: row.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn provider_name(id: &str) -> &str {
    match id {
        "paypal" => "PayPal",
        "stripe" => "Stripe",
        "klarna" => "Klarna",
        other => other,
    }
}

const COLUMNS: &str = "r.id, r.kind, r.amount_minor, r.currency, r.payee, r.payee_address, r.provider, r.method,
    r.transaction_id, r.order_ref, r.invoice_ref, r.date, r.business,
    coalesce((SELECT s.merged_into FROM shipments s WHERE s.id = r.shipment_id), r.shipment_id),
    r.trashed_at, r.purge_after, r.created_at, r.updated_at, r.sender_domain";

fn from_row(row: &Row<'_>) -> rusqlite::Result<Receipt> {
    Ok(Receipt {
        id: row.get(0)?,
        kind: row.get(1)?,
        amount_minor: row.get(2)?,
        currency: row.get(3)?,
        payee: row.get(4)?,
        payee_address: row.get(5)?,
        provider: row.get(6)?,
        method: row.get(7)?,
        transaction_id: row.get(8)?,
        order_ref: row.get(9)?,
        invoice_ref: row.get(10)?,
        date: row.get(11)?,
        business: row.get(12)?,
        merchant_remembered: false,
        shipment_id: row.get(13)?,
        mails: Vec::new(),
        documents: Vec::new(),
        trashed_at: row.get(14)?,
        purge_after: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
        sender_domain: row.get(18)?,
    })
}

/// Which receipts [`Store::receipts`] loads; every condition that is set must hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReceiptFilter {
    pub ids: Option<Vec<i64>>,
    /// The receipt of this mail.
    pub email_id: Option<i64>,
    /// `YYYY-MM-DD`, inclusive / exclusive, on `date`.
    pub after: Option<String>,
    pub before: Option<String>,
    pub business: Option<bool>,
    pub trashed: Option<bool>,
    /// The first this many by id.
    pub limit: Option<usize>,
}

fn load(conn: &Connection, account_id: i64, filter: &ReceiptFilter) -> Result<Vec<Receipt>> {
    let ids_json = filter.ids.as_ref().map(|ids| serde_json::to_string(ids).unwrap_or_else(|_| "[]".into()));
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM receipts r
         WHERE r.account_id = ?1 AND (?2 IS NULL OR r.id IN (SELECT value FROM json_each(?2)))
           AND (?3 IS NULL OR r.id IN (SELECT receipt_id FROM receipt_mails WHERE email_id = ?3))
           AND (?4 IS NULL OR r.date >= ?4) AND (?5 IS NULL OR r.date < ?5)
           AND (?6 IS NULL OR r.business = ?6) AND (?7 IS NULL OR (r.trashed_at IS NOT NULL) = ?7)
         ORDER BY r.id LIMIT ?8"
    ))?;
    let limit = filter.limit.map_or(-1, |limit| limit as i64);
    let mut receipts: Vec<Receipt> = stmt
        .query_map(
            params![
                account_id,
                ids_json,
                filter.email_id,
                filter.after,
                filter.before,
                filter.business,
                filter.trashed,
                limit
            ],
            from_row,
        )?
        .collect::<rusqlite::Result<_>>()?;
    if receipts.is_empty() {
        return Ok(receipts);
    }
    let merchants: Vec<String> = {
        let mut stmt = conn.prepare_cached("SELECT merchant FROM receipt_merchants WHERE account_id = ?1")?;
        stmt.query_map([account_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    // Mails and documents of all of them at once, not two queries per receipt.
    let found = serde_json::to_string(&receipts.iter().map(|receipt| receipt.id).collect::<Vec<_>>())
        .unwrap_or_else(|_| "[]".into());
    let position: std::collections::HashMap<i64, usize> =
        receipts.iter().enumerate().map(|(index, receipt)| (receipt.id, index)).collect();
    let mut mails = conn.prepare_cached(
        "SELECT receipt_id, email_id, blob_hash, subject, received_at FROM receipt_mails
         WHERE receipt_id IN (SELECT value FROM json_each(?1)) ORDER BY received_at, id",
    )?;
    let rows = mails.query_map([&found], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            ReceiptMail {
                email_id: row.get(1)?,
                blob: BlobHash(row.get(2)?),
                subject: row.get(3)?,
                received_at: row.get(4)?,
            },
        ))
    })?;
    for row in rows {
        let (receipt, mail) = row?;
        if let Some(&index) = position.get(&receipt) {
            receipts[index].mails.push(mail);
        }
    }
    let mut documents = conn.prepare_cached(
        "SELECT receipt_id, email_id, blob_hash, part, name, type, size FROM receipt_documents
         WHERE receipt_id IN (SELECT value FROM json_each(?1)) ORDER BY id",
    )?;
    let rows = documents.query_map([&found], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            ReceiptDocument {
                email_id: row.get(1)?,
                blob: BlobHash(row.get(2)?),
                part: row.get::<_, i64>(3)?.max(0) as usize,
                name: row.get(4)?,
                media_type: row.get(5)?,
                size: row.get(6)?,
            },
        ))
    })?;
    for row in rows {
        let (receipt, document) = row?;
        if let Some(&index) = position.get(&receipt) {
            receipts[index].documents.push(document);
        }
    }
    for receipt in &mut receipts {
        receipt.merchant_remembered =
            merchant_key(receipt.payee.as_deref(), receipt.payee_address.as_deref(), receipt.sender_domain.as_deref())
                .is_some_and(|key| merchants.contains(&key));
    }
    Ok(receipts)
}

impl Store {
    /// An account's receipts with their mails and documents, oldest first; `ids` narrows the list.
    pub async fn receipts(&self, account_id: i64, ids: Option<Vec<i64>>) -> Result<Vec<Receipt>> {
        self.receipts_where(account_id, ReceiptFilter { ids, ..ReceiptFilter::default() }).await
    }

    /// An account's receipts that fit `filter`, with their mails and documents, oldest first.
    pub async fn receipts_where(&self, account_id: i64, filter: ReceiptFilter) -> Result<Vec<Receipt>> {
        self.read(move |conn| load(conn, account_id, &filter)).await
    }

    /// Whether `hash` is the message of a receipt of the account that someone who may read the
    /// `readable` mailboxes sees (docs/jmap-receipts.md, shared accounts): all its mails that are
    /// still there lie in one of them, or, with all of them gone, the Inbox is one of them.
    pub async fn receipt_blob_visible(&self, account_id: i64, hash: &BlobHash, readable: Vec<i64>) -> Result<bool> {
        let key = hash.as_str().to_owned();
        let readable = serde_json::to_string(&readable).unwrap_or_else(|_| "[]".into());
        self.read(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (
                     SELECT 1 FROM receipt_mails m JOIN receipts r ON r.id = m.receipt_id
                     WHERE m.blob_hash = ?2 AND r.account_id = ?1
                       AND NOT EXISTS (
                           SELECT 1 FROM receipt_mails o
                           WHERE o.receipt_id = r.id AND o.email_id IS NOT NULL
                             AND NOT EXISTS (SELECT 1 FROM email_mailboxes em
                                             WHERE em.email_id = o.email_id
                                               AND em.mailbox_id IN (SELECT value FROM json_each(?3))))
                       AND (EXISTS (SELECT 1 FROM receipt_mails o WHERE o.receipt_id = r.id AND o.email_id IS NOT NULL)
                            OR EXISTS (SELECT 1 FROM mailboxes b
                                       WHERE b.account_id = ?1 AND b.role = 'inbox'
                                         AND b.id IN (SELECT value FROM json_each(?3)))))",
                params![account_id, key, readable],
                |row| row.get(0),
            )?)
        })
        .await
    }

    /// Puts the receipt a stored mail is into the account's receipts, with its PDFs, unless
    /// shipments (and with them receipts) are switched off. `raw` is the message as the caller
    /// has it (the PDFs are read from it, not again from disk). Whether anything changed.
    pub async fn record_receipt_mail(
        &self,
        account_id: i64,
        email_id: i64,
        received_at: i64,
        facts: ReceiptFacts,
        raw: &[u8],
    ) -> Result<bool> {
        if !self.shipments_enabled(account_id).await? {
            return Ok(false);
        }
        let mail: Option<(String, String, bool, Option<String>)> = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT blob_hash, subject, has_attachment, json_extract(from_addr, '$[0].email')
                         FROM emails WHERE id = ?1 AND account_id = ?2",
                        params![email_id, account_id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?)
            })
            .await?;
        let Some((blob, subject, attachments, from)) = mail else { return Ok(false) };
        let sender_domain =
            from.as_deref().and_then(domain_of).and_then(|domain| crate::verification::registrable_domain(&domain));
        let documents = if attachments {
            let raw = raw.to_vec();
            tokio::task::spawn_blocking(move || documents_of(&raw))
                .await
                .map_err(|err| StoreError::Internal(err.to_string()))?
        } else {
            Vec::new()
        };
        let modseq = self
            .write(move |tx| {
                let sender = sender_domain.as_deref();
                record_mail(tx, account_id, email_id, received_at, &blob, &subject, sender, &facts, &documents)
            })
            .await?;
        if let Some(modseq) = modseq {
            self.notify_change(account_id, modseq);
        }
        Ok(modseq.is_some())
    }

    /// Changes what a person may change of a receipt (`Receipt/set` update).
    pub async fn update_receipt(&self, account_id: i64, id: i64, update: ReceiptUpdate) -> Result<()> {
        let modseq = self
            .write(move |tx| {
                type Row = (Option<String>, Option<String>, Option<i64>, Option<String>);
                let (payee, address, old_shipment, sender): Row = tx
                    .query_row(
                        "SELECT payee, payee_address, shipment_id, sender_domain FROM receipts
                         WHERE id = ?1 AND account_id = ?2",
                        params![id, account_id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?
                    .ok_or_else(|| StoreError::NotFound(format!("receipt {id}")))?;
                if let Some(remember) = update.merchant_remembered {
                    let key = merchant_key(payee.as_deref(), address.as_deref(), sender.as_deref())
                        .ok_or_else(|| StoreError::Invalid("the receipt names no payee to remember".into()))?;
                    if remember {
                        tx.execute(
                            "INSERT OR IGNORE INTO receipt_merchants (account_id, merchant, created_at) VALUES (?1, ?2, ?3)",
                            params![account_id, key, now()],
                        )?;
                        // Remembering a payee as business makes this receipt business, too.
                        if update.business.is_none() {
                            tx.execute("UPDATE receipts SET business = 1 WHERE id = ?1", [id])?;
                        }
                    } else {
                        tx.execute(
                            "DELETE FROM receipt_merchants WHERE account_id = ?1 AND merchant = ?2",
                            params![account_id, key],
                        )?;
                    }
                    // The other receipts of the payee show it, too.
                    type Payee = (i64, Option<String>, Option<String>, Option<String>);
                    let others: Vec<Payee> = {
                        let mut stmt = tx.prepare(
                            "SELECT id, payee, payee_address, sender_domain FROM receipts WHERE account_id = ?1 AND id != ?2",
                        )?;
                        stmt.query_map(params![account_id, id], |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                        })?
                        .collect::<rusqlite::Result<_>>()?
                    };
                    for (other, payee, address, sender) in others {
                        let theirs = merchant_key(payee.as_deref(), address.as_deref(), sender.as_deref());
                        if theirs.as_deref() == Some(key.as_str()) {
                            changed(tx, account_id, other, "updated")?;
                        }
                    }
                }
                if let Some(business) = update.business {
                    tx.execute("UPDATE receipts SET business = ?2 WHERE id = ?1", params![id, business])?;
                }
                if let Some(shipment) = update.shipment_id {
                    if let Some(shipment) = shipment {
                        let exists = tx
                            .prepare_cached(
                                "SELECT 1 FROM shipments WHERE id = ?1 AND account_id = ?2 AND merged_into IS NULL",
                            )?
                            .exists(params![shipment, account_id])?;
                        if !exists {
                            return Err(StoreError::Invalid(format!("there is no shipment {shipment}")));
                        }
                    }
                    tx.execute(
                        "UPDATE receipts SET shipment_id = ?2, shipment_manual = 1 WHERE id = ?1",
                        params![id, shipment],
                    )?;
                    if old_shipment != shipment {
                        shipment_changed(tx, account_id, old_shipment)?;
                    }
                }
                if update.restore {
                    tx.execute("UPDATE receipts SET trashed_at = NULL, purge_after = NULL WHERE id = ?1", [id])?;
                }
                let last = changed(tx, account_id, id, "updated")?;
                let shipment: Option<i64> =
                    tx.query_row("SELECT shipment_id FROM receipts WHERE id = ?1", [id], |row| row.get(0))?;
                Ok(shipment_changed(tx, account_id, shipment)?.unwrap_or(last))
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    /// Destroys a receipt: at once unless it is business, which waits [`RECEIPT_GRACE_DAYS`] in
    /// the trash. One in the trash cannot be destroyed again before its time is over
    /// (`Rule` `receiptInTrash`).
    pub async fn destroy_receipt(&self, account_id: i64, id: i64) -> Result<()> {
        let modseq = self
            .write(move |tx| {
                let (business, purge_after): (bool, Option<i64>) = tx
                    .query_row(
                        "SELECT business, purge_after FROM receipts WHERE id = ?1 AND account_id = ?2",
                        params![id, account_id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?
                    .ok_or_else(|| StoreError::NotFound(format!("receipt {id}")))?;
                let now = now();
                match purge_after {
                    Some(after) if after > now => {
                        let day = DateTime::from_timestamp(after, 0).unwrap_or_default().format("%Y-%m-%d");
                        Err(StoreError::Rule {
                            code: "receiptInTrash",
                            message: format!("the receipt is in the trash and is deleted for good after {day}"),
                        })
                    }
                    None if business => {
                        tx.execute(
                            "UPDATE receipts SET trashed_at = ?2, purge_after = ?3 WHERE id = ?1",
                            params![id, now, now + RECEIPT_GRACE_DAYS * 86_400],
                        )?;
                        let modseq = changed(tx, account_id, id, "updated")?;
                        let shipment: Option<i64> =
                            tx.query_row("SELECT shipment_id FROM receipts WHERE id = ?1", [id], |row| row.get(0))?;
                        Ok(shipment_changed(tx, account_id, shipment)?.unwrap_or(modseq))
                    }
                    _ => delete(tx, account_id, id),
                }
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    /// Deletes receipts whose time in the trash is over, now; the daily cleanup does the same.
    pub async fn purge_receipts(&self, now: i64) -> Result<usize> {
        let gone = self.write(move |tx| purge(tx, now)).await?;
        for (account_id, modseq) in &gone {
            self.notify_change(*account_id, *modseq);
        }
        Ok(gone.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_numbers_compare_by_letters_and_digits_and_parts() {
        assert_eq!(order_keys("GEWE0000/GEWA10000000001"), ["GEWE0000GEWA10000000001", "GEWE0000", "GEWA10000000001"]);
        assert_eq!(order_keys("bm-204811"), ["BM204811"]);
        assert_eq!(order_keys("A/12345"), ["A12345", "12345"], "a short part is no key of its own");
        assert!(order_keys("--").is_empty());
    }

    #[test]
    fn payees_are_remembered_by_their_words() {
        assert_eq!(merchant_key(Some("Beispielhandel-Nord"), None, None).as_deref(), Some("beispielhandel nord"));
        assert_eq!(merchant_key(None, Some("Paypal@Shop.example"), None).as_deref(), Some("paypal@shop.example"));
        assert_eq!(merchant_key(Some("…"), None, None), None);
        // RC-2: the same name from another sender is another payee.
        let shop = merchant_key(Some("Shop"), None, Some("shop.example"));
        assert_eq!(shop.as_deref(), Some("shop @shop.example"));
        assert_ne!(shop, merchant_key(Some("Shop"), None, Some("forged.example")));
        assert_eq!(
            merchant_key(Some("Shop"), Some("paypal@mail.shop.example"), Some("paypal.com")),
            shop,
            "the payee address vouches before the payment service"
        );
        assert!(same_domain("mail.shop.example", "shop.example"));
        assert!(!same_domain("evilshop.example", "shop.example"));
    }
}
