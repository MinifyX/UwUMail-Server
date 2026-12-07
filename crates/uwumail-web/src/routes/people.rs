//! People: list, invite, change, lock out, trash and restore, addresses.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use uwumail_store::{
    AccountMaskedPolicy, AccountUpdate, NewAccount, NewAppPassword, PasswordLinkPurpose, Person, Role,
    TRASH_RETENTION_SECS, scopes_for,
};

use super::{audit, check_password};
use crate::Web;
use crate::error::{ApiError, ApiResult};
use crate::notices::{Notice, Origin, notify};
use crate::session::Admin;

/// Invitation and reset links work this long.
pub const PASSWORD_LINK_LIFETIME_SECS: i64 = 7 * 24 * 3600;

pub fn person_json(person: &Person) -> Value {
    let account = &person.account;
    let status = if account.deleted_at.is_some() {
        "deleted"
    } else if account.disabled {
        "disabled"
    // A service has no portal password on purpose, so it is not waiting for an invitation.
    } else if !person.has_password && !account.is_service() {
        "invited"
    } else {
        "active"
    };
    json!({
        "login": account.login,
        "name": account.display_name,
        "role": account.role,
        "status": status,
        "quotaBytes": account.quota_bytes,
        "usedBytes": account.used_bytes,
        "createdAt": account.created_at,
        "deletedAt": account.deleted_at,
        "purgeAt": account.deleted_at.map(|at| at + TRASH_RETENTION_SECS),
        "addresses": person.addresses,
        "protocols": account.protocols,
        "redirectTo": account.redirect_to,
        // The webmail is its own switch, not a sixth protocol: see migration 0028.
        "webmail": account.webmail,
        "internalOnly": account.internal_only,
        // A service with neither IMAP nor JMAP has no mailbox at all.
        "hasMailbox": account.has_mailbox(),
        // A mailbox several people use: a service with members.
        "sharedMailbox": account.shared_mailbox,
    })
}

async fn load(web: &Web, login: &str) -> ApiResult<Person> {
    web.store().person(login).await?.ok_or_else(|| ApiError::NotFound(format!("person {login}")))
}

fn link_json(token: &str, expires_at: i64) -> Value {
    json!({ "path": format!("/password/{token}"), "expiresAt": expires_at })
}

pub async fn list(State(web): State<Web>, _admin: Admin) -> ApiResult<Json<Value>> {
    let people = web.store().people().await?;
    let pictures = web.store().account_picture_hashes().await?;
    let list = people.iter().map(|person| {
        let mut value = person_json(person);
        let url = super::pictures::admin_picture_url(&person.account, pictures.get(&person.account.id));
        value["picture"] = json!(url);
        value
    });
    Ok(Json(Value::Array(list.collect())))
}

pub async fn detail(State(web): State<Web>, _admin: Admin, Path(login): Path<String>) -> ApiResult<Json<Value>> {
    let person = load(&web, &login).await?;
    let security = web.store().security_overview(person.account.id).await?;
    let app_passwords = web.store().app_passwords(person.account.id).await?.len();
    let forwarding = web.store().forwarding(person.account.id).await?;
    let mut value = person_json(&person);
    let profile = web.store().profile_settings(person.account.id).await?;
    let picture = profile.picture.map(|meta| (meta.hash, profile.visibility.as_str().to_owned()));
    value["picture"] = json!(super::pictures::admin_picture_url(&person.account, picture.as_ref()));
    value["security"] = json!({
        "secondFactor": security.second_factor,
        "totp": security.totp,
        "passkeys": security.passkeys,
        "appPasswords": app_passwords,
        "appPasswordsRequired": security.app_passwords_required(),
    });
    if person.account.shared_mailbox {
        value["members"] = json!(web.store().shared_mailbox_members(person.account.id).await?);
    }
    if person.account.is_service() {
        // A service (a shared mailbox too) cannot open its own security page, so the admin sees
        // the list here.
        value["appPasswordList"] = json!(web.store().app_passwords(person.account.id).await?);
    }
    // Apps signed in with OAuth, which the admin can sign out, and where the password is checked.
    value["oauthGrants"] = json!(web.store().oauth_grants(person.account.id).await?);
    value["authSource"] = json!(web.store().auth_source(person.account.id).await?);
    value["aliasLimit"] = json!(web.store().own_addresses(person.account.id).await?.limit);
    value["sendAsDomains"] = json!(web.store().send_as_domains(person.account.id).await?);
    value["maskedPolicy"] = masked_policy_json(&web, &person.account).await?;
    value["forwarding"] = json!({
        "externalBlocked": forwarding.external_blocked,
        "targets": forwarding.targets.len(),
        "external": forwarding.targets.iter().filter(|target| !target.local).count(),
    });
    Ok(Json(value))
}

/// Where someone may make masked addresses: what an admin set for them (`custom`, `null` parts go
/// by the domain), what their domain says, and what holds in the end.
async fn masked_policy_json(web: &Web, account: &uwumail_store::Account) -> ApiResult<Value> {
    let own = account.login.rsplit_once('@').map(|(_, domain)| domain).unwrap_or_default();
    let domain = match web.store().domain_kind(own).await {
        Ok(uwumail_store::DomainKind::Mail) => json!(web.store().domain_masked_policy(own).await?),
        _ => Value::Null,
    };
    Ok(json!({
        "custom": web.store().account_masked_policy(account.id).await?,
        "domain": domain,
        "effective": web.store().effective_masked_policy(account.id).await?,
        "choices": super::domains::masked_domain_names(web).await?,
    }))
}

/// Sets where one account may make masked addresses, part by part; `null` goes by its domain.
pub async fn set_masked_policy(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
    Json(policy): Json<AccountMaskedPolicy>,
) -> ApiResult<Json<Value>> {
    let person = load(&web, &login).await?;
    let policy =
        AccountMaskedPolicy { default_domain: policy.default_domain.filter(|name| !name.trim().is_empty()), ..policy };
    let saved = web.store().set_account_masked_policy(person.account.id, policy).await?;
    audit(&web, &session, "account.maskedPolicy", &person.account.login, json!(saved)).await;
    Ok(Json(masked_policy_json(&web, &person.account).await?))
}

/// For someone who lost their phone and their recovery codes: they log in with the password again.
pub async fn reset_second_factors(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
) -> ApiResult<StatusCode> {
    let person = load(&web, &login).await?;
    if !web.store().security_overview(person.account.id).await?.second_factor {
        return Err(ApiError::Rule("noSecondFactor", format!("{} has no second factor", person.account.login)));
    }
    web.store().reset_second_factors(person.account.id).await?;
    audit(&web, &session, "account.secondFactorsReset", &person.account.login, json!({})).await;
    let ip = session.client.ip.to_string();
    notify(&web, &person.account, Notice::SecondFactorsReset, Origin { actor: &session.account.login, ip: &ip }).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewPerson {
    address: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    admin: bool,
    /// A mailbox for a program: no portal login, app passwords only.
    #[serde(default)]
    service: bool,
    #[serde(default)]
    quota_bytes: i64,
    /// Without a password the person gets an invitation link. A service never has one.
    password: Option<String>,
    /// For a service: hand out an app password right away, shown once.
    #[serde(default)]
    make_password: bool,
}

pub async fn create(
    State(web): State<Web>,
    Admin(session): Admin,
    Json(new): Json<NewPerson>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if let Some(password) = &new.password {
        check_password(password, &new.address)?;
    }
    // Nobody signs in as a service, so it gets neither a password nor an invitation.
    let invite = new.password.is_none() && !new.service;
    // Service wins over admin, as in `update`: the password and invitation above follow `service`.
    let role = match (new.admin, new.service) {
        (_, true) => Role::Service,
        (true, _) => Role::Admin,
        _ => Role::User,
    };
    let account = web
        .store()
        .create_account(NewAccount {
            address: new.address.trim().to_owned(),
            display_name: new.name,
            password: new.password.filter(|_| !new.service),
            role,
            quota_bytes: new.quota_bytes,
            protocols: None,
        })
        .await?;
    let link = if invite {
        let (token, expires_at) = web
            .store()
            .create_password_link(
                &account.login,
                PasswordLinkPurpose::Invite,
                Some(session.account.id),
                PASSWORD_LINK_LIFETIME_SECS,
            )
            .await?;
        Some(link_json(&token, expires_at))
    } else {
        None
    };
    audit(
        &web,
        &session,
        "account.create",
        &account.login,
        json!({ "role": account.role, "quotaBytes": account.quota_bytes, "invited": invite }),
    )
    .await;
    // A service has no way in until it gets one, so it may start with an app password.
    let app_password = if new.service && new.make_password {
        let created = web
            .store()
            .create_app_password(
                account.id,
                NewAppPassword {
                    name: FIRST_APP_PASSWORD.into(),
                    scopes: scopes_for(account.protocols),
                    expires_at: None,
                },
            )
            .await?;
        audit(
            &web,
            &session,
            "account.appPasswordCreated",
            &account.login,
            json!({ "name": created.app_password.name }),
        )
        .await;
        Some(json!({ "appPassword": created.app_password, "secret": created.secret }))
    } else {
        None
    };
    let person = load(&web, &account.login).await?;
    Ok((StatusCode::CREATED, Json(json!({ "person": person_json(&person), "link": link, "access": app_password }))))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonChanges {
    name: Option<String>,
    admin: Option<bool>,
    /// Turns a person into a service, or a service back into a person.
    service: Option<bool>,
    quota_bytes: Option<i64>,
    disabled: Option<bool>,
    protocols: Option<uwumail_store::Protocols>,
    /// Where mail goes while this account has no mailbox; an address of this server, or empty.
    redirect_to: Option<String>,
    /// Whether this person may open their mailbox in the browser.
    webmail: Option<bool>,
    /// May only send to addresses on this server (docs/jmap-sending.md).
    internal_only: Option<bool>,
    /// Takes AI assistants over MCP away from this account (docs/mcp.md).
    mcp_blocked: Option<bool>,
}

pub async fn update(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
    Json(changes): Json<PersonChanges>,
) -> ApiResult<Json<Value>> {
    if changes.disabled == Some(true) && login.eq_ignore_ascii_case(&session.account.login) {
        return Err(ApiError::Rule("notYourself", "you cannot lock yourself out".into()));
    }
    let before = load(&web, &login).await?;
    let account = web
        .store()
        .update_account(
            &login,
            AccountUpdate {
                display_name: changes.name.clone(),
                // Service wins over admin: a mailbox for a program manages nothing. Turning the
                // service switch off only ever brings a service back, never takes an admin down.
                role: match (changes.service, changes.admin) {
                    (Some(true), _) => Some(Role::Service),
                    (Some(false), _) if before.account.is_service() => Some(Role::User),
                    (_, Some(true)) => Some(Role::Admin),
                    (_, Some(false)) => Some(Role::User),
                    _ => None,
                },
                quota_bytes: changes.quota_bytes,
                disabled: changes.disabled,
                protocols: changes.protocols,
                redirect_to: changes.redirect_to.clone(),
                webmail: changes.webmail,
                internal_only: changes.internal_only,
            },
        )
        .await?;
    if let Some(blocked) = changes.mcp_blocked {
        super::mcp::set_admin_blocked(&web, &account, blocked).await?;
    }
    let mut details = serde_json::Map::new();
    if let Some(blocked) = changes.mcp_blocked {
        details.insert("mcpBlocked".into(), blocked.into());
    }
    if let Some(name) = changes.name {
        details.insert("name".into(), name.into());
    }
    if let Some(admin) = changes.admin {
        details.insert("admin".into(), admin.into());
    }
    if let Some(service) = changes.service {
        details.insert("service".into(), service.into());
    }
    if let Some(protocols) = changes.protocols {
        details.insert("protocols".into(), serde_json::to_value(protocols).unwrap_or_default());
    }
    if let Some(redirect) = changes.redirect_to {
        details.insert("redirectTo".into(), redirect.into());
    }
    if let Some(webmail) = changes.webmail {
        details.insert("webmail".into(), webmail.into());
    }
    if let Some(internal_only) = changes.internal_only {
        details.insert("internalOnly".into(), internal_only.into());
    }
    if let Some(quota) = changes.quota_bytes {
        details.insert("quotaBytes".into(), quota.into());
    }
    if let Some(disabled) = changes.disabled {
        details.insert("disabled".into(), disabled.into());
    }
    audit(&web, &session, "account.update", &account.login, Value::Object(details)).await;
    Ok(Json(person_json(&load(&web, &account.login).await?)))
}

pub async fn trash(State(web): State<Web>, Admin(session): Admin, Path(login): Path<String>) -> ApiResult<Json<Value>> {
    if login.eq_ignore_ascii_case(&session.account.login) {
        return Err(ApiError::Rule("notYourself", "you cannot delete your own account".into()));
    }
    let account = web.store().trash_account(&login).await?;
    audit(&web, &session, "account.trash", &account.login, json!({})).await;
    Ok(Json(person_json(&load(&web, &account.login).await?)))
}

pub async fn restore(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
) -> ApiResult<Json<Value>> {
    let account = web.store().restore_account(&login).await?;
    audit(&web, &session, "account.restore", &account.login, json!({})).await;
    Ok(Json(person_json(&load(&web, &account.login).await?)))
}

#[derive(Deserialize)]
pub struct Confirmation {
    confirm: String,
}

/// Deletes a person and all their mail right away. The address must be typed in as confirmation.
pub async fn purge(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
    Json(confirmation): Json<Confirmation>,
) -> ApiResult<StatusCode> {
    let person = load(&web, &login).await?;
    if !confirmation.confirm.trim().eq_ignore_ascii_case(&person.account.login) {
        return Err(ApiError::Rule("confirmationMismatch", "type the address to confirm".into()));
    }
    if person.account.login == session.account.login {
        return Err(ApiError::Rule("notYourself", "you cannot delete your own account".into()));
    }
    // Going through the trash first applies its rules, such as keeping the last admin.
    web.store().trash_account(&person.account.login).await?;
    web.store().delete_account(&person.account.login).await?;
    audit(&web, &session, "account.purge", &person.account.login, json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

/// A password here means nothing for someone whose password the LDAP directory checks.
async fn in_directory(web: &Web, account: &uwumail_store::Account) -> ApiResult<()> {
    if web.store().auth_source(account.id).await? == "ldap" {
        return Err(ApiError::Rule("passwordInDirectory", "this password is changed at the directory".into()));
    }
    Ok(())
}

pub async fn password_link(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
) -> ApiResult<Json<Value>> {
    let person = load(&web, &login).await?;
    in_directory(&web, &person.account).await?;
    let purpose = if person.has_password { PasswordLinkPurpose::Reset } else { PasswordLinkPurpose::Invite };
    let (token, expires_at) = web
        .store()
        .create_password_link(&person.account.login, purpose, Some(session.account.id), PASSWORD_LINK_LIFETIME_SECS)
        .await?;
    audit(&web, &session, "account.passwordLink", &person.account.login, json!({ "purpose": purpose })).await;
    Ok(Json(link_json(&token, expires_at)))
}

#[derive(Deserialize)]
pub struct NewPassword {
    password: String,
}

/// Pro mode: an admin sets a password directly. The person is logged out everywhere.
pub async fn set_password(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
    Json(new): Json<NewPassword>,
) -> ApiResult<StatusCode> {
    let person = load(&web, &login).await?;
    if person.account.shared_mailbox {
        return Err(ApiError::Rule("sharedMailbox", "a shared mailbox has app passwords, never a password".into()));
    }
    in_directory(&web, &person.account).await?;
    check_password(&new.password, &person.account.login)?;
    web.store().set_password(&person.account.login, &new.password).await?;
    web.store().delete_web_sessions(person.account.id).await?;
    audit(&web, &session, "account.passwordSet", &person.account.login, json!({})).await;
    let ip = session.client.ip.to_string();
    notify(&web, &person.account, Notice::PasswordSetByAdmin, Origin { actor: &session.account.login, ip: &ip }).await;
    Ok(StatusCode::NO_CONTENT)
}

/// The name a service's first app password gets. Stored, so it stays English like the mailboxes.
const FIRST_APP_PASSWORD: &str = "Access";

/// An admin may only do this for a service: a person manages their own app passwords, and nobody
/// should be able to quietly mint a key to someone else's mailbox.
fn service_only(person: &Person) -> ApiResult<()> {
    if person.account.is_service() {
        Ok(())
    } else {
        Err(ApiError::Rule("notAService", "only a service has its app passwords managed here".into()))
    }
}

#[derive(Deserialize)]
pub struct NewServicePassword {
    #[serde(default)]
    name: String,
}

pub async fn create_app_password(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
    Json(new): Json<NewServicePassword>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let person = load(&web, &login).await?;
    service_only(&person)?;
    let name = if new.name.trim().is_empty() { FIRST_APP_PASSWORD.to_owned() } else { new.name.trim().to_owned() };
    let created = web
        .store()
        .create_app_password(
            person.account.id,
            NewAppPassword { name, scopes: scopes_for(person.account.protocols), expires_at: None },
        )
        .await?;
    audit(
        &web,
        &session,
        "account.appPasswordCreated",
        &person.account.login,
        json!({ "name": created.app_password.name }),
    )
    .await;
    Ok((StatusCode::CREATED, Json(json!({ "appPassword": created.app_password, "secret": created.secret }))))
}

pub async fn revoke_app_password(
    State(web): State<Web>,
    Admin(session): Admin,
    Path((login, id)): Path<(String, i64)>,
) -> ApiResult<StatusCode> {
    let person = load(&web, &login).await?;
    service_only(&person)?;
    let revoked = web.store().revoke_app_password(person.account.id, id).await?;
    audit(&web, &session, "account.appPasswordRevoked", &person.account.login, json!({ "name": revoked.name })).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct NewAlias {
    address: String,
}

#[derive(Deserialize)]
pub struct SendAsDomains {
    domains: Vec<String>,
}

/// The domains someone may send as with any address, e.g. for a shared office.
pub async fn set_send_as_domains(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
    Json(body): Json<SendAsDomains>,
) -> ApiResult<Json<Value>> {
    let person = load(&web, &login).await?;
    let domains = web.store().set_send_as_domains(person.account.id, body.domains).await?;
    audit(&web, &session, "account.sendAsDomains", &person.account.login, json!({ "domains": domains })).await;
    Ok(Json(json!({ "domains": domains })))
}

pub async fn add_alias(
    State(web): State<Web>,
    Admin(session): Admin,
    Path(login): Path<String>,
    Json(alias): Json<NewAlias>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let person = load(&web, &login).await?;
    if person.account.deleted_at.is_some() {
        return Err(ApiError::Invalid(format!("{login} is in the trash")));
    }
    web.store().add_alias(alias.address.trim(), &person.account.login).await?;
    audit(&web, &session, "alias.add", alias.address.trim(), json!({ "account": person.account.login })).await;
    Ok((StatusCode::CREATED, Json(person_json(&load(&web, &login).await?))))
}

pub async fn remove_alias(
    State(web): State<Web>,
    Admin(session): Admin,
    Path((login, address)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let person = load(&web, &login).await?;
    let normalized = uwumail_store::normalize_address(&address)?;
    let address = format!("{}@{}", normalized.0, normalized.1);
    if !person.addresses.iter().any(|a| a.address == address && a.kind == "alias") {
        return Err(ApiError::NotFound(format!("alias {address} of {login}")));
    }
    web.store().remove_alias(&address).await?;
    audit(&web, &session, "alias.remove", &address, json!({ "account": person.account.login })).await;
    Ok(Json(person_json(&load(&web, &login).await?)))
}
