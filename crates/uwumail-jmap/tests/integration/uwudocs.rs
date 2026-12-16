//! UwUDocs/get, /set and /send against an in-process UwUDocs, and receipts filed by themselves
//! (docs/jmap-uwudocs.md). Names, addresses and keys are made up.

use serde_json::{Value, json};
use uwudocs_link::fake::Fake;
use uwudocs_link::{IntakeHead, encode_code};

use crate::common::{Server, args, server};

const MINI: &str = "mini@example.org";
const USING: [&str; 3] = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail", "urn:uwumail:jmap:uwudocs"];
/// 2026-12-12 12:00 UTC.
const NOON: i64 = 1_797_076_800;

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
Rechnungsdatum: 12.12.2026
Rechnungsbetrag: 26,00 €
--b1
Content-Type: application/pdf; name=\"Rechnung_RE-2026-0412.pdf\"
Content-Disposition: attachment; filename=\"Rechnung_RE-2026-0412.pdf\"
Content-Transfer-Encoding: base64

JVBERi0xLjQK
--b1--
";

async fn call(server: &Server, name: &str, arguments: Value) -> (String, Value) {
    let responses = server.api_using(MINI, &USING, json!([[name, arguments, "0"]])).await;
    (responses[0][0].as_str().unwrap().to_owned(), responses[0][1].clone())
}

async fn error(server: &Server, name: &str, arguments: Value) -> (String, String) {
    let (method, response) = call(server, name, arguments).await;
    assert_eq!(method, "error", "{response}");
    (response["type"].as_str().unwrap().to_owned(), response["description"].as_str().unwrap_or_default().to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_and_file_a_mail_and_an_attachment() {
    let server = server().await;
    let account = server.account_id(MINI).await;
    let session = server.session_of(MINI).await;
    assert_eq!(session["primaryAccounts"]["urn:uwumail:jmap:uwudocs"], json!(account));
    let email = server.deliver(MINI, INVOICE).await;

    let (_, state) = call(&server, "UwUDocs/get", json!({ "accountId": account })).await;
    assert_eq!(state["connected"], false);
    let (kind, _) = error(&server, "UwUDocs/send", json!({ "accountId": account, "emailId": email })).await;
    assert_eq!(kind, "forbidden");

    // Codes that are not one, or broken ones, are refused with a sentence to show.
    let keys = |url: &str| encode_code(url, &[1; 32], "t", &[2; 32]);
    for (code, says) in [
        ("hallo".to_owned(), "kein Verbindungscode"),
        ("uwudocs1:!!".to_owned(), "beschädigt"),
        (encode_code("https://docs.example.com", &[1; 31], "t", &[2; 32]), "Serverschlüssel"),
        (keys("ftp://docs.example.com"), "Adresse"),
    ] {
        let (kind, description) = error(&server, "UwUDocs/set", json!({ "accountId": account, "code": code })).await;
        assert_eq!(kind, "invalidArguments");
        assert!(description.contains(says), "{description}");
    }
    let (kind, _) = error(&server, "UwUDocs/set", json!({ "accountId": account, "autoReceipts": true })).await;
    assert_eq!(kind, "invalidArguments", "nothing to switch without a connection");

    let docs = Fake::start("intake-token").await;
    let (_, state) = call(&server, "UwUDocs/set", json!({ "accountId": account, "code": docs.code })).await;
    assert_eq!(state["connected"], true);
    assert_eq!(state["url"], json!(docs.url));
    assert!(!state.to_string().contains("intake-token"), "the token never comes back");
    let pairing = uwudocs_link::parse_code(&docs.code).unwrap();
    assert_eq!(state["serverKey"], json!(hex::encode(pairing.server_key)));

    let (_, sent) = call(&server, "UwUDocs/send", json!({ "accountId": account, "emailId": email })).await;
    assert_eq!(sent["sent"], true);
    let attachments = server
        .api(MINI, json!([["Email/get", { "accountId": account, "ids": [email], "properties": ["attachments"] }, "0"]]))
        .await;
    let blob = args(&attachments, 0, "Email/get")["list"][0]["attachments"][0]["blobId"].as_str().unwrap().to_owned();
    call(&server, "UwUDocs/send", json!({ "accountId": account, "emailId": email, "blobId": blob })).await;

    let received = docs.received();
    assert_eq!(received.len(), 2);
    assert_eq!(received[0].0.source, Some(format!("uwumail:{email}")));
    assert_eq!(received[1].0.source, Some(format!("uwumail:{email}/{blob}")));
    assert_eq!(received[0].0.filename, "Ihre Rechnung RE-2026-0412.eml");
    assert_eq!(received[0].0.content_type, "message/rfc822");
    assert!(received[0].1.starts_with(b"From: Beispielhandel-Nord"));
    assert_eq!(received[1].0.filename, "Rechnung_RE-2026-0412.pdf");
    assert_eq!(received[1].0.content_type, "application/pdf");
    assert_eq!(received[1].1, b"%PDF-1.4\n");
    let (_, state) = call(&server, "UwUDocs/get", json!({ "accountId": account })).await;
    assert!(state["lastSentAt"].is_string() && state["lastError"].is_null(), "{state}");

    // Filed is remembered: listed for the client, and not sent twice unless asked to.
    let (_, filed) = call(&server, "UwUDocs/filed", json!({ "accountId": account, "emailIds": [email] })).await;
    let list = filed["list"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{filed}");
    assert_eq!((&list[0]["emailId"], &list[0]["blobId"]), (&json!(email), &json!(blob)));
    assert_eq!(list[1]["blobId"], Value::Null, "the whole mail");
    assert!(list[0]["filedAt"].is_string());
    let (kind, _) =
        error(&server, "UwUDocs/send", json!({ "accountId": account, "emailId": email, "blobId": blob })).await;
    assert_eq!(kind, "alreadyFiled");
    // The same part spelled `_04` is still the same attachment.
    let (head, part) = blob.rsplit_once('_').unwrap();
    let padded = format!("{head}_0{part}");
    let (kind, _) =
        error(&server, "UwUDocs/send", json!({ "accountId": account, "emailId": email, "blobId": padded })).await;
    assert_eq!(kind, "alreadyFiled");
    let again = json!({ "accountId": account, "emailId": email, "blobId": blob, "again": true });
    assert_eq!(call(&server, "UwUDocs/send", again).await.1["sent"], true);
    assert_eq!(docs.received().len(), 3);

    // A blob of another mail is not this mail's attachment.
    let other = server.deliver(MINI, &INVOICE.replace("invoice-1", "invoice-2")).await;
    let (kind, _) =
        error(&server, "UwUDocs/send", json!({ "accountId": account, "emailId": other, "blobId": blob })).await;
    assert_eq!(kind, "invalidArguments");

    // Disconnected in UwUDocs: the error is kept for the settings to show.
    let link = uwudocs_link::parse_code(&docs.code).unwrap();
    let revoked = encode_code(&docs.url, &link.server_key, "revoked", &link.intake_key);
    let (_, state) =
        call(&server, "UwUDocs/set", json!({ "accountId": account, "code": revoked, "url": docs.url })).await;
    assert_eq!(state["connected"], true);
    let (kind, _) =
        error(&server, "UwUDocs/send", json!({ "accountId": account, "emailId": email, "again": true })).await;
    assert_eq!(kind, "serverFail");
    let (_, state) = call(&server, "UwUDocs/get", json!({ "accountId": account })).await;
    assert!(state["lastError"].as_str().unwrap().contains("neuen Code"), "{state}");

    let (_, state) = call(&server, "UwUDocs/set", json!({ "accountId": account, "disconnect": true })).await;
    assert_eq!(state["connected"], false);
    assert!(state["serverKey"].is_null());
    // What went there stays known after disconnecting.
    let (_, filed) = call(&server, "UwUDocs/filed", json!({ "accountId": account })).await;
    assert_eq!(filed["list"].as_array().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn receipts_file_their_pdfs_once_when_switched_on() {
    let server = server().await;
    let account = server.account_id(MINI).await;
    let id = server.id(MINI).await;
    let docs = Fake::start("intake-token").await;
    call(&server, "UwUDocs/set", json!({ "accountId": account, "code": docs.code, "autoReceipts": true })).await;

    let email = server.deliver(MINI, INVOICE).await;
    let raw = INVOICE.replace('\n', "\r\n");
    let mut mail = uwumail_labels::Mail::parse(raw.as_bytes());
    mail.from_trusted = true;
    let facts = uwumail_labels::receipt(&mail).expect("a receipt");
    let email_id: i64 = email[1..].parse().unwrap();
    assert!(server.store.record_receipt_mail(id, email_id, NOON, facts, raw.as_bytes()).await.unwrap());

    for _ in 0..2 {
        uwumail_smtp::uwudocs::file_receipt_now(&server.store, id, email_id, NOON, "x", raw.clone().into_bytes())
            .await
            .unwrap();
    }
    let attachments = server
        .api(MINI, json!([["Email/get", { "accountId": account, "ids": [email], "properties": ["attachments"] }, "0"]]))
        .await;
    let blob = args(&attachments, 0, "Email/get")["list"][0]["attachments"][0]["blobId"].as_str().unwrap().to_owned();
    let head = IntakeHead {
        filename: "Rechnung_RE-2026-0412.pdf".into(),
        content_type: "application/pdf".into(),
        created_at: NOON,
        source: Some(format!("uwumail:{email}/{blob}")),
    };
    assert_eq!(docs.received(), vec![(head, b"%PDF-1.4\n".to_vec())]);
    let (_, filed) = call(&server, "UwUDocs/filed", json!({ "accountId": account })).await;
    assert_eq!(filed["list"][0]["blobId"], json!(blob), "{filed}");
}
