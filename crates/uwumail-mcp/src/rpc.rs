//! Streamable HTTP and JSON-RPC: `POST /mcp`, `GET /mcp`, `DELETE /mcp`.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream::{self, Stream, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uwumail_jmap::ClientInfo;

use crate::session::Session;
use crate::{Authorized, Inner, PROTOCOL_VERSIONS, authorize, bytes_json, count_call, rpc_error, scopes};

const SESSION_HEADER: &str = "mcp-session-id";
const VERSION_HEADER: &str = "mcp-protocol-version";

fn bad_request(message: &str) -> Response {
    (StatusCode::BAD_REQUEST, axum::Json(rpc_error(Value::Null, -32600, message, None))).into_response()
}

fn json_response(value: Value) -> Response {
    let mut response = axum::Json(value).into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The session a request names, if it is one of this connection's.
#[allow(clippy::result_large_err)]
fn session_of(inner: &Inner, headers: &HeaderMap, auth: &Authorized) -> Result<Arc<Session>, Response> {
    let Some(id) = headers.get(SESSION_HEADER).and_then(|v| v.to_str().ok()) else {
        return Err(bad_request("Mcp-Session-Id is missing; send initialize first"));
    };
    let found = inner.sessions.lock().expect("sessions").get(id).cloned();
    match found {
        Some(session) if session.connection_id == auth.connection.id => {
            if let Some(version) = headers.get(VERSION_HEADER).and_then(|v| v.to_str().ok())
                && !PROTOCOL_VERSIONS.contains(&version)
            {
                return Err(bad_request("unsupported MCP-Protocol-Version"));
            }
            session.touch();
            Ok(session)
        }
        _ => Err((StatusCode::NOT_FOUND, axum::Json(json!({ "error": "session_not_found" }))).into_response()),
    }
}

/// `POST /mcp`.
pub async fn post(
    State(inner): State<Arc<Inner>>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = match authorize(&inner, &headers, client.map(|c| c.0).unwrap_or_default()).await {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    let Some(message) = bytes_json(&body) else {
        return (StatusCode::BAD_REQUEST, axum::Json(rpc_error(Value::Null, -32700, "parse error", None)))
            .into_response();
    };
    if message.is_array() {
        return bad_request("batches are not supported");
    }
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return bad_request("not a JSON-RPC 2.0 message");
    }
    let method = message.get("method").and_then(Value::as_str).map(str::to_owned);
    let id = message.get("id").cloned();
    match (method, id) {
        // An answer to one of the server's questions.
        (None, Some(id)) => match session_of(&inner, &headers, &auth) {
            Ok(session) => {
                session.answer(&id, message);
                StatusCode::ACCEPTED.into_response()
            }
            Err(response) => response,
        },
        (None, None) => bad_request("neither a request nor an answer"),
        (Some(method), None) => {
            // Notifications: initialized, cancelled, roots changed… nothing to do.
            if method != "notifications/initialized"
                && let Err(response) = session_of(&inner, &headers, &auth)
            {
                return response;
            }
            StatusCode::ACCEPTED.into_response()
        }
        (Some(method), Some(id)) if method == "initialize" => {
            if let Err(wait) = count_other(&inner, &auth) {
                return json_response(rpc_error(id, -32000, "rate_limited", Some(json!({ "retryAfter": wait }))));
            }
            initialize(&inner, &auth, id, &message).await
        }
        (Some(method), Some(id)) => {
            let session = match session_of(&inner, &headers, &auth) {
                Ok(session) => session,
                Err(response) => return response,
            };
            touch(&inner, &auth).await;
            let params = message.get("params").cloned().unwrap_or(json!({}));
            let counted = matches!(method.as_str(), "tools/call" | "resources/read" | "prompts/get");
            let limited = if counted {
                count_call(&inner, auth.connection.id, auth.policy.calls_per_minute)
            } else {
                count_other(&inner, &auth)
            };
            if let Err(wait) = limited {
                if method == "tools/call" {
                    let result = crate::tools::error_result(
                        &crate::tools::ToolError::new(
                            "rate_limited",
                            format!("Too many calls; try again in {wait} seconds."),
                        )
                        .with("retryAfter", json!(wait)),
                        session.locked(),
                    );
                    return json_response(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                }
                return json_response(rpc_error(id, -32000, "rate_limited", Some(json!({ "retryAfter": wait }))));
            }
            check_scopes(&inner, &session, &auth);
            let streams = headers
                .get(header::ACCEPT)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|accept| accept.contains("text/event-stream"));
            if method == "tools/call" && streams {
                let (sender, receiver) = mpsc::channel::<String>(16);
                let inner = inner.clone();
                tokio::spawn(async move {
                    let answer = crate::tools::call(&inner, &auth, &session, &params, Some(&sender)).await;
                    let message = match answer {
                        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                        Err((code, text)) => rpc_error(id, code, &text, None),
                    };
                    let _ = sender.send(message.to_string()).await;
                });
                let events = tokio_stream_from(receiver).map(|text| Ok::<_, Infallible>(Event::default().data(text)));
                return Sse::new(events).into_response();
            }
            let answer = match method.as_str() {
                "ping" => Ok(json!({})),
                "tools/list" => Ok(crate::tools::list(&inner, &auth, &session)),
                "tools/call" => crate::tools::call(&inner, &auth, &session, &params, None).await,
                "resources/list" => crate::resources::list(&inner, &auth, &session).await,
                "resources/templates/list" => Ok(crate::resources::templates()),
                "resources/read" => crate::resources::read(&inner, &auth, &session, &params).await,
                "resources/subscribe" => crate::resources::subscribe(&session, &params, true),
                "resources/unsubscribe" => crate::resources::subscribe(&session, &params, false),
                "prompts/list" => Ok(crate::prompts::list(&inner, &auth).await),
                "prompts/get" => crate::prompts::get(&inner, &auth, &params).await,
                "logging/setLevel" => {
                    if let Some(level) = params.get("level").and_then(Value::as_str) {
                        *session.log_level.lock().expect("level") = level.to_owned();
                    }
                    Ok(json!({}))
                }
                "completion/complete" => Ok(json!({ "completion": { "values": [], "hasMore": false } })),
                _ => Err((-32601, format!("unknown method {method}"))),
            };
            json_response(match answer {
                Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                Err((code, text)) => rpc_error(id, code, &text, None),
            })
        }
    }
}

fn tokio_stream_from(mut receiver: mpsc::Receiver<String>) -> impl Stream<Item = String> {
    stream::poll_fn(move |cx| receiver.poll_recv(cx))
}

/// Notes the connection's use, at most once a minute.
async fn touch(inner: &Inner, auth: &Authorized) {
    let now = chrono::Utc::now().timestamp();
    if auth.connection.last_used_at.is_none_or(|at| now - at >= 60)
        && let Err(err) = inner.store.touch_mcp_connection(auth.connection.id, None).await
    {
        tracing::warn!(%err, "noting the use of an MCP connection failed");
    }
}

/// Tells the client when the tools it may use changed since it last listed them.
fn check_scopes(inner: &Inner, session: &Session, auth: &Authorized) {
    let now = scopes::effective(&inner.store, &auth.account, &auth.connection.scopes).0;
    let mut known = session.scopes.lock().expect("scopes");
    if !known.is_empty() && *known != now {
        session.notify(&json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }));
        // Resources follow the scopes too (News switched on or off).
        session.notify(&json!({ "jsonrpc": "2.0", "method": "notifications/resources/list_changed" }));
    }
    *known = now;
}

async fn initialize(inner: &Arc<Inner>, auth: &Authorized, id: Value, message: &Value) -> Response {
    let params = message.get("params").cloned().unwrap_or(json!({}));
    let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSIONS[0]);
    let version = if PROTOCOL_VERSIONS.contains(&asked) { asked } else { PROTOCOL_VERSIONS[0] };
    let client_name = params
        .pointer("/clientInfo/title")
        .or_else(|| params.pointer("/clientInfo/name"))
        .and_then(Value::as_str)
        .map(|name| name.chars().filter(|c| !c.is_control()).take(80).collect::<String>())
        .filter(|name| !name.trim().is_empty());
    let session = Arc::new(Session::new(
        auth.connection.id,
        auth.account.id,
        version.to_owned(),
        params.get("capabilities").unwrap_or(&Value::Null),
        client_name.clone(),
    ));
    *session.scopes.lock().expect("scopes") = scopes::effective(&inner.store, &auth.account, &auth.connection.scopes).0;
    {
        let mut sessions = inner.sessions.lock().expect("sessions");
        // At most 20 sessions per connection: the oldest go.
        let mut mine: Vec<(String, Duration)> = sessions
            .values()
            .filter(|s| s.connection_id == auth.connection.id)
            .map(|s| (s.id.clone(), s.idle()))
            .collect();
        if mine.len() >= 20 {
            mine.sort_by_key(|(_, idle)| std::cmp::Reverse(*idle));
            for (old, _) in mine.iter().take(mine.len() - 19) {
                sessions.remove(old);
            }
        }
        sessions.insert(session.id.clone(), session.clone());
    }
    if let Err(err) = inner.store.touch_mcp_connection(auth.connection.id, client_name).await {
        tracing::warn!(%err, "noting the use of an MCP connection failed");
    }
    let instructions = crate::tools::instructions(inner, auth).await;
    let result = json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": { "listChanged": true },
            "resources": { "subscribe": true, "listChanged": true },
            "prompts": { "listChanged": false },
            "logging": {},
        },
        "serverInfo": { "name": "uwumail", "title": "UwUMail", "version": env!("CARGO_PKG_VERSION") },
        "instructions": instructions,
    });
    let mut response = json_response(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    if let Ok(value) = HeaderValue::from_str(&session.id) {
        response.headers_mut().insert(SESSION_HEADER, value);
    }
    response
}

/// `GET /mcp`: the session's own stream.
pub async fn stream(
    State(inner): State<Arc<Inner>>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
) -> Response {
    let auth = match authorize(&inner, &headers, client.map(|c| c.0).unwrap_or_default()).await {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    if !headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("text/event-stream")) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let session = match session_of(&inner, &headers, &auth) {
        Ok(session) => session,
        Err(response) => return response,
    };
    let last = headers.get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
    let (replay, receiver) = session.listen(last);
    let weak = Arc::downgrade(&session);
    drop(session);
    let replayed = stream::iter(
        replay.into_iter().map(|(id, text)| Ok::<_, Infallible>(Event::default().id(id.to_string()).data(text))),
    );
    let live = stream::unfold((receiver, weak), |(mut receiver, weak)| async move {
        loop {
            // The stream ends with its session.
            weak.upgrade()?;
            match tokio::time::timeout(Duration::from_secs(30), receiver.recv()).await {
                Ok(Ok((id, text))) => {
                    return Some((
                        Ok::<_, Infallible>(Event::default().id(id.to_string()).data(text)),
                        (receiver, weak),
                    ));
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(_)) => return None,
                Err(_) => {}
            }
        }
    });
    Sse::new(replayed.chain(live)).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))).into_response()
}

/// `DELETE /mcp`: ends a session.
pub async fn delete(
    State(inner): State<Arc<Inner>>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
) -> Response {
    let auth = match authorize(&inner, &headers, client.map(|c| c.0).unwrap_or_default()).await {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    match session_of(&inner, &headers, &auth) {
        Ok(session) => {
            inner.sessions.lock().expect("sessions").remove(&session.id);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(response) => response,
    }
}

/// Everything but the counted calls (`initialize`, lists, `ping`, …) has its own budget: twice
/// the calls per minute, so a client that only lists can't make the server work without end.
fn count_other(inner: &Inner, auth: &Authorized) -> Result<(), u64> {
    count_call(inner, -auth.connection.id, auth.policy.calls_per_minute.saturating_mul(2))
}
