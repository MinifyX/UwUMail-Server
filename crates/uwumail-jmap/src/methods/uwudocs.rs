//! UwUDocs/get, UwUDocs/set, UwUDocs/send and UwUDocs/filed: connecting the account to the person's UwUDocs and
//! filing mails and attachments there (docs/jmap-uwudocs.md). Only in the own account; the
//! intake token never comes back.

use serde_json::{Value, json};
use uwumail_smtp::uwudocs::{self, IntakeHead};

use super::Ctx;
use crate::error::{MethodError, MethodResult};
use crate::{dates, email, ids};

const NOT_CONNECTED: &str = "UwUMail ist nicht mit UwUDocs verbunden.";

async fn state(ctx: &Ctx<'_>) -> MethodResult<Value> {
    let link = ctx.jmap.store.uwudocs_link(ctx.account.id).await?;
    Ok(json!({
        "accountId": ctx.account_id(),
        "connected": link.is_some(),
        "url": link.as_ref().map(|l| l.url.clone()),
        // UwUDocs' public transport key, for clients that talk to UwUDocs themselves.
        "serverKey": link.as_ref().map(|l| l.server_key.clone()),
        "autoReceipts": link.as_ref().is_some_and(|l| l.auto_receipts),
        "lastError": link.as_ref().and_then(|l| l.last_error.clone()),
        "lastSentAt": link.as_ref().and_then(|l| l.last_sent_at).map(dates::format),
    }))
}

pub async fn get(ctx: &Ctx<'_>, _args: &Value) -> MethodResult<Value> {
    state(ctx).await
}

/// `{code?, url?, autoReceipts?, disconnect?}`; answers like UwUDocs/get.
pub async fn set(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    const KNOWN: &[&str] = &["accountId", "code", "url", "autoReceipts", "disconnect"];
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
    if let Some(code) = text("code")? {
        let link = uwudocs_link::parse_code(code).map_err(MethodError::invalid_arguments)?;
        let url = url.clone().unwrap_or(link.url);
        store
            .connect_uwudocs(account, url, hex::encode(link.server_key), hex::encode(link.intake_key), &link.token)
            .await?;
    }
    let auto = flag("autoReceipts")?;
    if (url.is_some() || auto.is_some()) && !store.update_uwudocs(account, url, auto).await? {
        return Err(MethodError::invalid_arguments(NOT_CONNECTED));
    }
    state(ctx).await
}

/// `{emailIds?}`: what went to UwUDocs, of these mails or all, as `{emailId, blobId, filedAt}`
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
    // shortcut: check and filing are not atomic, two clicks at once may file twice; fine while it only duplicates in UwUDocs.
    if !again && store.uwudocs_sent(email_id, &part).await? {
        return Err(MethodError::new("alreadyFiled", "Das liegt schon in UwUDocs."));
    }
    uwudocs::file(store, account, &link, email_id, &record.blob, &part, head, &bytes)
        .await
        .map_err(|err| MethodError::server_fail(err.to_string()))?;
    Ok(json!({ "accountId": ctx.account_id(), "sent": true }))
}
