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
}

/// Puts the switch in front of `services` (JMAP and DAV) and adds `/l/{token}`.
pub fn wrap(services: Router, store: Store, hostname: &str, names: (&str, &str)) -> Router {
    store.set_honeypot_link_host(hostname);
    let honeypot = Arc::new(Honeypot {
        store,
        hostname: hostname.to_owned(),
        names: (names.0.to_owned(), names.1.to_owned()),
        fake: OnceCell::new(),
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
                let smtp = Smtp::new(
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

async fn switch(State(honeypot): State<Arc<Honeypot>>, request: Request, next: Next) -> Response {
    let Some(login) = basic_login(request.headers()) else {
        return next.run(request).await;
    };
    match honeypot.store.is_honeypot_login(&login).await {
        Ok(true) => {}
        Ok(false) => return next.run(request).await,
        Err(err) => {
            tracing::warn!(%err, "checking a login against the honeypot failed");
            return next.run(request).await;
        }
    }
    let ip = request.extensions().get::<ClientInfo>().map(|info| info.ip.to_string()).unwrap_or_default();
    // Held for the request: a network gets only so many at once into the fake mailbox.
    let Some(_slot) = honeypot.store.honeypot_session(&ip) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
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
    let (request, detail) = if request.method() == Method::POST && path.starts_with("/jmap/api") {
        let (parts, body) = request.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, uwumail_jmap::MAX_REQUEST_BYTES).await else {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        };
        let detail = method_names(&bytes);
        (Request::from_parts(parts, Body::from(bytes)), detail)
    } else {
        let detail = format!("{} {path}", request.method());
        (request, detail)
    };
    if let Err(err) = honeypot.store.honeypot_log(&ip, &login, protocol, &client, "request", &detail).await {
        tracing::warn!(%err, "logging a honeypot request failed");
    }
    match fake.oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    }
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
    use super::*;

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
