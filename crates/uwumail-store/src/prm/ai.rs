//! What the PRM AI moments read and where they left off (docs/plans/prm-channels.md §9.3). The
//! asking itself is `uwumail-assist`'s; this only hands out text and stores answers as
//! suggestions.

use rusqlite::{Connection, Transaction, params};
use serde_json::{Value, json};

use super::suggestions::{AI_KINDS, add};
use super::{card_id, card_name, visible_card};
use crate::Result;
use crate::dav::ChangeLog;

/// New messages a conversation needs before it is read (§9.3).
pub const QUIET_MIN_MESSAGES: i64 = 10;
/// Quiet for this long first.
pub const QUIET_SECS: i64 = 3 * 3600;

/// One chat message as the AI reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLine {
    pub id: i64,
    pub out: bool,
    pub sent_at: i64,
    pub text: String,
}

/// A conversation that went quiet with enough new text: id, the card on the other side.
pub(crate) fn quiet_conversations(conn: &Connection, account_id: i64, now: i64) -> Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT v.id, h.resource_id FROM prm_conversations v JOIN prm_handles h ON h.id = v.handle_id
         WHERE h.account_id = ?1 AND h.resource_id IS NOT NULL AND NOT h.ignored AND v.last_at <= ?2
           AND (SELECT count(*) FROM prm_messages m WHERE m.conversation_id = v.id AND m.id > v.ai_seen
                AND m.text IS NOT NULL AND NOT m.deleted) >= ?3
         ORDER BY v.last_at",
    )?;
    let rows: Vec<(i64, i64)> = stmt
        .query_map(params![account_id, now - QUIET_SECS, QUIET_MIN_MESSAGES], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (conversation, card) in rows {
        if visible_card(conn, account_id, card)? {
            out.push((conversation, card));
        }
    }
    Ok(out)
}

/// The text not read yet, oldest first, up to `max_chars` (one chunk; the next run reads on).
pub(crate) fn new_lines(conn: &Connection, conversation: i64, max_chars: usize) -> Result<Vec<ChatLine>> {
    let mut stmt = conn.prepare_cached(
        "SELECT m.id, m.direction = 'out', m.sent_at, m.text FROM prm_messages m
         JOIN prm_conversations v ON v.id = m.conversation_id
         WHERE m.conversation_id = ?1 AND m.id > v.ai_seen AND m.text IS NOT NULL AND NOT m.deleted ORDER BY m.id",
    )?;
    let mut rows = stmt.query([conversation])?;
    let (mut out, mut used) = (Vec::new(), 0);
    while let Some(row) = rows.next()? {
        let text: String = row.get(3)?;
        used += text.chars().count() + 30;
        if used > max_chars && !out.is_empty() {
            break;
        }
        out.push(ChatLine { id: row.get(0)?, out: row.get(1)?, sent_at: row.get(2)?, text });
    }
    Ok(out)
}

/// The newest chat lines with a card, newest last.
pub(crate) fn recent_lines(conn: &Connection, account_id: i64, card: i64, max: usize) -> Result<Vec<ChatLine>> {
    let mut stmt = conn.prepare_cached(
        "SELECT m.id, m.direction = 'out', m.sent_at, m.text FROM prm_messages m
         JOIN prm_conversations v ON v.id = m.conversation_id JOIN prm_handles h ON h.id = v.handle_id
         WHERE h.account_id = ?1 AND h.resource_id = ?2 AND m.text IS NOT NULL AND NOT m.deleted
         ORDER BY m.sent_at DESC, m.id DESC LIMIT ?3",
    )?;
    let mut lines: Vec<ChatLine> = stmt
        .query_map(params![account_id, card, max as i64], |row| {
            Ok(ChatLine { id: row.get(0)?, out: row.get(1)?, sent_at: row.get(2)?, text: row.get(3)? })
        })?
        .collect::<rusqlite::Result<_>>()?;
    lines.reverse();
    Ok(lines)
}

pub(crate) fn mark_read(tx: &Transaction<'_>, conversation: i64, up_to: i64) -> Result<()> {
    tx.execute("UPDATE prm_conversations SET ai_seen = max(ai_seen, ?1) WHERE id = ?2", [up_to, conversation])?;
    Ok(())
}

/// What the account keeps about a card, for a prompt: name and the newest entries.
pub(crate) fn card_context(conn: &Connection, account_id: i64, card: i64) -> Result<Value> {
    let mut stmt = conn.prepare_cached(
        "SELECT e.id FROM prm_entries e JOIN prm_entry_contacts c ON c.entry_id = e.id
         WHERE e.account_id = ?1 AND c.resource_id = ?2 ORDER BY e.updated_at DESC LIMIT 30",
    )?;
    let ids: Vec<i64> = stmt.query_map([account_id, card], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let entries: Vec<Value> = super::entries::get(conn, account_id, Some(&ids))?
        .into_iter()
        .map(|e| {
            let mut short = serde_json::Map::new();
            for key in ["kind", "title", "text", "date", "done", "settled", "direction", "amount", "occasion"] {
                if let Some(v) = e.get(key).filter(|v| !v.is_null()) {
                    short.insert(key.into(), v.clone());
                }
            }
            Value::Object(short)
        })
        .collect();
    Ok(json!({ "contactId": card_id(card), "name": card_name(conn, card)?, "entries": entries }))
}

/// Tokens the account's PRM AI used today (UTC), for the daily cap (§9.3).
pub(crate) fn tokens_today(conn: &Connection, account_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT CAST(TOTAL(input_tokens + output_tokens + reasoning_tokens) AS INTEGER) FROM assist_usage
         WHERE account_id = ?1 AND feature = 'prm' AND day = ?2",
        params![account_id, crate::assist::utc_day(crate::now())],
        |row| row.get(0),
    )?)
}

/// The proposals the AI made from a conversation: each a ready ContactEntry create for `card`.
/// Items are `{kind, title, text?, date?}` with a kind of [`AI_KINDS`]; others are skipped.
pub(crate) fn add_ai_suggestions(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    card: i64,
    items: &[Value],
    now: i64,
) -> Result<usize> {
    let mut added = 0;
    for item in items.iter().take(20) {
        let Some(kind) = item.get("kind").and_then(Value::as_str) else { continue };
        let Some((_, entry_kind)) = AI_KINDS.iter().find(|(k, _)| *k == kind) else { continue };
        let Some(title) = item.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) else {
            continue;
        };
        let title: String = title.chars().take(200).collect();
        let mut entry = json!({ "kind": entry_kind, "contactIds": [card_id(card)], "title": title });
        if let Some(text) = item.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
            entry["text"] = json!(text.chars().take(2000).collect::<String>());
        }
        if let Some(date) = item.get("date").and_then(Value::as_str).filter(|d| super::parse_date(d).is_some()) {
            entry["date"] = json!(date);
        }
        let key = crate::birthday_import::fold(&title);
        let payload = json!({ "entry": entry, "reason": item.get("reason").and_then(Value::as_str) });
        if add(tx, log, account_id, kind, Some(card), &key, &payload, "ai", None, now)?.is_some() {
            added += 1;
        }
    }
    Ok(added)
}

/// A cheat sheet for a meeting (§9.3), shown until the meeting ends.
pub(crate) fn add_cheat_sheet(
    tx: &Transaction<'_>,
    log: &mut ChangeLog,
    account_id: i64,
    meeting: &super::suggestions::Meeting,
    text: &str,
    now: i64,
) -> Result<()> {
    let payload = json!({
        "text": text.chars().take(4000).collect::<String>(),
        "title": meeting.title,
        "eventStart": super::utc_date(meeting.starts_at),
        "contactIds": meeting.cards.iter().map(|c| card_id(*c)).collect::<Vec<_>>(),
    });
    let card = meeting.cards.first().copied();
    add(tx, log, account_id, "cheatSheet", card, &meeting.key(), &payload, "ai", Some(meeting.ends_at), now)?;
    Ok(())
}
