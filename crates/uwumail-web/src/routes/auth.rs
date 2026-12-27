//! Logging in and out, and what the app needs to know on start.

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{Value, json};
use uwumail_jmap::ClientInfo;
use uwumail_store::{Account, CodeCheck, HoneypotWebLogin, Role, SecurityEvent};

use crate::Web;
use crate::error::{ApiError, ApiResult};
use crate::login;
use crate::notices::{Notice, Origin, notify};
use crate::session::{self, SESSION_LIFETIME_SECS, Session};
use crate::webauthn::{self, RelyingParty};

/// Public facts for the login page.
pub async fn info(State(web): State<Web>) -> ApiResult<Json<Value>> {
    let counts = web.store().server_counts().await?;
    let auth = web.external_login().config();
    Ok(Json(json!({
        "hostname": web.settings().hostname,
        "setupRequired": counts.admins == 0,
        "brand": super::branding::brand_json(&web).await,
        // The button for logging in at another provider (docs/login-oidc-ldap.md), when there is one.
        "oidc": auth.oidc.enabled.then(|| json!({ "label": auth.oidc.button_label.trim() })),
    })))
}

pub(crate) async fn session_body(web: &Web, account: &Account, csrf_token: &str, preferences: Value) -> Value {
    json!({
        "account": {
            "id": account.id,
            "login": account.login,
            "name": account.display_name,
            "role": account.role,
        },
        "csrfToken": csrf_token,
        "preferences": preferences,
        // Whether this person has a mailbox in the browser, so the portal knows where to send
        // them after they sign in and whether to offer the button at all.
        "webmail": super::webmail::allowed_for(web, account),
        // What the admin switched on for the whole server; the person's own switches are in
        // `preferences` (docs/jmap-shipments.md, "Switching off").
        "features": {
            "shipments": web.store().shipments_allowed(),
            "shipmentLookup": web.store().shipments_allowed() && !web.smtp().parcels().carriers().is_empty(),
        },
        "server": {
            "hostname": web.settings().hostname,
            "version": env!("CARGO_PKG_VERSION"),
            // What this installation started with: the portal marks only what came later as new.
            "installedVersion": web.store().setting("installed_version").await.ok().flatten().unwrap_or_else(|| "0.0.0".into()),
            "brand": super::branding::brand_json(web).await,
        },
    })
}

pub(crate) fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Who is logged in, or `null`. Also renews the cookie, so an active session never runs out.
///
/// Not being logged in is an ordinary answer here (the app asks on every start), not an error.
pub async fn session(State(web): State<Web>, session: Result<Session, ApiError>) -> ApiResult<Response> {
    let session = match session {
        Ok(session) => session,
        Err(ApiError::NotLoggedIn) => return Ok(no_store(Json(Value::Null).into_response())),
        Err(err) => return Err(err),
    };
    let preferences = web.store().preferences(session.account.id).await?;
    let body = session_body(&web, &session.account, &session.csrf_token, Value::Object(preferences)).await;
    let mut response = Json(body).into_response();
    response.headers_mut().insert(header::SET_COOKIE, session::set_cookie(&session.token, session.client));
    Ok(no_store(response))
}

#[derive(Deserialize)]
pub struct LoginRequest {
    login: String,
    password: String,
}

pub async fn login(
    State(web): State<Web>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
    Json(request): Json<LoginRequest>,
) -> ApiResult<Response> {
    let client = client.map(|Extension(c)| c).unwrap_or_default();
    // Counted from before the check starts, so a burst of tries cannot all slip through at once.
    let Some(_attempt) = web.limiter().begin(client.ip, &request.login) else {
        return Err(ApiError::TooManyAttempts);
    };
    // A service account has no password here at all, but the answer must not say which of the
    // two it was: the same refusal, and the same time spent, as a wrong password.
    // Something that is no address is nobody's login: refused like any other, not explained.
    let unreadable = |err| match err {
        uwumail_store::StoreError::Invalid(_) => Ok(None),
        err => Err(err),
    };
    // A decoy or bait login opens the fake mailbox in the webmail (docs/honeypot.md). Its session
    // exists only in the fake store, so the cookie opens nothing real; not an unknown login either.
    // Someone the directory knows, without an account here yet (docs/login-oidc-ldap.md): asked
    // before the honeypot, so a real person's first login never lands in a decoy.
    if let Some(account) = super::external_login::ldap_account(&web, request.login.trim(), &request.password).await?
        && account.can_use_portal()
    {
        return begin_login(&web, account, client, &headers).await;
    }
    let user_agent = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default();
    match web
        .store()
        .honeypot_web_login(request.login.trim(), &request.password, &client.ip.to_string(), user_agent)
        .await
    {
        Ok(HoneypotWebLogin::NoTrap) => {}
        Ok(HoneypotWebLogin::Refused) => return Err(ApiError::InvalidCredentials),
        Ok(HoneypotWebLogin::Session { account, token, csrf_token }) => {
            tracing::warn!(login = %account.login, ip = %client.ip, "web honeypot login");
            let body = session_body(&web, &account, &csrf_token, json!({})).await;
            let mut response = Json(body).into_response();
            response.headers_mut().insert(header::SET_COOKIE, session::set_cookie(&token, client));
            return Ok(no_store(response));
        }
        Err(uwumail_store::StoreError::Invalid(_)) => {}
        Err(err) => return Err(err.into()),
    }
    let found = web.store().authenticate(request.login.trim(), &request.password).await.or_else(unreadable)?;
    let Some(account) = found.filter(Account::can_use_portal) else {
        // A wrong password counts against the account; a login nobody here could have meant
        // keeps its network out at once, like on the mail ports.
        if web.store().account(request.login.trim()).await.or_else(unreadable)?.is_some() {
            web.limiter().record_failure(client.ip, &request.login);
        } else {
            web.store().unknown_login(client.ip, &request.login, "web").await;
        }
        web.store().stats().count(uwumail_store::Stat::LoginFailedPortal);
        tracing::warn!(login = %request.login, ip = %client.ip, "failed web login");
        return Err(ApiError::InvalidCredentials);
    };
    begin_login(&web, account, client, &headers).await
}

/// The password was right: log in, or ask for the second factor first.
pub(crate) async fn begin_login(
    web: &Web,
    account: Account,
    client: ClientInfo,
    headers: &HeaderMap,
) -> ApiResult<Response> {
    // A network the honeypot caught gets the answer of a wrong password (docs/honeypot.md).
    if web.store().is_honeypot_blocked(&client.ip.to_string()) {
        tracing::warn!(login = %account.login, ip = %client.ip, "login from a honeypot-blocked network");
        return Err(ApiError::InvalidCredentials);
    }
    let security = web.store().security_overview(account.id).await?;
    if !security.second_factor {
        // Failed attempts only reset once the whole login succeeded, so codes cannot be guessed endlessly.
        web.limiter().record_success(client.ip, &account.login);
        return complete_login(web, &account, client, headers, "password").await;
    }
    let token = web.login_state().start(account.id);
    let body = json!({
        "secondFactor": {
            "token": token,
            "totp": security.totp,
            "passkey": security.passkeys > 0,
            "recoveryCodes": security.recovery_codes_left > 0,
        }
    });
    Ok(no_store(Json(body).into_response()))
}

/// Creates the browser session and notes the login. Returns the cookie to set and the CSRF token.
pub(crate) async fn start_session(
    web: &Web,
    account: &Account,
    client: ClientInfo,
    headers: &HeaderMap,
    method: &str,
) -> ApiResult<(HeaderValue, String)> {
    // Every way in ends here: passkeys and other providers too (docs/honeypot.md).
    if web.store().is_honeypot_blocked(&client.ip.to_string()) {
        tracing::warn!(login = %account.login, ip = %client.ip, "login from a honeypot-blocked network");
        return Err(ApiError::InvalidCredentials);
    }
    let user_agent = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let created =
        web.store().create_web_session(account.id, SESSION_LIFETIME_SECS, &client.ip.to_string(), user_agent).await?;
    tracing::info!(login = %account.login, ip = %client.ip, admin = account.role == Role::Admin, method, "web login");
    let event = SecurityEvent {
        kind: "login".into(),
        actor: String::new(),
        ip: client.ip.to_string(),
        details: json!({ "method": method }),
    };
    if let Err(err) = web.store().record_security_event(account.id, event).await {
        tracing::error!(%err, "writing the security activity failed");
    }
    Ok((session::set_cookie(&created.token, client), created.csrf_token))
}

/// Creates the browser session. `method` is how the login was confirmed, for the activity list.
pub(crate) async fn complete_login(
    web: &Web,
    account: &Account,
    client: ClientInfo,
    headers: &HeaderMap,
    method: &str,
) -> ApiResult<Response> {
    let (cookie, csrf_token) = start_session(web, account, client, headers, method).await?;
    let preferences = web.store().preferences(account.id).await?;
    let body = session_body(web, account, &csrf_token, Value::Object(preferences)).await;
    let mut response = Json(body).into_response();
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    Ok(no_store(response))
}

#[derive(Deserialize)]
pub struct SecondFactorCode {
    token: String,
    code: String,
}

#[derive(Deserialize)]
pub struct PendingToken {
    token: String,
}

/// What `navigator.credentials.get()` needs to log in with a passkey.
pub async fn passkey_options(State(web): State<Web>, Json(request): Json<PendingToken>) -> ApiResult<Json<Value>> {
    let expired = || ApiError::Rule("loginExpired", "start the login again".into());
    let pending = web.login_state().get(&request.token).ok_or_else(expired)?;
    let passkeys = web.store().passkeys(pending.account_id).await?;
    let challenge = crate::login::random_bytes().to_vec();
    if passkeys.is_empty() || !web.login_state().set_challenge(&request.token, challenge.clone()) {
        return Err(expired());
    }
    Ok(Json(json!({
        "challenge": webauthn::encode(&challenge),
        "rpId": web.settings().hostname,
        "timeout": 120_000,
        "userVerification": "preferred",
        "allowCredentials": passkeys.iter().map(|passkey| json!({
            "type": "public-key",
            "id": webauthn::encode(&passkey.credential_id),
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Assertion {
    id: String,
    client_data_json: String,
    authenticator_data: String,
    signature: String,
}

#[derive(Deserialize)]
pub struct PasskeyLogin {
    token: String,
    credential: Assertion,
}

pub async fn passkey_login(
    State(web): State<Web>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
    Json(request): Json<PasskeyLogin>,
) -> ApiResult<Response> {
    let client = client.map(|Extension(c)| c).unwrap_or_default();
    if web.limiter().is_blocked(client.ip) {
        return Err(ApiError::TooManyAttempts);
    }
    let expired = || ApiError::Rule("loginExpired", "start the login again".into());
    let pending = web.login_state().get(&request.token).ok_or_else(expired)?;
    let challenge = pending.challenge.clone().ok_or_else(expired)?;
    let account =
        web.store().account_by_id(pending.account_id).await?.filter(Account::can_use_portal).ok_or_else(expired)?;
    let attempt = take_attempt(&web, &request.token)?;

    // A store error is not a wrong try: the try goes back, as for codes.
    let found = match webauthn::decode(&request.credential.id) {
        Ok(credential_id) => match web.store().passkey_by_credential(&credential_id).await {
            Ok(found) => Ok(found),
            Err(err) => {
                web.login_state().give_back(&request.token, account.id, attempt);
                return Err(err.into());
            }
        },
        Err(detail) => Err(detail),
    };
    let checked = async {
        let passkey = found?
            .filter(|passkey| passkey.account_id == account.id)
            .ok_or("this passkey does not belong to the account")?;
        let rp = RelyingParty::for_hostname(&web.settings().hostname);
        let count = webauthn::verify_assertion(
            &rp,
            &challenge,
            &passkey.public_key,
            u32::try_from(passkey.sign_count).unwrap_or(0),
            &webauthn::decode(&request.credential.client_data_json)?,
            &webauthn::decode(&request.credential.authenticator_data)?,
            &webauthn::decode(&request.credential.signature)?,
        )?;
        Ok::<_, String>((passkey, count))
    }
    .await;
    let (passkey, count) = match checked {
        Ok(ok) => ok,
        Err(detail) => {
            second_factor_failed(&web, &account, client, &request.token, attempt).await;
            tracing::warn!(login = %account.login, ip = %client.ip, %detail, "passkey login refused");
            return Err(ApiError::Rule("passkeyInvalid", detail));
        }
    };
    web.login_state().finish(&request.token).ok_or_else(expired)?;
    web.store().touch_passkey(passkey.id, i64::from(count)).await?;
    web.login_state().second_factor_passed(account.id);
    web.limiter().record_success(client.ip, &account.login);
    // After a login at another provider the activity list says so, whatever the second factor was.
    let method = if pending.via == "oidc" { "oidc" } else { "passkey" };
    complete_login(&web, &account, client, &headers, method).await
}

/// Takes one try at the second factor before it is checked, or refuses: a used-up pending login
/// has to start over and a locked account waits (security audit 2026-11 M-03).
fn take_attempt(web: &Web, token: &str) -> ApiResult<login::Attempt> {
    web.login_state().attempt(token).map_err(|refused| match refused {
        login::Refused::Expired => ApiError::Rule("loginExpired", "start the login again".into()),
        login::Refused::Locked => ApiError::TooManyAttempts,
    })
}

/// A wrong second factor counts for the network, the pending login and the account. When it is the
/// one that locks the account, its owner hears of it: whoever tries knows the password.
async fn second_factor_failed(web: &Web, account: &Account, client: ClientInfo, token: &str, attempt: login::Attempt) {
    web.limiter().record_failure(client.ip, &account.login);
    if web.login_state().wrong(token, attempt) {
        tracing::warn!(login = %account.login, ip = %client.ip, "too many wrong second factors, locked for a while");
        let ip = client.ip.to_string();
        notify(web, account, Notice::SecondFactorLocked, Origin { actor: "", ip: &ip }).await;
    }
}

pub async fn second_factor(
    State(web): State<Web>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
    Json(request): Json<SecondFactorCode>,
) -> ApiResult<Response> {
    let client = client.map(|Extension(c)| c).unwrap_or_default();
    if web.limiter().is_blocked(client.ip) {
        return Err(ApiError::TooManyAttempts);
    }
    let expired = || ApiError::Rule("loginExpired", "start the login again".into());
    let pending = web.login_state().get(&request.token).ok_or_else(expired)?;
    let account =
        web.store().account_by_id(pending.account_id).await?.filter(Account::can_use_portal).ok_or_else(expired)?;
    let attempt = take_attempt(&web, &request.token)?;
    let check = match web.store().check_second_factor_code(account.id, &request.code).await {
        Ok(check) => check,
        Err(err) => {
            web.login_state().give_back(&request.token, account.id, attempt);
            return Err(err.into());
        }
    };
    if check == CodeCheck::Invalid {
        second_factor_failed(&web, &account, client, &request.token, attempt).await;
        tracing::warn!(login = %account.login, ip = %client.ip, "wrong second factor code");
        return Err(ApiError::Rule("codeInvalid", "the code is wrong or was used before".into()));
    }
    web.login_state().finish(&request.token).ok_or_else(expired)?;
    web.login_state().second_factor_passed(account.id);
    web.limiter().record_success(client.ip, &account.login);
    let method = match check {
        CodeCheck::RecoveryCode { left } => {
            let ip = client.ip.to_string();
            notify(&web, &account, Notice::RecoveryCodeUsed { left }, Origin { actor: "", ip: &ip }).await;
            "recoveryCode"
        }
        _ => "totp",
    };
    let method = if pending.via == "oidc" { "oidc" } else { method };
    complete_login(&web, &account, client, &headers, method).await
}

/// Logs out. Works without a valid session too, so a stale cookie can always be cleared.
pub async fn logout(State(web): State<Web>, parts: Parts) -> ApiResult<Response> {
    let mut parts = parts;
    let client = session::client(&parts);
    if let Some(token) = session::token(&parts.headers, client.https) {
        // Only a request from the app itself may end a valid session.
        match Session::from_request_parts(&mut parts, &web).await {
            Ok(_) | Err(ApiError::NotLoggedIn) => web.store().delete_web_session(&token).await?,
            Err(err) => return Err(err),
        }
    }
    Ok(signed_out(client))
}

/// What the browser has kept for a login once it ends: the webmail's local settings, trusted senders,
/// draft and push registration (local storage, IndexedDB, the service worker), and attachments and
/// images from the HTTP cache, which are cached privately for up to a year and would otherwise be
/// there for the next person at a shared computer. The portal only loses its language and theme,
/// which come back from the server at the next login.
const CLEAR_SITE_DATA: HeaderValue = HeaderValue::from_static("\"cache\", \"storage\"");

/// The answer that ends a login in this browser: the cookie goes, and everything kept with it.
pub(crate) fn signed_out(client: ClientInfo) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    headers.insert(header::SET_COOKIE, session::clear_cookie(client));
    headers.insert(header::HeaderName::from_static("clear-site-data"), CLEAR_SITE_DATA);
    response
}
