//! UwUDocs/get, UwUDocs/set, UwUDocs/send and UwUDocs/filed: connecting the account to the person's UwUDocs,
//! Paperless-ngx or Papra and filing mails and attachments there (docs/jmap-uwudocs.md). Only in the
//! own account; the token never comes back.

use serde_json::{Value, json};
use uwumail_smtp::archive;
use uwumail_smtp::egress::{AssistClient, Reach};
use uwumail_smtp::uwudocs::{self, FileError, IntakeHead};
use uwumail_store::{FilingKind, Store, UwuDocsLink};

use super::Ctx;
use crate::error::{MethodError, MethodResult};
use crate::{dates, email, ids};

const NOT_CONNECTED: &str = "UwUMail ist mit keinem Dienst zum Ablegen verbunden.";

fn already_there(kind: FilingKind) -> MethodError {
    MethodError::new("alreadyFiled", format!("Das liegt schon in {}.", kind.name()))
}

/// Where a service may be. Paperless-ngx and Papra: in the local network only with the admin's switch for
/// it. UwUDocs: there too, whatever the admin set.
fn reach(store: &Store, kind: FilingKind) -> Reach {
    if kind == FilingKind::UwuDocs || store.filing_private_allowed() { Reach::Lan } else { Reach::Public }
}

fn client(ctx: &Ctx<'_>, kind: FilingKind) -> AssistClient {
    let testing = ctx.jmap.assist.as_ref().is_some_and(|assist| assist.reaches_anything());
    let reach = if testing { Reach::Any } else { reach(&ctx.jmap.store, kind) };
    match kind {
        FilingKind::UwuDocs => ctx.jmap.egress.sealed_client(reach),
        FilingKind::Paperless | FilingKind::Papra => ctx.jmap.egress.assist_client(reach),
    }
}

async fn state(ctx: &Ctx<'_>) -> MethodResult<Value> {
    let link = ctx.jmap.store.uwudocs_link(ctx.account.id).await?;
    Ok(json!({
        "accountId": ctx.account_id(),
        "connected": link.is_some(),
        "kind": link.as_ref().map(|l| l.kind.as_str()),
        "organizationId": link.as_ref().and_then(|l| l.organization_id.clone()),
        "url": link.as_ref().map(|l| l.url.clone()),
        "lastError": link.as_ref().and_then(|l| l.last_error.clone()),
        "lastSentAt": link.as_ref().and_then(|l| l.last_sent_at).map(dates::format),
    }))
}

pub async fn get(ctx: &Ctx<'_>, _args: &Value) -> MethodResult<Value> {
    state(ctx).await
}

/// `{code}`, `{url}`, `{kind, url, token, organizationId?}` or `{disconnect}`; answers like UwUDocs/get.
pub async fn set(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    const KNOWN: &[&str] = &["accountId", "code", "url", "disconnect", "kind", "token", "organizationId"];
    if let Some(unknown) = args.as_object().and_then(|a| a.keys().find(|k| !KNOWN.contains(&k.as_str()))) {
        return Err(MethodError::invalid_arguments(format!("{unknown} is not an argument of UwUDocs/set")));
    }
    let text = |name: &str| match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(MethodError::invalid_arguments(format!("{name} must be a string"))),
    };
    let flag = |name: &str| match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(MethodError::invalid_arguments(format!("{name} must be true or false"))),
    };
    let store = &ctx.jmap.store;
    let account = ctx.account.id;
    if flag("disconnect")? == Some(true) {
        store.disconnect_uwudocs(account).await?;
        return state(ctx).await;
    }
    let url = text("url")?.map(uwudocs_link::check_url).transpose().map_err(MethodError::invalid_arguments)?;
    let (code, token, organization) = (text("code")?, text("token")?, text("organizationId")?);
    let bad = |says: &str| Err(MethodError::invalid_arguments(says));
    let kind = match text("kind")? {
        None => FilingKind::UwuDocs,
        Some(kind) => match FilingKind::parse(kind) {
            Some(kind) => kind,
            None => return bad("Diesen Dienst kennt UwUMail nicht."),
        },
    };
    if kind != FilingKind::UwuDocs {
        if code.is_some() {
            return bad("Einen Verbindungscode gibt es nur bei UwUDocs.");
        }
        let Some(url) = url else { return bad("Die Adresse fehlt.") };
        let Some(token) = token.and_then(archive::check_token) else {
            return bad("Der Token fehlt oder enthält ungültige Zeichen.");
        };
        let organization_id = match kind {
            FilingKind::Papra => match organization.and_then(archive::check_organization) {
                Some(id) => Some(id.to_owned()),
                None => {
                    return bad(
                        "Die ID der Organisation fehlt oder ist ungültig. Sie steht in Papra in der Adresszeile.",
                    );
                }
            },
            _ if organization.is_some() => return bad("Eine Organisation gibt es nur bei Papra."),
            _ => None,
        };
        let link = UwuDocsLink { kind, url, organization_id, token: token.to_owned(), ..Default::default() };
        return match archive::check(&client(ctx, kind), &link).await {
            Ok(()) => {
                store.connect_uwudocs(account, link).await?;
                state(ctx).await
            }
            Err(FileError::Failed(says)) => bad(&says),
            Err(FileError::AlreadyThere) => Err(already_there(kind)),
        };
    }
    if token.is_some() || organization.is_some() {
        return bad("UwUDocs wird mit einem Verbindungscode verbunden, nicht mit einem Token.");
    }
    if let Some(code) = code {
        let link = uwudocs_link::parse_code(code).map_err(MethodError::invalid_arguments)?;
        let url = url.clone().unwrap_or(link.url);
        store
            .connect_uwudocs(
                account,
                UwuDocsLink {
                    url,
                    server_key: hex::encode(link.server_key),
                    intake_key: hex::encode(link.intake_key),
                    token: link.token.to_string(),
                    ..Default::default()
                },
            )
            .await?;
    }
    if let Some(url) = url
        && !store.update_uwudocs(account, url).await?
    {
        return bad(match store.uwudocs_link(account).await? {
            Some(_) => "Für eine andere Adresse verbinde den Dienst neu, mit seinem Token.",
            None => NOT_CONNECTED,
        });
    }
    state(ctx).await
}

/// `{emailIds?}`: what went to the connected service, of these mails or all, as `{emailId, blobId, filedAt}`
/// (`blobId` null for the whole mail).
pub async fn filed(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let email_ids = match args.get("emailIds") {
        None | Some(Value::Null) => None,
        Some(Value::Array(ids)) => {
            Some(ids.iter().filter_map(|id| id.as_str().and_then(|id| ctx.parse_id('e', id))).collect::<Vec<_>>())
        }
        Some(_) => return Err(MethodError::invalid_arguments("emailIds must be a list of ids")),
    };
    let list: Vec<Value> = ctx
        .jmap
        .store
        .uwudocs_filed(ctx.account.id, email_ids)
        .await?
        .into_iter()
        .map(|(email_id, part, blob, at)| {
            // `part` is a part id as in ids::part_blob / ids::tnef_blob.
            let blob_id = (part != "mail").then(|| format!("p{blob}_{part}"));
            json!({ "emailId": ids::email(email_id), "blobId": blob_id, "filedAt": dates::format(at) })
        })
        .collect();
    Ok(json!({ "accountId": ctx.account_id(), "list": list }))
}

/// `{emailId, blobId?, again?}`: one attachment of the mail, or without `blobId` the whole mail as `.eml`.
pub async fn send(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let store = &ctx.jmap.store;
    let account = ctx.account.id;
    let email_id = args
        .get("emailId")
        .and_then(Value::as_str)
        .and_then(|id| ctx.parse_id('e', id))
        .ok_or_else(|| MethodError::invalid_arguments("emailId is required"))?;
    let blob_id = match args.get("blobId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id.as_str()),
        Some(_) => return Err(MethodError::invalid_arguments("blobId must be a string")),
    };
    let again = match args.get("again") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(MethodError::invalid_arguments("again must be true or false")),
    };
    let link = store.uwudocs_link(account).await?.ok_or_else(|| MethodError::new("forbidden", NOT_CONNECTED))?;
    let Some(record) = store.emails_by_ids(account, vec![email_id]).await?.pop() else {
        return Err(MethodError::invalid_arguments("Diese Mail gibt es nicht (mehr)."));
    };
    let raw = store.blob(&record.blob).await?;
    let (part, head, bytes) = match blob_id {
        None => {
            let filename = uwudocs::mail_filename(&record.subject);
            let head = IntakeHead {
                filename,
                content_type: "message/rfc822".into(),
                created_at: record.received_at,
                source: None,
            };
            ("mail".to_owned(), head, raw)
        }
        Some(blob_id) => {
            // Only a part of this very mail: its message blob vouches for the account. The part id
            // comes from the parsed reference, so `_04` and `_4` are one part, as Email/get names it.
            let (reference, part) = ids::parse_blob(blob_id)
                .filter(|r| *r.hash() == record.blob)
                .and_then(|r| {
                    let part = match &r {
                        ids::BlobRef::Part(_, n) => n.to_string(),
                        ids::BlobRef::Tnef(_, index, sub) => uwumail_store::tnef::part_id(*index, *sub),
                        ids::BlobRef::Whole(_) => return None,
                    };
                    Some((r, part))
                })
                .ok_or_else(|| MethodError::invalid_arguments("Diesen Anhang hat die Mail nicht."))?;
            let found = tokio::task::spawn_blocking(move || {
                let (bytes, content_type) = email::blob_content(&raw, &reference)?;
                Some((bytes, content_type, email::part_name(&raw, &reference)))
            })
            .await
            .ok()
            .flatten();
            let (bytes, content_type, name) =
                found.ok_or_else(|| MethodError::invalid_arguments("Diesen Anhang hat die Mail nicht."))?;
            let head = IntakeHead {
                filename: name.unwrap_or_else(|| "Anhang".into()),
                content_type,
                created_at: record.received_at,
                source: None,
            };
            (part, head, bytes)
        }
    };
    // shortcut: check and filing are not atomic, two clicks at once may file twice; fine while it only duplicates there.
    if !again && store.uwudocs_sent(email_id, link.kind, &part).await? {
        return Err(already_there(link.kind));
    }
    uwudocs::file(store, &client(ctx, link.kind), account, &link, email_id, &record.blob, &part, head, &bytes)
        .await
        .map_err(|err| match err {
            FileError::AlreadyThere => already_there(link.kind),
            FileError::Failed(says) => MethodError::server_fail(says),
        })?;
    Ok(json!({ "accountId": ctx.account_id(), "sent": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_local_network_has_a_switch_of_its_own_for_filing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let services = [FilingKind::Paperless, FilingKind::Papra];
        assert!(services.iter().all(|kind| reach(&store, *kind) == Reach::Public), "off by default");

        let mut policy = store.assist_policy().await.unwrap();
        (policy.allow_personal, policy.allow_personal_private) = (true, true);
        store.set_assist_policy(policy).await.unwrap();
        assert!(services.iter().all(|kind| reach(&store, *kind) == Reach::Public), "the one for AI is another");

        store.set_filing_private_allowed(true);
        store.set_assist_policy(Default::default()).await.unwrap();
        assert!(services.iter().all(|kind| reach(&store, *kind) == Reach::Lan));
        assert!(!store.assist_policy().await.unwrap().allow_personal_private);

        store.set_filing_private_allowed(false);
        assert_eq!(reach(&store, FilingKind::UwuDocs), Reach::Lan);
    }
}
