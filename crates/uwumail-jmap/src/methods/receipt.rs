//! Receipt/get, /changes, /query, /set and /export: payments, invoices and refunds read from mail,
//! with their PDFs kept even when the mail goes. See docs/jmap-receipts.md.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;

use chrono::NaiveDate;
use serde_json::{Map, Value, json};
use uwumail_store::{BlobHash, MailboxRole, Receipt, ReceiptFilter, ReceiptUpdate, StoreError};

use super::{
    Ctx, SetResponse, check_filter_size, check_set_size, check_sort_size, get_ids, if_in_state, pick, properties,
    query_response,
};
use crate::error::{MethodError, MethodResult, SetError};
use crate::{MAX_OBJECTS_IN_GET, dates, ids};

const DEFAULTS: &[&str] = &[
    "id",
    "kind",
    "amount",
    "currency",
    "payee",
    "payeeAddress",
    "provider",
    "method",
    "transactionId",
    "orderRef",
    "invoiceRef",
    "date",
    "business",
    "merchantRemembered",
    "shipmentId",
    "emailIds",
    "documents",
    "trashedAt",
    "purgeAfter",
    "created",
    "updated",
];

/// The most receipts one export takes, and the most bytes its files may have. The ZIP is built in
/// memory, because an upload is stored from one buffer (it is hashed whole): with one export at a
/// time ([`EXPORTS`]) the server holds at most this much for exports.
pub const MAX_EXPORT_RECEIPTS: usize = 2000;
pub const MAX_EXPORT_BYTES: u64 = 100 * 1024 * 1024;
/// One ZIP export at a time on the server; another waits [`EXPORT_WAIT`] for its turn.
static EXPORTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
const EXPORT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// The longest file name in an export, extension included, in characters.
const MAX_FILE_NAME_CHARS: usize = 100;

fn id(number: i64) -> String {
    format!("r{number}")
}

/// In someone else's account, the receipts the caller has the `needed` rights for: those whose
/// mails all lie in mailboxes with those rights, as for shipments. One whose mails are all gone
/// goes by the Inbox. In the caller's own account, all of them.
async fn allowed(ctx: &Ctx<'_>, receipts: Vec<Receipt>, needed: &str) -> MethodResult<Vec<Receipt>> {
    let Some(view) = ctx.shared.as_ref() else { return Ok(receipts) };
    let store = &ctx.jmap.store;
    let mails: Vec<i64> = receipts.iter().flat_map(Receipt::email_ids).collect();
    let mailboxes: HashMap<i64, Vec<i64>> =
        store.emails_by_ids(ctx.account.id, mails).await?.into_iter().map(|mail| (mail.id, mail.mailbox_ids)).collect();
    let all = store.mailboxes(ctx.account.id).await?;
    let by_inbox =
        all.iter().find(|m| m.role == Some(MailboxRole::Inbox)).is_some_and(|inbox| view.may(inbox.id, needed));
    Ok(receipts
        .into_iter()
        .filter(|receipt| {
            let mails = receipt.email_ids();
            if mails.is_empty() {
                return by_inbox;
            }
            mails.iter().all(|mail| {
                mailboxes.get(mail).is_some_and(|boxes| boxes.iter().any(|mailbox| view.may(*mailbox, needed)))
            })
        })
        .collect())
}

/// For `Changes` in a shared account: the receipts among `ids` the caller may see.
pub(crate) async fn visible(ctx: &Ctx<'_>, ids: Vec<i64>) -> MethodResult<HashSet<i64>> {
    let found = ctx.jmap.store.receipts(ctx.account.id, Some(ids)).await?;
    Ok(allowed(ctx, found, "r").await?.into_iter().map(|receipt| receipt.id).collect())
}

fn is_day(day: &str) -> bool {
    NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok()
}

fn to_json(receipt: &Receipt) -> Map<String, Value> {
    let documents: Vec<Value> = receipt
        .documents
        .iter()
        .map(|document| {
            json!({
                "emailId": document.email_id.map(ids::email),
                "blobId": ids::part_blob(&document.blob, document.part),
                "name": document.name,
                "type": document.media_type,
                "size": document.size,
            })
        })
        .collect();
    let Value::Object(map) = json!({
        "id": id(receipt.id),
        "kind": receipt.kind,
        "amount": receipt.amount_minor,
        "currency": receipt.currency,
        "payee": receipt.payee,
        "payeeAddress": receipt.payee_address,
        "provider": receipt.provider,
        "method": receipt.method,
        "transactionId": receipt.transaction_id,
        "orderRef": receipt.order_ref,
        "invoiceRef": receipt.invoice_ref,
        "date": receipt.date,
        "business": receipt.business,
        "merchantRemembered": receipt.merchant_remembered,
        "shipmentId": receipt.shipment_id.map(|shipment| format!("s{shipment}")),
        "emailIds": receipt.email_ids().into_iter().map(ids::email).collect::<Vec<_>>(),
        "documents": documents,
        "trashedAt": receipt.trashed_at.map(dates::format),
        "purgeAfter": receipt.purge_after.map(dates::format),
        "created": dates::format(receipt.created_at),
        "updated": dates::format(receipt.updated_at),
    }) else {
        unreachable!("object literal")
    };
    map
}

pub async fn get(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let state = ctx.state().await?;
    let properties = properties(args, "properties", DEFAULTS)?;
    let mut list = Vec::new();
    let mut not_found = Vec::new();
    match get_ids(args)? {
        None => {
            // In a shared account some may be left out, so all are read there.
            let filter =
                ReceiptFilter { limit: ctx.shared.is_none().then_some(MAX_OBJECTS_IN_GET), ..ReceiptFilter::default() };
            let all = allowed(ctx, ctx.jmap.store.receipts_where(ctx.account.id, filter).await?, "r").await?;
            // shortcut: ids null returns the first MAX_OBJECTS_IN_GET receipts, page with /query beyond.
            list.extend(all.iter().take(MAX_OBJECTS_IN_GET).map(|receipt| pick(to_json(receipt), &properties)));
        }
        Some(requested) => {
            if requested.len() > MAX_OBJECTS_IN_GET {
                return Err(MethodError::kind("requestTooLarge"));
            }
            let wanted: Vec<i64> = requested.iter().filter_map(|id| ctx.parse_id('r', id)).collect();
            let found = allowed(ctx, ctx.jmap.store.receipts(ctx.account.id, Some(wanted)).await?, "r").await?;
            for wanted in requested {
                match ctx.parse_id('r', &wanted).and_then(|n| found.iter().find(|receipt| receipt.id == n)) {
                    Some(receipt) => list.push(pick(to_json(receipt), &properties)),
                    None => not_found.push(wanted),
                }
            }
        }
    }
    Ok(json!({ "accountId": ctx.account_id(), "state": state, "list": list, "notFound": not_found }))
}

fn matches(ctx: &Ctx<'_>, receipt: &Receipt, filter: &Value, trashed_asked: &mut bool) -> MethodResult<bool> {
    let Some(filter) = filter.as_object() else {
        return Err(MethodError::new("unsupportedFilter", "a filter is an object"));
    };
    if let Some(operator) = filter.get("operator") {
        let conditions = filter.get("conditions").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        let mut results = Vec::with_capacity(conditions.len());
        for condition in conditions {
            results.push(matches(ctx, receipt, condition, trashed_asked)?);
        }
        return match operator.as_str() {
            Some("AND") => Ok(results.iter().all(|&r| r)),
            Some("OR") => Ok(results.iter().any(|&r| r)),
            Some("NOT") => Ok(!results.iter().any(|&r| r)),
            _ => Err(MethodError::new("unsupportedFilter", "operator must be AND, OR or NOT")),
        };
    }
    let unsupported = |what: &str| MethodError::new("unsupportedFilter", what.to_owned());
    let day = |value: &Value, key: &str| {
        value
            .as_str()
            .filter(|day| is_day(day))
            .map(str::to_owned)
            .ok_or_else(|| unsupported(&format!("{key} is a day like 2026-12-31")))
    };
    for (key, value) in filter {
        let ok = match key.as_str() {
            "after" => receipt.date >= day(value, "after")?,
            "before" => receipt.date < day(value, "before")?,
            "business" => value.as_bool().ok_or_else(|| unsupported("business is true or false"))? == receipt.business,
            "kind" => value.as_str() == Some(receipt.kind.as_str()),
            "text" => {
                let text = value.as_str().ok_or_else(|| unsupported("text is a string"))?.to_lowercase();
                [
                    &receipt.payee,
                    &receipt.payee_address,
                    &receipt.transaction_id,
                    &receipt.order_ref,
                    &receipt.invoice_ref,
                    &receipt.method,
                ]
                .into_iter()
                .flatten()
                .any(|field| field.to_lowercase().contains(&text))
            }
            "emailId" => {
                let wanted = value.as_str().and_then(|email| ctx.parse_id('e', email));
                wanted.is_some_and(|wanted| receipt.email_ids().contains(&wanted))
            }
            "shipmentId" => {
                let wanted = value.as_str().and_then(|shipment| ctx.parse_id('s', shipment));
                wanted.is_some() && wanted == receipt.shipment_id
            }
            "trashed" => {
                *trashed_asked = true;
                value.as_bool().ok_or_else(|| unsupported("trashed is true or false"))? == receipt.trashed_at.is_some()
            }
            other => return Err(unsupported(&format!("{other} is not a Receipt filter"))),
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

/// What of a plain filter (no operator) the database can do; [`matches`] still checks all of it.
fn narrowed(ctx: &Ctx<'_>, filter: Option<&Value>) -> ReceiptFilter {
    let Some(filter) = filter.and_then(Value::as_object) else {
        return ReceiptFilter { trashed: Some(false), ..ReceiptFilter::default() };
    };
    if filter.contains_key("operator") {
        return ReceiptFilter::default();
    }
    let day = |key: &str| filter.get(key).and_then(Value::as_str).filter(|day| is_day(day)).map(str::to_owned);
    ReceiptFilter {
        email_id: filter.get("emailId").and_then(Value::as_str).and_then(|email| ctx.parse_id('e', email)),
        after: day("after"),
        before: day("before"),
        business: filter.get("business").and_then(Value::as_bool),
        // Trashed receipts only when asked for.
        trashed: Some(filter.get("trashed").and_then(Value::as_bool).unwrap_or(false)),
        ..ReceiptFilter::default()
    }
}

pub async fn query(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let filter = args.get("filter").filter(|filter| !filter.is_null());
    check_filter_size(filter)?;
    let sort = args.get("sort").and_then(Value::as_array).cloned().unwrap_or_default();
    check_sort_size(&sort)?;
    let state = ctx.state().await?;
    let mut receipts = Vec::new();
    let found = ctx.jmap.store.receipts_where(ctx.account.id, narrowed(ctx, filter)).await?;
    for receipt in allowed(ctx, found, "r").await? {
        let mut trashed_asked = false;
        let fits = filter.map_or(Ok(true), |filter| matches(ctx, &receipt, filter, &mut trashed_asked))?;
        // Trashed receipts only when asked for.
        if fits && (trashed_asked || receipt.trashed_at.is_none()) {
            receipts.push(receipt);
        }
    }
    // Newest first unless asked otherwise.
    receipts.sort_by(|a, b| (&b.date, b.id).cmp(&(&a.date, a.id)));
    for comparator in sort.iter().rev() {
        let ascending = comparator.get("isAscending").and_then(Value::as_bool).unwrap_or(true);
        match comparator.get("property").and_then(Value::as_str) {
            Some("date") => receipts.sort_by(|a, b| if ascending { a.date.cmp(&b.date) } else { b.date.cmp(&a.date) }),
            Some("amount") => receipts.sort_by(|a, b| {
                if ascending { a.amount_minor.cmp(&b.amount_minor) } else { b.amount_minor.cmp(&a.amount_minor) }
            }),
            _ => return Err(MethodError::new("unsupportedSort", "sort by date or amount")),
        }
    }
    let ids = receipts.iter().map(|receipt| id(receipt.id)).collect();
    query_response(ctx, args, state, ids, MAX_OBJECTS_IN_GET)
}

/// Whether the caller may change receipt `number`: not found when they may not see it.
async fn may_change(ctx: &Ctx<'_>, number: i64) -> Result<(), SetError> {
    if ctx.shared.is_none() {
        return Ok(());
    }
    let found = ctx.jmap.store.receipts(ctx.account.id, Some(vec![number])).await.map_err(SetError::from)?;
    if allowed(ctx, found.clone(), "r").await.map_err(|_| SetError::not_found())?.is_empty() {
        return Err(SetError::not_found());
    }
    if allowed(ctx, found, "w").await.map_err(|_| SetError::not_found())?.is_empty() {
        return Err(SetError::new("forbidden", "you may only read this account's receipts"));
    }
    Ok(())
}

/// The store's refusals as JMAP knows them.
fn refused(err: StoreError) -> SetError {
    match err {
        StoreError::Rule { code: "receiptInTrash", message } => SetError::new("forbidden", message),
        other => SetError::from(other),
    }
}

const UPDATABLE: &[&str] = &["business", "merchantRemembered", "shipmentId", "restore"];

fn update_of(ctx: &Ctx<'_>, patch: &Map<String, Value>) -> Result<ReceiptUpdate, SetError> {
    if let Some(key) = patch.keys().find(|key| !UPDATABLE.contains(&key.as_str())) {
        return Err(SetError::invalid_properties(&[key.as_str()], format!("{key} cannot be set")));
    }
    let flag = |key: &'static str| match patch.get(key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(SetError::invalid_properties(&[key], format!("{key} is true or false"))),
    };
    let shipment_id = match patch.get("shipmentId") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(shipment)) => Some(Some(
            ctx.parse_id('s', shipment)
                .ok_or_else(|| SetError::invalid_properties(&["shipmentId"], "shipmentId is a shipment id"))?,
        )),
        Some(_) => return Err(SetError::invalid_properties(&["shipmentId"], "shipmentId is a shipment id or null")),
    };
    Ok(ReceiptUpdate {
        business: flag("business")?,
        merchant_remembered: flag("merchantRemembered")?,
        shipment_id,
        restore: flag("restore")? == Some(true),
    })
}

pub async fn set(ctx: &mut Ctx<'_>, args: &Value) -> MethodResult<Value> {
    check_set_size(args)?;
    let old_state = ctx.state().await?;
    if_in_state(args, &old_state)?;
    let store = ctx.jmap.store.clone();
    let account_id = ctx.account.id;
    let mut response = SetResponse::default();

    if let Some(create) = args.get("create").and_then(Value::as_object) {
        for creation_id in create.keys() {
            let refused = SetError::new("forbidden", "receipts come from mail; they cannot be created");
            response.not_created.insert(creation_id.clone(), refused.to_json());
        }
    }

    if let Some(update) = args.get("update").and_then(Value::as_object) {
        for (wanted, patch) in update {
            let result: Result<(), SetError> = async {
                let number = ctx.parse_id('r', wanted).ok_or_else(SetError::not_found)?;
                let patch = patch.as_object().ok_or_else(|| SetError::new("invalidPatch", "not an object"))?;
                let change = update_of(ctx, patch)?;
                may_change(ctx, number).await?;
                // A shipment linked by hand must be one the caller sees.
                if let Some(Some(shipment)) = change.shipment_id {
                    let found = store.shipments(account_id, Some(vec![shipment])).await.map_err(SetError::from)?;
                    let seen = super::allowed_shipments(ctx, found, "r").await.map_err(|_| SetError::not_found())?;
                    if seen.is_empty() {
                        return Err(SetError::invalid_properties(&["shipmentId"], "there is no such shipment"));
                    }
                }
                store.update_receipt(account_id, number, change).await.map_err(refused)
            }
            .await;
            match result {
                Ok(()) => {
                    response.updated.insert(wanted.clone(), Value::Null);
                }
                Err(err) => {
                    response.not_updated.insert(wanted.clone(), err.to_json());
                }
            }
        }
    }

    if let Some(destroy) = args.get("destroy").and_then(Value::as_array) {
        for wanted in destroy.iter().filter_map(Value::as_str) {
            let result = match ctx.parse_id('r', wanted) {
                Some(number) => match may_change(ctx, number).await {
                    Ok(()) => store.destroy_receipt(account_id, number).await.map_err(refused),
                    Err(err) => Err(err),
                },
                None => Err(SetError::not_found()),
            };
            match result {
                Ok(()) => response.destroyed.push(wanted.to_owned()),
                Err(err) => {
                    response.not_destroyed.insert(wanted.to_owned(), err.to_json());
                }
            }
        }
    }

    let new_state = ctx.state().await?;
    Ok(response.finish(ctx.account_id(), old_state, new_state))
}

/// `26,00`, `-12,00`: minor units in the German way (every supported currency has two decimals).
fn amount_text(minor: i64) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    format!("{sign}{},{:02}", abs / 100, abs % 100)
}

/// A CSV field, quoted when it has to be, and never read as a formula by a spreadsheet.
fn csv(field: &str) -> String {
    let field =
        if field.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{field}") } else { field.to_owned() };
    if field.contains([';', '"', '\n', '\r']) { format!("\"{}\"", field.replace('"', "\"\"")) } else { field }
}

/// A name safe as a file name in a ZIP: no path characters, no control characters, no leading
/// dots, at most `max` characters.
fn clean_name(text: &str, max: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            // Also the marks that turn text around, so `…_fdp.exe` can't pass for a PDF (RC-5).
            if c.is_control()
                || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    cleaned.chars().take(max).collect::<String>().trim_end().to_owned()
}

/// File names that are unique in one ZIP (compared without case): `_2`, `_3` … for more.
#[derive(Default)]
struct Names {
    used: HashSet<String>,
    /// The next number to try per name, so many files of one name do not try all again (RC-4).
    next: HashMap<String, usize>,
}

impl Names {
    fn take(&mut self, stem: &str, extension: &str) -> String {
        let room = MAX_FILE_NAME_CHARS - extension.chars().count() - 1;
        let base = clean_name(stem, room);
        let base = if base.is_empty() { "Beleg".to_owned() } else { base };
        let key = format!("{base}.{extension}").to_lowercase();
        let start = self.next.get(&key).copied().unwrap_or(1);
        for n in start.. {
            let suffix = if n == 1 { String::new() } else { format!("_{n}") };
            let stem: String = base.chars().take(room - suffix.chars().count()).collect();
            let name = format!("{stem}{suffix}.{extension}");
            if self.used.insert(name.to_lowercase()) {
                self.next.insert(key, n + 1);
                return name;
            }
        }
        unreachable!("an unused name is always found")
    }
}

/// A file of an export: a PDF part of a message, or a whole message.
struct ExportFile {
    name: String,
    blob: BlobHash,
    part: Option<usize>,
}

fn kind_text(kind: &str) -> &'static str {
    match kind {
        "payment" => "Zahlung",
        "invoice" => "Rechnung",
        "refund" => "Erstattung",
        _ => "",
    }
}

fn german_day(day: &str) -> String {
    NaiveDate::parse_from_str(day, "%Y-%m-%d").map_or_else(|_| day.to_owned(), |d| d.format("%d.%m.%Y").to_string())
}

/// `belege-2026`, `belege-2026-12`, `belege-2026-01-01_2026-03-31` or `belege`.
fn export_stem(after: Option<NaiveDate>, before: Option<NaiveDate>) -> String {
    use chrono::Datelike;
    match (after, before) {
        (Some(a), Some(b))
            if a.day() == 1 && a.month() == 1 && b == NaiveDate::from_ymd_opt(a.year() + 1, 1, 1).unwrap_or(b) =>
        {
            format!("belege-{}", a.year())
        }
        (Some(a), Some(b)) if a.day() == 1 && Some(b) == a.checked_add_months(chrono::Months::new(1)) => {
            format!("belege-{}", a.format("%Y-%m"))
        }
        (Some(a), Some(b)) => format!("belege-{a}_{}", b.pred_opt().unwrap_or(b)),
        (Some(a), None) => format!("belege-ab-{a}"),
        (None, Some(b)) => format!("belege-bis-{}", b.pred_opt().unwrap_or(b)),
        (None, None) => "belege".into(),
    }
}

/// The receipts of a time as CSV, or as ZIP with their PDFs (or mails), for download.
pub async fn export(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    if ctx.shared.is_some() {
        return Err(MethodError::new("forbidden", "receipts are exported from your own account only"));
    }
    let day = |key: &str| -> MethodResult<Option<NaiveDate>> {
        match args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_str()
                .and_then(|day| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok())
                .map(Some)
                .ok_or_else(|| MethodError::invalid_arguments(format!("{key} is a day like 2026-01-01"))),
        }
    };
    let (after, before) = (day("after")?, day("before")?);
    let business = match args.get("business") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(business)) => Some(*business),
        Some(_) => return Err(MethodError::invalid_arguments("business is true or false")),
    };
    let zip = match args.get("format").and_then(Value::as_str) {
        Some("csv") => false,
        Some("zip") => true,
        _ => return Err(MethodError::invalid_arguments("format is csv or zip")),
    };
    let store = &ctx.jmap.store;
    let (after_text, before_text) = (after.map(|d| d.to_string()), before.map(|d| d.to_string()));
    let filter = ReceiptFilter {
        after: after_text,
        before: before_text,
        business,
        trashed: Some(false),
        // One more tells that there are too many.
        limit: Some(MAX_EXPORT_RECEIPTS + 1),
        ..ReceiptFilter::default()
    };
    let mut receipts: Vec<Receipt> = store.receipts_where(ctx.account.id, filter).await?;
    if receipts.len() > MAX_EXPORT_RECEIPTS {
        return Err(MethodError::new(
            "requestTooLarge",
            format!("an export takes at most {MAX_EXPORT_RECEIPTS} receipts; choose a shorter time"),
        ));
    }
    receipts.sort_by(|a, b| (&a.date, a.id).cmp(&(&b.date, b.id)));

    let mut names = Names::default();
    let mut files: Vec<ExportFile> = Vec::new();
    let mut text = String::from(
        "\u{feff}Datum;Art;Empfänger;Betrag;Währung;Zahlungsart;Transaktions-ID;Bestellnummer;Rechnungsnummer;Geschäftlich;Dateien;Betreff\r\n",
    );
    for receipt in &receipts {
        let stem = format!(
            "{}_{}_{}{}",
            receipt.date,
            receipt.payee.as_deref().unwrap_or("Beleg"),
            amount_text(receipt.amount_minor),
            receipt.currency
        );
        let mut own = Vec::new();
        for document in &receipt.documents {
            let name = names.take(&stem, "pdf");
            own.push(name.clone());
            files.push(ExportFile { name, blob: document.blob.clone(), part: Some(document.part) });
        }
        if own.is_empty()
            && let Some(mail) = receipt.mails.first()
        {
            let name = names.take(&stem, "eml");
            own.push(name.clone());
            files.push(ExportFile { name, blob: mail.blob.clone(), part: None });
        }
        let subject = receipt.mails.first().and_then(|mail| mail.subject.as_deref()).unwrap_or("");
        let cells = [
            german_day(&receipt.date),
            csv(kind_text(&receipt.kind)),
            csv(receipt.payee.as_deref().unwrap_or("")),
            amount_text(receipt.amount_minor),
            csv(&receipt.currency),
            csv(receipt.method.as_deref().unwrap_or("")),
            csv(receipt.transaction_id.as_deref().unwrap_or("")),
            csv(receipt.order_ref.as_deref().unwrap_or("")),
            csv(receipt.invoice_ref.as_deref().unwrap_or("")),
            if receipt.business { "ja" } else { "nein" }.to_owned(),
            csv(&own.join(", ")),
            csv(subject),
        ];
        text.push_str(&cells.join(";"));
        text.push_str("\r\n");
    }

    let stem = export_stem(after, before);
    // Held until the ZIP is stored as an upload.
    let _turn = if zip {
        let turn = tokio::time::timeout(EXPORT_WAIT, EXPORTS.acquire()).await;
        let Ok(Ok(turn)) = turn else {
            return Err(MethodError::new(
                "serverUnavailable",
                "another export is being written; try again in a minute",
            ));
        };
        Some(turn)
    } else {
        None
    };
    let (bytes, media_type, name) = if zip {
        (zip_of(ctx, text, files).await?, "application/zip", format!("{stem}.zip"))
    } else {
        (text.into_bytes(), "text/csv", format!("{stem}.csv"))
    };
    let hash = match store.upload(ctx.account.id, &bytes, media_type).await {
        Ok(hash) => hash,
        Err(StoreError::QuotaExceeded) => {
            return Err(MethodError::new("overQuota", "the export does not fit into your uploads now"));
        }
        Err(err) => return Err(err.into()),
    };
    Ok(json!({
        "accountId": ctx.account_id(),
        "blobId": ids::blob(&hash),
        "type": media_type,
        "size": bytes.len(),
        "name": name,
    }))
}

/// The ZIP (stored, no compression) of `belege.csv` and the files, at most [`MAX_EXPORT_BYTES`].
async fn zip_of(ctx: &Ctx<'_>, csv: String, files: Vec<ExportFile>) -> MethodResult<Vec<u8>> {
    let too_large = || MethodError::new("requestTooLarge", "an export may have at most 100 MB; choose a shorter time");
    let store = &ctx.jmap.store;
    // Checked by the stored message sizes first (a part is never larger), so a too large export
    // reads nothing.
    let mut total = csv.len() as u64;
    let mut seen: HashSet<&str> = HashSet::new();
    for file in &files {
        if seen.insert(file.blob.as_str()) {
            total += store.blob_size(&file.blob).await?.unwrap_or(0);
        }
    }
    if total > MAX_EXPORT_BYTES {
        return Err(too_large());
    }
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    // Room for all of it at once: growing the buffer would hold two copies for a moment.
    let room = total as usize + (files.len() + 1) * 256;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::with_capacity(room)));
    let fail = |err: &dyn std::fmt::Display| {
        tracing::warn!(%err, "writing a receipt export failed");
        MethodError::server_fail("writing the export failed")
    };
    writer.start_file("belege.csv", options).map_err(|err| fail(&err))?;
    writer.write_all(csv.as_bytes()).map_err(|err| fail(&err))?;
    let mut written = csv.len() as u64;
    for file in files {
        // A blob gone from disk is left out rather than failing the whole export.
        let Ok(raw) = store.blob(&file.blob).await else { continue };
        let bytes = match file.part {
            None => raw,
            Some(part) => {
                let found = tokio::task::spawn_blocking(move || crate::email::part_content(&raw, part)).await;
                match found {
                    Ok(Some((bytes, _))) => bytes,
                    _ => continue,
                }
            }
        };
        written += bytes.len() as u64;
        if written > MAX_EXPORT_BYTES {
            return Err(too_large());
        }
        writer.start_file(file.name.as_str(), options).map_err(|err| fail(&err))?;
        writer.write_all(&bytes).map_err(|err| fail(&err))?;
    }
    Ok(writer.finish().map_err(|err| fail(&err))?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_cells_and_names() {
        assert_eq!(amount_text(2600), "26,00");
        assert_eq!(amount_text(-1205), "-12,05");
        assert_eq!(amount_text(5), "0,05");
        assert_eq!(csv("=HYPERLINK(1)"), "'=HYPERLINK(1)");
        assert_eq!(csv("-1"), "'-1");
        assert_eq!(csv("a;b"), "\"a;b\"");
        assert_eq!(clean_name("../../etc/passwd", 100), "_.._etc_passwd");
        assert_eq!(clean_name("..\\x:y", 100), "_x_y");
        assert_eq!(clean_name("Shop\u{202e}fdp.exe", 100), "Shop_fdp.exe");
        let mut names = Names::default();
        assert_eq!(names.take("2026-12-12_Shop_26,00EUR", "pdf"), "2026-12-12_Shop_26,00EUR.pdf");
        assert_eq!(names.take("2026-12-12_Shop_26,00EUR", "pdf"), "2026-12-12_Shop_26,00EUR_2.pdf");
        let long = names.take(&"ü".repeat(300), "pdf");
        assert_eq!(long.chars().count(), MAX_FILE_NAME_CHARS);
        let long2 = names.take(&"ü".repeat(300), "pdf");
        assert_eq!(long2.chars().count(), MAX_FILE_NAME_CHARS);
        assert!(long2.ends_with("_2.pdf"));
        assert_eq!(names.take("///", "eml"), "___.eml");
        assert_eq!(names.take(" .. ", "eml"), "Beleg.eml");
    }

    #[test]
    fn export_names_follow_the_time() {
        let day = |text: &str| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok();
        assert_eq!(export_stem(day("2026-01-01"), day("2027-01-01")), "belege-2026");
        assert_eq!(export_stem(day("2026-12-01"), day("2027-01-01")), "belege-2026-12");
        assert_eq!(export_stem(day("2026-01-01"), day("2026-04-01")), "belege-2026-01-01_2026-03-31");
        assert_eq!(export_stem(None, None), "belege");
    }
}
