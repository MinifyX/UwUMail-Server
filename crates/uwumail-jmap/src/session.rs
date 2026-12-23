//! The JMAP session resource (RFC 8620, section 2).

use axum::Extension;
use axum::extract::State;
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Json, Response};
use serde_json::{Value, json};
use uwumail_store::Account;

use crate::auth::ClientInfo;
use crate::{
    Jmap, MAX_CALLS_IN_REQUEST, MAX_DELAYED_SEND_SECS, MAX_OBJECTS_IN_GET, MAX_OBJECTS_IN_SET, MAX_REQUEST_BYTES,
    MAX_UPLOAD_BYTES, ids, jscal,
};

pub const CORE: &str = "urn:ietf:params:jmap:core";
pub const MAIL: &str = "urn:ietf:params:jmap:mail";
pub const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
pub const VACATION: &str = "urn:ietf:params:jmap:vacationresponse";
/// Our own extension: one's allowed and blocked senders on this server (docs/jmap-senders.md).
pub const SENDERS: &str = "urn:uwumail:jmap:senders";
/// Our own extension: the settings the webmail and the apps keep in sync (docs/jmap-settings.md).
pub const SETTINGS: &str = "urn:uwumail:jmap:settings";
/// Sieve scripts, the mail rules delivery runs (RFC 9661, docs/sieve.md).
pub const SIEVE: &str = "urn:ietf:params:jmap:sieve";
/// Our own extension: what the webmail needs on top of plain JMAP, currently the cleaned HTML
/// body of a message (`uwuSafeHtml`, `uwuHasRemoteContent`) and whether this server wrote it
/// itself (`uwuSystemNotice`).
pub const WEBMAIL: &str = "urn:uwumail:jmap:webmail";
/// Our own extension: a message's remote pictures, fetched by the server so the sender never sees
/// who reads it (docs/jmap-remote.md).
pub const REMOTE: &str = "urn:uwumail:jmap:remote";
/// Our own extension: one-click unsubscribing (RFC 8058) sent by the server, `Email/unsubscribe`
/// (docs/jmap-unsubscribe.md).
pub const UNSUBSCRIBE: &str = "urn:uwumail:jmap:unsubscribe";
/// Our own extension: the text in a message's pictures, read with OCR, `Email/imageText`
/// (docs/jmap-image-text.md).
pub const IMAGETEXT: &str = "urn:uwumail:jmap:imagetext";
/// Our own extension: verification codes the server found in incoming mail, the Email property
/// `verification` and `VerificationCode/query` (docs/jmap-verification.md). It implements the
/// OMXP draft capability `urn:omxp:params:jmap:verification` under our own name until that is final.
pub const VERIFICATION: &str = "urn:uwumail:jmap:verification";
pub const SHIPMENTS: &str = "urn:uwumail:jmap:shipments";
/// Our own extension: payments and invoices read from mail, switched with shipments
/// (docs/jmap-receipts.md).
pub const RECEIPTS: &str = "urn:uwumail:jmap:receipts";
/// Our own extension: feeds the server fetches, with what one read and starred (docs/news.md).
pub const NEWS: &str = "urn:uwumail:jmap:news";
/// JMAP Calendars (draft-ietf-jmap-calendars) on the CalDAV calendars; see docs/jmap-calendars.md.
pub const CALENDARS: &str = "urn:ietf:params:jmap:calendars";
/// When people are busy, `Principal/getAvailability` (draft-ietf-jmap-calendars, section 2.2).
pub const AVAILABILITY: &str = "urn:ietf:params:jmap:principals:availability";
/// Turning iCalendar files into events, `CalendarEvent/parse` (draft-ietf-jmap-calendars, 5.13).
pub const CALENDARS_PARSE: &str = "urn:ietf:params:jmap:calendars:parse";
/// Our own extension: addresses to suggest while writing, from the address books and recent mail
/// (docs/jmap-suggest.md).
pub const SUGGEST: &str = "urn:uwumail:jmap:suggest";
/// Requests and push over a WebSocket (RFC 8887).
pub const WEBSOCKET: &str = "urn:ietf:params:jmap:websocket";
/// JMAP Contacts (RFC 9610) on the CardDAV address books; see docs/jmap-contacts.md.
pub const CONTACTS: &str = "urn:ietf:params:jmap:contacts";
/// Fastmail's masked email extension: random addresses per website (docs/jmap-masked-email.md).
pub const MASKED: &str = "https://www.fastmail.com/dev/maskedemail";
/// Our own extension: the account's profile picture and who sees it (docs/profile-pictures.md).
pub const PROFILE: &str = "urn:uwumail:jmap:profile";
/// Our own extension: moving birthdays from calendars into the contacts, whose birthdays calendar
/// then shows them (`Birthdays/scan`, `Birthdays/import`, docs/birthdays.md).
pub const BIRTHDAYS: &str = "urn:uwumail:jmap:birthdays";
/// Our own extension: the AI assistant, whose models are asked by the server (docs/jmap-assist.md).
pub const ASSIST: &str = "urn:uwumail:jmap:assist";
/// Our own extension: a person's own mail in the server's backups (docs/jmap-backups.md).
pub const BACKUPS: &str = "urn:uwumail:jmap:backups";
/// Our own extension: private notes about people (docs/jmap-prm.md).
pub const PRM: &str = "urn:uwumail:jmap:prm";
/// PRM 2: channels, handles, chat messages and signals (docs/jmap-prm-channels.md).
pub const PRMCHANNELS: &str = "urn:uwumail:jmap:prmchannels";
/// Approvals of AI assistants and their drafts (docs/jmap-mcp.md).
pub const MCP: &str = "urn:uwumail:jmap:mcp";
/// Our own extension, for server admins only: the server's and the domains' spam rules, the rule
/// check and the spam filter settings (docs/jmap-spam-admin.md).
pub const SPAMADMIN: &str = "urn:uwumail:jmap:spamadmin";
/// Our own extension: signatures per domain and the domains' company signatures
/// (`SignatureSettings/get`, `SignatureSettings/set`, docs/jmap-signatures.md).
pub const SIGNATURES: &str = "urn:uwumail:jmap:signatures";
/// Our own extension: filing mail and attachments into the person's UwUDocs (docs/jmap-uwudocs.md).
pub const UWUDOCS: &str = "urn:uwumail:jmap:uwudocs";
/// Our own extension: notes, journal and tasks (docs/jmap-space.md).
pub const SPACE: &str = "urn:uwumail:jmap:space";
/// The server's VAPID key for Web Push subscriptions (RFC 9749); see docs/jmap-push.md.
pub const WEBPUSH_VAPID: &str = "urn:ietf:params:jmap:webpush-vapid";

/// Origin the client used, so every URL in the session works from where it is.
///
/// A reverse proxy's `X-Forwarded-Proto` (or `Forwarded: proto=`) is followed even when the
/// proxy is not configured as trusted: it only decides the scheme of these URLs, and an
/// https client must never be handed http endpoints.
pub fn base_url(headers: &HeaderMap, client: ClientInfo) -> String {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("localhost");
    let forwarded_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .or_else(|| {
            let forwarded = headers.get(header::FORWARDED)?.to_str().ok()?;
            forwarded
                .split([';', ','])
                .filter_map(|pair| pair.trim().split_once('='))
                .find(|(key, _)| key.eq_ignore_ascii_case("proto"))
                .map(|(_, value)| value.trim_matches('"').to_ascii_lowercase())
        });
    let https = client.https || forwarded_proto.as_deref() == Some("https");
    let scheme = if https { "https" } else { "http" };
    format!("{scheme}://{host}")
}

/// The WebSocket endpoint for the origin the client used: `wss://` for `https://`.
pub fn websocket_url(base: &str) -> String {
    let origin = match base.strip_prefix("https://") {
        Some(host) => format!("wss://{host}"),
        None => format!("ws://{}", base.strip_prefix("http://").unwrap_or(base)),
    };
    format!("{origin}/jmap/ws")
}

pub fn session_state(account: &Account) -> String {
    // Changes whenever something in the session document would change.
    let calendars = if account.protocols.caldav { "-c" } else { "" };
    let contacts = if account.protocols.carddav { "-k" } else { "" };
    format!("{}-{}{calendars}{contacts}", account.id, account.login.len() + account.display_name.len())
}

/// The domains an internal-only account may send to, or `None` when it may send anywhere.
pub async fn internal_domains(
    store: &uwumail_store::Store,
    account: &Account,
) -> uwumail_store::Result<Option<Vec<String>>> {
    if !account.internal_only {
        return Ok(None);
    }
    store.internal_domains().await.map(Some)
}

/// The part of the session state the internal-only switch moves: `-i` and a short hash of the
/// domains, so a client also learns when a domain comes or goes.
pub fn internal_state(domains: Option<&[String]>) -> String {
    use sha2::{Digest, Sha256};
    let Some(domains) = domains else { return String::new() };
    let mut hash = Sha256::new();
    for domain in domains {
        hash.update(domain.as_bytes());
        hash.update(b"\n");
    }
    format!("-i{}", hex::encode(&hash.finalize()[..4]))
}

/// The admin's tracker policy for readers (docs/jmap-remote.md, "Trackers") and the part of the
/// session state that moves with it, so clients fetch the session again when the admin changes it.
pub fn trackers(egress: &uwumail_smtp::egress::Egress) -> (Value, String) {
    use sha2::{Digest, Sha256};
    let policy = json!(*egress.trackers());
    let hash = Sha256::digest(policy.to_string().as_bytes());
    (policy, format!("-t{}", hex::encode(&hash[..4])))
}

/// What the account's MaskedEmail capability says (a UwUMail addition to Fastmail's extension):
/// the domains it may make masked addresses on and the one a new one goes to without `domain`.
pub async fn masked_capability(store: &uwumail_store::Store, account_id: i64) -> Value {
    let policy = match store.effective_masked_policy(account_id).await {
        Ok(policy) => policy,
        Err(err) => {
            tracing::warn!(%err, account_id, "reading the masked address policy failed");
            Default::default()
        }
    };
    json!({ "domains": policy.domains, "defaultDomain": policy.default_domain })
}

/// The part of the session state that changes with the masked address policies, so clients fetch
/// the capability again. One counter for all of them: a change anywhere makes every client look.
pub async fn masked_state(store: &uwumail_store::Store) -> String {
    format!("-x{}", store.masked_policy_version().await.unwrap_or(0))
}

/// The session document. `may_use_dav` is whether the login's credential may reach calendars and
/// address books (see [`crate::auth::Login::scopes`]); without it they are left out.
pub fn document(account: &Account, base: &str, may_use_dav: bool) -> Value {
    let account_id = ids::account(account.id);
    let mut document = json!({
        "capabilities": {
            CORE: {
                "maxSizeUpload": MAX_UPLOAD_BYTES,
                "maxConcurrentUpload": 4,
                "maxSizeRequest": MAX_REQUEST_BYTES,
                "maxConcurrentRequests": 8,
                "maxCallsInRequest": MAX_CALLS_IN_REQUEST,
                "maxObjectsInGet": MAX_OBJECTS_IN_GET,
                "maxObjectsInSet": MAX_OBJECTS_IN_SET,
                "collationAlgorithms": ["i;ascii-casemap", "i;octet", "i;unicode-casemap"]
            },
            MAIL: {},
            SUBMISSION: {},
            WEBSOCKET: { "url": websocket_url(base), "supportsPush": true },
            VACATION: {},
            SENDERS: {},
            SETTINGS: {},
            SUGGEST: {},
            SIGNATURES: crate::methods::signatures::capability(),
            SIEVE: { "implementation": "UwUMail Server" },
            MASKED: {},
            WEBMAIL: {},
            UNSUBSCRIBE: {},
            VERIFICATION: {},
            SHIPMENTS: {},
            RECEIPTS: {},
            UWUDOCS: { "maxSizeFile": uwudocs_link::MAX_FILE },
            REMOTE: {
                "imageUrl": format!("{base}/jmap/image/{{accountId}}?url={{url}}"),
                "imageSizesUrl": format!("{base}/jmap/image/{{accountId}}/sizes"),
                "pictureUrl": format!("{base}/jmap/picture/{{accountId}}?email={{email}}"),
                "maxSizeImage": crate::remote::MAX_IMAGE_BYTES
            }
        },
        "accounts": {
            account_id.clone(): {
                "name": account.login,
                "isPersonal": true,
                "isReadOnly": false,
                "accountCapabilities": {
                    MAIL: {
                        "maxMailboxesPerEmail": null,
                        "maxMailboxDepth": 64,
                        "maxSizeMailboxName": 255,
                        "maxSizeAttachmentsPerEmail": MAX_UPLOAD_BYTES,
                        "emailQuerySortOptions": ["receivedAt", "sentAt", "size", "from", "to", "subject", "hasKeyword", "allInThreadHaveKeyword", "someInThreadHaveKeyword"],
                        "mayCreateTopLevelMailbox": true
                    },
                    SUBMISSION: {
                        "maxDelayedSend": MAX_DELAYED_SEND_SECS,
                        // A UwUMail addition: this account may only send to addresses on this
                        // server; `uwuInternalDomains` lists them while it is on (docs/jmap-sending.md).
                        "uwuInternalOnly": account.internal_only,
                        // RFC 4865: the longest hold in seconds, and the latest date it may reach.
                        "submissionExtensions": {
                            "FUTURERELEASE": [
                                MAX_DELAYED_SEND_SECS.to_string(),
                                crate::dates::format(crate::methods::unix_now() + MAX_DELAYED_SEND_SECS)
                            ]
                        }
                    },
                    VACATION: {},
                    MASKED: {},
                    UNSUBSCRIBE: {},
                    VERIFICATION: {},
                    SHIPMENTS: {
                        "maxEvents": uwumail_store::SHIPMENT_MAX_EVENTS,
                        "maxRescanDays": uwumail_store::SHIPMENT_RESCAN_MAX_DAYS,
                        "fromEmail": true
                    },
                    RECEIPTS: {
                        "graceDays": uwumail_store::RECEIPT_GRACE_DAYS,
                        "retentionYears": uwumail_store::RECEIPT_RETENTION_YEARS,
                        "exportFormats": ["csv", "zip"]
                    },
                    UWUDOCS: {},
                    SENDERS: { "maxEntries": uwumail_store::SENDER_LIST_PERSONAL_LIMIT },
                    SUGGEST: { "maxLimit": crate::methods::MAX_SUGGESTIONS },
                    SIGNATURES: crate::methods::signatures::capability(),
                    SETTINGS: {
                        "maxKeys": uwumail_store::USER_SETTINGS_MAX_KEYS,
                        "maxSize": uwumail_store::USER_SETTINGS_MAX_SIZE,
                        "maxValueSize": uwumail_store::USER_SETTINGS_MAX_VALUE_SIZE
                    },
                    SIEVE: {
                        "maxSizeScriptName": uwumail_store::SIEVE_MAX_NAME_SIZE,
                        "maxSizeScript": uwumail_store::SIEVE_MAX_SCRIPT_SIZE,
                        "maxNumberScripts": uwumail_store::SIEVE_MAX_SCRIPTS,
                        "maxNumberRedirects": uwumail_smtp::sieve::MAX_REDIRECTS,
                        "sieveExtensions": uwumail_smtp::sieve::EXTENSIONS,
                        "notificationMethods": null,
                        "externalLists": null
                    }
                }
            }
        },
        "primaryAccounts": {
            MAIL: account_id.clone(),
            SUBMISSION: account_id.clone(),
            VACATION: account_id.clone(),
            SENDERS: account_id.clone(),
            SETTINGS: account_id.clone(),
            SUGGEST: account_id.clone(),
            SIGNATURES: account_id.clone(),
            SIEVE: account_id.clone(),
            MASKED: account_id.clone(),
            UNSUBSCRIBE: account_id.clone(),
            IMAGETEXT: account_id.clone(),
            VERIFICATION: account_id.clone(),
            SHIPMENTS: account_id.clone(),
            RECEIPTS: account_id.clone(),
            UWUDOCS: account_id.clone()
        },
        "username": account.login,
        "apiUrl": format!("{base}/jmap/api"),
        "downloadUrl": format!("{base}/jmap/download/{{accountId}}/{{blobId}}/{{name}}?accept={{type}}"),
        "uploadUrl": format!("{base}/jmap/upload/{{accountId}}/"),
        "eventSourceUrl": format!("{base}/jmap/eventsource/?types={{types}}&closeafter={{closeafter}}&ping={{ping}}"),
        "state": session_state(account)
    });
    // Calendars are there when the account may use them, as over CalDAV.
    if account.protocols.caldav && may_use_dav {
        document["capabilities"][CALENDARS] = json!({});
        document["accounts"][&account_id]["accountCapabilities"][CALENDARS] = json!({
            "maxCalendarsPerEvent": 1,
            "minDateTime": jscal::MIN_DATE_TIME,
            "maxDateTime": jscal::MAX_DATE_TIME,
            "maxExpandedQueryDuration": jscal::MAX_EXPANDED_DURATION,
            "maxParticipantsPerEvent": null,
            "mayCreateCalendar": true
        });
        document["primaryAccounts"][CALENDARS] = json!(account_id);
        document["capabilities"][AVAILABILITY] = json!({});
        document["accounts"][&account_id]["accountCapabilities"][AVAILABILITY] =
            json!({ "maxAvailabilityDuration": crate::availability::MAX_DURATION });
        document["primaryAccounts"][AVAILABILITY] = json!(account_id);
        document["capabilities"][SPACE] = json!({});
        document["accounts"][&account_id]["accountCapabilities"][SPACE] = json!({
            "maxTextChars": uwumail_store::space::MAX_TEXT_CHARS,
            "maxTitleChars": uwumail_store::space::MAX_TITLE_CHARS,
            "maxTags": uwumail_store::space::MAX_TAGS,
            "maxTagChars": uwumail_store::space::MAX_TAG_CHARS,
            "maxNotes": uwumail_store::space::MAX_NOTES,
            "maxPhotos": uwumail_store::space::MAX_PHOTOS,
            "maxPhotoBytes": uwumail_store::space::MAX_PHOTO_BYTES,
            "maxLinks": uwumail_store::space::MAX_LINKS,
            "linkTypes": uwumail_store::space::LINK_TYPES,
            "buckets": uwumail_store::space::BUCKETS
        });
        document["primaryAccounts"][SPACE] = json!(account_id);
        document["capabilities"][CALENDARS_PARSE] = json!({});
        document["accounts"][&account_id]["accountCapabilities"][CALENDARS_PARSE] = json!({});
        document["primaryAccounts"][CALENDARS_PARSE] = json!(account_id);
    }
    // Address books too, as over CardDAV.
    if account.protocols.carddav && may_use_dav {
        document["capabilities"][CONTACTS] = json!({});
        document["accounts"][&account_id]["accountCapabilities"][CONTACTS] = json!({
            "maxAddressBooksPerCard": 1,
            "mayCreateAddressBook": true
        });
        document["primaryAccounts"][CONTACTS] = json!(account_id);
        document["capabilities"][PRM] = json!({});
        document["accounts"][&account_id]["accountCapabilities"][PRM] = json!({
            "maxEntries": uwumail_store::MAX_ENTRIES,
            "maxEntriesPerCard": uwumail_store::MAX_ENTRIES_PER_CARD,
            "maxContactsPerActivity": uwumail_store::MAX_CONTACTS_PER_ACTIVITY,
            "calendars": account.protocols.caldav
        });
        document["primaryAccounts"][PRM] = json!(account_id);
        document["capabilities"][PRMCHANNELS] = json!({});
        document["accounts"][&account_id]["accountCapabilities"][PRMCHANNELS] = json!({
            "maxCustomChannels": uwumail_store::prm2::MAX_CUSTOM_CHANNELS,
            "maxHandlesPerChannel": uwumail_store::prm2::MAX_HANDLES_PER_CHANNEL,
            "maxMessagesPerCall": uwumail_store::prm2::MAX_MESSAGES_PER_CALL,
            "maxMessageChars": uwumail_store::prm2::MAX_MESSAGE_CHARS,
            "maxCallsPerUpload": uwumail_store::prm2::MAX_CALLS_PER_UPLOAD,
            "icons": uwumail_store::prm2::CHANNEL_ICONS,
            "importFormats": ["lines-v1"],
            "photoKinds": uwumail_store::prm2::PHOTO_KINDS,
            "maxPhotoSources": uwumail_store::prm2::MAX_PHOTO_SOURCES,
            "suggestionKinds": uwumail_store::prm2::SUGGESTION_KINDS,
            "maxOpenSuggestions": uwumail_store::prm2::MAX_OPEN_SUGGESTIONS
        });
        document["primaryAccounts"][PRMCHANNELS] = json!(account_id);
    }
    // Birthdays go from calendars into address books: both are needed.
    if account.protocols.caldav && account.protocols.carddav && may_use_dav {
        document["capabilities"][BIRTHDAYS] = json!({});
        document["accounts"][&account_id]["accountCapabilities"][BIRTHDAYS] = json!({
            "maxImport": crate::methods::MAX_BIRTHDAY_IMPORT,
            "maxCandidates": uwumail_store::birthday_import::MAX_CANDIDATES
        });
        document["primaryAccounts"][BIRTHDAYS] = json!(account_id);
    }
    document
}

/// Cuts a session document down to what an app allowed masked addresses only may use: the core
/// capability and MaskedEmail, the account with only MaskedEmail, and it as the primary account
/// for that alone. Kept by name, so whatever the document gains later stays out.
fn keep_masked_only(document: &mut Value, account_id: &str) {
    let keep = |object: &mut Value, names: &[&str]| {
        if let Some(map) = object.as_object_mut() {
            map.retain(|name, _| names.contains(&name.as_str()));
        }
    };
    keep(&mut document["capabilities"], &[CORE, MASKED]);
    keep(&mut document["accounts"], &[account_id]);
    keep(&mut document["accounts"][account_id]["accountCapabilities"], &[MASKED]);
    keep(&mut document["primaryAccounts"], &[MASKED]);
}

pub async fn handle(State(jmap): State<Jmap>, client: Option<Extension<ClientInfo>>, headers: HeaderMap) -> Response {
    let client = client.map(|Extension(c)| c).unwrap_or_default();
    match jmap.inner.auth.login_or_masked_for(&headers, client, false).await {
        Ok(login) if login.masked_only() => {
            let base = base_url(&headers, client);
            let account = login.account;
            let internal = match internal_domains(&jmap.inner.store, &account).await {
                Ok(domains) => internal_state(domains.as_deref()),
                Err(err) => {
                    tracing::error!(%err, "reading the internal domains failed");
                    return crate::auth::AuthError::Internal.into_response();
                }
            };
            let account_id = ids::account(account.id);
            let mut document = document(&account, &base, false);
            keep_masked_only(&mut document, &account_id);
            document["accounts"][&account_id]["accountCapabilities"][MASKED] =
                masked_capability(&jmap.inner.store, account.id).await;
            let masked_state = masked_state(&jmap.inner.store).await;
            document["state"] = json!(format!("{}{internal}{masked_state}", session_state(&account)));
            ([(header::CACHE_CONTROL, "no-cache, no-store")], Json(document)).into_response()
        }
        Ok(login) => {
            let base = base_url(&headers, client);
            let may_use_dav = login.may_use_dav();
            let full_login = login.is_full();
            let account = login.account;
            let mut document = document(&account, &base, may_use_dav);
            // Folders others share with this account, as accounts of their own (docs/sharing.md).
            let shared = crate::sharing::shared_accounts(&jmap.inner.store, account.id).await;
            crate::sharing::add_to_session(&mut document, &account, &shared);
            // Members who may send as a shared mailbox may also set its out-of-office reply.
            for owner in crate::sharing::vacation_accounts(&jmap.inner.store, account.id).await {
                if shared.iter().any(|(id, _, _)| *id == owner) {
                    document["accounts"][ids::account(owner)]["accountCapabilities"][VACATION] = json!({});
                }
            }
            document["accounts"][ids::account(account.id)]["accountCapabilities"][MASKED] =
                masked_capability(&jmap.inner.store, account.id).await;
            // PRM is an add-on, off until switched on (docs/plans/prm-channels.md §11.1).
            let own = &mut document["accounts"][ids::account(account.id)]["accountCapabilities"];
            if own.get(PRM).is_some() {
                let enabled = jmap.inner.store.prm_enabled(account.id).await.unwrap_or(false);
                own[PRM]["enabled"] = json!(enabled);
                own[PRMCHANNELS]["enabled"] = json!(enabled);
            }
            // The spam filter, for server admins with a full login (docs/jmap-spam-admin.md).
            if account.role == uwumail_store::Role::Admin && full_login {
                document["capabilities"][SPAMADMIN] = json!({});
                document["accounts"][ids::account(account.id)]["accountCapabilities"][SPAMADMIN] = json!({
                    "maxEntries": uwumail_store::SENDER_LIST_ADMIN_LIMIT,
                    "settings": jmap.inner.spam_settings.is_some(),
                });
                document["primaryAccounts"][SPAMADMIN] = json!(ids::account(account.id));
            }
            // Approvals of AI assistants (docs/jmap-mcp.md), for every person with a mailbox.
            if account.has_mailbox() && account.can_use_portal() {
                let enabled = jmap.inner.store.mcp_allowed(&account).await.unwrap_or(false);
                document["capabilities"][MCP] = json!({});
                document["accounts"][ids::account(account.id)]["accountCapabilities"][MCP] =
                    json!({ "enabled": enabled, "approvalTtlSecs": uwumail_store::MCP_APPROVAL_TTL_SECS });
                document["primaryAccounts"][MCP] = json!(ids::account(account.id));
            }
            let internal = match internal_domains(&jmap.inner.store, &account).await {
                Ok(domains) => domains,
                Err(err) => {
                    tracing::error!(%err, "reading the internal domains failed");
                    return crate::auth::AuthError::Internal.into_response();
                }
            };
            let internal_state = internal_state(internal.as_deref());
            if let Some(domains) = internal {
                document["accounts"][ids::account(account.id)]["accountCapabilities"][SUBMISSION]["uwuInternalDomains"] =
                    json!(domains);
            }
            // The picture: the same in both places, as the session belongs to one account.
            let profile = crate::methods::profile::capability(&jmap.inner.store, account.id).await;
            let may_be_public = profile["mayBePublic"].as_bool().unwrap_or(false);
            document["capabilities"][PROFILE] = profile.clone();
            document["accounts"][ids::account(account.id)]["accountCapabilities"][PROFILE] = profile;
            document["primaryAccounts"][PROFILE] = json!(ids::account(account.id));
            // Whether text in pictures can be read here: the capability is there either way.
            let image_text = crate::methods::image_text::capability(&jmap.inner.ocr).await;
            document["capabilities"][IMAGETEXT] = image_text.clone();
            document["accounts"][ids::account(account.id)]["accountCapabilities"][IMAGETEXT] = image_text.clone();
            for (owner, _, _) in &shared {
                document["accounts"][ids::account(*owner)]["accountCapabilities"][IMAGETEXT] = image_text.clone();
            }
            let masked_state = masked_state(&jmap.inner.store).await;
            // The key a browser binds its push subscription to. It never changes, so the session
            // state need not say anything about it.
            if let Some(vapid) = jmap.inner.push.vapid().await {
                document["capabilities"][WEBPUSH_VAPID] = json!({ "applicationServerKey": vapid.public_key() });
            }
            let picture_state = if may_be_public { "-p1" } else { "-p0" };
            let assist_state = add_assist(&jmap, &mut document, &account, &base).await;
            let backups_state = add_backups(&jmap, &mut document, &account).await;
            let carriers = jmap.inner.smtp.parcels().carriers();
            let switches = shipment_switches(&jmap.inner.store, &carriers, account.id, &shared).await;
            let all: Vec<i64> = std::iter::once(account.id).chain(shared.iter().map(|(owner, _, _)| *owner)).collect();
            keep_shipments(&mut document, account.id, &all, switches.as_deref(), &carriers);
            let shipments_state = shipments_state(switches.as_deref());
            let news_state = add_news(&jmap.inner.store, &mut document, &account);
            let (trackers, trackers_state) = trackers(&jmap.inner.egress);
            document["capabilities"][REMOTE]["trackers"] = trackers;
            document["state"] = json!(format!(
                "{}{}{internal_state}{masked_state}{shipments_state}{trackers_state}{picture_state}{assist_state}{backups_state}{news_state}",
                session_state(&account),
                crate::sharing::state_suffix(&shared)
            ));
            ([(header::CACHE_CONTROL, "no-cache, no-store")], Json(document)).into_response()
        }
        Err(err) => err.into_response(),
    }
}

/// The AI assistant's capability, for the person's own account only, when the server has the
/// assistant. Answers the part of the session state that moves when it changes.
async fn add_assist(jmap: &Jmap, document: &mut Value, account: &Account, base: &str) -> String {
    let Some(assist) = &jmap.inner.assist else { return String::new() };
    let capability = match assist.capability(account).await {
        Ok(capability) => capability,
        Err(err) => {
            tracing::warn!(%err, "reading the AI assistant's capability failed");
            return String::new();
        }
    };
    let account_id = ids::account(account.id);
    document["capabilities"][ASSIST] = json!({ "streamUrl": format!("{base}/jmap/assist/stream") });
    document["accounts"][&account_id]["accountCapabilities"][ASSIST] = json!(capability);
    document["primaryAccounts"][ASSIST] = json!(account_id);
    let features = &capability.features;
    let bits = [
        features.compose,
        features.summarize,
        features.spam_check,
        features.extract_events,
        features.auto_labels,
        capability.may_add_providers,
        capability.may_use_private_addresses,
        capability.foreign_mail,
    ];
    format!("-ai{}", bits.iter().map(|on| if *on { '1' } else { '0' }).collect::<String>())
}

/// Whether parcels are on for the account and the accounts shared with it, in that order, and
/// whether they are asked of the `carriers`; `None` when the admin switched them off for the whole server.
pub async fn shipment_switches(
    store: &uwumail_store::Store,
    carriers: &[&str],
    me: i64,
    shared: &[(i64, String, bool)],
) -> Option<Vec<(i64, bool, bool)>> {
    if !store.shipments_allowed() {
        return None;
    }
    let mut switches = Vec::with_capacity(shared.len() + 1);
    for id in std::iter::once(me).chain(shared.iter().map(|(owner, _, _)| *owner)) {
        let on = store.shipments_enabled(id).await.unwrap_or_else(|err| {
            tracing::warn!(%err, account = id, "reading whether shipments are on failed");
            false
        });
        let lookup = on
            && !carriers.is_empty()
            && store.shipment_lookup_enabled(id).await.unwrap_or_else(|err| {
                tracing::warn!(%err, account = id, "reading whether parcels are looked up failed");
                false
            });
        switches.push((id, on, lookup));
    }
    Some(switches)
}

/// The part of the session state that moves with the parcel switches.
pub fn shipments_state(switches: Option<&[(i64, bool, bool)]>) -> String {
    match switches {
        None => "-sh-".into(),
        Some(switches) => format!(
            "-sh{}",
            switches
                .iter()
                .map(|(_, on, lookup)| match (on, lookup) {
                    (false, _) => '0',
                    (true, false) => '1',
                    (true, true) => '2',
                })
                .collect::<String>()
        ),
    }
}

/// Takes parcels out where they are switched off (docs/jmap-shipments.md, "Switching off"): off on
/// the server, out of the whole session; off for an account, out of that account but still among
/// the server's capabilities, so a client knows it can be switched on through UserSettings.
/// Where they are on, `lookupCarriers` says whom the account's parcels are asked of.
fn keep_shipments(
    document: &mut Value,
    me: i64,
    all: &[i64],
    switches: Option<&[(i64, bool, bool)]>,
    carriers: &[&str],
) {
    let off: Vec<i64> = match switches {
        None => {
            if let Some(capabilities) = document["capabilities"].as_object_mut() {
                capabilities.remove(SHIPMENTS);
                capabilities.remove(RECEIPTS);
            }
            all.to_vec()
        }
        Some(switches) => {
            for (id, _, lookup) in switches.iter().filter(|(_, on, _)| *on) {
                let capability = &mut document["accounts"][ids::account(*id)]["accountCapabilities"][SHIPMENTS];
                if capability.is_object() {
                    capability["lookupCarriers"] = if *lookup { json!(carriers) } else { json!([]) };
                }
            }
            switches.iter().filter(|(_, on, _)| !on).map(|(id, _, _)| *id).collect()
        }
    };
    for id in &off {
        if let Some(capabilities) = document["accounts"][ids::account(*id)]["accountCapabilities"].as_object_mut() {
            capabilities.remove(SHIPMENTS);
            capabilities.remove(RECEIPTS);
        }
    }
    if off.contains(&me)
        && let Some(primary) = document["primaryAccounts"].as_object_mut()
    {
        primary.remove(SHIPMENTS);
        primary.remove(RECEIPTS);
    }
}

/// Whether News is there for the account: switched on by the admin, for people with a mailbox.
pub fn news_on(store: &uwumail_store::Store, account: &Account) -> bool {
    account.has_mailbox() && store.news_allowed()
}

/// The part of the session state that moves with News: on or off, and its limits.
pub fn news_state(store: &uwumail_store::Store, account: &Account) -> String {
    if !news_on(store, account) {
        return String::new();
    }
    let config = store.news_config();
    format!("-n{}.{}", config.max_sources, config.min_interval_minutes)
}

/// News, for the person's own account only, while the admin has it on (docs/news.md). Answers
/// the part of the session state that moves with it.
fn add_news(store: &uwumail_store::Store, document: &mut Value, account: &Account) -> String {
    if !news_on(store, account) {
        return String::new();
    }
    let config = store.news_config();
    let account_id = ids::account(account.id);
    document["capabilities"][NEWS] = json!({});
    document["accounts"][&account_id]["accountCapabilities"][NEWS] = json!({
        "maxSources": config.max_sources,
        "maxCollections": uwumail_store::NEWS_COLLECTIONS_MAX,
        "minIntervalMinutes": config.min_interval_minutes,
        "retentionDays": uwumail_store::NEWS_RETENTION_CHOICES,
        "defaultRetentionDays": uwumail_store::NEWS_RETENTION_DEFAULT_DAYS,
    });
    document["primaryAccounts"][NEWS] = json!(account_id);
    news_state(store, account)
}

/// Searching one's own mail in the backups, for the person's own account only, while the admin
/// allows it and backups are set up.
async fn add_backups(jmap: &Jmap, document: &mut Value, account: &Account) -> &'static str {
    let Some(backups) = &jmap.inner.backups else { return "" };
    if !backups.user_search().await {
        return "";
    }
    let account_id = ids::account(account.id);
    document["capabilities"][BACKUPS] = json!({});
    document["accounts"][&account_id]["accountCapabilities"][BACKUPS] = json!({});
    document["primaryAccounts"][BACKUPS] = json!(account_id);
    "-k"
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn follows_the_scheme_the_client_used() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("mail.example.org"));
        assert_eq!(base_url(&headers, ClientInfo::default()), "http://mail.example.org");
        assert_eq!(base_url(&headers, ClientInfo { https: true, ..ClientInfo::default() }), "https://mail.example.org");

        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert_eq!(base_url(&headers, ClientInfo::default()), "https://mail.example.org");

        headers.remove("x-forwarded-proto");
        headers.insert(header::FORWARDED, HeaderValue::from_static("for=192.0.2.1;proto=https;host=mail.example.org"));
        assert_eq!(base_url(&headers, ClientInfo::default()), "https://mail.example.org");
    }
}
