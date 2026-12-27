//! UwUDocs/get, /set and /send against an in-process UwUDocs, Paperless-ngx and Papra
//! (docs/jmap-uwudocs.md). Names, addresses and keys are made up.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use uwudocs_link::encode_code;
use uwudocs_link::fake::Fake;
use uwumail_assist::{Assist, chatgpt};
use uwumail_jmap::Jmap;
use uwumail_smtp::egress::Egress;

use crate::common::{NoNet, Server, args, server, smtp};

const MINI: &str = "mini@example.org";
const USING: [&str; 3] = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail", "urn:uwumail:jmap:uwudocs"];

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
    let server = reaching_anything().await;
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
    let (kind, _) =
        error(&server, "UwUDocs/set", json!({ "accountId": account, "url": "https://docs.example.com" })).await;
    assert_eq!(kind, "invalidArguments", "no address to change without a connection");

    let docs = Fake::start("intake-token").await;
    let (_, state) = call(&server, "UwUDocs/set", json!({ "accountId": account, "code": docs.code })).await;
    assert_eq!(state["connected"], true);
    assert_eq!(state["url"], json!(docs.url));
    assert!(!state.to_string().contains("intake-token"), "the token never comes back");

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
    // What went there stays known after disconnecting.
    let (_, filed) = call(&server, "UwUDocs/filed", json!({ "accountId": account })).await;
    assert_eq!(filed["list"].as_array().unwrap().len(), 2);
}

/// A service that answers what the test tells it to and keeps what it was sent.
#[derive(Clone, Default)]
struct Service {
    url: String,
    answers: Arc<Mutex<HashMap<String, (u16, Value)>>>,
    /// Path with query, `Authorization` and body.
    seen: Arc<Mutex<Vec<(String, String, String)>>>,
}

impl Service {
    async fn start() -> Service {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let service = Service { url, ..Default::default() };
        let state = service.clone();
        let app = axum::Router::new().fallback(move |request: Request| async move {
            let (parts, body) = request.into_parts();
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            let auth = parts.headers.get(header::AUTHORIZATION).map(|v| v.to_str().unwrap().to_owned());
            state.seen.lock().unwrap().push((
                parts.uri.to_string(),
                auth.unwrap_or_default(),
                String::from_utf8_lossy(&body).into_owned(),
            ));
            let answer = state.answers.lock().unwrap().get(&format!("{} {}", parts.method, parts.uri.path())).cloned();
            let (status, body) = answer.unwrap_or((404, json!("nothing here")));
            let location = [(header::LOCATION, "/elsewhere")];
            (StatusCode::from_u16(status).unwrap(), location, axum::Json(body)).into_response()
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        service
    }

    fn answer(&self, call: &str, status: u16, body: Value) {
        self.answers.lock().unwrap().insert(call.to_owned(), (status, body));
    }

    fn take(&self) -> Vec<(String, String, String)> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }
}

async fn with(assist: impl FnOnce(uwumail_store::Store) -> Assist) -> Server {
    let plain = server().await;
    let assist = assist(plain.store.clone());
    let jmap = Jmap::new(smtp(&plain.store)).with_avatar_net(Arc::new(NoNet)).with_assist(assist);
    Server { router: jmap.router(), jmap, store: plain.store, smtp: plain.smtp, dir: plain.dir }
}

async fn reaching_anything() -> Server {
    with(|store| Assist::for_tests(store, "mail.example.org", chatgpt::Endpoints::default())).await
}

async fn attachment(server: &Server, account: &str, email: &str) -> String {
    let answer = server
        .api(MINI, json!([["Email/get", { "accountId": account, "ids": [email], "properties": ["attachments"] }, "0"]]))
        .await;
    args(&answer, 0, "Email/get")["list"][0]["attachments"][0]["blobId"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn file_into_paperless() {
    const UPLOAD: &str = "POST /api/documents/post_document/";
    const TASKS: &str = "GET /api/tasks/";
    let server = reaching_anything().await;
    let account = server.account_id(MINI).await;
    let session = server.session_of(MINI).await;
    assert_eq!(session["capabilities"]["urn:uwumail:jmap:uwudocs"]["kinds"], json!(["uwudocs", "paperless", "papra"]));
    let email = server.deliver(MINI, INVOICE).await;
    let blob = attachment(&server, &account, &email).await;
    let paperless = Service::start().await;
    let connect = json!({ "accountId": account, "kind": "paperless", "url": paperless.url, "token": "pl-token" });

    // Each way the check fails says why, without the answer's body, and connects nothing.
    for (status, body, says) in [
        (401, json!("secret detail"), "nimmt den Token nicht an"),
        (302, json!("secret detail"), "weitergeleitet"),
        (500, json!("secret detail"), "500"),
        (200, json!({ "hello": "secret detail" }), "antwortet nicht Paperless-ngx"),
    ] {
        paperless.answer("GET /api/statistics/", status, body);
        let (kind, description) = error(&server, "UwUDocs/set", connect.clone()).await;
        assert_eq!(kind, "invalidArguments");
        assert!(description.contains(says) && !description.contains("secret"), "{description}");
    }
    assert_eq!(paperless.take().len(), 4, "a redirect is not followed");
    let (_, state) = call(&server, "UwUDocs/get", json!({ "accountId": account })).await;
    assert_eq!((&state["connected"], &state["kind"]), (&json!(false), &Value::Null));

    paperless.answer("GET /api/statistics/", 200, json!({ "documents_total": 3 }));
    let (_, state) = call(&server, "UwUDocs/set", connect).await;
    assert_eq!((&state["connected"], &state["kind"]), (&json!(true), &json!("paperless")), "{state}");
    assert_eq!((&state["url"], &state["organizationId"]), (&json!(paperless.url), &Value::Null));
    assert!(!state.to_string().contains("pl-token"), "the token never comes back");
    // The stored token never goes to another address.
    let (kind, _) =
        error(&server, "UwUDocs/set", json!({ "accountId": account, "url": "https://docs.example.com" })).await;
    assert_eq!(kind, "invalidArguments");
    let (_, state) = call(&server, "UwUDocs/get", json!({ "accountId": account })).await;
    assert_eq!(state["url"], json!(paperless.url));
    paperless.take();

    let mail = json!({ "accountId": account, "emailId": email });
    let file = json!({ "accountId": account, "emailId": email, "blobId": blob });
    let again = json!({ "accountId": account, "emailId": email, "blobId": blob, "again": true });
    // Without mail parsing Paperless-ngx refuses the .eml type.
    paperless.answer(UPLOAD, 400, json!({ "document": ["secret detail"] }));
    let (kind, description) = error(&server, "UwUDocs/send", mail.clone()).await;
    assert_eq!(kind, "serverFail");
    assert!(description.contains("Tika") && !description.contains("secret"), "{description}");
    let (_, state) = call(&server, "UwUDocs/get", json!({ "accountId": account })).await;
    assert!(state["lastError"].as_str().unwrap().contains("Tika"), "{state}");
    let body = &paperless.take()[0].2;
    assert!(body.contains("Content-Type: message/rfc822\r\n\r\nReturn-Path: <>\r\n"), "{body}");

    // Version 10 of the API answers tasks in pages, older ones as a list.
    paperless.answer(UPLOAD, 200, json!("5f0c1a4e-0000-4000-8000-000000000001"));
    paperless.answer(TASKS, 200, json!({ "results": [{ "status": "success" }] }));
    assert_eq!(call(&server, "UwUDocs/send", file.clone()).await.1["sent"], true);
    let seen = paperless.take();
    let (path, auth, body) = &seen[0];
    assert_eq!((path.as_str(), auth.as_str()), ("/api/documents/post_document/", "Token pl-token"));
    assert!(body.contains("name=\"document\"; filename=\"Rechnung_RE-2026-0412.pdf\"\r\n"), "{body}");
    assert!(body.contains("Content-Type: application/pdf\r\n\r\n%PDF-1.4\n\r\n--"), "{body}");
    assert!(body.contains("name=\"created\"\r\n\r\n20"), "{body}");
    assert_eq!(seen[1].0, "/api/tasks/?task_id=5f0c1a4e-0000-4000-8000-000000000001");
    assert_eq!(error(&server, "UwUDocs/send", file).await.0, "alreadyFiled");

    // No right to see tasks: the file was taken all the same.
    paperless.answer(TASKS, 403, json!({}));
    assert_eq!(call(&server, "UwUDocs/send", again.clone()).await.1["sent"], true);
    paperless.answer(TASKS, 200, json!({ "results": [{ "status": "failure", "result_data": { "reason": "x" } }] }));
    let (kind, description) = error(&server, "UwUDocs/send", again.clone()).await;
    assert!(kind == "serverFail" && description.contains("Dateiaufgaben"), "{description}");
    // Version 3 takes a mail without Tika and Gotenberg, and fails only then.
    let (kind, description) = error(&server, "UwUDocs/send", mail).await;
    assert!(kind == "serverFail" && description.contains("Tika"), "{description}");
    for duplicate in [
        json!([{ "status": "FAILURE", "result": "a.pdf: Not consuming a.pdf: It is a duplicate of a (#4)." }]),
        json!({ "results": [{ "status": "failure", "result_data": { "duplicate_of": 4 } }] }),
    ] {
        paperless.answer(TASKS, 200, duplicate);
        let (kind, description) = error(&server, "UwUDocs/send", again.clone()).await;
        assert_eq!((kind.as_str(), description.as_str()), ("alreadyFiled", "Das liegt schon in Paperless-ngx."));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn file_into_papra() {
    const UPLOAD: &str = "POST /api/organizations/org_abc/documents";
    let server = reaching_anything().await;
    let account = server.account_id(MINI).await;
    let email = server.deliver(MINI, INVOICE).await;
    let papra = Service::start().await;
    let connect = |changes: Value| {
        let mut arguments = json!({
            "accountId": account, "kind": "papra", "url": papra.url, "token": "pp-token", "organizationId": "org_abc"
        });
        arguments.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
        arguments
    };
    for (changes, says) in [
        (json!({ "organizationId": "../x" }), "Organisation"),
        (json!({ "organizationId": null }), "Organisation"),
        (json!({ "token": "a\r\nX: y" }), "Token"),
        (json!({ "url": null }), "Adresse"),
        (json!({ "kind": "somewhere" }), "Dienst"),
        (json!({ "code": "uwudocs1:x" }), "Verbindungscode"),
    ] {
        let (kind, description) = error(&server, "UwUDocs/set", connect(changes)).await;
        assert!(kind == "invalidArguments" && description.contains(says), "{description}");
    }
    assert!(papra.take().is_empty(), "nothing goes out before the input is right");

    let key = |permissions: Value| json!({ "apiKey": { "permissions": permissions } });
    papra.answer("GET /api/api-keys/current", 200, key(json!(["documents:read"])));
    let (_, description) = error(&server, "UwUDocs/set", connect(json!({}))).await;
    assert!(description.contains("documents:create"), "{description}");
    papra.answer("GET /api/api-keys/current", 200, key(json!(["documents:create", "organizations:read"])));
    papra.answer("GET /api/organizations/org_abc", 403, json!({}));
    let (_, description) = error(&server, "UwUDocs/set", connect(json!({}))).await;
    assert!(description.contains("Organisation"), "{description}");
    papra.answer("GET /api/organizations/org_abc", 200, json!({ "organization": {} }));
    let (_, state) = call(&server, "UwUDocs/set", connect(json!({}))).await;
    assert_eq!((&state["kind"], &state["organizationId"]), (&json!("papra"), &json!("org_abc")), "{state}");
    papra.take();

    let mail = json!({ "accountId": account, "emailId": email });
    papra.answer(UPLOAD, 200, json!({ "document": { "id": "doc_1" } }));
    assert_eq!(call(&server, "UwUDocs/send", mail).await.1["sent"], true);
    let (_, auth, body) = papra.take().remove(0);
    assert_eq!(auth, "Bearer pp-token");
    assert!(body.contains("name=\"file\"; filename=\"Ihre Rechnung RE-2026-0412.eml\"\r\n"), "{body}");
    assert!(body.contains("Content-Type: message/rfc822\r\n\r\nFrom: Beispielhandel-Nord"), "{body}");

    // A duplicate counts as filed.
    let blob = attachment(&server, &account, &email).await;
    papra.answer(UPLOAD, 409, json!({}));
    let (kind, description) =
        error(&server, "UwUDocs/send", json!({ "accountId": account, "emailId": email, "blobId": blob })).await;
    assert_eq!((kind.as_str(), description.as_str()), ("alreadyFiled", "Das liegt schon in Papra."));
    let filed = |answer: Value| answer["list"].as_array().unwrap().len();
    assert_eq!(filed(call(&server, "UwUDocs/filed", json!({ "accountId": account })).await.1), 2);

    // Another service has none of it yet.
    let docs = Fake::start("intake-token").await;
    let (_, state) = call(&server, "UwUDocs/set", json!({ "accountId": account, "code": docs.code })).await;
    assert_eq!((&state["kind"], &state["organizationId"]), (&json!("uwudocs"), &Value::Null), "{state}");
    assert_eq!(filed(call(&server, "UwUDocs/filed", json!({ "accountId": account })).await.1), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn private_addresses_need_the_admin() {
    let server = with(|store| Assist::new(store, Egress::direct(), "mail.example.org")).await;
    let account = server.account_id(MINI).await;
    let paperless = Service::start().await;
    paperless.answer("GET /api/statistics/", 200, json!({ "documents_total": 3 }));
    // The machine itself stays out of reach either way.
    for private in [false, true] {
        let mut policy = server.store.assist_policy().await.unwrap();
        policy.allow_personal_private = private;
        server.store.set_assist_policy(policy).await.unwrap();
        for url in [paperless.url.clone(), paperless.url.replace("http:", "https:")] {
            let connect = json!({ "accountId": account, "kind": "paperless", "url": url, "token": "pl-token" });
            let (kind, description) = error(&server, "UwUDocs/set", connect).await;
            assert!(kind == "invalidArguments" && description.contains("Admin"), "{description}");
        }
    }
    assert!(paperless.take().is_empty());

    // Nor does UwUDocs get there, and the error says nothing about what is behind the address.
    let docs = Fake::start("intake-token").await;
    let email = server.deliver(MINI, INVOICE).await;
    call(&server, "UwUDocs/set", json!({ "accountId": account, "code": docs.code })).await;
    error(&server, "UwUDocs/send", json!({ "accountId": account, "emailId": email })).await;
    let (_, state) = call(&server, "UwUDocs/get", json!({ "accountId": account })).await;
    assert_eq!(state["lastError"], "UwUDocs ist nicht erreichbar. Stimmt die Adresse, und ist das Zertifikat gültig?");
    assert!(docs.received().is_empty());
}
