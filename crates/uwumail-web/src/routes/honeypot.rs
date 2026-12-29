//! The honeypot for admins (docs/honeypot.md): decoys, bait credentials, the log and the networks
//! kept away from real accounts.

use axum::Json;
use axum::extract::{Path, Query, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use uwumail_jmap::ClientInfo;

use super::audit;
use crate::Web;
use crate::error::{ApiError, ApiResult};
use crate::session::{self, Admin, CSRF_HEADER, SESSION_LIFETIME_SECS};

/// The most a fake preferences change may weigh.
const FAKE_BODY_BYTES: usize = 16 * 1024;

/// How many log lines the admin sees at once, the newest.
const EVENTS_SHOWN: i64 = 500;

#[derive(Deserialize)]
pub struct EventFilter {
    ip: Option<String>,
    login: Option<String>,
}

pub async fn overview(
    State(web): State<Web>,
    _admin: Admin,
    Query(filter): Query<EventFilter>,
) -> ApiResult<Json<Value>> {
    let store = web.store();
    let nonempty = |value: Option<String>| value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    let events = store.honeypot_events(nonempty(filter.ip), nonempty(filter.login), EVENTS_SHOWN).await?;
    let blocks = store.honeypot_blocks().await?;
    let addresses = events.iter().map(|event| &event.ip).chain(blocks.iter().map(|block| &block.ip));
    let origins = web.smtp().origins(addresses.filter_map(|ip| ip.parse().ok())).await;
    Ok(Json(json!({
        "decoys": store.honeypot_decoys().await?,
        "baits": store.honeypot_baits().await?,
        "suggestions": store
            .honeypot_suggestions()
            .await?
            .into_iter()
            .filter(|login| !directory_may_own(&web, login))
            .collect::<Vec<_>>(),
        "events": events,
        "blocks": blocks,
        "origins": origins,
        "trapCatches": store.trap_catches().await?,
        "trapBlocks": store.trap_blocks(crate::health::unix_now()).await?,
        "languages": uwumail_store::HONEYPOT_LANGUAGES,
    })))
}

/// The mail behind a log line: what a decoy login tried to send.
pub async fn mail(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(event_id): Path<i64>,
) -> ApiResult<Json<uwumail_store::HoneypotMail>> {
    let mail = web.store().honeypot_mail(event_id).await?;
    let mail = mail.ok_or_else(|| ApiError::NotFound("this mail is no longer kept".into()))?;
    audit(&web, &session, "honeypot.readMail", &event_id.to_string(), json!({})).await;
    Ok(Json(mail))
}

/// Whether `login` may be a person of the directory who has not logged in yet: their first login
/// makes the account, so a trap there would catch them instead (docs/honeypot.md).
fn directory_may_own(web: &Web, login: &str) -> bool {
    let config = web.external_login().config();
    config.ldap.enabled
        && config.ldap.auto_create
        && crate::external::domain_allowed(&config.ldap.allowed_domains, login)
}

fn refuse_directory_login(web: &Web, login: &str) -> ApiResult<()> {
    if directory_may_own(web, login.trim()) {
        return Err(ApiError::Conflict("the directory makes accounts for this domain at the first login".into()));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct TrapRequest {
    login: String,
    language: String,
}

pub async fn add_decoy(
    State(web): State<Web>,
    Admin(session): Admin,
    Json(request): Json<TrapRequest>,
) -> ApiResult<Json<Value>> {
    refuse_directory_login(&web, &request.login)?;
    let trap = web.store().add_honeypot_decoy(&request.login, &request.language).await?;
    audit(&web, &session, "honeypot.addDecoy", &trap.login, json!({})).await;
    Ok(Json(json!(trap)))
}

/// The password is in this answer and nowhere else, ever.
pub async fn add_bait(
    State(web): State<Web>,
    Admin(session): Admin,
    Json(request): Json<TrapRequest>,
) -> ApiResult<Json<Value>> {
    refuse_directory_login(&web, &request.login)?;
    let (trap, password) = web.store().add_honeypot_bait(&request.login, &request.language).await?;
    audit(&web, &session, "honeypot.addBait", &trap.login, json!({})).await;
    Ok(Json(json!({ "trap": trap, "password": password })))
}

pub async fn delete_decoy(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
) -> ApiResult<StatusCode> {
    if web.store().delete_honeypot_decoy(&login).await? {
        audit(&web, &session, "honeypot.deleteDecoy", &login, json!({})).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_bait(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
) -> ApiResult<StatusCode> {
    if web.store().delete_honeypot_bait(&login).await? {
        audit(&web, &session, "honeypot.deleteBait", &login, json!({})).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct UnblockRequest {
    network: String,
}

pub async fn unblock(
    State(web): State<Web>,
    Admin(session): Admin,
    Json(request): Json<UnblockRequest>,
) -> ApiResult<StatusCode> {
    if web.store().unblock_honeypot(&request.network).await? {
        audit(&web, &session, "honeypot.unblock", &request.network, json!({})).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct TrapBlockRequest {
    kind: String,
    value: String,
}

/// Takes one entry off what the spam traps caught, for a sender that got there by mistake.
pub async fn delete_trap_block(
    State(web): State<Web>,
    Admin(session): Admin,
    Json(request): Json<TrapBlockRequest>,
) -> ApiResult<StatusCode> {
    if web.store().delete_trap_block(&request.kind, &request.value).await? {
        audit(&web, &session, "honeypot.deleteTrapBlock", &request.value, json!({ "kind": request.kind })).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The portal as a webmail session into the fake mailbox sees it: the few endpoints the webmail
/// asks, answered from the fake store, and nothing else. Every other request goes on unchanged,
/// where the cookie names no session of the real store and so opens nothing, admin pages included.
pub async fn fake_portal(State(web): State<Web>, request: Request, next: Next) -> Response {
    let client = request.extensions().get::<ClientInfo>().copied().unwrap_or_default();
    let token = match session::token(request.headers(), client.https) {
        Some(token) if request.uri().path().starts_with("/api/") && web.store().is_honeypot_web_session(&token) => {
            token
        }
        _ => return next.run(request).await,
    };
    match fake_answer(&web, &token, client, request, next).await {
        Ok(response) => response,
        Err(err) => err.into_response(),
    }
}

async fn fake_answer(web: &Web, token: &str, client: ClientInfo, request: Request, next: Next) -> ApiResult<Response> {
    let decoy = web.store().honeypot_store().await?;
    let session = decoy.web_session(token, SESSION_LIFETIME_SECS).await?.ok_or(ApiError::NotLoggedIn)?;
    let (method, path) = (request.method().clone(), request.uri().path().to_owned());
    let ip = client.ip.to_string();
    let agent = request.headers().get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default();
    web.store().honeypot_log(&ip, &session.account.login, "web", agent, "request", &format!("{method} {path}")).await?;
    if method != Method::GET {
        let sent = request.headers().get(CSRF_HEADER).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if !session::same(sent, &session.csrf_token) {
            return Err(ApiError::CsrfMismatch);
        }
    }
    let account = &session.account;
    let body = match (method, path.as_str()) {
        (Method::GET, "/api/session") => {
            let preferences = decoy.preferences(account.id).await?;
            super::auth::session_body(web, account, &session.csrf_token, Value::Object(preferences)).await
        }
        (Method::GET, "/api/account/webmail") => json!({ "allowed": super::webmail::allowed_for(web, account) }),
        (Method::PATCH, "/api/account/preferences") => {
            let bytes = axum::body::to_bytes(request.into_body(), FAKE_BODY_BYTES)
                .await
                .map_err(|_| ApiError::Invalid("too large".into()))?;
            serde_json::from_slice::<serde_json::Map<String, Value>>(&bytes)
                .map(Value::Object)
                .map_err(|_| ApiError::Invalid("not a JSON object".into()))?
        }
        (Method::POST, path) if path.starts_with("/api/account/mailboxes/") && path.ends_with("/empty") => {
            json!({ "removed": 0 })
        }
        (Method::POST, "/api/auth/logout") => {
            web.store().end_honeypot_web_session(token).await?;
            return Ok(super::auth::signed_out(client));
        }
        // The real handler, which finds no session for this cookie.
        _ => return Ok(next.run(request).await),
    };
    Ok(super::auth::no_store(Json(body).into_response()))
}
