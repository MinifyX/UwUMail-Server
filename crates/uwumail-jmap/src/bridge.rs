//! The Bridge API (docs/bridge-api.md, docs/plans/prm-channels.md §5): plain HTTPS + JSON under
//! `/api/bridge/v1`, the only door for chat bridges. A bearer token belongs to one custom channel
//! of one account and can write only there. The server never calls a bridge.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde_json::{Value, json};
use uwumail_store::StoreError;
use uwumail_store::prm2::BridgeChannel;

use crate::{ClientInfo, Jmap};

/// Requests one token may make per minute.
const REQUESTS_PER_MINUTE: u32 = 120;
/// Refused tokens one network may send per 15 minutes before it is turned away.
const REFUSED_PER_WINDOW: u32 = 20;
const REFUSED_WINDOW: i64 = 15 * 60;
/// 500 messages of up to 20,000 characters fit, with room for the JSON around them.
const MAX_BODY: usize = 16 * 1024 * 1024;

/// Counters of the Bridge API: requests per channel and minute, refused tokens per network.
#[derive(Default)]
pub(crate) struct BridgeLimits {
    requests: Mutex<HashMap<i64, (i64, u32)>>,
    refused: Mutex<HashMap<IpAddr, (i64, u32)>>,
}

/// Counts one hit in a fixed window; `false` once `max` were counted in it.
fn hit<K: std::hash::Hash + Eq>(map: &Mutex<HashMap<K, (i64, u32)>>, key: K, window: i64, max: u32, now: i64) -> bool {
    let mut map = map.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if map.len() > 10_000 {
        map.retain(|_, (start, _)| now - *start < window);
    }
    let entry = map.entry(key).or_insert((now, 0));
    if now - entry.0 >= window {
        *entry = (now, 0);
    }
    if entry.1 >= max {
        return false;
    }
    entry.1 += 1;
    true
}

fn under_limit<K: std::hash::Hash + Eq>(
    map: &Mutex<HashMap<K, (i64, u32)>>,
    key: &K,
    window: i64,
    max: u32,
    now: i64,
) -> bool {
    let map = map.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    map.get(key).is_none_or(|(start, count)| now - start >= window || *count < max)
}

fn error(status: StatusCode, code: &str, detail: impl Into<String>) -> Response {
    let mut response = (status, Json(json!({ "code": code, "detail": detail.into() }))).into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    response
}

fn store_error(err: StoreError) -> Response {
    match err {
        StoreError::Rule { code, message } => error(StatusCode::UNPROCESSABLE_ENTITY, code, message),
        StoreError::Invalid(message) => error(StatusCode::UNPROCESSABLE_ENTITY, "invalid", message),
        err => {
            tracing::error!(%err, "bridge api");
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Something went wrong on the server.")
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// The channel of the request's token, or the answer that refuses it.
async fn channel(
    jmap: &Jmap,
    headers: &HeaderMap,
    client: Option<Extension<ClientInfo>>,
) -> Result<BridgeChannel, Box<Response>> {
    let ip = client.map(|Extension(c)| c).unwrap_or_default().ip;
    let now = now();
    let limits = &jmap.inner.bridge_limits;
    if !under_limit(&limits.refused, &ip, REFUSED_WINDOW, REFUSED_PER_WINDOW, now) {
        return Err(Box::new(error(
            StatusCode::TOO_MANY_REQUESTS,
            "tooManyRequests",
            "Too many refused tokens. Wait a while.",
        )));
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer ")))
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let found = if token.is_empty() {
        None
    } else {
        jmap.inner.store.prm_bridge_channel(token).await.map_err(|err| Box::new(store_error(err)))?
    };
    let Some(channel) = found else {
        hit(&limits.refused, ip, REFUSED_WINDOW, REFUSED_PER_WINDOW, now);
        return Err(Box::new(error(
            StatusCode::UNAUTHORIZED,
            "invalidToken",
            "The bridge token is missing, wrong or revoked.",
        )));
    };
    // A disabled or deleted account is as good as gone; CardDAV off takes PRM with it.
    let account = jmap.inner.store.account_by_id(channel.account_id).await.map_err(|err| Box::new(store_error(err)))?;
    if !account.is_some_and(|a| a.can_log_in() && a.protocols.carddav) {
        hit(&limits.refused, ip, REFUSED_WINDOW, REFUSED_PER_WINDOW, now);
        return Err(Box::new(error(
            StatusCode::UNAUTHORIZED,
            "invalidToken",
            "The bridge token is missing, wrong or revoked.",
        )));
    }
    if !jmap.inner.store.prm_enabled(channel.account_id).await.map_err(|err| Box::new(store_error(err)))? {
        return Err(Box::new(error(
            StatusCode::FORBIDDEN,
            "prmDisabled",
            "Contacts as PRM are switched off for this account.",
        )));
    }
    if !hit(&limits.requests, channel.id, 60, REQUESTS_PER_MINUTE, now) {
        return Err(Box::new(error(StatusCode::TOO_MANY_REQUESTS, "tooManyRequests", "Too many requests. Slow down.")));
    }
    Ok(channel)
}

async fn config(State(jmap): State<Jmap>, client: Option<Extension<ClientInfo>>, headers: HeaderMap) -> Response {
    let channel = match channel(&jmap, &headers, client).await {
        Ok(channel) => channel,
        Err(response) => return *response,
    };
    match jmap.inner.store.prm_bridge_config(channel).await {
        Ok(config) => Json(config).into_response(),
        Err(err) => store_error(err),
    }
}

/// The JSON body, or the answer to a body that is none.
fn body(bytes: &[u8]) -> Result<Value, Box<Response>> {
    serde_json::from_slice::<Value>(bytes)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| Box::new(error(StatusCode::BAD_REQUEST, "invalidJson", "The body must be a JSON object.")))
}

async fn status(
    State(jmap): State<Jmap>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
    bytes: axum::body::Bytes,
) -> Response {
    let (channel, body) = match (channel(&jmap, &headers, client).await, body(&bytes)) {
        (Ok(channel), Ok(body)) => (channel, body),
        (Err(response), _) | (_, Err(response)) => return *response,
    };
    match jmap.inner.store.prm_bridge_status(channel, body).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => store_error(err),
    }
}

async fn messages(
    State(jmap): State<Jmap>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
    bytes: axum::body::Bytes,
) -> Response {
    let (channel, body) = match (channel(&jmap, &headers, client).await, body(&bytes)) {
        (Ok(channel), Ok(body)) => (channel, body),
        (Err(response), _) | (_, Err(response)) => return *response,
    };
    match jmap.inner.store.prm_bridge_messages(channel, body).await {
        Ok(result) => Json(result.to_json()).into_response(),
        Err(err) => store_error(err),
    }
}

async fn handles(
    State(jmap): State<Jmap>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
    bytes: axum::body::Bytes,
) -> Response {
    let (channel, body) = match (channel(&jmap, &headers, client).await, body(&bytes)) {
        (Ok(channel), Ok(body)) => (channel, body),
        (Err(response), _) | (_, Err(response)) => return *response,
    };
    match jmap.inner.store.prm_bridge_handles(channel, body).await {
        Ok(result) => Json(result).into_response(),
        Err(err) => store_error(err),
    }
}

impl Jmap {
    /// `/api/bridge/v1`: outside the honeypot like MCP, its tokens are never passwords.
    pub fn bridge_router(&self) -> Router {
        Router::new()
            .route("/api/bridge/v1/config", get(config))
            .route("/api/bridge/v1/status", post(status))
            .route("/api/bridge/v1/messages", post(messages))
            .route("/api/bridge/v1/handles", post(handles))
            .layer(DefaultBodyLimit::max(MAX_BODY))
            .with_state(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_count_and_reset() {
        let map = Mutex::new(HashMap::new());
        assert!(hit(&map, 1, 60, 2, 100));
        assert!(hit(&map, 1, 60, 2, 110));
        assert!(!hit(&map, 1, 60, 2, 120));
        assert!(!under_limit(&map, &1, 60, 2, 159));
        assert!(hit(&map, 1, 60, 2, 160), "a new window");
    }
}
