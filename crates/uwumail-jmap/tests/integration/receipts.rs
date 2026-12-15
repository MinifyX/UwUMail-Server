//! Receipt/get, /query, /set and /export, and the receipts a shipment shows
//! (docs/jmap-receipts.md). Names, amounts, ids and addresses are made up.

use std::io::Read as _;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use uwumail_labels::{Mail, ShipmentFacts, receipt};
use uwumail_store::{IngestRequest, MailboxRole, MailboxTarget};

use crate::common::{PASSWORD, Server, args, basic, server};

const MINI: &str = "mini@example.org";
const USING: [&str; 4] = [
    "urn:ietf:params:jmap:core",
    "urn:ietf:params:jmap:mail",
    "urn:uwumail:jmap:shipments",
    "urn:uwumail:jmap:receipts",
];
const RECEIPTS: &str = "urn:uwumail:jmap:receipts";
/// 2026-12-12 12:00 UTC.
const NOON: i64 = 1_797_076_800;

const PAYPAL: &str = r#"From: PayPal <service@paypal.example>
To: mini@example.org
Subject: =?UTF-8?Q?Beleg_f=C3=BCr_Ihre_Zahlung_an_Beispielhandel-Nord...?=
Message-ID: <paypal-1@paypal.example>
MIME-Version: 1.0
Content-Type: text/html; charset=utf-8

<table><tr><td><p>Mini Muster, Sie haben eine Zahlung gesendet.</p></td></tr>
<tr><td>Sie haben 26,00&nbsp;€ EUR an Beispielhandel-Nord... gezahlt</td></tr></table>
<table><tr><td><span>Händler</span></td><td><span>Beispielhandel-Nord...</span><br><span>paypal@shop.example</span></td></tr>
<tr><td>Transaktionsdatum</td><td>12.12.2026</td></tr>
<tr><td>Bestellnummer</td><td>GEWE0000/GEWA10000000001</td></tr></table>
<table><tr><td>Sticker-Set</td><td>Menge: 1</td><td>26,00 €</td></tr>
<tr><td>Gesamtbetrag</td><td>26,00 € EUR</td></tr></table>
<p>Beispielhandel-Nord... bezahlt mit</p>
<table><tr><td>MASTER_CARD Debitkarte ••1234</td><td>16,00 € EUR</td></tr>
<tr><td>PayPal-Guthaben</td><td>10,00 € EUR</td></tr></table>
<p>Transaktionscode: 1AB23456CD7890123E</p>
"#;

const INVOICE: &str = "From: Beispielhandel-Nord <rechnung@shop.example>
To: mini@example.org
Subject: Ihre Rechnung RE-2026-0412
Message-ID: <invoice-1@shop.example>
MIME-Version: 1.0
Content-Type: multipart/mixed; boundary=\"b1\"

--b1
Content-Type: text/plain; charset=utf-8

Guten Tag,

anbei Ihre Rechnung.
Rechnungsnummer: RE-2026-0412
Bestellnummer: GEWA10000000001
Rechnungsdatum: 12.12.2026
Rechnungsbetrag: 26,00 €
--b1
Content-Type: application/pdf; name=\"Rechnung_RE-2026-0412.pdf\"
Content-Disposition: attachment; filename=\"Rechnung_RE-2026-0412.pdf\"
Content-Transfer-Encoding: base64

JVBERi0xLjQK
--b1--
";

const KIOSK: &str = "From: PayPal <service@paypal.example>
To: mini@example.org
Subject: =?UTF-8?Q?Beleg_f=C3=BCr_Ihre_Zahlung_an_=3DKiosk?=
Message-ID: <paypal-2@paypal.example>
Content-Type: text/plain; charset=utf-8

Sie haben eine Zahlung über 4,50 € EUR an =Kiosk gesendet.
Transaktionsdatum: 3. Dezember 2026
Transaktionscode: 9ZY87654XW3210987
";

const ORDER: &str = "From: Beispielhandel-Nord <shop@shop.example>
To: mini@example.org
Subject: Ihre Bestellung GEWA10000000001
Message-ID: <order-1@shop.example>
Content-Type: text/plain; charset=utf-8

Danke für Ihre Bestellung GEWA10000000001.
";

/// Delivers a mail and notes its receipt the way the delivery does for authenticated mail.
async fn deliver(server: &Server, raw: &str) -> String {
    let email = server.deliver(MINI, raw).await;
    note(server, &email, raw).await;
    email
}

/// Notes the receipt of a stored mail.
async fn note(server: &Server, email: &str, raw: &str) {
    let raw = raw.replace('\n', "\r\n");
    let mut mail = Mail::parse(raw.as_bytes());
    mail.from_trusted = true;
    let facts = receipt(&mail).unwrap_or_else(|| panic!("a receipt in {:?}", mail.subject));
    let account = server.id(MINI).await;
    let email = email[1..].parse().unwrap();
    let changed = server.store.record_receipt_mail(account, email, NOON, facts, raw.as_bytes()).await.unwrap();
    assert!(changed);
}

/// The shop's order as a shipment that waits for its parcel.
async fn order(server: &Server) -> String {
    let email = server.deliver(MINI, ORDER).await;
    let facts = ShipmentFacts {
        carrier: None,
        numbers: Vec::new(),
        tracking_url: None,
        shop_tracking_url: None,
        status: None,
        expected: None,
        merchant: Some("Beispielhandel-Nord".into()),
        order_ref: Some("GEWA10000000001".into()),
        more_orders: Vec::new(),
        pickup: None,
        confidence: 1.0,
    };
    let account = server.id(MINI).await;
    let subject = "Ihre Bestellung GEWA10000000001".to_owned();
    server.store.record_shipment_mail(account, email[1..].parse().unwrap(), NOON, subject, facts, true).await.unwrap();
    let shipments = server.store.shipments(account, None).await.unwrap();
    format!("s{}", shipments[0].id)
}

async fn call(server: &Server, name: &str, arguments: Value) -> Value {
    let responses = server.api_using(MINI, &USING, json!([[name, arguments, "0"]])).await;
    args(&responses, 0, name).clone()
}

async fn download(server: &Server, account: &str, blob: &str) -> Vec<u8> {
    let request = Request::get(format!("/jmap/download/{account}/{blob}/x"))
        .header(header::AUTHORIZATION, basic(MINI, PASSWORD))
        .body(Body::empty())
        .unwrap();
    let (status, bytes) = server.request(request).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    bytes
}

async fn query(server: &Server, account: &str, filter: Value) -> Vec<Value> {
    let found = call(server, "Receipt/query", json!({ "accountId": account, "filter": filter })).await;
    found["ids"].as_array().unwrap_or_else(|| panic!("{found}")).clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_its_invoice_and_its_parcel_are_one_order() {
    let server = server().await;
    let account = server.account_id(MINI).await;
    let session = server.session_of(MINI).await;
    assert_eq!(session["capabilities"][RECEIPTS], json!({}));
    assert_eq!(
        session["accounts"][&account]["accountCapabilities"][RECEIPTS],
        json!({ "graceDays": 30, "retentionYears": 10, "exportFormats": ["csv", "zip"] })
    );

    let shipment = order(&server).await;
    let paypal = deliver(&server, PAYPAL).await;
    let invoice = deliver(&server, INVOICE).await;

    let all = call(&server, "Receipt/get", json!({ "accountId": account, "ids": null })).await;
    let list = all["list"].as_array().unwrap();
    assert_eq!(list.len(), 1, "the invoice joined the payment: {all}");
    let receipt = &list[0];
    assert_eq!(receipt["kind"], "payment");
    assert_eq!(receipt["amount"], 2600);
    assert_eq!(receipt["currency"], "EUR");
    assert_eq!(receipt["payee"], "Beispielhandel-Nord");
    assert_eq!(receipt["payeeAddress"], "paypal@shop.example");
    assert_eq!(receipt["provider"], "paypal");
    assert_eq!(receipt["method"], "Mastercard ••1234 + PayPal-Guthaben");
    assert_eq!(receipt["transactionId"], "1AB23456CD7890123E");
    assert_eq!(receipt["invoiceRef"], "RE-2026-0412");
    assert_eq!(receipt["date"], "2026-12-12");
    assert_eq!(receipt["shipmentId"], json!(shipment), "joined by the order number");
    assert_eq!(receipt["emailIds"], json!([paypal, invoice]));
    let document = &receipt["documents"][0];
    assert_eq!(document["name"], "Rechnung_RE-2026-0412.pdf");
    assert_eq!(document["emailId"], json!(invoice));
    assert_eq!(download(&server, &account, document["blobId"].as_str().unwrap()).await, b"%PDF-1.4\n");

    let shipments = call(&server, "Shipment/get", json!({ "accountId": account, "ids": [shipment] })).await;
    assert_eq!(
        shipments["list"][0]["receipts"],
        json!([{ "id": receipt["id"], "kind": "payment", "amount": 2600, "currency": "EUR", "method": "PayPal", "invoice": true }])
    );

    // The card above a mail asks by the mail.
    assert_eq!(query(&server, &account, json!({ "emailId": invoice })).await, [receipt["id"].clone()]);
    assert!(query(&server, &account, json!({ "emailId": "e999999" })).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn receipts_keep_their_mail_go_to_the_trash_and_export() {
    let server = server().await;
    let account = server.account_id(MINI).await;
    let invoice = deliver(&server, INVOICE).await;
    let kiosk = deliver(&server, KIOSK).await;
    let ids = query(&server, &account, json!(null)).await;
    assert_eq!(ids.len(), 2);
    let (invoice_id, kiosk_id) = (ids[0].as_str().unwrap().to_owned(), ids[1].as_str().unwrap().to_owned());

    // Filters: the day and business.
    assert_eq!(query(&server, &account, json!({ "after": "2026-12-04" })).await, [json!(invoice_id)]);
    assert_eq!(query(&server, &account, json!({ "before": "2026-12-04" })).await, [json!(kiosk_id)]);
    let set =
        call(&server, "Receipt/set", json!({ "accountId": account, "update": { &invoice_id: { "business": true } } }))
            .await;
    assert!(set["updated"].get(&invoice_id).is_some(), "{set}");
    assert_eq!(query(&server, &account, json!({ "business": true })).await, [json!(invoice_id)]);

    // The mails go. The kiosk's receipt is not business: it keeps its fields, not its mail, so
    // kept messages never get past the quota. The business invoice keeps its mail and PDF.
    let mini = server.id(MINI).await;
    let before = server.store.receipts(mini, None).await.unwrap();
    let kiosk_blob = before.iter().find(|r| !r.business).unwrap().mails[0].blob.clone();
    let invoice_blob = before.iter().find(|r| r.business).unwrap().mails[0].blob.clone();
    let destroyed = call(&server, "Email/set", json!({ "accountId": account, "destroy": [kiosk, invoice] })).await;
    assert_eq!(destroyed["destroyed"].as_array().map(Vec::len), Some(2), "{destroyed}");
    server.store.collect_garbage(0).await.unwrap();
    assert!(server.store.blob(&kiosk_blob).await.is_err(), "the kiosk mail's blob is gone");
    assert!(server.store.blob(&invoice_blob).await.is_ok(), "the business receipt keeps its mail");
    let got = call(&server, "Receipt/get", json!({ "accountId": account, "ids": [&kiosk_id, &invoice_id] })).await;
    assert_eq!(got["list"][0]["emailIds"], json!([]));
    assert_eq!(got["list"][0]["amount"], 450, "the receipt itself stays: {got}");
    assert_eq!(got["list"][0]["documents"], json!([]));
    let document = &got["list"][1]["documents"][0];
    assert_eq!(document["emailId"], Value::Null);
    assert_eq!(download(&server, &account, document["blobId"].as_str().unwrap()).await, b"%PDF-1.4\n");

    // CSV: a German table that no spreadsheet reads as a formula.
    let csv = call(
        &server,
        "Receipt/export",
        json!({ "accountId": account, "after": "2026-01-01", "before": "2027-01-01", "format": "csv" }),
    )
    .await;
    assert_eq!(csv["name"], "belege-2026.csv");
    assert_eq!(csv["type"], "text/csv");
    let text = String::from_utf8(download(&server, &account, csv["blobId"].as_str().unwrap()).await).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "\u{feff}Datum;Art;Empfänger;Betrag;Währung;Zahlungsart;Transaktions-ID;Bestellnummer;Rechnungsnummer;Geschäftlich;Dateien;Betreff"
    );
    assert_eq!(
        lines[1], "03.12.2026;Zahlung;'=Kiosk;4,50;EUR;PayPal;9ZY87654XW3210987;;;nein;;",
        "no file, no subject"
    );
    assert!(lines[2].starts_with("12.12.2026;Rechnung;Beispielhandel-Nord;26,00;EUR;"), "{}", lines[2]);
    assert!(lines[2].contains(";RE-2026-0412;ja;2026-12-12_Beispielhandel-Nord_26,00EUR.pdf;"), "{}", lines[2]);

    // ZIP: the table and the invoice's PDF; the kiosk's mail is gone.
    let zip = call(&server, "Receipt/export", json!({ "accountId": account, "format": "zip" })).await;
    assert_eq!(zip["name"], "belege.zip");
    let bytes = download(&server, &account, zip["blobId"].as_str().unwrap()).await;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let names: Vec<String> =
        (0..archive.len()).map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned()).collect();
    assert_eq!(names, ["belege.csv", "2026-12-12_Beispielhandel-Nord_26,00EUR.pdf"]);
    let mut pdf = Vec::new();
    archive.by_index(1).unwrap().read_to_end(&mut pdf).unwrap();
    assert_eq!(pdf, b"%PDF-1.4\n");
    let business =
        call(&server, "Receipt/export", json!({ "accountId": account, "business": true, "format": "zip" })).await;
    let bytes = download(&server, &account, business["blobId"].as_str().unwrap()).await;
    assert_eq!(zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap().len(), 2);

    // A business receipt waits in the trash; once there it stays until its time is over.
    let first = call(&server, "Receipt/set", json!({ "accountId": account, "destroy": [invoice_id] })).await;
    assert_eq!(first["destroyed"], json!([invoice_id]), "{first}");
    let trashed = call(&server, "Receipt/get", json!({ "accountId": account, "ids": [invoice_id] })).await;
    assert!(trashed["list"][0]["trashedAt"].is_string() && trashed["list"][0]["purgeAfter"].is_string(), "{trashed}");
    assert!(query(&server, &account, json!({ "business": true })).await.is_empty(), "trashed only when asked");
    assert_eq!(query(&server, &account, json!({ "trashed": true })).await, [json!(invoice_id)]);
    server.store.collect_garbage(0).await.unwrap();
    assert!(server.store.blob(&invoice_blob).await.is_ok(), "kept in the trash");
    let again = call(&server, "Receipt/set", json!({ "accountId": account, "destroy": [invoice_id] })).await;
    assert_eq!(again["notDestroyed"][&invoice_id]["type"], "forbidden", "{again}");
    let restored =
        call(&server, "Receipt/set", json!({ "accountId": account, "update": { &invoice_id: { "restore": true } } }))
            .await;
    assert!(restored["updated"].get(&invoice_id).is_some(), "{restored}");
    call(&server, "Receipt/set", json!({ "accountId": account, "destroy": [invoice_id] })).await;
    let now = chrono::Utc::now().timestamp();
    assert_eq!(server.store.purge_receipts(now).await.unwrap(), 0);
    assert_eq!(server.store.purge_receipts(now + 31 * 86_400).await.unwrap(), 1);
    let gone = call(&server, "Receipt/get", json!({ "accountId": account, "ids": [invoice_id] })).await;
    assert_eq!(gone["notFound"], json!([invoice_id]));
    server.store.collect_garbage(0).await.unwrap();
    assert!(server.store.blob(&invoice_blob).await.is_err(), "let go with the receipt");

    // Not business: gone at once.
    let destroyed = call(&server, "Receipt/set", json!({ "accountId": account, "destroy": [kiosk_id] })).await;
    assert_eq!(destroyed["destroyed"], json!([kiosk_id]));
    assert!(server.store.receipts(mini, None).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_business_receipt_no_longer_business_lets_its_deleted_mail_go() {
    let server = server().await;
    let account = server.account_id(MINI).await;
    let invoice = deliver(&server, INVOICE).await;
    let id = query(&server, &account, json!(null)).await[0].as_str().unwrap().to_owned();
    let mini = server.id(MINI).await;
    let used = || async { server.store.account_by_id(mini).await.unwrap().unwrap().used_bytes };
    let with_mail = used().await;
    call(&server, "Receipt/set", json!({ "accountId": account, "update": { &id: { "business": true } } })).await;
    call(&server, "Email/set", json!({ "accountId": account, "destroy": [invoice] })).await;
    // security-audit-0.52.0 RC-1: the kept message still counts against the quota.
    assert_eq!(used().await, with_mail, "deleting a business receipt's mail frees nothing");
    let blob = server.store.receipts(mini, None).await.unwrap()[0].mails[0].blob.clone();
    call(&server, "Receipt/set", json!({ "accountId": account, "update": { &id: { "business": false } } })).await;
    assert!(used().await < with_mail, "letting the message go gives its size back");
    server.store.collect_garbage(0).await.unwrap();
    assert!(server.store.blob(&blob).await.is_err());
    let receipt = &server.store.receipts(mini, None).await.unwrap()[0];
    assert!(receipt.mails.is_empty() && receipt.documents.is_empty(), "{receipt:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_mail_in_two_folders_is_one_receipt() {
    let server = server().await;
    let account = server.account_id(MINI).await;
    let first = deliver(&server, INVOICE).await;
    let copy = server
        .store
        .ingest(IngestRequest {
            account_id: server.id(MINI).await,
            raw: INVOICE.replace('\n', "\r\n").into_bytes(),
            mailboxes: vec![MailboxTarget::Role(MailboxRole::Archive)],
            keywords: vec![],
            received_at: None,
        })
        .await
        .unwrap();
    let copy = format!("e{}", copy.id);
    assert_ne!(first, copy);
    note(&server, &copy, INVOICE).await;
    let all = call(&server, "Receipt/get", json!({ "accountId": account, "ids": null })).await;
    assert_eq!(all["list"].as_array().unwrap().len(), 1, "{all}");
    assert_eq!(all["list"][0]["emailIds"], json!([first, copy]));
    assert_eq!(all["list"][0]["documents"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_sees_a_receipt_sees_it_on_the_shipment_and_gets_its_pdf() {
    const NYU: &str = "nyu@example.org";
    let server = server().await;
    let account = server.account_id(MINI).await;
    let mini = server.id(MINI).await;
    let nyu = format!("p{}", server.id(NYU).await);
    let mailboxes = server.store.mailboxes(mini).await.unwrap();
    let inbox = mailboxes.iter().find(|m| m.role == Some(MailboxRole::Inbox)).unwrap().id;
    let archive = mailboxes.iter().find(|m| m.role == Some(MailboxRole::Archive)).unwrap().id;

    // Shared first: tracking mail in a shared Inbox stays there.
    let share = json!([["Mailbox/set", { "accountId": account, "update": {
        format!("m{inbox}"): { format!("shareWith/{nyu}"): "read" } } }, "0"]]);
    server.api_using(MINI, &USING, share).await;
    let shipment = order(&server).await;
    let paypal = deliver(&server, PAYPAL).await;
    let invoice = deliver(&server, INVOICE).await;
    let id = query(&server, &account, json!(null)).await[0].as_str().unwrap().to_owned();
    call(&server, "Receipt/set", json!({ "accountId": account, "update": { &id: { "business": true } } })).await;
    // The invoice's mail goes (the business receipt keeps its PDF), the payment's is archived.
    call(&server, "Email/set", json!({ "accountId": account, "destroy": [invoice] })).await;
    let move_paypal = |mailbox: i64| {
        json!([["Email/set", { "accountId": account, "update": {
            &paypal: { "mailboxIds": { format!("m{mailbox}"): true } } } }, "0"]])
    };
    server.api_using(MINI, &USING, move_paypal(archive)).await;
    let pdf = call(&server, "Receipt/get", json!({ "accountId": account, "ids": [&id] })).await["list"][0]["documents"]
        [0]["blobId"]
        .as_str()
        .unwrap()
        .to_owned();
    let nyu_shipment = || async {
        let responses = server
            .api_using(NYU, &USING, json!([["Shipment/get", { "accountId": account, "ids": [&shipment] }, "0"]]))
            .await;
        args(&responses, 0, "Shipment/get")["list"][0]["receipts"].clone()
    };
    let nyu_download = || async {
        let request = Request::get(format!("/jmap/download/{account}/{pdf}/x"))
            .header(header::AUTHORIZATION, basic(NYU, PASSWORD))
            .body(Body::empty())
            .unwrap();
        server.request(request).await
    };

    // The payment's mail lies where Nyu may not read: the receipt is not theirs to see.
    assert_eq!(nyu_shipment().await, json!([]));
    assert_eq!(nyu_download().await.0, StatusCode::NOT_FOUND);

    // Back in the inbox: the receipt shows on the shipment, and its kept PDF downloads.
    server.api_using(MINI, &USING, move_paypal(inbox)).await;
    assert_eq!(nyu_shipment().await[0]["id"], json!(id));
    let (status, bytes) = nyu_download().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, b"%PDF-1.4\n");
}

/// security-audit-0.52.0 RC-1: a business receipt in the trash gives the kept message's size back
/// when it is deleted for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_purged_business_receipt_gives_its_kept_mail_back_to_the_quota() {
    let server = server().await;
    let account = server.account_id(MINI).await;
    let mini = server.id(MINI).await;
    let used = || async { server.store.account_by_id(mini).await.unwrap().unwrap().used_bytes };
    let empty = used().await;
    let invoice = deliver(&server, INVOICE).await;
    let id = query(&server, &account, json!(null)).await[0].as_str().unwrap().to_owned();
    call(&server, "Receipt/set", json!({ "accountId": account, "update": { &id: { "business": true } } })).await;
    call(&server, "Email/set", json!({ "accountId": account, "destroy": [invoice] })).await;
    assert!(used().await > empty);
    call(&server, "Receipt/set", json!({ "accountId": account, "destroy": [&id] })).await;
    let later = NOON.max(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64)
        + 31 * 86_400;
    assert_eq!(server.store.purge_receipts(later).await.unwrap(), 1);
    assert_eq!(used().await, empty);
}

/// security-audit-0.52.0 RC-2: a remembered payee is the payee of one sender; another that calls
/// itself the same makes no business receipt.
#[tokio::test(flavor = "multi_thread")]
async fn a_remembered_payee_is_one_of_its_own_sender() {
    let server = server().await;
    let account = server.account_id(MINI).await;
    deliver(&server, INVOICE).await;
    let id = query(&server, &account, json!(null)).await[0].as_str().unwrap().to_owned();
    let set = call(
        &server,
        "Receipt/set",
        json!({ "accountId": account, "update": { &id: { "merchantRemembered": true } } }),
    )
    .await;
    assert!(set["updated"].get(&id).is_some(), "{set}");
    let next = |domain: &str, number: &str| {
        INVOICE
            .replace("rechnung@shop.example", &format!("rechnung@{domain}"))
            .replace("invoice-1@shop.example", &format!("invoice-{number}@{domain}"))
            .replace("RE-2026-0412", &format!("RE-2026-{number}"))
            .replace("GEWA10000000001", &format!("GEWA2000000{number}"))
    };
    deliver(&server, &next("forged.example", "0413")).await;
    deliver(&server, &next("mail.shop.example", "0414")).await;
    let all = call(&server, "Receipt/get", json!({ "accountId": account, "ids": null })).await;
    let business = |number: &str| {
        all["list"].as_array().unwrap().iter().find(|r| r["invoiceRef"] == format!("RE-2026-{number}")).unwrap()
            ["business"]
            .clone()
    };
    assert_eq!(business("0413"), json!(false), "{all}");
    assert_eq!(business("0414"), json!(true), "{all}");
}
