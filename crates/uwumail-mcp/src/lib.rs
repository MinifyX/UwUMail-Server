//! The MCP endpoint (docs/mcp.md): AI assistants of the person's choice work with their mail,
//! calendars, contacts and notes about people over the Model Context Protocol (Streamable HTTP,
//! protocol version 2025-11-25).
//!
//! | Route | Purpose |
//! | --- | --- |
//! | `POST /mcp` | JSON-RPC requests, notifications and answers to the server's questions |
//! | `GET /mcp` | The session's event stream (notifications), resumable with `Last-Event-ID` |
//! | `DELETE /mcp` | Ends a session |
//! | `GET /.well-known/oauth-protected-resource/mcp` | Protected resource metadata (RFC 9728) |
//!
//! Every tool runs the JMAP methods in-process as the person ([`uwumail_jmap::Jmap::call`]), so
//! the rights, shared mailboxes, quotas, change log and push of JMAP hold without being written
//! twice. What the assistant may see is one filter in front of that ([`view`]).

mod content;
mod prompts;
mod resources;
mod rpc;
mod scopes;
mod session;
mod tools;
mod trust;
mod view;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};
use tokio::sync::watch;
use uwumail_jmap::Jmap;
use uwumail_store::{Account, McpConnection, Store};

pub use scopes::{ALL as SCOPES, expand as expand_scopes};
pub use session::Session;

/// The protocol versions this endpoint speaks, newest first.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
/// The largest request body.
const MAX_BODY_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub struct Mcp {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub store: Store,
    pub jmap: Jmap,
    /// `https://mail.example.com`.
    pub origin: String,
    pub sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Calls per connection in the last minute.
    pub rates: Mutex<HashMap<i64, VecDeque<Instant>>>,
}

/// A request that got through: the connection, its account and its scopes now.
pub(crate) struct Authorized {
    pub connection: McpConnection,
    pub account: Account,
    pub policy: uwumail_store::McpPolicy,
}

impl Mcp {
    pub fn new(jmap: Jmap) -> Mcp {
        let store = jmap.store().clone();
        let origin = format!("https://{}", jmap.hostname());
        Mcp {
            inner: Arc::new(Inner {
                store,
                jmap,
                origin,
                sessions: Mutex::new(HashMap::new()),
                rates: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// The public address the endpoint answers at (`https://<host>`): for tests behind another name.
    pub fn with_origin(self, origin: &str) -> Mcp {
        let inner = Arc::into_inner(self.inner).expect("the origin is set before the router is built");
        Mcp { inner: Arc::new(Inner { origin: origin.trim_end_matches('/').to_owned(), ..inner }) }
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route("/mcp", get(rpc::stream).post(rpc::post).delete(rpc::delete))
            .route("/.well-known/oauth-protected-resource/mcp", get(metadata))
            .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
            .with_state(self.inner.clone())
    }

    /// Ends every session of a connection at once (the person disconnected it).
    pub fn end_sessions_of(&self, connection_id: i64) {
        self.inner.sessions.lock().expect("sessions").retain(|_, s| s.connection_id != connection_id);
    }

    /// Ends every session (the admin switched MCP off for the server).
    pub fn end_all_sessions(&self) {
        self.inner.sessions.lock().expect("sessions").clear();
    }

    /// Undoes one action of the activity log, for the portal. Answers `undone`, or why it was
    /// left alone (`changed`, `gone`, `not_undoable`, `expired`, `already_undone`).
    pub async fn undo_activity(&self, account: &Account, activity_id: i64) -> Result<String, String> {
        tools::undo_activity(&self.inner, account, activity_id).await
    }

    /// The scopes a portal may offer.
    pub fn scopes() -> &'static [&'static str] {
        scopes::ALL
    }

    /// Housekeeping and notifications: idle sessions end, idle connections and old activity go,
    /// resource subscriptions hear of changes, and the known addresses are filled once.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        let inner = self.inner.clone();
        let mut changes = inner.store.subscribe_changes();
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        let mut last_clean = Instant::now() - Duration::from_secs(3600);
        let fill = tokio::spawn(fill_known_addresses(inner.store.clone(), inner.jmap.hostname().to_owned()));
        loop {
            tokio::select! {
                _ = shutdown.changed() => break,
                change = changes.recv() => match change {
                    Ok(change) => resources::changed(&inner, change).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                },
                _ = tick.tick() => {
                    resources::flush(&inner);
                    let policy = inner.store.mcp_policy().await.unwrap_or_default();
                    let idle = Duration::from_secs(u64::from(policy.session_idle_minutes) * 60);
                    inner.sessions.lock().expect("sessions").retain(|_, s| s.idle() < idle);
                    if last_clean.elapsed() > Duration::from_secs(3600) {
                        last_clean = Instant::now();
                        if let Err(err) = inner.store.clean_up_mcp(policy.connection_idle_days).await {
                            tracing::warn!(%err, "cleaning up MCP data failed");
                        }
                        inner.rates.lock().expect("rates").retain(|_, calls| {
                            calls.back().is_some_and(|at| at.elapsed() < Duration::from_secs(60))
                        });
                    }
                }
            }
        }
        fill.abort();
    }
}

/// Fills `known_address.received_at` once from the mail there is: for each address the person
/// wrote to, whether authenticated mail came from it.
async fn fill_known_addresses(store: Store, hostname: String) {
    if store.setting("mcp.known_filled").await.ok().flatten().is_some() {
        return;
    }
    let mut after = (0i64, String::new());
    loop {
        let batch = match store.known_address_candidates(after.clone(), 200).await {
            Ok(batch) => batch,
            Err(err) => {
                tracing::warn!(%err, "filling the known addresses failed");
                return;
            }
        };
        let Some(last) = batch.last() else { break };
        after = (last.0, last.1.clone());
        for (account, address, emails) in batch {
            for email in emails {
                let Ok(record) = store.email(account, email).await else { continue };
                let Ok(raw) = store.blob(&record.blob).await else { continue };
                let headers = trust::headers(&raw);
                let delivered: &[(String, String)] = if record.smtp_delivered { &headers } else { &[] };
                let trusted = uwumail_assist::trusted_headers(delivered, Some(&hostname));
                let auth = uwumail_assist::authentication(trusted, Some(&hostname), &record.from);
                if uwumail_assist::spam::authentic(&auth) {
                    let _ = store.note_authenticated_from(account, &address).await;
                    break;
                }
            }
        }
        tokio::task::yield_now().await;
    }
    let _ = store.set_setting("mcp.known_filled", "1").await;
}

/// `GET /.well-known/oauth-protected-resource/mcp` (RFC 9728).
async fn metadata(State(inner): State<Arc<Inner>>) -> Response {
    if !inner.store.mcp_policy().await.is_ok_and(|p| p.enabled) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut response = axum::Json(json!({
        "resource": format!("{}/mcp", inner.origin),
        "authorization_servers": [inner.origin],
        "scopes_supported": scopes::ALL,
        "bearer_methods_supported": ["header"],
        "resource_name": "UwUMail",
        "resource_documentation": format!("{}/account/ai", inner.origin),
    }))
    .into_response();
    response.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    response
}

/// The `401` with the way to sign in.
pub(crate) fn unauthorized(inner: &Inner, error: Option<&str>) -> Response {
    let mut value = format!(
        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\", scope=\"mcp:mail.read\"",
        inner.origin
    );
    if let Some(error) = error {
        value.push_str(&format!(", error=\"{error}\""));
    }
    let mut response = (
        StatusCode::UNAUTHORIZED,
        axum::Json(
            json!({ "error": "unauthorized", "message": "Sign in with an MCP token (uwu_mcp_…) as Bearer token." }),
        ),
    )
        .into_response();
    if let Ok(value) = HeaderValue::from_str(&value) {
        response.headers_mut().insert(header::WWW_AUTHENTICATE, value);
    }
    response
}

/// Checks `Origin` (DNS rebinding) and the Bearer token. `Err` is the answer to give.
#[allow(clippy::result_large_err)]
pub(crate) async fn authorize(
    inner: &Inner,
    headers: &HeaderMap,
    client: uwumail_jmap::ClientInfo,
) -> Result<Authorized, Response> {
    let policy = inner.store.mcp_policy().await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?;
    if !policy.enabled {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let origin = origin.to_str().unwrap_or("");
        if origin != inner.origin {
            return Err((StatusCode::FORBIDDEN, axum::Json(json!({ "error": "origin_not_allowed" }))).into_response());
        }
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim);
    let Some(token) = token else { return Err(unauthorized(inner, None)) };
    if !uwumail_store::is_mcp_token(token) {
        return Err(unauthorized(inner, Some("invalid_token")));
    }
    let found = inner
        .store
        .mcp_connection_for_token(token, policy.connection_idle_days)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?;
    let Some((connection, account)) = found else { return Err(unauthorized(inner, Some("invalid_token"))) };
    // A network that logged in to the honeypot gets nothing of a real account (docs/honeypot.md).
    if inner.store.is_honeypot_blocked(&client.ip.to_string()) {
        return Err(unauthorized(inner, Some("invalid_token")));
    }
    if !inner.store.mcp_allowed(&account).await.unwrap_or(false) {
        return Err((
            StatusCode::FORBIDDEN,
            axum::Json(json!({ "error": "mcp_off", "message": "AI access is switched off for this account." })),
        )
            .into_response());
    }
    Ok(Authorized { connection, account, policy })
}

/// Counts a call of a connection; `Err` is the seconds to wait.
pub(crate) fn count_call(inner: &Inner, connection: i64, per_minute: u32) -> Result<(), u64> {
    let mut rates = inner.rates.lock().expect("rates");
    let calls = rates.entry(connection).or_default();
    let window = Duration::from_secs(60);
    while calls.front().is_some_and(|at| at.elapsed() >= window) {
        calls.pop_front();
    }
    if calls.len() >= per_minute.max(1) as usize {
        let wait = calls.front().map_or(1, |at| window.saturating_sub(at.elapsed()).as_secs().max(1));
        return Err(wait);
    }
    calls.push_back(Instant::now());
    Ok(())
}

/// A JSON-RPC error object.
pub(crate) fn rpc_error(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut error = json!({ "code": code, "message": message });
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": error })
}

pub(crate) fn bytes_json(body: &Bytes) -> Option<Value> {
    serde_json::from_slice(body).ok()
}
