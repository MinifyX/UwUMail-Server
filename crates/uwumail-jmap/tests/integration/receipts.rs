//! Receipt/get, /query, /set and /export, and the receipts a shipment shows
//! (docs/jmap-receipts.md). Names, amounts, ids and addresses are made up.

use std::io::Read as _;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use uwumail_labels::{Mail, ShipmentFacts, receipt};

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
    let mut mail = Mail::parse(raw.replace('\n', "\r\n").as_bytes());
    mail.from_trusted = true;
    let facts = receipt(&mail).unwrap_or_else(|| panic!("a receipt in {:?}", mail.subject));
    let account = server.id(MINI).await;
    let changed = server.store.record_receipt_mail(account, email[1..].parse().unwrap(), NOON, facts).await.unwrap();
    assert!(changed);
    email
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
    deliver(&server, INVOICE).await;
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

    // The kiosk's mail goes; the receipt keeps it.
    let destroyed = call(&server, "Email/set", json!({ "accountId": account, "destroy": [kiosk] })).await;
    assert_eq!(destroyed["destroyed"], json!([kiosk]), "{destroyed}");
    server.store.collect_garbage(0).await.unwrap();
    let got = call(&server, "Receipt/get", json!({ "accountId": account, "ids": [kiosk_id] })).await;
    assert_eq!(got["list"][0]["emailIds"], json!([]));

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
        lines[1],
        "03.12.2026;Zahlung;'=Kiosk;4,50;EUR;PayPal;9ZY87654XW3210987;;;nein;2026-12-03_=Kiosk_4,50EUR.eml;Beleg für Ihre Zahlung an =Kiosk"
    );
    assert!(lines[2].starts_with("12.12.2026;Rechnung;Beispielhandel-Nord;26,00;EUR;"), "{}", lines[2]);
    assert!(lines[2].contains(";RE-2026-0412;ja;2026-12-12_Beispielhandel-Nord_26,00EUR.pdf;"), "{}", lines[2]);

    // ZIP: the table, the invoice's PDF and the deleted mail.
    let zip = call(&server, "Receipt/export", json!({ "accountId": account, "format": "zip" })).await;
    assert_eq!(zip["name"], "belege.zip");
    let bytes = download(&server, &account, zip["blobId"].as_str().unwrap()).await;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let names: Vec<String> =
        (0..archive.len()).map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned()).collect();
    assert_eq!(names, ["belege.csv", "2026-12-03_=Kiosk_4,50EUR.eml", "2026-12-12_Beispielhandel-Nord_26,00EUR.pdf"]);
    let mut eml = String::new();
    archive.by_name("2026-12-03_=Kiosk_4,50EUR.eml").unwrap().read_to_string(&mut eml).unwrap();
    assert!(eml.contains("9ZY87654XW3210987"));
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

    // Not business: gone at once, and its blob is let go with it.
    let kept = server.store.receipts(server.id(MINI).await, None).await.unwrap()[0].mails[0].blob.clone();
    assert!(server.store.blob(&kept).await.is_ok(), "kept while the receipt lives");
    let destroyed = call(&server, "Receipt/set", json!({ "accountId": account, "destroy": [kiosk_id] })).await;
    assert_eq!(destroyed["destroyed"], json!([kiosk_id]));
    assert!(server.store.receipts(server.id(MINI).await, None).await.unwrap().is_empty());
    server.store.collect_garbage(0).await.unwrap();
    assert!(server.store.blob(&kept).await.is_err(), "the kiosk mail's blob is gone now");
}
