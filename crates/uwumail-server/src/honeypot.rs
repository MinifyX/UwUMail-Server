//! The HTTP side of the honeypot (docs/honeypot.md): a switch in front of JMAP and DAV that hands
//! requests whose Basic login names a trap to a second JMAP/DAV router over the fake store, and the
//! page behind bait links. The switch hashes nothing; the fake router checks the password itself.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use tokio::sync::OnceCell;
use tower::ServiceExt;
use uwumail_jmap::ClientInfo;
use uwumail_smtp::{Smtp, SmtpConfig, SmtpSettings};
use uwumail_store::Store;

pub struct Honeypot {
    store: Store,
    hostname: String,
    names: (String, String),
    fake: OnceCell<Router>,
    /// One send at a time, so each is logged with the address and client it came from.
    sending: tokio::sync::Mutex<()>,
}

/// Puts the switch in front of `services` (JMAP and DAV) and adds `/l/{token}`.
pub fn wrap(services: Router, store: Store, hostname: &str, names: (&str, &str)) -> Router {
    store.set_honeypot_link_host(hostname);
    let honeypot = Arc::new(Honeypot {
        store,
        hostname: hostname.to_owned(),
        names: (names.0.to_owned(), names.1.to_owned()),
        fake: OnceCell::new(),
        sending: tokio::sync::Mutex::new(()),
    });
    services
        .layer(middleware::from_fn_with_state(honeypot.clone(), switch))
        .merge(Router::new().route("/l/{token}", get(link)).with_state(honeypot))
}

impl Honeypot {
    /// JMAP and DAV over the fake store: nothing leaves (`Egress::nowhere`), and none of the
    /// workers that send, push or remind run for it.
    async fn fake(&self) -> anyhow::Result<&Router> {
        self.fake
            .get_or_try_init(|| async {
                let store = self.store.honeypot_store().await?;
                let smtp = Smtp::without_dns(
                    store.clone(),
                    SmtpSettings {
                        hostname: self.hostname.clone(),
                        smtp: SmtpConfig::default(),
                        spam: Default::default(),
                        delivery: Default::default(),
                        tone: Default::default(),
                        server_tls: None,
                    },
                )?;
                let jmap = uwumail_jmap::Jmap::new(smtp).with_egress(uwumail_smtp::egress::Egress::nowhere());
                let settings = uwumail_dav::DavSettings {
                    calendar_name: self.names.0.clone(),
                    addressbook_name: self.names.1.clone(),
                };
                Ok(jmap.router().merge(uwumail_dav::Dav::new(store, settings).router()))
            })
            .await
    }
}

/// The login of a Basic `Authorization` header.
fn basic_login(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, encoded) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD.decode(encoded.trim()).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    Some(text.split_once(':')?.0.to_owned())
}

fn user_agent(headers: &HeaderMap) -> String {
    headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned()
}

/// The login of a webmail session into the fake mailbox: the webmail signs in to JMAP with its
/// portal cookie, which only the fake store knows.
async fn webmail_login(honeypot: &Honeypot, path: &str, headers: &HeaderMap, client: ClientInfo) -> Option<String> {
    if headers.contains_key(header::AUTHORIZATION)
        || !(path.starts_with("/jmap") || path.starts_with("/.well-known/jmap"))
    {
        return None;
    }
    let token = uwumail_jmap::auth::session_cookie(headers, client.https)?;
    if !honeypot.store.is_honeypot_web_session(&token) {
        return None;
    }
    let decoy = honeypot.store.honeypot_store().await.ok()?;
    let session = decoy.web_session(&token, uwumail_jmap::auth::WEB_SESSION_LIFETIME_SECS).await.ok()??;
    Some(session.account.login)
}

async fn answer(fake: Router, request: Request) -> Response {
    match fake.oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    }
}

/// Whether another site, or a link somebody opened, made the browser send this request. Such a link
/// can carry a login of its own (`https://admin:x@…`): the trap is for programs that try logins, and
/// opening a link must not lock a household out.
fn sent_by_a_link(headers: &HeaderMap) -> bool {
    let is = |name: &str, value: &str| {
        headers.get(name).is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(value.as_bytes()))
    };
    is("sec-fetch-mode", "navigate") || is("sec-fetch-site", "cross-site")
}

async fn switch(State(honeypot): State<Arc<Honeypot>>, request: Request, next: Next) -> Response {
    let client = request.extensions().get::<ClientInfo>().copied().unwrap_or_default();
    let login = match basic_login(request.headers()) {
        Some(login) => match honeypot.store.is_honeypot_login(&login).await {
            // Answered like a wrong password, in the same time, and nobody is blocked for it.
            Ok(true) if sent_by_a_link(request.headers()) => {
                honeypot.store.honeypot_refuse().await;
                return uwumail_jmap::auth::AuthError::Invalid.into_response();
            }
            Ok(true) => login,
            Ok(false) => return next.run(request).await,
            Err(err) => {
                tracing::warn!(%err, "checking a login against the honeypot failed");
                return next.run(request).await;
            }
        },
        None => match webmail_login(&honeypot, request.uri().path(), request.headers(), client).await {
            Some(login) => login,
            None => return next.run(request).await,
        },
    };
    let ip = client.ip.to_string();
    // Held for the request: a network gets only so many at once into the fake mailbox. Past that the
    // real handlers answer, which refuse a decoy like a wrong password, so the cap gives no trap away.
    let Some(slot) = honeypot.store.honeypot_session(&ip) else {
        return next.run(request).await;
    };
    let fake = match honeypot.fake().await {
        Ok(fake) => fake.clone(),
        Err(err) => {
            tracing::warn!(error = %format!("{err:#}"), "opening the honeypot failed");
            return StatusCode::UNAUTHORIZED.into_response();
        }
    };
    let path = request.uri().path().to_owned();
    let protocol = if path.starts_with("/jmap") || path.starts_with("/.well-known/jmap") { "jmap" } else { "dav" };
    let client = user_agent(request.headers());
    let mut submissions = false;
    let (request, detail) = if request.method() == Method::POST && path.starts_with("/jmap/api") {
        let (parts, body) = request.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, uwumail_jmap::MAX_REQUEST_BYTES).await else {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        };
        let detail = method_names(&bytes);
        submissions = detail.contains("EmailSubmission/");
        (Request::from_parts(parts, Body::from(bytes)), detail)
    } else {
        let detail = format!("{} {path}", request.method());
        (request, detail)
    };
    if let Err(err) = honeypot.store.honeypot_log(&ip, &login, protocol, &client, "request", &detail).await {
        tracing::warn!(%err, "logging a honeypot request failed");
    }
    // Method calls over a WebSocket would pass the log; the webmail falls back to plain requests.
    if path.starts_with("/jmap/ws") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if submissions {
        // Its own task, so a client that hangs up right after sending does not escape the log.
        let task = tokio::spawn(async move {
            let _slot = slot;
            let _turn = honeypot.sending.lock().await;
            if let Err(err) = honeypot.store.honeypot_finish_held(&login).await {
                tracing::warn!(%err, "finishing held sends in the honeypot failed");
            }
            let response = answer(fake, request).await;
            if let Err(err) = honeypot.store.honeypot_log_queued(&ip, &login, &client).await {
                tracing::warn!(%err, "keeping a mail sent in the honeypot failed");
            }
            response
        });
        return task.await.unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    let response = answer(fake, request).await;
    if !path.starts_with("/jmap/eventsource") {
        return response;
    }
    // A push stream holds its slot until it ends, so it counts against the cap like an IMAP session.
    response.map(|body| {
        Body::from_stream(futures_util::StreamExt::map(body.into_data_stream(), move |chunk| {
            let _held = &slot;
            chunk
        }))
    })
}

/// The method names of a JMAP request, for the log.
fn method_names(body: &[u8]) -> String {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Calls {
        method_calls: Vec<(String, serde_json::Value, serde_json::Value)>,
    }
    serde_json::from_slice::<Calls>(body)
        .map(|calls| calls.method_calls.into_iter().map(|call| call.0).collect::<Vec<_>>().join(", "))
        .unwrap_or_else(|_| "unreadable request".into())
}

/// Every bait link, real or not, gets the same harmless page.
async fn link(
    State(honeypot): State<Arc<Honeypot>>,
    Path(token): Path<String>,
    client: Option<axum::Extension<ClientInfo>>,
    headers: HeaderMap,
) -> Response {
    let ip = client.map(|info| info.ip.to_string()).unwrap_or_default();
    if let Err(err) = honeypot.store.honeypot_link_opened(&token, &ip, &user_agent(&headers)).await {
        tracing::warn!(%err, "logging an opened bait link failed");
    }
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(
            "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" \
             content=\"width=device-width\"><title>Link expired</title><main><h1>This link has expired</h1>\
             <p>The page is no longer available.</p></main></html>",
        ),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use uwumail_store::{NewAccount, Role};

    use super::*;

    const ATTACKER: &str = "203.0.113.9";
    const REAL_PASSWORD: &str = "Seifenblase-Wanderweg-17";

    fn basic(login: &str, password: &str) -> String {
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{login}:{password}")))
    }

    async fn call(app: &Router, request: axum::http::request::Builder, body: Body) -> (StatusCode, Value, String) {
        let mut request = request.body(body).unwrap();
        request.extensions_mut().insert(ClientInfo { ip: ATTACKER.parse().unwrap(), https: true });
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 22).await.unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null), text)
    }

    async fn jmap(app: &Router, authorization: &str, calls: Value) -> (StatusCode, Value) {
        let using = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail", "urn:ietf:params:jmap:submission"];
        let body = json!({ "using": using, "methodCalls": calls });
        let request = Request::post("/jmap/api")
            .header(header::AUTHORIZATION, authorization)
            .header(header::CONTENT_TYPE, "application/json");
        let (status, body, _) = call(app, request, Body::from(body.to_string())).await;
        (status, body)
    }

    #[tokio::test]
    async fn a_jmap_decoy_sees_fake_mail_its_links_raise_the_alarm_and_real_accounts_stay_shut() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        store.create_domain("example.org").await.unwrap();
        store
            .create_account(NewAccount {
                address: "leni@example.org".into(),
                display_name: "Leni".into(),
                password: Some(REAL_PASSWORD.into()),
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap();
        store.add_honeypot_decoy("admin@example.org", "en").await.unwrap();
        let smtp = Smtp::without_dns(
            store.clone(),
            SmtpSettings {
                hostname: "mail.example.org".into(),
                smtp: SmtpConfig::default(),
                spam: Default::default(),
                delivery: Default::default(),
                tone: Default::default(),
                server_tls: None,
            },
        )
        .unwrap();
        let app = wrap(uwumail_jmap::Jmap::new(smtp).router(), store.clone(), "mail.example.org", ("C", "A"));

        // The real account works from a clean network.
        let real = basic("leni@example.org", REAL_PASSWORD);
        let (status, _, _) =
            call(&app, Request::get("/jmap/session").header(header::AUTHORIZATION, &real), Body::empty()).await;
        assert_eq!(status, StatusCode::OK);

        // A link with a decoy's login in it springs no trap (audit 2026-12-29).
        let decoy = basic("admin@example.org", "hunter2");
        for (name, value) in [("sec-fetch-mode", "navigate"), ("sec-fetch-site", "cross-site")] {
            let request = Request::get("/jmap/session").header(header::AUTHORIZATION, &decoy).header(name, value);
            assert_eq!(call(&app, request, Body::empty()).await.0, StatusCode::UNAUTHORIZED, "{name}");
        }
        let request = Request::get("/jmap/session").header(header::AUTHORIZATION, &real);
        assert_eq!(call(&app, request, Body::empty()).await.0, StatusCode::OK, "nobody is locked out");

        // The decoy takes any password and shows a mailbox full of mail.
        let (status, session, _) = call(
            &app,
            Request::get("/jmap/session").header(header::AUTHORIZATION, &decoy).header(header::USER_AGENT, "Probe/1"),
            Body::empty(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{session}");
        let events = store.honeypot_events(None, None, 50).await.unwrap();
        let login = events.iter().find(|event| event.kind == "login").expect("the login is logged");
        assert_eq!(login.client, "Probe/1");
        let account = session["primaryAccounts"]["urn:ietf:params:jmap:mail"].as_str().unwrap().to_owned();
        let (status, response) = jmap(
            &app,
            &decoy,
            json!([
                ["Email/query", { "accountId": account }, "q"],
                ["Email/get", { "accountId": account, "#ids": { "resultOf": "q", "name": "Email/query", "path": "/ids" },
                  "properties": ["subject", "bodyValues", "textBody"], "fetchTextBodyValues": true }, "g"]
            ]),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let mails = response["methodResponses"][1][1]["list"].as_array().unwrap();
        assert!(!mails.is_empty(), "the fake mailbox has mail");

        // A bait link from that mail logs and raises the alarm, with a harmless page.
        let text = response.to_string();
        let start = text.find("/l/").expect("a bait link in the fake mail") + 3;
        let token = &text[start..start + 32];
        let (status, _, page) = call(&app, Request::get(format!("/l/{token}")), Body::empty()).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("expired"));
        let alert =
            store
                .honeypot_alert(
                    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
                )
                .await
                .unwrap()
                .expect("the alarm is on");
        assert_eq!(alert.last_ip, ATTACKER);
        let kinds: Vec<String> =
            store.honeypot_events(None, None, 50).await.unwrap().into_iter().map(|event| event.kind).collect();
        assert!(kinds.contains(&"link".to_owned()) && kinds.contains(&"login".to_owned()), "{kinds:?}");
        assert_eq!(kinds.iter().filter(|kind| *kind == "login").count(), 1, "one login per session, not per request");

        // Mail to a stranger on the decoy's own domain looks sent and is logged with its text.
        let (_, response) = jmap(
            &app,
            &decoy,
            json!([
                ["Mailbox/get", { "accountId": account, "properties": ["id"] }, "m"],
                ["Identity/get", { "accountId": account }, "i"]
            ]),
        )
        .await;
        let mailbox = response["methodResponses"][0][1]["list"][0]["id"].as_str().unwrap().to_owned();
        let identity = response["methodResponses"][1][1]["list"][0]["id"].clone();
        let send = |hold: Value| {
            json!([
                ["Email/set", { "accountId": account, "create": { "e": {
                    "mailboxIds": { mailbox.as_str(): true },
                    "from": [{ "email": "admin@example.org" }], "to": [{ "email": "nobody@example.org" }],
                    "subject": "Invoice", "bodyValues": { "t": { "value": "pay now" } },
                    "textBody": [{ "partId": "t", "type": "text/plain" }]
                } } }, "e"],
                ["EmailSubmission/set", { "accountId": account, "create": { "s": {
                    "identityId": identity, "emailId": "#e",
                    "envelope": { "mailFrom": { "email": "admin@example.org", "parameters": hold },
                                  "rcptTo": [{ "email": "nobody@example.org" }] }
                } } }, "s"]
            ])
        };
        for hold in [Value::Null, json!({ "HOLDFOR": "60" })] {
            let (_, response) = jmap(&app, &decoy, send(hold)).await;
            assert!(response["methodResponses"][1][1]["created"]["s"]["id"].is_string(), "{response}");
        }
        let sent: Vec<_> = store
            .honeypot_events(None, None, 50)
            .await
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "send")
            .collect();
        assert_eq!(sent.len(), 2, "{sent:?}");
        for event in &sent {
            let mail = store.honeypot_mail(event.id).await.unwrap().unwrap();
            assert_eq!(
                (mail.subject.as_str(), mail.recipients.as_slice()),
                ("Invoice", ["nobody@example.org".to_owned()].as_slice())
            );
            assert!(mail.text.contains("pay now"));
        }

        // No WebSocket into the fake mailbox: its method calls would pass the log.
        let (status, _, _) =
            call(&app, Request::get("/jmap/ws").header(header::AUTHORIZATION, &decoy), Body::empty()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // A push stream holds its session slot while it is open: past the cap the real handlers answer.
        let mut streams = Vec::new();
        for _ in 0..5 {
            let mut request =
                Request::get("/jmap/eventsource").header(header::AUTHORIZATION, &decoy).body(Body::empty()).unwrap();
            request.extensions_mut().insert(ClientInfo { ip: ATTACKER.parse().unwrap(), https: true });
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            streams.push(response);
        }
        let (status, _, _) =
            call(&app, Request::get("/jmap/session").header(header::AUTHORIZATION, &decoy), Body::empty()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "all slots are taken by the streams");
        drop(streams);

        // The decoy's network is now shut for the real account.
        let (status, _, _) =
            call(&app, Request::get("/jmap/session").header(header::AUTHORIZATION, &real), Body::empty()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // The webmail's session cookie for the fake mailbox reaches the fake JMAP, and only that.
        let uwumail_store::HoneypotWebLogin::Session { token, .. } =
            store.honeypot_web_login("admin@example.org", "x", "198.51.100.4", "Firefox").await.unwrap()
        else {
            panic!("a webmail session into the fake mailbox");
        };
        let cookie = format!("{}={token}", uwumail_jmap::auth::SECURE_SESSION_COOKIE);
        let (status, session, _) =
            call(&app, Request::get("/jmap/session").header(header::COOKIE, &cookie), Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{session}");
        assert_eq!(session["primaryAccounts"]["urn:ietf:params:jmap:mail"].as_str(), Some(account.as_str()));
        let other = format!("{}=0123456789abcdef", uwumail_jmap::auth::SECURE_SESSION_COOKIE);
        let (status, _, _) =
            call(&app, Request::get("/jmap/session").header(header::COOKIE, &other), Body::empty()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn reads_the_basic_login_and_the_method_names() {
        let mut headers = HeaderMap::new();
        let encoded = base64::engine::general_purpose::STANDARD.encode("admin@example.org:x:y");
        headers.insert(header::AUTHORIZATION, format!("Basic {encoded}").parse().unwrap());
        assert_eq!(basic_login(&headers).as_deref(), Some("admin@example.org"));
        headers.insert(header::AUTHORIZATION, "Bearer abc".parse().unwrap());
        assert_eq!(basic_login(&headers), None);
        let body = br#"{"using":[],"methodCalls":[["Email/query",{},"a"],["Email/get",{},"b"]]}"#;
        assert_eq!(method_names(body), "Email/query, Email/get");
        assert_eq!(method_names(b"{"), "unreadable request");
    }
}
