//! Resources (docs/mcp.md, "Resources") and their subscriptions: `notifications/resources/updated`
//! when the JMAP state behind one changes, at most once every 10 seconds per resource, never with
//! content, and nothing for mail the assistant may not see.

use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};
use uwumail_store::StateChange;

use crate::scopes;
use crate::session::Session;
use crate::tools::{self, Call, MAIL, SIGNATURES, SUBMISSION, account_id};
use crate::view::View;
use crate::{Authorized, Inner};

/// The least time between two notifications of one resource.
const NOTIFY_EVERY: Duration = Duration::from_secs(10);

type RpcResult = Result<Value, (i64, String)>;

fn not_found(uri: &str) -> (i64, String) {
    (-32002, format!("resource not found: {uri}"))
}

/// The fixed resources and the scope each needs (`None`: any write scope).
fn fixed() -> Vec<(&'static str, &'static str, &'static str, Option<&'static str>)> {
    vec![
        ("uwumail://mailboxes", "Folders", "The visible folders with counts", Some("mcp:mail.read")),
        (
            "uwumail://today",
            "Today",
            "Today's events, unread mail from known senders, waiting approvals",
            Some("mcp:mail.read"),
        ),
        ("uwumail://calendar/week", "This week", "This week's events", Some("mcp:calendar.read")),
        ("uwumail://identities", "Identities", "The addresses the person may send from", Some("mcp:mail.read")),
        ("uwumail://signatures", "Signatures", "The person's signatures", Some("mcp:mail.read")),
        ("uwumail://approvals", "Approvals", "This connection's waiting approvals", None),
        ("uwumail://news/unread", "Unread news", "The newest 50 unread news items", Some("mcp:news.read")),
    ]
}

fn allowed(scopes: &scopes::Scopes, need: Option<&str>) -> bool {
    match need {
        Some(scope) => scopes.has(scope),
        None => scopes.any_write(),
    }
}

/// `resources/list`.
pub async fn list(inner: &Inner, auth: &Authorized, _session: &Session) -> RpcResult {
    let scopes = scopes::effective(&inner.store, &auth.account, &auth.connection.scopes);
    let resources: Vec<Value> = fixed()
        .into_iter()
        .filter(|(_, _, _, need)| allowed(&scopes, *need))
        .map(|(uri, name, description, _)| json!({ "uri": uri, "name": name, "description": description, "mimeType": "text/plain" }))
        .collect();
    Ok(json!({ "resources": resources }))
}

/// `resources/templates/list`.
pub fn templates() -> Value {
    json!({ "resourceTemplates": [
        { "uriTemplate": "uwumail://mailbox/{id}/unread", "name": "Unread in a folder",
          "description": "The newest 50 unread mails of a folder", "mimeType": "text/plain" },
        { "uriTemplate": "uwumail://email/{id}/part/{partId}", "name": "Attachment",
          "description": "An attachment as a file (links come from get_attachment)" },
    ] })
}

/// `resources/subscribe` and `resources/unsubscribe`.
pub fn subscribe(session: &Session, params: &Value, on: bool) -> RpcResult {
    let uri = params.get("uri").and_then(Value::as_str).ok_or((-32602, "uri is missing".to_owned()))?;
    if !uri.starts_with("uwumail://") || uri.len() > 200 {
        return Err(not_found(uri));
    }
    let mut subscriptions = session.subscriptions.lock().expect("subscriptions");
    if on {
        if subscriptions.len() >= 50 {
            return Err((-32602, "at most 50 subscriptions per session".into()));
        }
        subscriptions.insert(uri.to_owned());
    } else {
        subscriptions.remove(uri);
    }
    Ok(json!({}))
}

fn text_contents(uri: &str, text: String) -> Value {
    json!({ "contents": [{ "uri": uri, "mimeType": "text/plain", "text": text }] })
}

fn need(scopes: &scopes::Scopes, scope: &str, uri: &str) -> Result<(), (i64, String)> {
    if scopes.has(scope) { Ok(()) } else { Err(not_found(uri)) }
}

/// `resources/read`. Says in `_meta` whether the session is locked for writing now, as tool
/// results do: events of strangers in `uwumail://today` and `uwumail://calendar/week` lock it like
/// `search_events` does (security-audit-0.42.0 MCP-3).
pub async fn read(inner: &Inner, auth: &Authorized, session: &Arc<Session>, params: &Value) -> RpcResult {
    let mut result = contents(inner, auth, session, params).await?;
    result["_meta"] = json!({ "uwumail/writeLocked": session.locked() });
    Ok(result)
}

async fn contents(inner: &Inner, auth: &Authorized, session: &Arc<Session>, params: &Value) -> RpcResult {
    let uri = params.get("uri").and_then(Value::as_str).ok_or((-32602, "uri is missing".to_owned()))?.to_owned();
    let mut call = Call::new(inner, auth, session, None);
    let scopes = call.scopes.clone();
    let fail = |e: tools::ToolError| (-32603, format!("{} ({})", e.message, e.code));
    match uri.as_str() {
        "uwumail://mailboxes" => {
            need(&scopes, "mcp:mail.read", &uri)?;
            let output = tools::run_tool(&mut call, "list_mailboxes", &json!({})).await.map_err(fail)?;
            Ok(text_contents(&uri, output.text))
        }
        "uwumail://approvals" => {
            if !scopes.any_write() {
                return Err(not_found(&uri));
            }
            let approvals = inner
                .store
                .mcp_approvals(auth.account.id, Some(auth.connection.id), Some(vec!["pending".into()]))
                .await;
            let lines: Vec<String> =
                approvals.unwrap_or_default().iter().map(|a| format!("q{} {} waiting", a.id, a.kind)).collect();
            Ok(text_contents(&uri, if lines.is_empty() { "Nothing waits.".into() } else { lines.join("\n") }))
        }
        "uwumail://identities" | "uwumail://signatures" => {
            need(&scopes, "mcp:mail.read", &uri)?;
            let answer = call
                .method(
                    &[MAIL, SUBMISSION, SIGNATURES],
                    "Identity/get",
                    json!({ "accountId": account_id(auth.account.id), "ids": null }),
                )
                .await
                .map_err(fail)?;
            let list = answer["list"].as_array().cloned().unwrap_or_default();
            let text = if uri.ends_with("identities") {
                list.iter()
                    .map(|i| format!("{} <{}>", i["name"].as_str().unwrap_or(""), i["email"].as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                list.iter()
                    .filter(|i| i["textSignature"].as_str().is_some_and(|s| !s.trim().is_empty()))
                    .map(|i| {
                        format!("{}:\n{}", i["email"].as_str().unwrap_or(""), i["textSignature"].as_str().unwrap_or(""))
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            };
            Ok(text_contents(&uri, text))
        }
        "uwumail://today" => {
            need(&scopes, "mcp:mail.read", &uri)?;
            let mut parts = Vec::new();
            if scopes.has("mcp:calendar.read") {
                let (text, _) = events(&mut call, 0, 1).await.map_err(fail)?;
                parts.push(format!("Today's events:\n{text}"));
            }
            let output = tools::run_tool(&mut call, "search_mail", &json!({ "unread": true, "limit": 50 }))
                .await
                .map_err(fail)?;
            let known: Vec<&Value> = output.structured["hits"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|h| h["trust"]["sender"].as_str() == Some("known"))
                .collect();
            let lines: Vec<String> = known
                .iter()
                .map(|h| {
                    let attrs = [("from", h["from"][0]["email"].as_str().unwrap_or("")), ("trust", "known")];
                    format!(
                        "{} {}",
                        h["id"].as_str().unwrap_or(""),
                        call.fence(h["subject"].as_str().unwrap_or(""), &attrs)
                    )
                })
                .collect();
            parts.push(format!(
                "Unread mail from known senders:\n{}",
                if lines.is_empty() { "none".into() } else { lines.join("\n") }
            ));
            if scopes.any_write() {
                let waiting = inner
                    .store
                    .mcp_approvals(auth.account.id, Some(auth.connection.id), Some(vec!["pending".into()]))
                    .await
                    .unwrap_or_default();
                parts.push(format!("Waiting approvals: {}", waiting.len()));
            }
            Ok(text_contents(&uri, parts.join("\n\n")))
        }
        "uwumail://news/unread" => {
            need(&scopes, "mcp:news.read", &uri)?;
            let output = tools::run_tool(&mut call, "news_search", &json!({ "unread": true, "limit": 50 }))
                .await
                .map_err(fail)?;
            Ok(text_contents(&uri, output.text))
        }
        "uwumail://calendar/week" => {
            need(&scopes, "mcp:calendar.read", &uri)?;
            let (text, _) = events(&mut call, 0, 7).await.map_err(fail)?;
            Ok(text_contents(&uri, text))
        }
        _ => {
            if let Some(rest) = uri.strip_prefix("uwumail://mailbox/").and_then(|r| r.strip_suffix("/unread")) {
                need(&scopes, "mcp:mail.read", &uri)?;
                let output = tools::run_tool(
                    &mut call,
                    "search_mail",
                    &json!({ "mailboxId": rest, "unread": true, "limit": 50 }),
                )
                .await
                .map_err(|e| if e.code == "not_found" { not_found(&uri) } else { fail(e) })?;
                return Ok(text_contents(&uri, output.text));
            }
            if let Some(rest) = uri.strip_prefix("uwumail://email/") {
                need(&scopes, "mcp:mail.read", &uri)?;
                let (email, part) = rest.split_once("/part/").ok_or_else(|| not_found(&uri))?;
                let email = tools::parse_id('e', email).ok_or_else(|| not_found(&uri))?;
                let found = tools::mail_part(&mut call, email, part).await.map_err(|_| not_found(&uri))?;
                if found.bytes.len() > auth.policy.file_bytes as usize {
                    return Err((-32603, "the file is larger than the limit".into()));
                }
                // A stranger's file is content like their mail.
                let raw = inner.store.blob(&found.record.blob).await.unwrap_or_default();
                let in_junk = View::load(&inner.store, &auth.account, &auth.connection).await.in_junk(&found.record);
                let trust = crate::trust::assess(
                    &inner.store,
                    inner.jmap.hostname(),
                    auth.account.id,
                    &found.record,
                    &raw,
                    in_junk,
                    &[],
                )
                .await;
                if trust.locks() || trust.sender == "unknown" {
                    session.lock();
                }
                return Ok(json!({ "contents": [{
                    "uri": uri,
                    "mimeType": found.kind,
                    "blob": base64::engine::general_purpose::STANDARD.encode(&found.bytes),
                }] }));
            }
            Err(not_found(&uri))
        }
    }
}

/// Events from `from_days` to `days` days from today, in the person's time zone, as text.
async fn events(call: &mut Call<'_>, from_days: i64, days: i64) -> Result<(String, Value), tools::ToolError> {
    let tz = call.tz().await;
    let today = chrono::Utc::now().with_timezone(&tz).date_naive();
    let start = today + chrono::Duration::days(from_days);
    let end = today + chrono::Duration::days(from_days + days);
    let output = tools::run_tool(
        call,
        "search_events",
        &json!({ "after": start.format("%Y-%m-%d").to_string(), "before": end.format("%Y-%m-%d").to_string(), "limit": 100 }),
    )
    .await?;
    Ok((output.text, output.structured))
}

/// Notes what a change touched, for the sessions that subscribed to it.
pub async fn changed(inner: &Arc<Inner>, change: StateChange) {
    let sessions: Vec<Arc<Session>> = inner
        .sessions
        .lock()
        .expect("sessions")
        .values()
        .filter(|s| s.account_id == change.account_id)
        .cloned()
        .collect();
    if sessions.is_empty() {
        return;
    }
    let account = change.account_id;
    let since = change.modseq - 1;
    let kinds = inner.store.changed_kinds(account, since, change.modseq).await.unwrap_or_default();
    if kinds.is_empty() {
        return;
    }
    let mail = kinds.iter().any(|k| k == "Email" || k == "Mailbox" || k == "Thread");
    let mailboxes_came_or_went = if kinds.iter().any(|k| k == "Mailbox") {
        inner
            .store
            .changes(account, "Mailbox", since, 50)
            .await
            .is_ok_and(|c| !c.created.is_empty() || !c.destroyed.is_empty())
    } else {
        false
    };
    let changed_emails: Vec<i64> = if kinds.iter().any(|k| k == "Email") {
        inner
            .store
            .changes(account, "Email", since, 200)
            .await
            .map(|c| c.created.into_iter().chain(c.updated).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    for session in sessions {
        let subscribed: Vec<String> = session.subscriptions.lock().expect("subscriptions").iter().cloned().collect();
        if mailboxes_came_or_went {
            session.notify(&json!({ "jsonrpc": "2.0", "method": "notifications/resources/list_changed" }));
        }
        if subscribed.is_empty() {
            continue;
        }
        // Mail the connection can't see sends nothing.
        let mut mail_seen = mail && changed_emails.is_empty();
        if !changed_emails.is_empty()
            && let Ok(Some(connection)) = inner.store.mcp_connection(account, session.connection_id).await
            && let Ok(Some(person)) = inner.store.account_by_id(account).await
        {
            let view = View::load(&inner.store, &person, &connection).await;
            mail_seen = !view.emails(&inner.store, &changed_emails).await.is_empty();
        }
        let mut touched: Vec<String> = Vec::new();
        for uri in &subscribed {
            let hit = match uri.as_str() {
                "uwumail://mailboxes" => mail_seen,
                "uwumail://today" => mail_seen || kinds.iter().any(|k| k == "CalendarEvent" || k == "McpApproval"),
                "uwumail://calendar/week" => kinds.iter().any(|k| k == "CalendarEvent"),
                "uwumail://identities" | "uwumail://signatures" => kinds.iter().any(|k| k == "Identity"),
                "uwumail://approvals" => kinds.iter().any(|k| k == "McpApproval"),
                "uwumail://news/unread" => kinds.iter().any(|k| k == "NewsItem" || k == "NewsSource"),
                other => other.starts_with("uwumail://mailbox/") && mail_seen,
            };
            if hit {
                touched.push(uri.clone());
            }
        }
        let mut dirty = session.dirty.lock().expect("dirty");
        for uri in touched {
            dirty.entry(uri).or_insert_with(Instant::now);
        }
    }
    flush(inner);
}

/// Sends the notifications that are due.
pub fn flush(inner: &Inner) {
    let sessions: Vec<Arc<Session>> = inner.sessions.lock().expect("sessions").values().cloned().collect();
    for session in sessions {
        let mut dirty = session.dirty.lock().expect("dirty");
        if dirty.is_empty() {
            continue;
        }
        let mut sent = session.sent.lock().expect("sent");
        let due: Vec<String> =
            dirty.keys().filter(|uri| sent.get(*uri).is_none_or(|at| at.elapsed() >= NOTIFY_EVERY)).cloned().collect();
        for uri in due {
            dirty.remove(&uri);
            sent.insert(uri.clone(), Instant::now());
            session.notify(
                &json!({ "jsonrpc": "2.0", "method": "notifications/resources/updated", "params": { "uri": uri } }),
            );
        }
    }
}
