//! Blob upload and download (RFC 8620, section 6).

use axum::Extension;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;
use serde_json::json;

use crate::auth::ClientInfo;
use crate::{Jmap, MAX_UPLOAD_BYTES, email, ids};

fn problem(status: StatusCode, detail: &str) -> Response {
    let body = json!({ "type": "about:blank", "status": status.as_u16(), "detail": detail });
    (status, [(header::CONTENT_TYPE, "application/problem+json")], body.to_string()).into_response()
}

pub async fn upload(
    State(jmap): State<Jmap>,
    Path(account): Path<String>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let client = client.map(|Extension(c)| c).unwrap_or_default();
    let owner = match jmap.inner.auth.account_for(&headers, client, true).await {
        Ok(owner) => owner,
        Err(err) => return err.into_response(),
    };
    // Read only now: before the login, a stranger could make the server hold 50 MB per request,
    // for as long as they liked to trickle it (security-audit-0.16.0 PROTOCOLS-6).
    let Ok(body) = axum::body::to_bytes(body, MAX_UPLOAD_BYTES).await else {
        return problem(StatusCode::PAYLOAD_TOO_LARGE, "The upload is too big or was cut off.");
    };
    // An upload for someone else's shared account is kept as the caller's own: Email/import and
    // Email/set there read the caller's uploads (docs/sharing.md).
    if account != ids::account(owner.id) && shared_owner(&jmap, owner.id, &account).await.is_none() {
        return problem(StatusCode::NOT_FOUND, "Unknown account.");
    }
    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .unwrap_or("application/octet-stream")
        .to_owned();
    match jmap.inner.store.upload(owner.id, &body, &media_type).await {
        // 200, not 201: RFC 8620 (section 6.1) names no status, and go-jmap, the library behind
        // aerc, takes anything but 200 as a failed upload (docs/jmap-clients.md).
        Ok(hash) => (
            StatusCode::OK,
            Json(json!({ "accountId": account, "blobId": ids::blob(&hash), "type": media_type, "size": body.len() })),
        )
            .into_response(),
        Err(uwumail_store::StoreError::QuotaExceeded) => problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Your uploads of the last day, with this one, would not fit your storage (docs/jmap-clients.md).",
        ),
        Err(err) => {
            tracing::error!(%err, "storing an upload failed");
            problem(StatusCode::INTERNAL_SERVER_ERROR, "The upload could not be stored.")
        }
    }
}

#[derive(Deserialize)]
pub struct DownloadQuery {
    accept: Option<String>,
}

/// `filename*` value per RFC 5987.
fn encode_filename(name: &str) -> String {
    name.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub async fn download(
    State(jmap): State<Jmap>,
    Path((account, blob_id, name)): Path<(String, String, String)>,
    Query(query): Query<DownloadQuery>,
    client: Option<Extension<ClientInfo>>,
    headers: HeaderMap,
) -> Response {
    let client = client.map(|Extension(c)| c).unwrap_or_default();
    let login = match jmap.inner.auth.login_for(&headers, client, false).await {
        Ok(login) => login,
        Err(err) => return err.into_response(),
    };
    // A contact's vCard (`V` + card id, docs/jmap-prm.md): own account, a card it sees, and a
    // credential allowed address books.
    if let Some(card) = blob_id.strip_prefix('V') {
        let card = ids::parse('k', card).filter(|_| {
            account == ids::account(login.account.id) && login.may_use_dav() && login.account.protocols.carddav
        });
        let found = match card {
            Some(card) => jmap.inner.store.contact_cards(login.account.id, Some(vec![card])).await.unwrap_or_default(),
            None => Vec::new(),
        };
        return match found.into_iter().next() {
            Some(record) => blob_response(record.content.into_bytes(), "text/vcard; charset=utf-8".to_owned(), &name),
            None => problem(StatusCode::NOT_FOUND, "Unknown blob."),
        };
    }
    // A Space journal photo (`J` + id, docs/jmap-space.md): own account, with Space's CalDAV rule.
    if let Some(photo) = blob_id.strip_prefix('J') {
        let photo = photo.parse::<i64>().ok().filter(|_| {
            account == ids::account(login.account.id) && login.may_use_dav() && login.account.protocols.caldav
        });
        let found = match photo {
            Some(photo) => jmap.inner.store.space_photo(login.account.id, photo).await.ok().flatten(),
            None => None,
        };
        return match found {
            Some((bytes, media_type)) => blob_response(bytes, media_type, &name),
            None => problem(StatusCode::NOT_FOUND, "Unknown blob."),
        };
    }
    let owner = login.account;
    let Some(reference) = ids::parse_blob(&blob_id) else {
        return problem(StatusCode::NOT_FOUND, "Unknown blob.");
    };
    let store = &jmap.inner.store;
    if account != ids::account(owner.id) {
        // Someone else's account: only a message in a mailbox they let the caller read.
        let Some(readable) = shared_owner(&jmap, owner.id, &account).await else {
            return problem(StatusCode::NOT_FOUND, "Unknown account.");
        };
        // Or the kept message (and PDFs) of a receipt they see (docs/jmap-receipts.md).
        let owner_id = ids::parse('a', &account).unwrap_or_default();
        if !store.blob_in_mailboxes(reference.hash(), readable.clone()).await.unwrap_or(false)
            && !store.receipt_blob_visible(owner_id, reference.hash(), readable).await.unwrap_or(false)
        {
            return problem(StatusCode::NOT_FOUND, "Unknown blob.");
        }
        let Ok(bytes) = store.blob(reference.hash()).await else {
            return problem(StatusCode::NOT_FOUND, "Unknown blob.");
        };
        let (bytes, detected) = match reference {
            ids::BlobRef::Whole(_) => (bytes, "message/rfc822".to_owned()),
            part => match part_of(bytes, part).await {
                Some(part) => part,
                None => return problem(StatusCode::NOT_FOUND, "Unknown blob."),
            },
        };
        return blob_response(bytes, query.accept.filter(|t| t.contains('/')).unwrap_or(detected), &name);
    }
    // A Sieve script's content lives with the script, not in the blob files (RFC 9661 section 2.2).
    let script = match &reference {
        ids::BlobRef::Whole(hash) => store.sieve_script_blob(owner.id, hash).await.ok().flatten(),
        ids::BlobRef::Part(..) | ids::BlobRef::Tnef(..) => None,
    };
    // So does the profile picture: it lives with the account (docs/profile-pictures.md).
    let picture = match &reference {
        ids::BlobRef::Whole(hash) if script.is_none() => {
            crate::methods::profile::own_picture_blob(store, owner.id, hash.as_str()).await
        }
        _ => None,
    };
    let (bytes, detected) = if let Some(script) = script {
        (script.into_bytes(), "application/sieve".to_owned())
    } else if let Some((bytes, media_type)) = picture {
        (bytes, media_type)
    } else {
        if !store.blob_accessible(owner.id, reference.hash()).await.unwrap_or(false) {
            return problem(StatusCode::NOT_FOUND, "Unknown blob.");
        }
        let Ok(bytes) = store.blob(reference.hash()).await else {
            return problem(StatusCode::NOT_FOUND, "Unknown blob.");
        };
        match reference {
            ids::BlobRef::Whole(ref hash) => {
                let uploaded = store.upload_media_type(owner.id, hash).await.ok().flatten();
                (bytes, uploaded.unwrap_or_else(|| "message/rfc822".into()))
            }
            part => match part_of(bytes, part).await {
                Some(part) => part,
                None => return problem(StatusCode::NOT_FOUND, "Unknown blob."),
            },
        }
    };
    let content_type = query.accept.filter(|t| t.contains('/')).unwrap_or(detected);
    blob_response(bytes, content_type, &name)
}

/// A part of a stored message, a winmail.dat's included: parsing the message and decoding the
/// winmail.dat is CPU work, done on a blocking thread so that it holds up no other request.
async fn part_of(bytes: Vec<u8>, reference: ids::BlobRef) -> Option<(Vec<u8>, String)> {
    tokio::task::spawn_blocking(move || email::blob_content(&bytes, &reference)).await.ok().flatten()
}

/// The readable mailboxes of a shared account (`a<owner>`) for `me`, when it is one.
async fn shared_owner(jmap: &Jmap, me: i64, account: &str) -> Option<Vec<i64>> {
    let owner = ids::parse('a', account)?;
    let shared = jmap.inner.store.mailboxes_shared_with(me).await.ok()?;
    let mine: Vec<_> = shared.into_iter().filter(|m| m.owner_id == owner).collect();
    if mine.is_empty() {
        return None;
    }
    Some(mine.into_iter().filter(|m| m.rights.contains('r')).map(|m| m.mailbox.id).collect())
}

/// Types a browser runs, or shows as a page, when the portal's own origin serves them: a script
/// (which `<script src>` loads whatever the Content-Disposition says, past the webmail's
/// `script-src 'self'`), a style sheet, HTML, SVG and other XML.
fn is_active_type(content_type: &str) -> bool {
    let essence = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    ["javascript", "ecmascript", "jscript", "livescript", "html", "xml", "xsl", "css", "wasm"]
        .iter()
        .any(|active| essence.contains(active))
}

fn blob_response(bytes: Vec<u8>, content_type: String, name: &str) -> Response {
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    // The caller picks the type (`accept`) and the sender picks a part's: neither may make the
    // blob something the browser runs. Programs get the bytes all the same.
    let content_type = if is_active_type(&content_type) { "application/octet-stream".into() } else { content_type };
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content_type).unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    // Always set, even when the name will not go into a header: this is what keeps a blob whose
    // content type the caller chose from being rendered on the portal's own origin, and it must not
    // fall away quietly with the file name.
    let disposition = HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{}", encode_filename(name)))
        .unwrap_or(HeaderValue::from_static("attachment"));
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, immutable, max-age=31536000"));
    headers.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    // Nothing in it runs if it is opened after all, and other sites cannot embed it.
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    headers.insert("cross-origin-resource-policy", HeaderValue::from_static("same-origin"));
    response
}
