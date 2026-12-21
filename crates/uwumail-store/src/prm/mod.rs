//! PRM: what an account keeps about the people in its address books, beyond the vCard
//! (docs/plans/prm.md). Private card properties (`prm_cards`), contact entries (`prm_entries`),
//! the last contact and the calendar events derived from them. Everything here belongs to one
//! account; nobody else who sees the card sees any of it.
//!
//! The store speaks the JSON shape of the JMAP objects (`k`/`y`/`v` ids included), so the JMAP
//! layer only pages and wraps.

mod ai;
mod calendar;
mod cards;
mod channels;
mod entries;
mod photos;
pub mod presets;
pub(crate) mod suggestions;

pub use ai::ChatLine;
pub(crate) use calendar::{
    apply_setting, calendar_deleted, check_writable_name, follow_language, validate_setting_value,
};
pub use cards::is_card_property;
pub(crate) use cards::{card_written, cards_gone, event_changed, mail_stored, write_card};
pub use channels::{
    BridgeChannel, CHANNEL_TYPE, HANDLE_TYPE, HandleFilter, ICONS as CHANNEL_ICONS, IngestResult, MAX_CALLS_PER_UPLOAD,
    MAX_CHECK_IN_CONTACTS, MAX_CUSTOM_CHANNELS, MAX_HANDLES_PER_CHANNEL, MAX_IMPORT_LINES, MAX_MESSAGE_CHARS,
    MAX_MESSAGES_PER_CALL, MAX_MESSAGES_PER_DAY, MESSAGE_TYPE, MessageFilter, MessageIn, ParsedLine, import_messages,
    import_names, normalize_handle, parse_lines_v1, parse_message, parse_prefixed,
};
pub use entries::{KINDS as ENTRY_KINDS, MAX_QUERY_LIMIT as MAX_ENTRY_QUERY_LIMIT};
pub use photos::{
    KINDS as PHOTO_KINDS, MAX_SOURCES as MAX_PHOTO_SOURCES, PERSON_TYPE as PHOTO_PERSON_TYPE, PersonFilter,
    PhotoSourceDue, SOURCE_TYPE as PHOTO_SOURCE_TYPE,
};
pub use suggestions::{
    KINDS as SUGGESTION_KINDS, MAX_OPEN as MAX_OPEN_SUGGESTIONS, Meeting, PaymentIn, SUGGESTION_TYPE, SuggestionFilter,
    rhythm_of,
};

use chrono::{DateTime, NaiveDate};
use chrono_tz::Tz;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use crate::dav::ChangeLog;
use crate::{Result, Store, StoreError};

pub const MAX_ENTRIES: i64 = 50_000;
pub const MAX_ENTRIES_PER_CARD: i64 = 2_000;
pub const MAX_CONTACTS_PER_ACTIVITY: usize = 20;
/// The kind of change-log entry for contact entries.
pub const ENTRY_TYPE: &str = "ContactEntry";
const CARD_TYPE: &str = "ContactCard";

/// `invalidProperties`, with the property first so the JMAP layer can name it.
pub(crate) fn bad(property: &str, why: impl std::fmt::Display) -> StoreError {
    StoreError::Rule { code: "invalidProperties", message: format!("{property}: {why}") }
}

pub(crate) fn forbidden(message: impl Into<String>) -> StoreError {
    StoreError::Rule { code: "forbidden", message: message.into() }
}

pub(crate) fn over_quota(message: impl Into<String>) -> StoreError {
    StoreError::Rule { code: "overQuota", message: message.into() }
}

/// A JMAP id as uwumail-jmap's `ids.rs` writes them: the prefix and a number without leading
/// zeros.
pub(crate) fn parse_id(prefix: char, value: &str) -> Option<i64> {
    let digits = value.strip_prefix(prefix)?;
    let plain = !digits.is_empty()
        && digits.len() <= 18
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !digits.starts_with('0');
    if plain { digits.parse().ok() } else { None }
}

/// See [`Store::prm_cards_named_in`].
pub(crate) fn cards_named_in(conn: &Connection, account_id: i64, text: &str, limit: usize) -> Result<Vec<i64>> {
    let folded = crate::birthday_import::fold(text);
    let said: std::collections::BTreeSet<&str> =
        folded.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3).collect();
    Ok(channels::cards_for_suggestions(conn, account_id)?
        .into_iter()
        .filter(|card| card.words.iter().any(|w| said.contains(w.as_str())))
        .map(|card| card.id)
        .take(limit)
        .collect())
}

pub(crate) fn card_id(resource_id: i64) -> String {
    format!("k{resource_id}")
}

pub(crate) fn entry_id(id: i64) -> String {
    format!("y{id}")
}

/// Whether `account_id` sees the card: it is in an address book of its own or one shared with it.
pub(crate) fn visible_card(conn: &Connection, account_id: i64, resource_id: i64) -> Result<bool> {
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM dav_resources r JOIN dav_collections c ON c.id = r.collection_id
             WHERE r.id = ?2 AND c.kind = 'addressbook' AND r.component = 'VCARD' AND {})",
        crate::sharing::VISIBLE
    );
    Ok(conn.query_row(&sql, [account_id, resource_id], |row| row.get(0))?)
}

/// The person's time zone: the one of their default calendar, else UTC.
pub(crate) fn timezone(conn: &Connection, account_id: i64) -> Result<Tz> {
    let text: Option<String> = conn
        .query_row(
            "SELECT timezone FROM dav_collections WHERE account_id = ?1 AND kind = 'calendar' AND is_default",
            [account_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(text.as_deref().and_then(crate::ical::timezone_id).and_then(|id| id.parse().ok()).unwrap_or(Tz::UTC))
}

/// The local day `at` falls on.
pub(crate) fn day_of(at: i64, tz: Tz) -> NaiveDate {
    DateTime::from_timestamp(at, 0).unwrap_or_default().with_timezone(&tz).date_naive()
}

/// Whether the account may use calendars at all (PRM writes no events without).
pub(crate) fn calendars_on(conn: &Connection, account_id: i64) -> Result<bool> {
    let on: Option<bool> = conn
        .query_row("SELECT caldav_enabled FROM accounts WHERE id = ?1", [account_id], |row| row.get(0))
        .optional()?;
    Ok(on.unwrap_or(false))
}

/// A JMAP UTCDate.
pub(crate) fn utc_date(at: i64) -> String {
    DateTime::from_timestamp(at, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// `YYYY-MM-DD` with a year from 1 to 9999.
pub(crate) fn parse_date(text: &str) -> Option<NaiveDate> {
    if text.len() != 10 || text.as_bytes()[4] != b'-' || text.as_bytes()[7] != b'-' {
        return None;
    }
    let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    (text[..4] != *"0000").then_some(date)
}

/// The full name of a card, as the address book shows it.
pub(crate) fn card_name(conn: &Connection, resource_id: i64) -> Result<String> {
    let content: Option<String> = conn
        .query_row("SELECT content FROM dav_resources WHERE id = ?1", [resource_id], |row| row.get(0))
        .optional()?;
    Ok(content
        .and_then(|content| calcard::vcard::VCard::parse(content).ok())
        .map(|card| crate::birthdays::card_name(&card))
        .unwrap_or_default())
}

/// A string property: trimmed, at most `max` characters, no control characters (line breaks
/// only where `multiline`); empty counts as missing.
pub(crate) fn text(property: &str, value: Option<&Value>, max: usize, multiline: bool) -> Result<Option<String>> {
    let text = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(text)) => text,
        Some(_) => return Err(bad(property, "must be a string or null")),
    };
    let text = if multiline { text.replace("\r\n", "\n") } else { text.clone() };
    let text = text.trim();
    if text.chars().any(|c| c.is_control() && !(multiline && c == '\n')) {
        return Err(bad(property, "must not contain control characters"));
    }
    if text.chars().count() > max {
        return Err(bad(property, format!("at most {max} characters")));
    }
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

impl Store {
    /// The PRM properties of these cards for `account_id`, keyed by card resource id, defaults
    /// where nothing is stored. The caller passes only cards the account sees.
    pub async fn prm_cards(
        &self,
        account_id: i64,
        resource_ids: Vec<i64>,
    ) -> Result<std::collections::BTreeMap<i64, Value>> {
        self.read(move |conn| cards::card_properties(conn, account_id, &resource_ids)).await
    }

    /// Writes only the PRM properties of a card (`patch` holds `uwu*` keys). Allowed to whoever
    /// sees the card, read-only sharees too; the vCard stays as it is.
    pub async fn prm_write_card(
        &self,
        account_id: i64,
        resource_id: i64,
        patch: serde_json::Map<String, Value>,
    ) -> Result<()> {
        let logged = self
            .write(move |tx| {
                if !visible_card(tx, account_id, resource_id)? {
                    return Err(StoreError::NotFound(card_id(resource_id)));
                }
                let mut log = ChangeLog::new(account_id);
                cards::write_card(tx, &mut log, account_id, resource_id, &patch, crate::now())?;
                Ok(log.modseq())
            })
            .await?;
        self.notify_log(account_id, logged);
        Ok(())
    }

    /// ContactEntry objects; all of the account's with `ids` `None`, unknown ids left out.
    pub async fn prm_entries(&self, account_id: i64, ids: Option<Vec<i64>>) -> Result<Vec<Value>> {
        self.read(move |conn| entries::get(conn, account_id, ids.as_deref())).await
    }

    /// The ids of a ContactEntry/query and the total before `position`/`limit`.
    pub async fn prm_query_entries(
        &self,
        account_id: i64,
        filter: Option<Value>,
        sort: Option<Value>,
        position: usize,
        limit: Option<usize>,
    ) -> Result<(Vec<i64>, usize)> {
        self.read(move |conn| entries::query(conn, account_id, filter.as_ref(), sort.as_ref(), position, limit)).await
    }

    pub async fn prm_create_entry(&self, account_id: i64, object: serde_json::Map<String, Value>) -> Result<Value> {
        self.prm_write(account_id, move |tx, log| entries::create(tx, log, account_id, &object, crate::now())).await
    }

    pub async fn prm_update_entry(
        &self,
        account_id: i64,
        id: i64,
        patch: serde_json::Map<String, Value>,
    ) -> Result<Value> {
        self.prm_write(account_id, move |tx, log| entries::update(tx, log, account_id, id, &patch, crate::now())).await
    }

    /// Returns the destroyed ids: the entry and the other side of its pair.
    pub async fn prm_destroy_entry(&self, account_id: i64, id: i64) -> Result<Vec<i64>> {
        self.prm_write(account_id, move |tx, log| entries::destroy(tx, log, account_id, id, crate::now())).await
    }

    /// The PRM sweep (§6): run every 15 minutes with the time it runs at.
    pub async fn prm_sweep(&self, now: i64) -> Result<()> {
        let logged = self
            .write(move |tx| {
                let mut log = ChangeLog::new(0);
                cards::sweep(tx, &mut log, now)?;
                Ok(log.modseq())
            })
            .await?;
        self.notify_log(0, logged);
        Ok(())
    }

    /// The PRM 2 rules every sweep (docs/plans/prm-channels.md §9.3, §10): old suggestions
    /// dropped, then per account with PRM on "Wie war …?" after meetings and the weekly digest.
    pub async fn prm_rules(&self, now: i64) -> Result<()> {
        let logged = self
            .write(move |tx| {
                let mut log = ChangeLog::new(0);
                suggestions::sweep(tx, &mut log, now)?;
                Ok(log.modseq())
            })
            .await?;
        self.notify_log(0, logged);
        for account_id in self.prm_ai_accounts().await? {
            self.prm_write(account_id, move |tx, log| {
                suggestions::after_meetings(tx, log, account_id, now)?;
                suggestions::digest(tx, log, account_id, now)
            })
            .await?;
        }
        Ok(())
    }

    /// Once after the update (§6 "Backfill"): the last contact of the cards people already had.
    /// Idempotent, so a restart in the middle runs it again.
    pub async fn prm_backfill(&self) -> Result<()> {
        let accounts = self.read(cards::backfill_accounts).await?;
        if accounts.is_empty() {
            return Ok(());
        }
        let now = crate::now();
        for account_id in accounts {
            let cards = self.write(move |tx| cards::backfill_account(tx, account_id)).await?;
            for batch in cards.chunks(500) {
                let batch = batch.to_vec();
                let logged = self
                    .write(move |tx| {
                        let mut log = ChangeLog::new(account_id);
                        cards::refresh(tx, &mut log, account_id, &batch, now, false)?;
                        Ok(log.modseq())
                    })
                    .await?;
                self.notify_log(account_id, logged);
            }
        }
        self.write(move |tx| cards::backfill_done(tx, now)).await
    }

    async fn prm_write<T: Send + 'static>(
        &self,
        account_id: i64,
        f: impl FnOnce(&rusqlite::Transaction<'_>, &mut ChangeLog) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (value, logged) = self
            .write(move |tx| {
                let mut log = ChangeLog::new(account_id);
                let value = f(tx, &mut log)?;
                Ok((value, log.modseq()))
            })
            .await?;
        self.notify_log(account_id, logged);
        Ok(value)
    }
}

/// PRM 2, part 2: suggestions, AI moments and photo libraries.
impl Store {
    pub async fn prm_suggestions(&self, account_id: i64, ids: Option<Vec<i64>>) -> Result<Vec<Value>> {
        self.read(move |conn| suggestions::get(conn, account_id, ids.as_deref())).await
    }

    pub async fn prm_query_suggestions(&self, account_id: i64, filter: SuggestionFilter) -> Result<Vec<i64>> {
        self.read(move |conn| suggestions::query(conn, account_id, &filter)).await
    }

    /// `PrmSuggestion/set` update; answers what accepting created or changed.
    pub async fn prm_decide_suggestion(
        &self,
        account_id: i64,
        id: i64,
        patch: serde_json::Map<String, Value>,
    ) -> Result<Value> {
        self.prm_write(account_id, move |tx, log| suggestions::decide(tx, log, account_id, id, &patch, crate::now()))
            .await
    }

    /// A payment notice from the mail pipeline (§10); `email` is the mail's JMAP id.
    pub async fn prm_payment_mail(&self, account_id: i64, email: String, payment: PaymentIn) -> Result<Option<i64>> {
        self.prm_write(account_id, move |tx, log| {
            suggestions::payment_mail(tx, log, account_id, &email, &payment, crate::now())
        })
        .await
    }

    /// A PRM option of the account, its `balanced` value when not set.
    pub async fn prm_option(&self, account_id: i64, key: &'static str) -> Result<Value> {
        self.read(move |conn| suggestions::option(conn, account_id, key)).await
    }

    /// The accounts with PRM on.
    pub async fn prm_ai_accounts(&self) -> Result<Vec<i64>> {
        self.read(suggestions::enabled_accounts).await
    }

    /// Conversations that went quiet with new text (§9.3): id and card.
    pub async fn prm_quiet_conversations(&self, account_id: i64, now: i64) -> Result<Vec<(i64, i64)>> {
        self.read(move |conn| ai::quiet_conversations(conn, account_id, now)).await
    }

    /// The next chunk of unread text of a conversation.
    pub async fn prm_new_lines(&self, conversation: i64, max_chars: usize) -> Result<Vec<ChatLine>> {
        self.read(move |conn| ai::new_lines(conn, conversation, max_chars)).await
    }

    pub async fn prm_recent_lines(&self, account_id: i64, card: i64, max: usize) -> Result<Vec<ChatLine>> {
        self.read(move |conn| ai::recent_lines(conn, account_id, card, max)).await
    }

    /// The AI read a conversation up to message `up_to`; its proposals for `card` with it.
    pub async fn prm_conversation_read(
        &self,
        account_id: i64,
        conversation: i64,
        up_to: i64,
        card: i64,
        items: Vec<Value>,
    ) -> Result<usize> {
        self.prm_write(account_id, move |tx, log| {
            ai::mark_read(tx, conversation, up_to)?;
            ai::add_ai_suggestions(tx, log, account_id, card, &items, crate::now())
        })
        .await
    }

    /// The cards a capture text names (§9.2) when the person picked none: a name or nickname word
    /// of three letters or more that stands as a word in the text, accent- and case-insensitive.
    /// At most `limit`, in card order.
    pub async fn prm_cards_named_in(&self, account_id: i64, text: String, limit: usize) -> Result<Vec<i64>> {
        self.read(move |conn| cards_named_in(conn, account_id, &text, limit)).await
    }

    pub async fn prm_card_context(&self, account_id: i64, card: i64) -> Result<Value> {
        self.read(move |conn| {
            if !visible_card(conn, account_id, card)? {
                return Err(StoreError::NotFound(card_id(card)));
            }
            ai::card_context(conn, account_id, card)
        })
        .await
    }

    pub async fn prm_ai_tokens_today(&self, account_id: i64) -> Result<i64> {
        self.read(move |conn| ai::tokens_today(conn, account_id)).await
    }

    pub async fn prm_cheat_sheets_due(&self, account_id: i64, now: i64) -> Result<Vec<Meeting>> {
        self.read(move |conn| suggestions::cheat_sheets_due(conn, account_id, now)).await
    }

    pub async fn prm_add_cheat_sheet(&self, account_id: i64, meeting: Meeting, text: String) -> Result<()> {
        self.prm_write(account_id, move |tx, log| {
            ai::add_cheat_sheet(tx, log, account_id, &meeting, &text, crate::now())
        })
        .await
    }

    pub async fn prm_photo_sources(&self, account_id: i64, ids: Option<Vec<i64>>) -> Result<Vec<Value>> {
        self.read(move |conn| photos::sources(conn, account_id, ids.as_deref())).await
    }

    pub async fn prm_create_photo_source(
        &self,
        account_id: i64,
        object: serde_json::Map<String, Value>,
    ) -> Result<Value> {
        self.prm_write(account_id, move |tx, log| photos::create_source(tx, log, account_id, &object)).await
    }

    pub async fn prm_update_photo_source(
        &self,
        account_id: i64,
        id: i64,
        patch: serde_json::Map<String, Value>,
    ) -> Result<()> {
        self.prm_write(account_id, move |tx, log| photos::update_source(tx, log, account_id, id, &patch)).await
    }

    pub async fn prm_destroy_photo_source(&self, account_id: i64, id: i64) -> Result<()> {
        self.prm_write(account_id, move |tx, log| photos::destroy_source(tx, log, account_id, id)).await
    }

    pub async fn prm_photo_people(&self, account_id: i64, ids: Option<Vec<i64>>) -> Result<Vec<Value>> {
        self.read(move |conn| photos::people(conn, account_id, ids.as_deref())).await
    }

    pub async fn prm_query_photo_people(&self, account_id: i64, filter: PersonFilter) -> Result<Vec<i64>> {
        self.read(move |conn| photos::query_people(conn, account_id, &filter)).await
    }

    pub async fn prm_update_photo_person(
        &self,
        account_id: i64,
        id: i64,
        patch: serde_json::Map<String, Value>,
    ) -> Result<()> {
        self.prm_write(account_id, move |tx, log| photos::update_person(tx, log, account_id, id, &patch)).await
    }

    /// Sources the daily job asks now; with `only` = (source, account) just that one.
    pub async fn prm_photo_due(&self, now: i64, only: Option<(i64, i64)>) -> Result<Vec<PhotoSourceDue>> {
        self.read(move |conn| photos::due(conn, now, only)).await
    }

    /// The people a source lists, as (reference, name).
    pub async fn prm_photo_people_seen(
        &self,
        account_id: i64,
        source: i64,
        people: Vec<(String, String)>,
    ) -> Result<()> {
        self.prm_write(account_id, move |tx, log| photos::people_seen(tx, log, account_id, source, &people)).await
    }

    /// Mapped people of a source: (id, reference, card, newest day counted).
    pub async fn prm_photo_mapped(&self, source: i64) -> Result<Vec<(i64, String, i64, Option<NaiveDate>)>> {
        self.read(move |conn| photos::mapped(conn, source)).await
    }

    pub async fn prm_photo_person_days(
        &self,
        account_id: i64,
        source: i64,
        person: i64,
        days: Vec<NaiveDate>,
    ) -> Result<()> {
        self.prm_write(account_id, move |tx, log| photos::person_days(tx, log, account_id, source, person, &days)).await
    }

    pub async fn prm_photo_status(&self, account_id: i64, source: i64, error: Option<String>) -> Result<()> {
        self.prm_write(account_id, move |tx, log| {
            photos::status(tx, log, account_id, source, error.as_deref(), crate::now())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ids_follow_the_jmap_rules() {
        assert_eq!(parse_id('k', "k42"), Some(42));
        for wrong in ["k", "k0", "k042", "y42", "k4a", "k-1", "k1234567890123456789"] {
            assert_eq!(parse_id('k', wrong), None, "{wrong}");
        }
    }

    #[test]
    fn dates_are_strict() {
        assert!(parse_date("2026-02-28").is_some());
        for wrong in ["2026-02-30", "2026-2-28", "0000-01-01", "20260228", "2026-02-28T00"] {
            assert!(parse_date(wrong).is_none(), "{wrong}");
        }
    }

    #[test]
    fn texts_are_trimmed_and_checked() {
        let value = Value::from("  Hallo \r\nWelt ");
        assert_eq!(text("text", Some(&value), 20, true).unwrap().as_deref(), Some("Hallo \nWelt"));
        assert!(text("title", Some(&value), 20, false).is_err());
        assert_eq!(text("title", Some(&Value::from("   ")), 20, false).unwrap(), None);
        assert!(text("title", Some(&Value::from("ää")), 1, false).is_err());
        assert!(text("title", Some(&Value::from(3)), 1, false).is_err());
    }

    async fn account(store: &Store, address: &str) -> i64 {
        store.create_domain("example.org").await.ok();
        let new = crate::NewAccount {
            address: address.into(),
            display_name: String::new(),
            password: None,
            role: crate::Role::User,
            quota_bytes: 0,
            protocols: None,
        };
        store.create_account(new).await.unwrap().id
    }

    fn prm(value: Value) -> serde_json::Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[track_caller]
    fn code(result: Result<impl std::fmt::Debug>) -> &'static str {
        match result {
            Err(StoreError::Rule { code, .. }) => code,
            Err(StoreError::NotFound(_)) => "notFound",
            other => panic!("expected a rule error, got {other:?}"),
        }
    }

    /// The backfill after the update runs through for an account with a calendar event and is
    /// done once (it failed on columns `dav_collections` doesn't have).
    #[tokio::test]
    async fn backfill_runs_once() {
        use crate::{DavKind, NewDavCollection};
        let (store, _dir) = crate::test_support::store().await;
        let mini = account(&store, "mini@example.org").await;
        let calendar = store
            .dav_collections(mini, DavKind::Calendar, NewDavCollection::default_calendar("Kalender"))
            .await
            .unwrap()[0]
            .clone();
        let content = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:t\r\nDTSTAMP:20261201T100000Z\r\n\
            DTSTART:20261201T100000Z\r\nSUMMARY:Termin\r\nATTENDEE:mailto:nyu@example.net\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let write = crate::CalendarEventWrite {
            id: None,
            calendar_id: calendar.id,
            content: content.into(),
            uid: "t".into(),
            starts_at: Some(1_796_119_200),
            ends_at: None,
            if_etag: None,
            keep_schedule_tag: false,
            draft: None,
            author: crate::Author::Account,
        };
        store.put_calendar_event(mini, write).await.unwrap();
        store.prm_backfill().await.unwrap();
        assert!(store.read(cards::backfill_accounts).await.unwrap().is_empty(), "done once");
    }

    /// "Wie war …?" after a meeting with a card, a cheat sheet wanted before the next one, and the
    /// weekly digest's rhythm, all from the rules.
    #[tokio::test]
    async fn meetings_and_the_digest_make_suggestions() {
        use crate::{ContactCardWrite, DavKind, NewDavCollection};
        let (store, _dir) = crate::test_support::store().await;
        let mini = account(&store, "mini@example.org").await;
        let settings = vec![("prm.enabled".to_owned(), Some(json!(true)))];
        store.update_user_settings(mini, crate::SettingsChange::Patch(settings), None).await.unwrap();
        let book = NewDavCollection { slug: "contacts".into(), display_name: "Kontakte".into(), ..Default::default() };
        let book = store.dav_collections(mini, DavKind::Addressbook, book).await.unwrap()[0].clone();
        let write = ContactCardWrite {
            id: None,
            address_book_id: book.id,
            content: "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:nyu\r\nFN:Nyu\r\nEMAIL:nyu@example.net\r\nEND:VCARD\r\n".into(),
            uid: "nyu".into(),
            if_etag: None,
        };
        let (card, _) = store.put_contact_card(mini, write).await.unwrap();
        let calendar = store
            .dav_collections(mini, DavKind::Calendar, NewDavCollection::default_calendar("Kalender"))
            .await
            .unwrap()[0]
            .clone();
        let now = crate::now();
        for (uid, start) in [("past", now - 3 * 3600), ("soon", now + 3600)] {
            let at = |t: i64| DateTime::from_timestamp(t, 0).unwrap().format("%Y%m%dT%H%M%SZ").to_string();
            let content = format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261201T100000Z\r\n\
                 DTSTART:{}\r\nDTEND:{}\r\nSUMMARY:Kaffee {uid}\r\nATTENDEE:mailto:nyu@example.net\r\n\
                 END:VEVENT\r\nEND:VCALENDAR\r\n",
                at(start),
                at(start + 3600)
            );
            let write = crate::CalendarEventWrite {
                id: None,
                calendar_id: calendar.id,
                content,
                uid: uid.into(),
                starts_at: Some(start),
                ends_at: Some(start + 3600),
                if_etag: None,
                keep_schedule_tag: false,
                draft: None,
                author: crate::Author::Account,
            };
            store.put_calendar_event(mini, write).await.unwrap();
        }
        store.prm_rules(now).await.unwrap();
        let open = store.prm_query_suggestions(mini, SuggestionFilter::default()).await.unwrap();
        let found = store.prm_suggestions(mini, Some(open.clone())).await.unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            (found[0]["kind"].as_str(), found[0]["payload"]["title"].as_str()),
            (Some("howWas"), Some("Kaffee past"))
        );
        let accept = prm(json!({ "state": "accepted", "accept": { "text": "schön" } }));
        let done = store.prm_decide_suggestion(mini, open[0], accept).await.unwrap();
        assert_eq!(done["createdEntryIds"].as_array().map(Vec::len), Some(1), "{done}");
        store.prm_rules(now).await.unwrap();
        assert!(store.prm_query_suggestions(mini, SuggestionFilter::default()).await.unwrap().is_empty(), "made once");
        let due = store.prm_cheat_sheets_due(mini, now).await.unwrap();
        assert_eq!((due.len(), due[0].cards.as_slice()), (1, [card].as_slice()));

        // Weekly check-ins, then a Sunday evening: a rhythm of 7 days, and drifting apart.
        for date in ["2026-11-08", "2026-11-15", "2026-11-22", "2026-11-29"] {
            store.prm_check_in(mini, vec![card], None, Some(date.into())).await.unwrap();
        }
        let sunday = 1_797_188_400; // 2026-12-13 19:00 UTC
        store.prm_rules(sunday).await.unwrap();
        let filter = SuggestionFilter { kind: Some("rhythm".into()), ..Default::default() };
        let rhythm = store.prm_query_suggestions(mini, filter).await.unwrap();
        let rhythm = store.prm_suggestions(mini, Some(rhythm)).await.unwrap();
        assert_eq!(rhythm[0]["payload"]["days"], 7, "{rhythm:?}");
        let filter = SuggestionFilter { kind: Some("digest".into()), ..Default::default() };
        let digest =
            store.prm_suggestions(mini, Some(store.prm_query_suggestions(mini, filter).await.unwrap())).await.unwrap();
        assert_eq!(digest[0]["payload"]["drifting"], json!([card_id(card)]), "{digest:?}");
    }

    /// A From naming thousands of addresses is taken in, and PRM counts its first hundred only.
    #[tokio::test]
    async fn one_mail_counts_for_a_hundred_addresses_at_most() {
        let (store, _dir) = crate::test_support::store().await;
        let mini = account(&store, "mini@example.org").await;
        let from = (0..2000).map(|n| format!("p{n}@example.net")).collect::<Vec<_>>().join(", ");
        let request = crate::IngestRequest {
            account_id: mini,
            raw: format!("From: {from}\r\nTo: mini@example.org\r\nSubject: Viele\r\n\r\nHallo\r\n").into_bytes(),
            mailboxes: vec![crate::MailboxTarget::Role(crate::MailboxRole::Inbox)],
            keywords: vec![],
            received_at: None,
        };
        store.ingest(request).await.unwrap();
        let seen: i64 = store
            .read(move |conn| {
                Ok(conn
                    .query_row("SELECT count(*) FROM prm_mail_seen WHERE account_id = ?1", [mini], |row| row.get(0))?)
            })
            .await
            .unwrap();
        assert_eq!(seen, 100);
    }

    /// Private per account, read-only sharees included; activities set the last contact; a
    /// deleted card takes its entries along.
    #[tokio::test]
    async fn prm_is_private_and_follows_the_card() {
        use crate::{ContactCardWrite, DavKind, NewDavCollection, ShareRights};
        let (store, _dir) = crate::test_support::store().await;
        let mini = account(&store, "mini@example.org").await;
        let leni = account(&store, "leni@example.org").await;
        let book = NewDavCollection { slug: "contacts".into(), display_name: "Kontakte".into(), ..Default::default() };
        let book = store.dav_collections(mini, DavKind::Addressbook, book).await.unwrap()[0].clone();
        store.dav_share(mini, book.id, "leni@example.org", ShareRights::Read).await.unwrap();
        let write = ContactCardWrite {
            id: None,
            address_book_id: book.id,
            content: "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:nyu\r\nFN:Nyu\r\nEMAIL:nyu@example.net\r\nEND:VCARD\r\n".into(),
            uid: "nyu".into(),
            if_etag: None,
        };
        let props = prm(json!({ "uwuTags": [" Familie ", "Familie", "familie"], "uwuFavorite": true }));
        let (card, etag) = store.put_contact_card_with_prm(mini, write.clone(), props).await.unwrap();
        let mine = &store.prm_cards(mini, vec![card]).await.unwrap()[&card];
        assert_eq!(mine["uwuTags"], json!(["Familie", "familie"]), "trimmed, exact duplicates gone");
        assert_eq!(mine["uwuVcardBlobId"], json!(format!("Vk{card}")));
        let hers = &store.prm_cards(leni, vec![card]).await.unwrap()[&card];
        assert_eq!((&hers["uwuTags"], &hers["uwuFavorite"]), (&json!([]), &json!(false)), "private per account");

        // A read-only sharee keeps her own notes; the vCard stays as it is.
        store.prm_write_card(leni, card, prm(json!({ "uwuArchived": true }))).await.unwrap();
        assert_eq!(store.contact_cards(mini, Some(vec![card])).await.unwrap()[0].etag, etag);
        assert_eq!(store.prm_cards(mini, vec![card]).await.unwrap()[&card]["uwuArchived"], json!(false));
        let vcard_change = ContactCardWrite { id: Some(card), ..write.clone() };
        assert_eq!(code(store.put_contact_card(leni, vcard_change).await), "forbidden");
        assert_eq!(
            code(store.prm_write_card(leni, card, prm(json!({ "uwuVcardBlobId": format!("Vk{}", card + 1) }))).await),
            "invalidProperties"
        );
        let same = prm(json!({ "uwuVcardBlobId": format!("Vk{card}"), "uwuStayInTouchDays": 731 }));
        assert_eq!(code(store.prm_write_card(leni, card, same).await), "invalidProperties");
        let stranger = account(&store, "nyu@example.org").await;
        assert_eq!(code(store.prm_write_card(stranger, card, prm(json!({ "uwuFavorite": true }))).await), "notFound");

        // An activity is the last contact; a sharee neither sees nor changes it.
        let activity =
            json!({ "kind": "activity", "contactIds": [format!("k{card}")], "date": "2020-03-01", "title": "Kaffee" });
        let entry = store.prm_create_entry(mini, prm(activity)).await.unwrap();
        let id = parse_id('y', entry["id"].as_str().unwrap()).unwrap();
        let last = &store.prm_cards(mini, vec![card]).await.unwrap()[&card]["uwuLastContact"];
        assert_eq!(*last, json!({ "date": "2020-03-01", "source": "activity" }));
        assert!(store.prm_entries(leni, None).await.unwrap().is_empty());
        assert_eq!(
            code(store.prm_update_entry(leni, id, prm(json!({ "kind": "activity", "contactIds": [] }))).await),
            "notFound"
        );
        assert_eq!(store.prm_cards(leni, vec![card]).await.unwrap()[&card]["uwuLastContact"], Value::Null);

        store.destroy_contact_card(mini, card, None).await.unwrap();
        assert!(store.prm_entries(mini, None).await.unwrap().is_empty(), "the entries go with the card");
    }
}
