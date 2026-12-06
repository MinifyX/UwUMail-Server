//! The honeypot for admins (docs/honeypot.md): decoys, bait credentials, the log and the networks
//! kept away from real accounts.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::audit;
use crate::Web;
use crate::error::ApiResult;
use crate::session::Admin;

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
    Ok(Json(json!({
        "decoys": store.honeypot_decoys().await?,
        "baits": store.honeypot_baits().await?,
        "suggestions": store.honeypot_suggestions().await?,
        "events": store.honeypot_events(nonempty(filter.ip), nonempty(filter.login), EVENTS_SHOWN).await?,
        "blocks": store.honeypot_blocks().await?,
        "trapCatches": store.trap_catches().await?,
        "trapBlocks": store.trap_blocks(crate::health::unix_now()).await?,
        "languages": uwumail_store::HONEYPOT_LANGUAGES,
    })))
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
