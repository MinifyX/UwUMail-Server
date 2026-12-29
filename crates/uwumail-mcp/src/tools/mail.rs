//! Mail tools (docs/mcp.md, "Tools → Mail").

use std::collections::{BTreeMap, HashMap, HashSet};

use base64::Engine;
use mail_parser::MimeHeaders;
use serde_json::{Map, Value, json};
use uwumail_store::{AI_DRAFT_KEYWORD, EmailAddress, EmailRecord, NOT_FOR_AI_KEYWORD};

use super::{
    Call, FENCE_NOTE, IMAGETEXT, MAIL, MASKED, Output, SUBMISSION, Tool, ToolError, ToolResult, UndoResult, Undone,
    account_id, boolean, number, parse_id, required, schema, string, strings,
};
use crate::content::{html_to_text, tidy, window};
use crate::trust::{self, Trust};

const MAX_HITS_DEFAULT: u64 = 20;
const PREVIEW_CHARS: usize = 200;
/// How much of a body a preview is made from.
const PREVIEW_SOURCE_BYTES: u64 = 64 * 1024;

pub(crate) fn tools() -> Vec<Tool> {
    let ids = json!({ "type": "array", "items": { "type": "string" }, "maxItems": 100,
        "description": "Mail ids (e…) or thread ids (t…)" });
    let addresses = json!({ "type": "array", "items": { "type": "string" },
        "description": "Addresses, as \"Name <a@example.com>\" or a@example.com" });
    vec![
        Tool::read(
            "list_mailboxes",
            "List folders",
            "mcp:mail.read",
            "The folders the assistant may see: the person's own and the open shared mailboxes, with counts.",
            schema(json!({}), &[]),
        ),
        Tool::read(
            "search_mail",
            "Search mail",
            "mcp:mail.read",
            &format!(
                "Full-text search with filters, newest first. Searches the person's own mailbox unless accountId \
                 or mailboxId names a shared one (see list_mailboxes). Each hit carries `trust`. Search results do \
                 not lock the conversation. {FENCE_NOTE}"
            ),
            schema(
                json!({
                    "query": { "type": "string", "description": "Words, as in the webmail's search" },
                    "from": { "type": "string" }, "to": { "type": "string" },
                    "mailboxId": { "type": "string" }, "label": { "type": "string", "description": "A label's name" },
                    "after": { "type": "string", "description": "Date or date-time" },
                    "before": { "type": "string", "description": "Date or date-time" },
                    "unread": { "type": "boolean" }, "flagged": { "type": "boolean" }, "hasAttachment": { "type": "boolean" },
                    "collapseThreads": { "type": "boolean", "default": true },
                    "accountId": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 },
                    "cursor": { "type": "string" },
                }),
                &[],
            ),
        ),
        Tool::read(
            "get_email",
            "Read a mail",
            "mcp:mail.read",
            &format!(
                "One mail: headers, text (plain text; hidden text of HTML mail removed), attachments, trust. Long \
                 mails come in parts: go on with `offset`. Reading a mail from a stranger locks this conversation \
                 for changes. {FENCE_NOTE}"
            ),
            schema(
                json!({ "id": { "type": "string" }, "offset": { "type": "integer", "minimum": 0 },
                        "maxChars": { "type": "integer", "minimum": 100, "maximum": 20000 } }),
                &["id"],
            ),
        ),
        Tool::read(
            "get_thread",
            "Read a conversation",
            "mcp:mail.read",
            &format!(
                "A whole conversation, oldest first. Older mails are shortened first and quoted text is left out, \
                 so the newest come whole. {FENCE_NOTE}"
            ),
            schema(
                json!({ "threadId": { "type": "string" }, "maxChars": { "type": "integer", "minimum": 500, "maximum": 20000 } }),
                &["threadId"],
            ),
        ),
        Tool::read(
            "get_attachment",
            "Get an attachment",
            "mcp:mail.read",
            &format!(
                "An attachment as text (plain text, HTML, calendar, vCard, text in pictures; PDF and Office text is \
                 not extracted), as a picture, or as a file link to read with resources/read. {FENCE_NOTE}"
            ),
            schema(
                json!({ "emailId": { "type": "string" }, "partId": { "type": "string" },
                        "as": { "type": "string", "enum": ["text", "image", "file"] },
                        "offset": { "type": "integer", "minimum": 0 } }),
                &["emailId", "partId", "as"],
            ),
        ),
        Tool::write(
            "create_draft",
            "Write a draft",
            "mcp:mail.write",
            "A new draft in Drafts, also as a reply or forward. Plain text; the person's signature is added. \
             Nothing is sent: use send_draft.",
            schema(
                json!({
                    "from": { "type": "string", "description": "An identity's address; the default one when left out" },
                    "to": addresses, "cc": addresses, "bcc": addresses,
                    "subject": { "type": "string" }, "text": { "type": "string" },
                    "replyToEmailId": { "type": "string" }, "forwardEmailId": { "type": "string" },
                    "attachments": { "type": "array", "items": { "type": "object",
                        "properties": { "emailId": { "type": "string" }, "partId": { "type": "string" } },
                        "required": ["emailId", "partId"] } },
                }),
                &[],
            ),
        ),
        Tool::write(
            "update_draft",
            "Change a draft",
            "mcp:mail.write",
            "Change a draft the assistant wrote (only those; one the person edited since gives draft_in_use). \
             Fields left out stay as they are.",
            schema(
                json!({
                    "id": { "type": "string" }, "from": { "type": "string" },
                    "to": addresses, "cc": addresses, "bcc": addresses,
                    "subject": { "type": "string" }, "text": { "type": "string" },
                }),
                &["id"],
            ),
        ),
        Tool::write(
            "send_draft",
            "Send a draft",
            "mcp:mail.send",
            "Ask to send a draft. To known people the person may say yes right in the client; anything else waits \
             for their yes in UwUMail (status pending with an approvalId).",
            schema(json!({ "id": { "type": "string" } }), &["id"]),
        )
        .destructive()
        .open_world(),
        Tool::write(
            "move_emails",
            "Move mails",
            "mcp:mail.write",
            "Move mails or whole threads to a folder (Trash and Archive included; can be undone).",
            schema(
                json!({ "ids": ids, "mailboxId": { "type": "string" },
                        "role": { "type": "string", "enum": ["inbox", "archive", "trash", "junk"] } }),
                &["ids"],
            ),
        ),
        Tool::write(
            "set_email_flags",
            "Mark mails",
            "mcp:mail.write",
            "Mark mails or threads read/unread and flagged/unflagged.",
            schema(json!({ "ids": ids, "read": { "type": "boolean" }, "flagged": { "type": "boolean" } }), &["ids"]),
        ),
        Tool::write(
            "set_email_labels",
            "Label mails",
            "mcp:mail.write",
            "Add and remove labels (by name, see list_labels) on mails or threads.",
            schema(
                json!({ "ids": ids,
                        "add": { "type": "array", "items": { "type": "string" } },
                        "remove": { "type": "array", "items": { "type": "string" } } }),
                &["ids"],
            ),
        ),
        Tool::write(
            "delete_emails",
            "Delete mails for good",
            "mcp:mail.delete",
            "Ask to delete mails for good. Always waits for the person's yes in UwUMail. To throw mail away, \
             move it to Trash instead.",
            schema(json!({ "ids": ids }), &["ids"]),
        )
        .destructive(),
        Tool::write(
            "empty_trash",
            "Empty Trash",
            "mcp:mail.delete",
            "Ask to empty Trash. Always waits for the person's yes in UwUMail.",
            schema(json!({}), &[]),
        )
        .destructive(),
    ]
}

pub(crate) async fn run(call: &mut Call<'_>, name: &str, args: &Value) -> Option<ToolResult> {
    Some(match name {
        "list_mailboxes" => list_mailboxes(call).await,
        "search_mail" => search_mail(call, args).await,
        "get_email" => get_email(call, args).await,
        "get_thread" => get_thread(call, args).await,
        "get_attachment" => get_attachment(call, args).await,
        "create_draft" => create_draft(call, args).await,
        "update_draft" => update_draft(call, args).await,
        "send_draft" => send_draft(call, args).await,
        "move_emails" => move_emails(call, args).await,
        "set_email_flags" => set_flags(call, args).await,
        "set_email_labels" => set_labels(call, args).await,
        "delete_emails" => delete_emails(call, args).await,
        "empty_trash" => empty_trash(call).await,
        _ => return None,
    })
}

// ---- Shared helpers ----

/// A folder as the assistant sees it.
#[derive(Debug, Clone)]
pub(crate) struct Folder {
    pub account: i64,
    pub id: i64,
    pub name: String,
    pub role: Option<String>,
    pub parent: Option<i64>,
    pub total: u64,
    pub unread: u64,
}

impl Folder {
    pub fn to_json(&self, owner: Option<&str>) -> Value {
        json!({
            "id": format!("m{}", self.id),
            "name": self.name,
            "role": self.role,
            "parentId": self.parent.map(|p| format!("m{p}")),
            "total": self.total,
            "unread": self.unread,
            "accountId": account_id(self.account),
            "owner": owner,
        })
    }
}

/// The folders the assistant sees, of every account it sees.
pub(crate) async fn folders(call: &mut Call<'_>) -> Result<Vec<Folder>, ToolError> {
    let view = call.view().await.clone();
    let mut out = Vec::new();
    for account in view.accounts() {
        let answer =
            call.method(&[MAIL], "Mailbox/get", json!({ "accountId": account_id(account), "ids": null })).await;
        let Ok(answer) = answer else { continue };
        // Counts of what the assistant may see, not JMAP's (which count hidden mail too).
        let counts = call.store().mcp_visible_counts(account, view.hidden_in(account)).await?;
        for mailbox in answer["list"].as_array().into_iter().flatten() {
            let Some(id) = mailbox["id"].as_str().and_then(|id| parse_id('m', id)) else { continue };
            if !view.mailbox_visible(account, id) {
                continue;
            }
            out.push(Folder {
                account,
                id,
                name: mailbox["name"].as_str().unwrap_or("").to_owned(),
                role: mailbox["role"].as_str().map(str::to_owned),
                parent: mailbox["parentId"].as_str().and_then(|p| parse_id('m', p)),
                total: counts.get(&id).map_or(0, |c| c.0),
                unread: counts.get(&id).map_or(0, |c| c.1),
            });
        }
    }
    Ok(out)
}

/// An account's folder with a role, visible or not.
async fn role_folder(call: &Call<'_>, account: i64, role: &str) -> Option<i64> {
    let answer =
        call.method(&[MAIL], "Mailbox/get", json!({ "accountId": account_id(account), "ids": null })).await.ok()?;
    answer["list"]
        .as_array()?
        .iter()
        .find(|m| m["role"].as_str() == Some(role))
        .and_then(|m| m["id"].as_str())
        .and_then(|id| parse_id('m', id))
}

/// Mails from `ids` (mails or threads), visible ones only, at most the policy's number.
async fn targets(call: &mut Call<'_>, args: &Value) -> Result<Vec<(i64, EmailRecord)>, ToolError> {
    let ids = strings(args, "ids")?;
    if ids.is_empty() {
        return Err(ToolError::invalid("ids", "name at least one mail or thread"));
    }
    let max = call.policy.max_ids_per_call as usize;
    if ids.len() > max {
        return Err(ToolError::new("limit_reached", format!("At most {max} ids per call.")).with("limit", json!(max)));
    }
    let view = call.view().await.clone();
    let mut emails: Vec<i64> = Vec::new();
    for id in &ids {
        if let Some(n) = parse_id('e', id) {
            emails.push(n);
        } else if let Some(thread) = parse_id('t', id) {
            for account in view.accounts() {
                let found = call.store().thread_email_ids(account, thread).await.unwrap_or_default();
                if !found.is_empty() {
                    emails.extend(found);
                    break;
                }
            }
        } else {
            return Err(ToolError::invalid("ids", format!("{id} is not a mail or thread id")));
        }
    }
    emails.sort_unstable();
    emails.dedup();
    if emails.len() > max {
        return Err(ToolError::new("limit_reached", format!("These threads hold more than {max} mails.")));
    }
    let found = view.emails(call.store(), &emails).await;
    if found.is_empty() {
        return Err(ToolError::not_found("No such mail"));
    }
    Ok(found)
}

fn address_json(list: &[EmailAddress]) -> Value {
    Value::Array(list.iter().map(|a| json!({ "name": a.name, "email": a.email })).collect())
}

/// The bare addresses, for text outside the fence: display names are the sender's words.
fn addresses_only(list: &[EmailAddress]) -> String {
    list.iter().map(|a| a.email.as_str()).collect::<Vec<_>>().join(", ")
}

/// The sender and recipients with their names, for inside the fence.
fn people(record: &EmailRecord) -> String {
    let mut out = format!("From: {}\nTo: {}", tidy(&address_text(&record.from)), tidy(&address_text(&record.to)));
    if !record.cc.is_empty() {
        out.push_str(&format!("\nCc: {}", tidy(&address_text(&record.cc))));
    }
    out
}

fn address_text(list: &[EmailAddress]) -> String {
    list.iter()
        .map(|a| match &a.name {
            Some(name) if !name.is_empty() => format!("{name} <{}>", a.email),
            _ => a.email.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Label names by keyword, for an account; the *Not for AI* label left out.
async fn label_names(call: &Call<'_>, account: i64) -> HashMap<String, String> {
    call.store()
        .assist_labels(account)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|l| l.keyword != NOT_FOR_AI_KEYWORD)
        .map(|l| (l.keyword, l.name))
        .collect()
}

fn labels_of(record: &EmailRecord, names: &HashMap<String, String>) -> Vec<String> {
    record.keywords.iter().filter_map(|k| names.get(k).cloned()).collect()
}

/// What starts a forwarded mail in a draft.
pub(crate) const FORWARDED: &str = "---------- Forwarded message ----------";

/// Locks the session when a mail whose content goes into a draft would lock it on reading.
async fn lock_for_quote(
    call: &mut Call<'_>,
    record: &EmailRecord,
    mismatched: &[(String, String)],
) -> Result<(), ToolError> {
    let raw = call.store().blob(&record.blob).await?;
    if trust_of(call, record, &raw, mismatched).await.locks() {
        call.lock();
    }
    Ok(())
}

/// The trust facts of a mail, from its raw message.
pub(crate) async fn trust_of(
    call: &mut Call<'_>,
    record: &EmailRecord,
    raw: &[u8],
    mismatched: &[(String, String)],
) -> Trust {
    let in_junk = call.view().await.in_junk(record);
    trust::assess(call.store(), call.inner.jmap.hostname(), call.account.id, record, raw, in_junk, mismatched).await
}

/// The attributes of a mail's fence.
fn fence_attrs<'a>(record: &'a EmailRecord, trust: &'a Trust) -> Vec<(&'static str, &'a str)> {
    vec![("from", record.from.first().map_or("", |a| a.email.as_str())), ("trust", trust.label())]
}

// ---- Reading ----

async fn list_mailboxes(call: &mut Call<'_>) -> ToolResult {
    let folders = folders(call).await?;
    let view = call.view().await.clone();
    let owner = |account: i64| view.shared_account(account).map(|s| s.login.clone());
    let list: Vec<Value> = folders.iter().map(|f| f.to_json(owner(f.account).as_deref())).collect();
    let text = folders
        .iter()
        .map(|f| {
            format!(
                "m{} {}{}{} — {} mails, {} unread{}",
                f.id,
                // A shared folder's name is its owner's words.
                match owner(f.account) {
                    Some(o) => call.fence(&tidy(&f.name), &[("from", o.as_str()), ("trust", "shared")]),
                    None => f.name.clone(),
                },
                f.role.as_ref().map(|r| format!(" ({r})")).unwrap_or_default(),
                owner(f.account).map(|o| format!(" [shared by {o}, account a{}]", f.account)).unwrap_or_default(),
                f.total,
                f.unread,
                if view.may_write(f.account) { "" } else { ", read only" },
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(Output::new(text, json!({ "mailboxes": list })))
}

/// Parses a date or date-time argument into a JMAP UTCDate.
pub(crate) fn utc_date(field: &str, value: &str) -> Result<String, ToolError> {
    if let Ok(time) = chrono::DateTime::parse_from_rfc3339(value) {
        return Ok(time.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string());
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        return Ok(format!("{}T00:00:00Z", date.format("%Y-%m-%d")));
    }
    Err(ToolError::invalid(field, "must be a date (YYYY-MM-DD) or an RFC 3339 time"))
}

pub(crate) async fn search_mail(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let view = call.view().await.clone();
    let max = u64::from(call.policy.max_search_hits).max(1);
    let limit = number(args, "limit")?.unwrap_or(MAX_HITS_DEFAULT).clamp(1, max);
    let position: u64 = match string(args, "cursor")? {
        Some(cursor) => cursor.parse().map_err(|_| ToolError::invalid("cursor", "not a cursor of this tool"))?,
        None => 0,
    };
    let mut account = match string(args, "accountId")? {
        Some(id) => parse_id('a', &id)
            .filter(|a| view.accounts().contains(a))
            .ok_or_else(|| ToolError::not_found("The account"))?,
        None => view.own,
    };
    let mut conditions: Vec<Value> = Vec::new();
    if let Some(mailbox) = string(args, "mailboxId")? {
        let id = parse_id('m', &mailbox).ok_or_else(|| ToolError::invalid("mailboxId", "not a folder id"))?;
        let folders = folders(call).await?;
        let folder = folders.iter().find(|f| f.id == id).ok_or_else(|| ToolError::not_found("The folder"))?;
        account = folder.account;
        conditions.push(json!({ "inMailbox": mailbox }));
    }
    let hidden = view.hidden_in(account);
    if !hidden.is_empty() {
        conditions.push(json!({ "inMailboxOtherThan": hidden.iter().map(|m| format!("m{m}")).collect::<Vec<_>>() }));
    }
    conditions.push(json!({ "notKeyword": NOT_FOR_AI_KEYWORD }));
    for (key, filter) in [("query", "text"), ("from", "from"), ("to", "to")] {
        if let Some(value) = string(args, key)?.filter(|v| !v.trim().is_empty()) {
            conditions.push(json!({ filter: value }));
        }
    }
    if let Some(label) = string(args, "label")? {
        let names = label_names(call, account).await;
        let keyword = names
            .iter()
            .find(|(_, name)| name.eq_ignore_ascii_case(label.trim()))
            .map(|(k, _)| k.clone())
            .ok_or_else(|| ToolError::not_found("The label"))?;
        conditions.push(json!({ "hasKeyword": keyword }));
    }
    if let Some(after) = string(args, "after")? {
        conditions.push(json!({ "after": utc_date("after", &after)? }));
    }
    if let Some(before) = string(args, "before")? {
        conditions.push(json!({ "before": utc_date("before", &before)? }));
    }
    match boolean(args, "unread")? {
        Some(true) => conditions.push(json!({ "notKeyword": "$seen" })),
        Some(false) => conditions.push(json!({ "hasKeyword": "$seen" })),
        None => {}
    }
    match boolean(args, "flagged")? {
        Some(true) => conditions.push(json!({ "hasKeyword": "$flagged" })),
        Some(false) => conditions.push(json!({ "notKeyword": "$flagged" })),
        None => {}
    }
    if let Some(has) = boolean(args, "hasAttachment")? {
        conditions.push(json!({ "hasAttachment": has }));
    }
    let collapse = boolean(args, "collapseThreads")?.unwrap_or(true);
    // Mails of threads with *Not for AI* are dropped afterwards, so ask for a few more.
    let answer = call
        .method(
            &[MAIL],
            "Email/query",
            json!({
                "accountId": account_id(account),
                "filter": { "operator": "AND", "conditions": conditions },
                "sort": [{ "property": "receivedAt", "isAscending": false }],
                "collapseThreads": collapse,
                "position": position,
                "limit": limit + 10,
                "calculateTotal": true,
            }),
        )
        .await?;
    let ids: Vec<i64> = answer["ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .filter_map(|v| parse_id('e', v))
        .collect();
    let total = answer["total"].as_u64();
    let records = call.store().emails_by_ids(account, ids.clone()).await?;
    let records = view.visible(call.store(), account, records).await;
    // The cursor goes on after the last mail looked at, kept or not.
    let mut consumed = 0u64;
    let mut kept = Vec::new();
    for id in &ids {
        if kept.len() as u64 >= limit {
            break;
        }
        consumed += 1;
        if let Some(record) = records.iter().find(|r| r.id == *id) {
            kept.push(record.clone());
        }
    }
    let more = ids.len() as u64 > consumed || total.is_some_and(|t| position + consumed < t);
    let next = more.then(|| (position + consumed).to_string());
    let names = label_names(call, account).await;
    let mut hits = Vec::new();
    let mut lines = Vec::new();
    for record in &kept {
        let raw = call.store().blob(&record.blob).await.unwrap_or_default();
        let trust = trust_of(call, record, &raw, &[]).await;
        // Only the thread's mails the assistant may see.
        let thread = call.store().thread_email_ids(account, record.thread_id).await.unwrap_or_default();
        let thread = call.store().emails_by_ids(account, thread).await.unwrap_or_default();
        let thread_size = view.visible(call.store(), account, thread).await.len().max(1);
        // The preview from what the person sees (the HTML, hidden text out), not the stored one.
        let preview = match Box::pin(body_upto(call, account, record.id, PREVIEW_SOURCE_BYTES)).await {
            Ok((body, _)) => body.text,
            Err(_) => String::new(),
        };
        let preview: String =
            preview.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(PREVIEW_CHARS).collect();
        let subject = tidy(&record.subject);
        let received = call.time(record.received_at).await;
        let labels = labels_of(record, &names);
        let unread = !record.keywords.iter().any(|k| k == "$seen");
        let flagged = record.keywords.iter().any(|k| k == "$flagged");
        let attrs = fence_attrs(record, &trust);
        lines.push(format!(
            "e{} (thread t{}, {}{}{}) from {} on {}, trust: {}{}\n{}",
            record.id,
            record.thread_id,
            if unread { "unread" } else { "read" },
            if flagged { ", flagged" } else { "" },
            if thread_size > 1 { format!(", {thread_size} in thread") } else { String::new() },
            addresses_only(&record.from),
            received,
            trust.label(),
            if labels.is_empty() { String::new() } else { format!(", labels: {}", labels.join(", ")) },
            call.fence(&format!("{}\nSubject: {subject}\n{preview}", people(record)), &attrs),
        ));
        hits.push(json!({
            "id": format!("e{}", record.id),
            "threadId": format!("t{}", record.thread_id),
            "accountId": account_id(account),
            "mailboxIds": record.mailbox_ids.iter().filter(|m| view.mailbox_visible(account, **m)).map(|m| format!("m{m}")).collect::<Vec<_>>(),
            "from": address_json(&record.from),
            "to": address_json(&record.to),
            "subject": subject,
            "receivedAt": received,
            "preview": preview,
            "labels": labels,
            "unread": unread,
            "flagged": flagged,
            "hasAttachment": record.has_attachment,
            "threadSize": thread_size,
            "trust": trust.to_json(),
        }));
    }
    let text = if lines.is_empty() { "No mail found.".to_owned() } else { lines.join("\n\n") };
    Ok(Output::new(text, json!({ "hits": hits, "nextCursor": next })))
}

/// A mail's text as the assistant gets it.
pub(crate) struct Body {
    pub text: String,
    pub hidden_removed: usize,
    pub mismatched: Vec<(String, String)>,
    pub attachments: Vec<Value>,
}

/// Reads a mail's body and attachments through JMAP.
async fn body(call: &Call<'_>, account: i64, id: i64) -> Result<(Body, Value), ToolError> {
    body_upto(call, account, id, 2_000_000).await
}

/// The same with at most `max` bytes of each body part (for previews).
async fn body_upto(call: &Call<'_>, account: i64, id: i64, max: u64) -> Result<(Body, Value), ToolError> {
    let answer = call
        .method(
            &[MAIL],
            "Email/get",
            json!({
                "accountId": account_id(account),
                "ids": [format!("e{id}")],
                "properties": ["id", "textBody", "htmlBody", "attachments", "bodyValues", "replyTo"],
                "fetchTextBodyValues": true,
                "fetchHTMLBodyValues": true,
                "maxBodyValueBytes": max,
            }),
        )
        .await?;
    let email = answer["list"].get(0).cloned().ok_or_else(|| ToolError::not_found("The mail"))?;
    let parts = |key: &str| -> Vec<(String, String)> {
        email[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some((p["partId"].as_str()?.to_owned(), p["type"].as_str().unwrap_or("").to_ascii_lowercase()))
            })
            .collect()
    };
    let (text_parts, html_parts) = (parts("textBody"), parts("htmlBody"));
    let value = |part: &str| email["bodyValues"][part]["value"].as_str().unwrap_or("").to_owned();
    let html_is_own = html_parts != text_parts && html_parts.iter().any(|(_, kind)| kind == "text/html");
    let mut out = Body { text: String::new(), hidden_removed: 0, mismatched: Vec::new(), attachments: Vec::new() };
    // What the person sees is the HTML; a text part beside it can say anything.
    for (part, kind) in if html_is_own { &html_parts } else { &text_parts } {
        if kind == "text/html" {
            let converted = html_to_text(&value(part));
            out.hidden_removed += converted.hidden_removed;
            out.mismatched.extend(converted.mismatched_links);
            out.text.push_str(&converted.text);
        } else {
            out.text.push_str(&tidy(&value(part)));
        }
        out.text.push('\n');
    }
    out.text = out.text.trim_end().to_owned();
    for attachment in email["attachments"].as_array().into_iter().flatten() {
        let kind = attachment["type"].as_str().unwrap_or("application/octet-stream").to_ascii_lowercase();
        out.attachments.push(json!({
            "partId": attachment["partId"],
            "name": attachment["name"],
            "type": kind,
            "size": attachment["size"],
            "readable": readable(&kind),
        }));
    }
    Ok((out, email))
}

fn readable(kind: &str) -> &'static str {
    if kind.starts_with("image/") {
        "image"
    } else if kind.starts_with("text/") || kind == "application/ics" || kind == "application/xhtml+xml" {
        "text"
    } else {
        "file"
    }
}

/// One header of the raw message.
fn header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.chars().take(500).collect())
}

pub(crate) async fn get_email(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = parse_id('e', &required(args, "id")?).ok_or_else(|| ToolError::not_found("The mail"))?;
    let view = call.view().await.clone();
    let (account, record) = view.email(call.store(), id).await.ok_or_else(|| ToolError::not_found("The mail"))?;
    let offset = number(args, "offset")?.unwrap_or(0) as usize;
    let max =
        number(args, "maxChars")?.map_or(call.policy.max_chars, |m| (m as u32).min(call.policy.max_chars)) as usize;
    let (body, email) = body(call, account, id).await?;
    let raw = call.store().blob(&record.blob).await?;
    let headers = trust::headers(&raw);
    let trust = trust_of(call, &record, &raw, &body.mismatched).await;
    if trust.locks() {
        call.lock();
    }
    let (part, next) = window(&body.text, offset, max);
    let reply_to = email["replyTo"].as_array().filter(|r| !r.is_empty()).cloned();
    let date = call.time(record.sent_at.unwrap_or(record.received_at)).await;
    let received = call.time(record.received_at).await;
    let invitation = body
        .attachments
        .iter()
        .any(|a| a["type"].as_str().is_some_and(|t| t == "text/calendar" || t == "application/ics"));
    let names = label_names(call, account).await;
    let attrs = fence_attrs(&record, &trust);
    let mut text = format!(
        "e{} in thread t{}\nFrom: {}\nTo: {}{}\nDate: {}\nTrust: {}{}\n",
        record.id,
        record.thread_id,
        addresses_only(&record.from),
        addresses_only(&record.to),
        if record.cc.is_empty() { String::new() } else { format!("\nCc: {}", addresses_only(&record.cc)) },
        date,
        trust.label(),
        trust.warning.as_ref().map(|w| format!(" — {w}")).unwrap_or_default(),
    );
    if body.hidden_removed > 0 {
        text.push_str(&format!("Hidden text removed: {} characters\n", body.hidden_removed));
    }
    text.push_str(&call.fence(&format!("{}\nSubject: {}\n\n{}", people(&record), record.subject, part), &attrs));
    if let Some(next) = next {
        text.push_str(&format!("\n(truncated; go on with offset {next})"));
    }
    if !body.attachments.is_empty() {
        let list: Vec<String> = body
            .attachments
            .iter()
            .map(|a| {
                format!(
                    "part {} ({}, {} bytes, readable as {})",
                    a["partId"].as_str().unwrap_or("?"),
                    a["type"].as_str().unwrap_or(""),
                    a["size"],
                    a["readable"].as_str().unwrap_or("")
                )
            })
            .collect();
        let files: Vec<String> = body.attachments.iter().map(|a| a["name"].as_str().unwrap_or("").to_owned()).collect();
        text.push_str(&format!("\nAttachments: {}\n", list.join("; ")));
        text.push_str(&call.fence(&format!("File names: {}", files.join(" | ")), &attrs));
    }
    if invitation {
        text.push_str("\nThis mail carries a calendar invitation: see the calendar tools.");
    }
    Ok(Output::new(
        text,
        json!({
            "id": format!("e{}", record.id),
            "threadId": format!("t{}", record.thread_id),
            "accountId": account_id(account),
            "mailboxIds": record.mailbox_ids.iter().filter(|m| view.mailbox_visible(account, **m)).map(|m| format!("m{m}")).collect::<Vec<_>>(),
            "from": address_json(&record.from),
            "replyTo": reply_to,
            "to": address_json(&record.to),
            "cc": address_json(&record.cc),
            "date": date,
            "receivedAt": received,
            "subject": record.subject,
            "listId": header(&headers, "List-Id"),
            "listUnsubscribe": header(&headers, "List-Unsubscribe"),
            "text": part,
            "truncated": next.is_some(),
            "offset": next,
            "hiddenTextRemoved": body.hidden_removed,
            "attachments": body.attachments,
            "labels": labels_of(&record, &names),
            "invitation": invitation,
            "trust": trust.to_json(),
        }),
    )
    .ids(vec![format!("e{}", record.id)]))
}

async fn get_thread(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let thread = parse_id('t', &required(args, "threadId")?).ok_or_else(|| ToolError::not_found("The thread"))?;
    let budget =
        number(args, "maxChars")?.map_or(call.policy.max_chars, |m| (m as u32).min(call.policy.max_chars)) as usize;
    let view = call.view().await.clone();
    let mut found = None;
    for account in view.accounts() {
        let ids = call.store().thread_email_ids(account, thread).await.unwrap_or_default();
        if !ids.is_empty() {
            found = Some((account, ids));
            break;
        }
    }
    let (account, ids) = found.ok_or_else(|| ToolError::not_found("The thread"))?;
    let records = call.store().emails_by_ids(account, ids).await?;
    let mut records = view.visible(call.store(), account, records).await;
    if records.is_empty() {
        return Err(ToolError::not_found("The thread"));
    }
    records.sort_by_key(|r| (r.received_at, r.id));
    let mut mails = Vec::new();
    for record in &records {
        let (body, _) = body(call, account, record.id).await?;
        let raw = call.store().blob(&record.blob).await.unwrap_or_default();
        let trust = trust_of(call, record, &raw, &body.mismatched).await;
        if trust.locks() {
            call.lock();
        }
        let text = uwumail_assist::mail::without_quotes(&body.text);
        mails.push((record.clone(), trust, text, body.hidden_removed, body.attachments));
    }
    // The newest come whole; older ones get what is left.
    let mut left = budget;
    let mut texts: Vec<(String, bool)> = vec![(String::new(), false); mails.len()];
    for (index, (_, _, text, _, _)) in mails.iter().enumerate().rev() {
        let (part, next) = window(text, 0, left);
        left = left.saturating_sub(part.chars().count());
        let cut = next.is_some() || (part.is_empty() && !text.is_empty());
        texts[index] = (part, cut);
    }
    let mut lines = Vec::new();
    let mut list = Vec::new();
    for ((record, trust, _, hidden, attachments), (text, cut)) in mails.iter().zip(texts) {
        let date = call.time(record.sent_at.unwrap_or(record.received_at)).await;
        let attrs = fence_attrs(record, trust);
        lines.push(format!(
            "e{} from {} on {} (trust: {}){}\n{}",
            record.id,
            addresses_only(&record.from),
            date,
            trust.label(),
            if cut { " — shortened" } else { "" },
            call.fence(&format!("{}\nSubject: {}\n\n{}", people(record), record.subject, text), &attrs),
        ));
        list.push(json!({
            "id": format!("e{}", record.id),
            "from": address_json(&record.from),
            "to": address_json(&record.to),
            "cc": address_json(&record.cc),
            "date": date,
            "subject": record.subject,
            "text": text,
            "shortened": cut,
            "hiddenTextRemoved": hidden,
            "attachments": attachments,
            "trust": trust.to_json(),
        }));
    }
    Ok(Output::new(lines.join("\n\n"), json!({ "threadId": format!("t{thread}"), "emails": list }))
        .ids(records.iter().map(|r| format!("e{}", r.id)).collect()))
}

/// An attachment's bytes, type and name, by its JMAP `partId` (a part index).
pub(crate) struct Part {
    pub account: i64,
    pub record: EmailRecord,
    pub bytes: Vec<u8>,
    pub kind: String,
    pub name: Option<String>,
}

/// Finds a visible mail's attachment.
pub(crate) async fn part_bytes(call: &mut Call<'_>, email: i64, part: &str) -> Result<Part, ToolError> {
    let view = call.view().await.clone();
    let (account, record) = view.email(call.store(), email).await.ok_or_else(|| ToolError::not_found("The mail"))?;
    let index: u32 = part.parse().map_err(|_| ToolError::not_found("The attachment"))?;
    let raw = call.store().blob(&record.blob).await?;
    let message =
        uwumail_store::mime_limits::parse_message(&raw).ok_or_else(|| ToolError::not_found("The attachment"))?;
    // Only parts that are attachments, never the body or the whole message.
    if !message.attachments.contains(&index) {
        return Err(ToolError::not_found("The attachment"));
    }
    let found = message.parts.get(index as usize).ok_or_else(|| ToolError::not_found("The attachment"))?;
    let kind = found
        .content_type()
        .map(|t| match t.subtype() {
            Some(sub) => format!("{}/{}", t.ctype(), sub),
            None => t.ctype().to_string(),
        })
        .unwrap_or_else(|| "application/octet-stream".into())
        .to_ascii_lowercase();
    let name = found.attachment_name().map(str::to_owned);
    let bytes = found.contents().to_vec();
    Ok(Part { account, record, bytes, kind, name })
}

async fn get_attachment(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let email = parse_id('e', &required(args, "emailId")?).ok_or_else(|| ToolError::not_found("The mail"))?;
    let part_id = required(args, "partId")?;
    let mode = required(args, "as")?;
    let offset = number(args, "offset")?.unwrap_or(0) as usize;
    let Part { account, record, bytes, kind, name } = part_bytes(call, email, &part_id).await?;
    let raw = call.store().blob(&record.blob).await?;
    let trust = trust_of(call, &record, &raw, &[]).await;
    let attrs = fence_attrs(&record, &trust);
    let file_name = name.unwrap_or_default();
    let ids = vec![format!("e{email}")];
    // Reading a stranger's attachment locks, like reading their mail.
    let reads = mode != "file";
    if reads && (trust.locks() || trust.sender == "unknown") {
        call.lock();
    }
    match mode.as_str() {
        "file" => {
            if bytes.len() > call.policy.file_bytes as usize {
                return Err(ToolError::new("limit_reached", "The file is larger than files through resources may be."));
            }
            let uri = format!("uwumail://email/e{email}/part/{part_id}");
            let link = json!({ "type": "resource_link", "uri": uri, "name": file_name, "mimeType": kind, "size": bytes.len() });
            let mut output = Output::new(
                format!(
                    "The file is at {uri} (read it with resources/read).\n{}",
                    call.fence(&format!("File name: {file_name}"), &attrs)
                ),
                json!({ "uri": uri, "name": file_name, "type": kind, "size": bytes.len() }),
            )
            .ids(ids);
            output.extra.push(link);
            Ok(output)
        }
        "text" => {
            let text = if kind == "text/html" || kind == "application/xhtml+xml" {
                html_to_text(&String::from_utf8_lossy(&bytes)).text
            } else if readable(&kind) == "text" {
                tidy(&String::from_utf8_lossy(&bytes))
            } else if kind.starts_with("image/") {
                let source = format!("blob:p{}_{}", record.blob, part_id);
                let answer = call
                    .method(
                        &[MAIL, IMAGETEXT],
                        "Email/imageText",
                        json!({ "accountId": account_id(account), "emailId": format!("e{email}") }),
                    )
                    .await?;
                if answer["unavailable"].as_bool() == Some(true) {
                    return Err(ToolError::new(
                        "invalid_arguments",
                        "This server can't read text in pictures; use as=image.",
                    ));
                }
                answer["images"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|i| i["source"].as_str() == Some(source.as_str()))
                    .and_then(|i| i["text"].as_str())
                    .unwrap_or("")
                    .to_owned()
            } else {
                return Err(ToolError::invalid(
                    "as",
                    "this attachment can't be read as text on this server (PDF and Office text is not extracted); use as=file",
                ));
            };
            let (part_text, next) = window(&text, offset, call.policy.max_chars as usize);
            let mut fenced = call.fence(&format!("File: {file_name}\n\n{part_text}"), &attrs);
            if let Some(next) = next {
                fenced.push_str(&format!("\n(truncated; go on with offset {next})"));
            }
            Ok(Output::new(
                fenced,
                json!({ "name": file_name, "type": kind, "text": part_text, "truncated": next.is_some(),
                        "offset": next, "trust": trust.to_json() }),
            )
            .ids(ids))
        }
        "image" => {
            let (pixels, max_bytes) = (call.policy.image_pixels, call.policy.image_bytes);
            let refused =
                || ToolError::invalid("as", "this attachment is not a picture this server can show; use as=file");
            // One may take a few hundred MB while it is read: one at a time, and never on the runtime.
            let permit = DECODING.acquire().await.map_err(|_| refused())?;
            let (data, mime) = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                picture(&bytes, pixels, max_bytes)
            })
            .await
            .ok()
            .flatten()
            .ok_or_else(refused)?;
            let mut output = Output::new(
                call.fence(&format!("Picture: {file_name}"), &attrs),
                json!({ "name": file_name, "type": mime, "size": data.len(), "trust": trust.to_json() }),
            )
            .ids(ids);
            output.extra.push(json!({
                "type": "image",
                "data": base64::engine::general_purpose::STANDARD.encode(&data),
                "mimeType": mime,
            }));
            Ok(output)
        }
        _ => Err(ToolError::invalid("as", "text, image or file")),
    }
}

/// Pictures decoded at once, for the whole server.
static DECODING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
/// The largest width and height a picture may have, and the memory its decoder may take, as for
/// profile pictures.
const MAX_DIMENSION: u32 = uwumail_smtp::profile_pictures::MAX_DIMENSION;
const MAX_DECODER_BYTES: u64 = MAX_DIMENSION as u64 * MAX_DIMENSION as u64 * 4;

/// Decodes a stranger's picture within limits: a small file can claim to be a gigantic picture.
fn decode(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODER_BYTES);
    reader.limits(limits);
    reader.decode().ok()
}

/// A picture scaled down to `pixels` on the longer side and written as JPEG within `max_bytes`.
fn picture(bytes: &[u8], pixels: u32, max_bytes: u32) -> Option<(Vec<u8>, &'static str)> {
    let image = decode(bytes)?;
    let mut side = pixels.max(64);
    let mut quality = 85u8;
    for _ in 0..8 {
        let scaled = if image.width().max(image.height()) > side { image.thumbnail(side, side) } else { image.clone() };
        let mut out = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        image::DynamicImage::ImageRgb8(scaled.to_rgb8()).write_with_encoder(encoder).ok()?;
        if out.len() <= max_bytes as usize {
            return Some((out, "image/jpeg"));
        }
        side = side * 3 / 4;
        quality = quality.saturating_sub(10).max(40);
    }
    None
}

// ---- Drafts and sending ----

/// One address argument as a JMAP EmailAddress.
fn parse_address(field: &str, value: &str) -> Result<Value, ToolError> {
    let value = value.trim();
    let (name, email) = match (value.rfind('<'), value.ends_with('>')) {
        (Some(at), true) => {
            (value[..at].trim().trim_matches('"').to_owned(), value[at + 1..value.len() - 1].trim().to_owned())
        }
        _ => (String::new(), value.to_owned()),
    };
    let valid = email.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && domain.contains('.')
            && !email.chars().any(|c| c.is_whitespace() || c.is_control() || c == ',' || c == '<' || c == '>')
    });
    if !valid || email.len() > 254 || name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(ToolError::invalid(field, format!("{value} is not an address")));
    }
    Ok(json!({ "name": if name.is_empty() { Value::Null } else { json!(name) }, "email": email }))
}

fn address_args(args: &Value, field: &str) -> Result<Option<Vec<Value>>, ToolError> {
    if args.get(field).is_none_or(Value::is_null) {
        return Ok(None);
    }
    let list = strings(args, field)?;
    if list.len() > 100 {
        return Err(ToolError::invalid(field, "at most 100 addresses"));
    }
    list.iter().map(|a| parse_address(field, a)).collect::<Result<Vec<_>, _>>().map(Some)
}

/// The identities of an account: (JMAP id, name, address, text signature).
async fn identities(call: &Call<'_>, account: i64) -> Result<Vec<(String, String, String, String)>, ToolError> {
    let answer = call
        .method(&[MAIL, SUBMISSION], "Identity/get", json!({ "accountId": account_id(account), "ids": null }))
        .await?;
    Ok(answer["list"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| {
            (
                i["id"].as_str().unwrap_or("").to_owned(),
                i["name"].as_str().unwrap_or("").to_owned(),
                i["email"].as_str().unwrap_or("").to_lowercase(),
                i["textSignature"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect())
}

struct DraftParts {
    from: Value,
    to: Vec<Value>,
    cc: Vec<Value>,
    bcc: Vec<Value>,
    subject: String,
    text: String,
    in_reply_to: Option<Vec<String>>,
    references: Option<Vec<String>>,
    attachments: Vec<Value>,
}

/// The `Email/set` create of a draft.
fn draft_object(drafts: i64, parts: &DraftParts) -> Value {
    let mut keywords = Map::new();
    for keyword in ["$draft", "$seen", AI_DRAFT_KEYWORD] {
        keywords.insert(keyword.into(), json!(true));
    }
    let mut object = json!({
        "mailboxIds": { format!("m{drafts}"): true },
        "keywords": keywords,
        "from": [parts.from],
        "to": parts.to, "cc": parts.cc, "bcc": parts.bcc,
        "subject": parts.subject,
        "textBody": [{ "partId": "t", "type": "text/plain" }],
        "bodyValues": { "t": { "value": parts.text } },
    });
    if let Some(list) = &parts.in_reply_to {
        object["inReplyTo"] = json!(list);
    }
    if let Some(list) = &parts.references {
        object["references"] = json!(list);
    }
    if !parts.attachments.is_empty() {
        object["attachments"] = json!(parts.attachments);
    }
    object
}

/// The sender: the identity with `from`, or the person's main one.
async fn sender(call: &Call<'_>, from: Option<String>) -> Result<(Value, String), ToolError> {
    let identities = identities(call, call.account.id).await?;
    let wanted = from.map(|f| parse_address("from", &f)).transpose()?;
    let chosen = match &wanted {
        Some(w) => {
            let email = w["email"].as_str().unwrap_or("").to_lowercase();
            identities.iter().find(|i| i.2 == email)
        }
        None => identities.iter().find(|i| i.2 == call.account.login.to_lowercase()).or_else(|| identities.first()),
    };
    let chosen = chosen.ok_or_else(|| ToolError::invalid("from", "not one of the person's identities"))?;
    let name = if chosen.1.is_empty() { Value::Null } else { json!(chosen.1) };
    Ok((json!({ "name": name, "email": chosen.2 }), chosen.3.clone()))
}

fn attachment_ref(attachment: &Value) -> Value {
    json!({ "blobId": attachment["blobId"], "type": attachment["type"], "name": attachment["name"], "disposition": "attachment" })
}

async fn create_draft(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let (from, signature) = sender(call, string(args, "from")?).await?;
    let mut to = address_args(args, "to")?.unwrap_or_default();
    let cc = address_args(args, "cc")?.unwrap_or_default();
    let bcc = address_args(args, "bcc")?.unwrap_or_default();
    let mut subject = string(args, "subject")?.unwrap_or_default();
    let mut text = string(args, "text")?.unwrap_or_default();
    if subject.chars().count() > 998 || subject.chars().any(char::is_control) {
        return Err(ToolError::invalid("subject", "too long or not one line"));
    }
    if text.len() > 1_000_000 {
        return Err(ToolError::invalid("text", "too long"));
    }
    if !signature.trim().is_empty() {
        text.push_str("\n\n-- \n");
        text.push_str(signature.trim_end());
    }
    let (mut in_reply_to, mut references, mut attachments) = (None, None, Vec::new());
    let reply = string(args, "replyToEmailId")?;
    let forward = string(args, "forwardEmailId")?;
    if reply.is_some() && forward.is_some() {
        return Err(ToolError::invalid("forwardEmailId", "a draft replies or forwards, not both"));
    }
    if let Some(original) = reply.as_ref().or(forward.as_ref()) {
        let id = parse_id('e', original).ok_or_else(|| ToolError::not_found("The original mail"))?;
        let view = call.view().await.clone();
        let (account, record) =
            view.email(call.store(), id).await.ok_or_else(|| ToolError::not_found("The original mail"))?;
        let (body, email) = body(call, account, id).await?;
        lock_for_quote(call, &record, &body.mismatched).await?;
        let date = call.time(record.sent_at.unwrap_or(record.received_at)).await;
        if reply.is_some() {
            if to.is_empty() {
                let reply_to = email["replyTo"].as_array().filter(|r| !r.is_empty()).cloned();
                to = reply_to.unwrap_or_else(|| address_json(&record.from).as_array().cloned().unwrap_or_default());
            }
            if subject.is_empty() {
                subject = if record.subject.to_ascii_lowercase().starts_with("re:") {
                    record.subject.clone()
                } else {
                    format!("Re: {}", record.subject)
                };
            }
            if let Some(message_id) = &record.message_id {
                in_reply_to = Some(vec![message_id.clone()]);
                let mut refs = record.references.clone();
                refs.push(message_id.clone());
                references = Some(refs);
            }
            let quoted: String = body.text.lines().map(|l| format!("> {l}\n")).collect();
            text.push_str(&format!("\n\nOn {date}, {} wrote:\n{quoted}", address_text(&record.from)));
        } else {
            if subject.is_empty() {
                subject = format!("Fwd: {}", record.subject);
            }
            text.push_str(&format!(
                "\n\n{FORWARDED}\nFrom: {}\nDate: {date}\nSubject: {}\nTo: {}\n\n{}",
                address_text(&record.from),
                record.subject,
                address_text(&record.to),
                body.text
            ));
            attachments.extend(email["attachments"].as_array().into_iter().flatten().map(attachment_ref));
        }
    }
    for item in args.get("attachments").and_then(Value::as_array).into_iter().flatten() {
        let email = item["emailId"]
            .as_str()
            .and_then(|e| parse_id('e', e))
            .ok_or_else(|| ToolError::invalid("attachments", "emailId is missing"))?;
        let part = item["partId"].as_str().ok_or_else(|| ToolError::invalid("attachments", "partId is missing"))?;
        let view = call.view().await.clone();
        let (account, record) =
            view.email(call.store(), email).await.ok_or_else(|| ToolError::not_found("The attachment's mail"))?;
        let (body, original) = body(call, account, email).await?;
        lock_for_quote(call, &record, &body.mismatched).await?;
        let found = original["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["partId"].as_str() == Some(part))
            .ok_or_else(|| ToolError::not_found("The attachment"))?;
        attachments.push(attachment_ref(found));
    }
    let drafts =
        role_folder(call, call.account.id, "drafts").await.ok_or_else(|| ToolError::not_found("The Drafts folder"))?;
    let parts = DraftParts { from, to, cc, bcc, subject, text, in_reply_to, references, attachments };
    let created = call
        .set(
            &[MAIL],
            "Email/set",
            json!({ "accountId": account_id(call.account.id), "create": { "d": draft_object(drafts, &parts) } }),
        )
        .await?;
    let id = created["created"]["d"]["id"].as_str().and_then(|i| parse_id('e', i)).ok_or_else(ToolError::internal)?;
    call.store().record_mcp_draft(call.account.id, id, call.connection.id, &call.connection.name).await?;
    let record = call.store().email(call.account.id, id).await?;
    Ok(Output::new(
        format!("Draft e{id} saved in Drafts. Nothing was sent."),
        json!({ "id": format!("e{id}"), "threadId": format!("t{}", record.thread_id) }),
    )
    .ids(vec![format!("e{id}")])
    .undo(json!({ "kind": "mail.draftCreated", "account": call.account.id, "id": id, "blob": record.blob.as_str() })))
}

/// A draft of the assistant's, still as it made it.
async fn own_draft(call: &mut Call<'_>, id: &str) -> Result<EmailRecord, ToolError> {
    let id = parse_id('e', id).ok_or_else(|| ToolError::not_found("The draft"))?;
    let view = call.view().await.clone();
    let (account, record) = view.email(call.store(), id).await.ok_or_else(|| ToolError::not_found("The draft"))?;
    if account != call.account.id || !record.keywords.iter().any(|k| k == "$draft") {
        return Err(ToolError::not_found("The draft"));
    }
    if !record.keywords.iter().any(|k| k == AI_DRAFT_KEYWORD) {
        return Err(ToolError::new("draft_in_use", "The person edited this draft; it is theirs now."));
    }
    Ok(record)
}

async fn update_draft(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let old = own_draft(call, &required(args, "id")?).await?;
    let (body, email) = body(call, call.account.id, old.id).await?;
    let from = match string(args, "from")? {
        Some(f) => sender(call, Some(f)).await?.0,
        None => address_json(&old.from)
            .get(0)
            .cloned()
            .ok_or_else(|| ToolError::invalid("from", "the draft has no sender"))?,
    };
    let list = |v: &[EmailAddress]| address_json(v).as_array().cloned().unwrap_or_default();
    let subject = string(args, "subject")?.unwrap_or_else(|| old.subject.clone());
    if subject.chars().count() > 998 || subject.chars().any(char::is_control) {
        return Err(ToolError::invalid("subject", "too long or not one line"));
    }
    let parts = DraftParts {
        from,
        to: address_args(args, "to")?.unwrap_or_else(|| list(&old.to)),
        cc: address_args(args, "cc")?.unwrap_or_else(|| list(&old.cc)),
        bcc: address_args(args, "bcc")?.unwrap_or_else(|| list(&old.bcc)),
        subject,
        text: string(args, "text")?.unwrap_or(body.text),
        in_reply_to: (!old.in_reply_to.is_empty()).then(|| old.in_reply_to.clone()),
        references: (!old.references.is_empty()).then(|| old.references.clone()),
        attachments: email["attachments"].as_array().into_iter().flatten().map(attachment_ref).collect(),
    };
    let drafts = old.mailbox_ids.first().copied().ok_or_else(|| ToolError::not_found("The draft"))?;
    let answer = call
        .set(
            &[MAIL],
            "Email/set",
            json!({
                "accountId": account_id(call.account.id),
                "create": { "d": draft_object(drafts, &parts) },
                "destroy": [format!("e{}", old.id)],
            }),
        )
        .await?;
    let id = answer["created"]["d"]["id"].as_str().and_then(|i| parse_id('e', i)).ok_or_else(ToolError::internal)?;
    call.store().record_mcp_draft(call.account.id, id, call.connection.id, &call.connection.name).await?;
    let record = call.store().email(call.account.id, id).await?;
    Ok(Output::new(
        format!("Draft changed; it is now e{id}."),
        json!({ "id": format!("e{id}"), "replaced": format!("e{}", old.id) }),
    )
    .ids(vec![format!("e{}", old.id), format!("e{id}")])
    .undo(json!({
        "kind": "mail.draftUpdated", "account": call.account.id,
        "id": id, "blob": record.blob.as_str(),
        "old": { "blob": old.blob.as_str(), "mailboxIds": old.mailbox_ids, "keywords": old.keywords },
    })))
}

/// How a draft of the own account would go out: as the person, an alias of someone else or a
/// masked address.
async fn send_as(call: &Call<'_>, from: &str) -> &'static str {
    let masked = call
        .method(&[MASKED], "MaskedEmail/get", json!({ "accountId": account_id(call.account.id), "ids": null }))
        .await
        .ok()
        .and_then(|a| a["list"].as_array().cloned())
        .unwrap_or_default();
    if masked.iter().any(|m| m["email"].as_str().is_some_and(|e| e.eq_ignore_ascii_case(from))) {
        return "masked";
    }
    if call.store().account_owns_address(call.account.id, from).await.unwrap_or(false) {
        return "self";
    }
    "alias"
}

async fn send_draft(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = parse_id('e', &required(args, "id")?).ok_or_else(|| ToolError::not_found("The draft"))?;
    let view = call.view().await.clone();
    let (account, record) = view.email(call.store(), id).await.ok_or_else(|| ToolError::not_found("The draft"))?;
    if !record.keywords.iter().any(|k| k == "$draft") {
        return Err(ToolError::not_found("The draft"));
    }
    if !view.may_write(account) {
        return Err(ToolError::read_only());
    }
    let from = record
        .from
        .first()
        .map(|a| a.email.to_lowercase())
        .ok_or_else(|| ToolError::invalid("id", "the draft has no sender"))?;
    let recipients: Vec<&EmailAddress> = record.to.iter().chain(&record.cc).chain(&record.bcc).collect();
    if recipients.is_empty() {
        return Err(ToolError::invalid("id", "the draft has no recipients"));
    }
    let all: Vec<String> = recipients.iter().map(|a| a.email.to_lowercase()).collect();
    let known = call.store().known_addresses(call.account.id, all.clone()).await?;
    let send_as = if account != call.account.id { "shared" } else { send_as(call, &from).await };
    let identity = identities(call, account)
        .await?
        .into_iter()
        .find(|i| i.2 == from)
        .map(|i| i.0)
        .ok_or_else(|| ToolError::invalid("id", "the draft's sender is not one of the person's identities"))?;
    let drafts_folder = record.mailbox_ids.first().copied().unwrap_or_default();
    let sent = role_folder(call, account, "sent").await;
    let mut update = Map::new();
    update.insert(format!("mailboxIds/m{drafts_folder}"), Value::Null);
    if let Some(sent) = sent {
        update.insert(format!("mailboxIds/m{sent}"), json!(true));
    }
    update.insert("keywords/$draft".into(), Value::Null);
    let submission = json!({
        "accountId": account_id(account),
        "create": { "s": { "identityId": identity, "emailId": format!("e{id}") } },
        "onSuccessUpdateEmail": { "#s": update },
    });
    let to_text = recipients.iter().map(|a| a.email.as_str()).collect::<Vec<_>>().join(", ");
    let all_known = all.iter().all(|a| known.contains(a));
    // Enough in the client: as the person, no Bcc, every recipient known.
    if send_as == "self" && record.bcc.is_empty() && all_known {
        let message = format!("{} wants to send \"{}\" to {}. Send it?", call.connection.name, record.subject, to_text);
        if call.ask_yes(&message).await? {
            call.set(&[MAIL, SUBMISSION], "EmailSubmission/set", submission).await?;
            let mut output = Output::new(
                format!("Sent to {to_text}. It can still be stopped in the undo window, if the person has one."),
                json!({ "status": "sent", "id": format!("e{id}") }),
            )
            .ids(vec![format!("e{id}")]);
            output.result = Some("sent");
            return Ok(output);
        }
    }
    let (body, email) = body(call, account, id).await?;
    let with_known = |list: &[EmailAddress]| -> Vec<Value> {
        list.iter()
            .map(|a| json!({ "name": a.name, "email": a.email, "known": known.contains(&a.email.to_lowercase()) }))
            .collect()
    };
    let attachments: Vec<Value> = email["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| json!({ "name": a["name"], "type": a["type"], "size": a["size"] }))
        .collect();
    let details = json!({
        "emailId": format!("e{id}"),
        "from": { "name": record.from.first().and_then(|a| a.name.clone()), "email": from },
        "sendAs": send_as,
        "to": with_known(&record.to), "cc": with_known(&record.cc), "bcc": with_known(&record.bcc),
        "subject": record.subject,
        "text": body.text,
        "attachments": attachments,
    });
    let language = call.store().language_of(call.account.id).await.unwrap_or("en");
    let summary = super::summary::text(
        language,
        "send",
        &[("c", &call.connection.name), ("to", &to_text), ("subject", &record.subject)],
    );
    let action = json!({
        "using": [super::CORE, MAIL, SUBMISSION],
        "calls": [["EmailSubmission/set", submission, "c0"]],
        "bind": [{ "account": account, "email": id, "blob": record.blob.as_str() }],
    });
    let approval = call.approval("send", summary, details, action).await?;
    let mut output = call.pending(&approval, &format!("The mail to {to_text} is ready to go.")).await;
    output.ids = vec![format!("e{id}")];
    Ok(output)
}

// ---- Changing ----

async fn move_emails(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let mailbox = string(args, "mailboxId")?;
    let role = string(args, "role")?;
    if mailbox.is_none() && role.is_none() {
        return Err(ToolError::invalid("mailboxId", "name a folder or a role"));
    }
    let targets = targets(call, args).await?;
    let view = call.view().await.clone();
    let mut moved = Vec::new();
    let mut undo = Vec::new();
    for (account, records) in super::by_account(targets) {
        if !view.may_write(account) {
            return Err(ToolError::read_only());
        }
        let target = match (&mailbox, &role) {
            (Some(m), _) => {
                let id = parse_id('m', m).ok_or_else(|| ToolError::invalid("mailboxId", "not a folder id"))?;
                if !view.mailbox_visible(account, id) {
                    return Err(ToolError::not_found("The folder"));
                }
                id
            }
            (None, Some(role)) => {
                let id = role_folder(call, account, role).await.ok_or_else(|| ToolError::not_found("The folder"))?;
                // Into a folder it can't see only for Trash and Archive.
                if !view.mailbox_visible(account, id) && role != "trash" && role != "archive" {
                    return Err(ToolError::not_found("The folder"));
                }
                id
            }
            (None, None) => unreachable!("checked above"),
        };
        let mut update = Map::new();
        for record in &records {
            update.insert(format!("e{}", record.id), json!({ "mailboxIds": { format!("m{target}"): true } }));
            undo.push(json!({ "account": account, "id": record.id, "before": record.mailbox_ids, "after": [target] }));
            moved.push(format!("e{}", record.id));
        }
        call.set(&[MAIL], "Email/set", json!({ "accountId": account_id(account), "update": update })).await?;
    }
    Ok(Output::new(format!("Moved {} mails.", moved.len()), json!({ "moved": moved }))
        .ids(moved.clone())
        .undo(json!({ "kind": "mail.moved", "emails": undo })))
}

/// Sets keywords on mails; answers the touched ids and the undo entries.
async fn set_keywords(
    call: &mut Call<'_>,
    targets: Vec<(i64, EmailRecord)>,
    changes: &[(String, bool)],
) -> Result<(Vec<String>, Vec<Value>), ToolError> {
    let view = call.view().await.clone();
    let mut touched = Vec::new();
    let mut undo = Vec::new();
    for (account, records) in super::by_account(targets) {
        if !view.may_write(account) {
            return Err(ToolError::read_only());
        }
        let mut update = Map::new();
        for record in &records {
            let mut patch = Map::new();
            for (keyword, on) in changes {
                let had = record.keywords.iter().any(|k| k == keyword);
                if had != *on {
                    patch.insert(format!("keywords/{keyword}"), if *on { json!(true) } else { Value::Null });
                    undo.push(json!({ "account": account, "id": record.id, "keyword": keyword, "had": had }));
                }
            }
            if !patch.is_empty() {
                update.insert(format!("e{}", record.id), Value::Object(patch));
            }
            touched.push(format!("e{}", record.id));
        }
        if !update.is_empty() {
            call.set(&[MAIL], "Email/set", json!({ "accountId": account_id(account), "update": update })).await?;
        }
    }
    Ok((touched, undo))
}

async fn set_flags(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let mut changes = Vec::new();
    if let Some(read) = boolean(args, "read")? {
        changes.push(("$seen".to_owned(), read));
    }
    if let Some(flagged) = boolean(args, "flagged")? {
        changes.push(("$flagged".to_owned(), flagged));
    }
    if changes.is_empty() {
        return Err(ToolError::invalid("read", "set read or flagged"));
    }
    let targets = targets(call, args).await?;
    let (touched, undo) = set_keywords(call, targets, &changes).await?;
    Ok(Output::new(format!("Marked {} mails.", touched.len()), json!({ "updated": touched }))
        .ids(touched)
        .undo(json!({ "kind": "mail.keywords", "changes": undo })))
}

async fn set_labels(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let add = strings(args, "add")?;
    let remove = strings(args, "remove")?;
    if add.is_empty() && remove.is_empty() {
        return Err(ToolError::invalid("add", "add or remove at least one label"));
    }
    let targets = targets(call, args).await?;
    let accounts: HashSet<i64> = targets.iter().map(|(a, _)| *a).collect();
    if accounts.len() > 1 {
        return Err(ToolError::invalid("ids", "label mails of one mailbox at a time"));
    }
    let account = *accounts.iter().next().expect("at least one mail");
    let names = label_names(call, account).await;
    let keyword = |name: &str| -> Result<String, ToolError> {
        names
            .iter()
            .find(|(_, n)| n.eq_ignore_ascii_case(name.trim()))
            .map(|(k, _)| k.clone())
            .ok_or_else(|| ToolError::not_found(&format!("The label {name}")))
    };
    let mut changes = Vec::new();
    for name in &add {
        changes.push((keyword(name)?, true));
    }
    for name in &remove {
        changes.push((keyword(name)?, false));
    }
    let (touched, undo) = set_keywords(call, targets, &changes).await?;
    Ok(Output::new(format!("Labels changed on {} mails.", touched.len()), json!({ "updated": touched }))
        .ids(touched)
        .undo(json!({ "kind": "mail.keywords", "changes": undo })))
}

async fn delete_emails(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let targets = targets(call, args).await?;
    let view = call.view().await.clone();
    let mut calls = Vec::new();
    let mut listed = Vec::new();
    let mut ids = Vec::new();
    let mut bind = Vec::new();
    for (account, records) in super::by_account(targets) {
        if !view.may_write(account) {
            return Err(ToolError::read_only());
        }
        let destroy: Vec<String> = records.iter().map(|r| format!("e{}", r.id)).collect();
        for record in &records {
            // The yes is for these mails where they are now: moved meanwhile, they stay.
            for mailbox in &record.mailbox_ids {
                bind.push(json!({ "account": account, "email": record.id, "inMailbox": mailbox }));
            }
            listed.push(json!({
                "id": format!("e{}", record.id),
                "from": address_text(&record.from),
                "subject": record.subject,
                "receivedAt": call.time(record.received_at).await,
            }));
        }
        ids.extend(destroy.clone());
        calls.push(
            json!(["Email/set", { "accountId": account_id(account), "destroy": destroy }, format!("c{}", calls.len())]),
        );
    }
    let count = listed.len().to_string();
    let language = call.store().language_of(call.account.id).await.unwrap_or("en");
    let summary = super::summary::text(language, "delete", &[("c", &call.connection.name), ("n", &count)]);
    let action = json!({ "using": [super::CORE, MAIL], "calls": calls, "bind": bind });
    let approval = call.approval("delete", summary, json!({ "emails": listed }), action).await?;
    let mut output = call.pending(&approval, &format!("Deleting {count} mails for good.")).await;
    output.ids = ids;
    Ok(output)
}

async fn empty_trash(call: &mut Call<'_>) -> ToolResult {
    let account = call.account.id;
    let trash = role_folder(call, account, "trash").await.ok_or_else(|| ToolError::not_found("The Trash folder"))?;
    let answer = call
        .method(
            &[MAIL],
            "Email/query",
            json!({ "accountId": account_id(account), "filter": { "inMailbox": format!("m{trash}") }, "limit": 5000 }),
        )
        .await?;
    let ids: Vec<String> =
        answer["ids"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    if ids.is_empty() {
        return Ok(Output::new("Trash is empty already.", json!({ "status": "empty" })));
    }
    let numbers: Vec<i64> = ids.iter().filter_map(|i| parse_id('e', i)).take(100).collect();
    let records = call.store().emails_by_ids(account, numbers).await?;
    let mut listed = Vec::new();
    for record in &records {
        listed.push(json!({
            "id": format!("e{}", record.id),
            "from": address_text(&record.from),
            "subject": record.subject,
            "receivedAt": call.time(record.received_at).await,
        }));
    }
    let count = ids.len().to_string();
    let language = call.store().language_of(account).await.unwrap_or("en");
    let summary = super::summary::text(language, "emptyTrash", &[("c", &call.connection.name), ("n", &count)]);
    // Only what lies in Trash when the person says yes goes: a mail taken out meanwhile stays.
    let bind: Vec<Value> = ids
        .iter()
        .filter_map(|i| parse_id('e', i))
        .map(|id| json!({ "account": account, "email": id, "inMailbox": trash }))
        .collect();
    let action = json!({
        "using": [super::CORE, MAIL],
        "calls": [["Email/set", { "accountId": account_id(account), "destroy": ids }, "c0"]],
        "bind": bind,
    });
    let approval =
        call.approval("emptyTrash", summary, json!({ "emails": listed, "count": ids.len() }), action).await?;
    // No number for the assistant: Trash is hidden from it, and so is how full it is.
    Ok(call.pending(&approval, "Emptying the Trash.").await)
}

// ---- Undo ----

pub(crate) async fn undo(call: &mut Call<'_>, kind: &str, undo: &Value) -> Option<UndoResult> {
    Some(match kind {
        "mail.moved" => undo_moved(call, undo).await,
        "mail.keywords" => undo_keywords(call, undo).await,
        "mail.draftCreated" => undo_draft_created(call, undo).await,
        "mail.draftUpdated" => undo_draft_updated(call, undo).await,
        _ => return None,
    })
}

async fn undo_moved(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let mut by_account: BTreeMap<i64, Map<String, Value>> = BTreeMap::new();
    let view = call.view().await.clone();
    let mut left = 0;
    for entry in undo["emails"].as_array().into_iter().flatten() {
        let (Some(account), Some(id)) = (entry["account"].as_i64(), entry["id"].as_i64()) else { continue };
        let after: Vec<i64> = entry["after"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
        let before: Vec<i64> = entry["before"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
        // What the connection may no longer change stays.
        if !view.may_write(account) {
            left += 1;
            continue;
        }
        match call.store().email(account, id).await {
            Ok(record) if record.mailbox_ids == after => {
                let mailboxes: Map<String, Value> = before.iter().map(|m| (format!("m{m}"), json!(true))).collect();
                by_account.entry(account).or_default().insert(format!("e{id}"), json!({ "mailboxIds": mailboxes }));
            }
            _ => left += 1,
        }
    }
    for (account, update) in by_account {
        call.set(&[MAIL], "Email/set", json!({ "accountId": account_id(account), "update": update })).await?;
    }
    Ok(if left == 0 {
        Undone::Done
    } else {
        Undone::Left(format!("{left} mails were moved or deleted since and stay"))
    })
}

async fn undo_keywords(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let mut by_account: BTreeMap<i64, Map<String, Value>> = BTreeMap::new();
    let view = call.view().await.clone();
    let mut left = 0;
    for entry in undo["changes"].as_array().into_iter().flatten() {
        let (Some(account), Some(id), Some(keyword), Some(had)) =
            (entry["account"].as_i64(), entry["id"].as_i64(), entry["keyword"].as_str(), entry["had"].as_bool())
        else {
            continue;
        };
        // What the connection may no longer change stays.
        if !view.may_write(account) {
            left += 1;
            continue;
        }
        match call.store().email(account, id).await {
            Ok(record) if record.keywords.iter().any(|k| k == keyword) != had => {
                let patch = by_account.entry(account).or_default().entry(format!("e{id}")).or_insert_with(|| json!({}));
                patch[format!("keywords/{keyword}")] = if had { json!(true) } else { Value::Null };
            }
            Ok(_) => {}
            Err(_) => left += 1,
        }
    }
    for (account, update) in by_account {
        call.set(&[MAIL], "Email/set", json!({ "accountId": account_id(account), "update": update })).await?;
    }
    Ok(if left == 0 { Undone::Done } else { Undone::Left(format!("{left} mails are gone")) })
}

async fn undo_draft_created(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let (Some(account), Some(id), Some(blob)) = (undo["account"].as_i64(), undo["id"].as_i64(), undo["blob"].as_str())
    else {
        return Ok(Undone::Left("nothing to undo".into()));
    };
    match call.store().email(account, id).await {
        Ok(record) if record.blob.as_str() == blob && record.keywords.iter().any(|k| k == "$draft") => {
            call.set(&[MAIL], "Email/set", json!({ "accountId": account_id(account), "destroy": [format!("e{id}")] }))
                .await?;
            Ok(Undone::Done)
        }
        Ok(_) => Ok(Undone::Left("the draft changed or was sent since".into())),
        Err(_) => Ok(Undone::Left("the draft is gone (sent or deleted)".into())),
    }
}

async fn undo_draft_updated(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let (Some(account), Some(id), Some(blob)) = (undo["account"].as_i64(), undo["id"].as_i64(), undo["blob"].as_str())
    else {
        return Ok(Undone::Left("nothing to undo".into()));
    };
    match call.store().email(account, id).await {
        Ok(record) if record.blob.as_str() == blob && record.keywords.iter().any(|k| k == "$draft") => {}
        Ok(_) => return Ok(Undone::Left("the draft changed or was sent since".into())),
        Err(_) => return Ok(Undone::Left("the draft is gone (sent or deleted)".into())),
    }
    let old = &undo["old"];
    let mailboxes: Map<String, Value> = old["mailboxIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
        .map(|m| (format!("m{m}"), json!(true)))
        .collect();
    let keywords: Map<String, Value> = old["keywords"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|k| (k.to_owned(), json!(true)))
        .collect();
    let old_blob = old["blob"].as_str().unwrap_or("");
    let imported = call
        .method(
            &[MAIL],
            "Email/import",
            json!({ "accountId": account_id(account),
                    "emails": { "o": { "blobId": format!("b{old_blob}"), "mailboxIds": mailboxes, "keywords": keywords } } }),
        )
        .await?;
    let Some(restored) = imported["created"]["o"]["id"].as_str().and_then(|i| parse_id('e', i)) else {
        return Ok(Undone::Left("the earlier version is no longer stored".into()));
    };
    call.store().record_mcp_draft(account, restored, call.connection.id, &call.connection.name).await?;
    call.set(&[MAIL], "Email/set", json!({ "accountId": account_id(account), "destroy": [format!("e{id}")] })).await?;
    Ok(Undone::Done)
}
