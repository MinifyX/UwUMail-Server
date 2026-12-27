//! News (docs/news.md): feeds, their items, and what each person subscribed to, read and starred.
//!
//! A feed and its items are kept once per address, however many people subscribed; what belongs to a
//! person is their [`NewsSource`]s, [`NewsCollection`]s and the state of each item. An item is theirs
//! while they subscribe to its feed. Collections are worked out when asked ([`filter`]), never stored
//! per item, so a changed rule applies at once, to old items too.
//!
//! Changes go into the account's change log like everything else (`NewsSource`, `NewsCollection`,
//! `NewsItem`): a new item of a shared feed is a created `NewsItem` for every subscriber.
//!
//! A `mail` source is the newsletter bridge: mail it matches is delivered to the Newsletter
//! mailbox, and each such mail is an item of that one person (`email_id`). Read is the mail's
//! `$seen`, both ways; the item goes with the mail, and the cleanup never touches either.

pub mod filter;

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, params, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::EmailRecord;
use crate::db::{next_modseq, record_change};
use crate::mail::MailboxRole;
use crate::mutate::{Batch, EmailUpdate, KeywordsChange, MailboxUpdate, MailboxesChange, update_one};
use crate::{Result, Store, StoreError, now};
use filter::{Rules, SearchIn};

/// Days an item is kept when the person has not chosen (`newsRetentionDays`); starred ones stay.
pub const NEWS_RETENTION_DEFAULT_DAYS: i64 = 90;
/// What `newsRetentionDays` may be.
pub const NEWS_RETENTION_CHOICES: &[i64] = &[7, 14, 30, 60, 90, 180, 365];
/// Collections one account may have.
pub const NEWS_COLLECTIONS_MAX: i64 = 200;
/// Mail already there that a new newsletter source looks at, the newest first.
/// shortcut: older mail stays where it is; upgrade to a paged background run if people ask.
pub const NEWSLETTER_BACKLOG: i64 = 2000;
/// What is read of each such mail: its header block. A longer one stays where it is.
const NEWSLETTER_HEAD_BYTES: usize = 16 * 1024;
const TITLE_MAX_CHARS: usize = 300;
const FOLDER_MAX_CHARS: usize = 100;
const ERROR_MAX_CHARS: usize = 300;
const URL_MAX_BYTES: usize = 2048;
const WORDS_MAX: usize = 50;
const WORD_MAX_CHARS: usize = 100;
/// Plain text kept per item for rules and search.
const TEXT_MAX_CHARS: usize = 50_000;
/// What one feed item may keep: a hostile feed must not grow the shared database without end.
const CONTENT_MAX_BYTES: usize = 256 * 1024;
const SUMMARY_MAX_BYTES: usize = 64 * 1024;
const GUID_MAX_BYTES: usize = 2048;
const AUTHOR_MAX_BYTES: usize = 1024;
/// Feeds of one account, and of one host, fetched per round of the scheduler.
const FEEDS_DUE_PER_ACCOUNT: i64 = 25;
const FEEDS_DUE_PER_HOST: i64 = 10;
/// Items a feed keeps beyond the starred ones, newest first; the rest go with the fetch.
const FEED_ITEMS_MAX: i64 = 1000;

/// `[news]` in the configuration: the admin's side (docs/news.md).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct NewsConfig {
    /// Off: no capability, no fetching; what is stored stays for later.
    pub enabled: bool,
    /// A feed is never asked for more often than this.
    pub min_interval_minutes: u32,
    /// Sources one account may have.
    pub max_sources: u32,
    /// Hosts and networks inside that feeds may come from (`intranet.example.com`, `10.0.0.0/8`).
    pub allowlist: Vec<String>,
}

impl Default for NewsConfig {
    fn default() -> Self {
        NewsConfig { enabled: false, min_interval_minutes: 15, max_sources: 500, allowlist: Vec::new() }
    }
}

/// The mail a `mail` source takes: from one address, from a domain (or below it), or of one
/// mailing list (`List-Id`). Stored as `{"type": "sender", "value": "news@shop.example"}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum NewsMailRule {
    Sender(String),
    Domain(String),
    ListId(String),
}

impl NewsMailRule {
    /// Lower case and trimmed, or why it cannot be a rule.
    pub fn checked(self) -> Result<NewsMailRule> {
        let clean = |value: String| value.trim().trim_start_matches('<').trim_end_matches('>').trim().to_lowercase();
        let rule = match self {
            NewsMailRule::Sender(value) => NewsMailRule::Sender(clean(value)),
            NewsMailRule::Domain(value) => NewsMailRule::Domain(clean(value).trim_start_matches('@').to_owned()),
            NewsMailRule::ListId(value) => NewsMailRule::ListId(clean(value)),
        };
        let ok = match &rule {
            NewsMailRule::Sender(value) => value.split_once('@').is_some_and(|(l, d)| !l.is_empty() && !d.is_empty()),
            // A registrable domain or below it, never a bare suffix like `com` or `co.uk`
            // (security-audit-0.53.0 NB-4).
            NewsMailRule::Domain(value) => crate::verification::registrable_domain(value).is_some(),
            NewsMailRule::ListId(value) => !value.is_empty(),
        };
        let value = match &rule {
            NewsMailRule::Sender(v) | NewsMailRule::Domain(v) | NewsMailRule::ListId(v) => v,
        };
        if !ok || value.len() > 255 || value.chars().any(char::is_whitespace) {
            return Err(StoreError::Invalid("not a sender address, domain or List-Id".into()));
        }
        Ok(rule)
    }

    /// Whether a mail from `from` (lower case) of list `list_id` (lower case) is one of these.
    fn matches(&self, from: Option<&str>, list_id: Option<&str>) -> bool {
        match self {
            NewsMailRule::Sender(value) => from == Some(value.as_str()),
            NewsMailRule::Domain(value) => from.and_then(|from| from.rsplit_once('@')).is_some_and(|(_, domain)| {
                domain == value || domain.strip_suffix(value.as_str()).is_some_and(|above| above.ends_with('.'))
            }),
            NewsMailRule::ListId(value) => list_id == Some(value.as_str()),
        }
    }

    /// Whether this rule takes a mail, by its header block.
    pub fn takes(&self, head: &[u8]) -> bool {
        let (from, list_id) = mail_keys(head);
        self.matches(from.as_deref(), list_id.as_deref())
    }

    fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// The From address and the List-Id of a message, lower case, for [`NewsMailRule`]s.
fn mail_keys(raw: &[u8]) -> (Option<String>, Option<String>) {
    let Some(message) = crate::mime_limits::parse_message(raw) else { return (None, None) };
    let from = message
        .from()
        .and_then(|from| from.first())
        .and_then(|address| address.address())
        .map(|address| address.trim().to_lowercase());
    let list_id = message.header_raw("List-Id").map(|value| {
        // RFC 2919: `Some list <list.shop.example>`; the part in brackets is the list.
        let inner = value.rsplit_once('<').and_then(|(_, rest)| rest.split_once('>')).map_or(value, |(id, _)| id);
        inner.trim().to_lowercase()
    });
    (from, list_id.filter(|id| !id.is_empty()))
}

/// A person's subscription, with what the server knows of its feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsSource {
    pub id: i64,
    /// `feed`, or `mail` for the newsletter bridge.
    pub kind: String,
    pub feed_id: Option<i64>,
    pub url: Option<String>,
    /// For `mail`: what it takes.
    pub mail_rule: Option<NewsMailRule>,
    pub settings: NewsSourceSettings,
    /// The feed's own title.
    pub feed_title: Option<String>,
    pub site_url: Option<String>,
    pub icon_url: Option<String>,
    pub last_fetch_at: Option<i64>,
    pub last_error: Option<String>,
    pub failures: i64,
    pub created_at: i64,
}

/// What a person sets on a source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewsSourceSettings {
    /// Their own name for it; none shows the feed's.
    pub title: Option<String>,
    pub notify: bool,
    pub fulltext: bool,
    pub position: i64,
    pub folder: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewsCollection {
    pub id: i64,
    pub name: String,
    pub symbol: Option<String>,
    pub color: Option<String>,
    /// `None`: every source.
    pub source_ids: Option<Vec<i64>>,
    pub rules: Rules,
    pub notify: bool,
    pub position: i64,
}

/// An item as one person sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsItem {
    pub id: i64,
    /// The person's source of its feed.
    pub source_id: i64,
    /// A newsletter: the mail it is. Its content is the mail's; `content` is empty.
    pub email_id: Option<i64>,
    pub title: String,
    pub link: Option<String>,
    pub author: Option<String>,
    /// Unix seconds.
    pub published_at: Option<i64>,
    pub summary: String,
    /// The feed's HTML, not yet cleaned.
    pub content: String,
    /// The article page's main content, not yet cleaned, for sources with full text.
    pub fulltext: Option<String>,
    pub image_url: Option<String>,
    pub created_at: i64,
    pub read: bool,
    pub starred_at: Option<i64>,
}

/// What `NewsItem/query` narrows to; everything unset means all of the person's items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewsItemFilter {
    pub source_id: Option<i64>,
    pub collection_id: Option<i64>,
    pub read: Option<bool>,
    pub starred: Option<bool>,
    pub text: Option<String>,
    /// Items dated (published, else first seen) at or before this, Unix seconds.
    pub until: Option<i64>,
}

/// A feed whose turn it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsFeedDue {
    pub id: i64,
    pub url: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub ttl_minutes: Option<u32>,
    pub failures: u32,
}

/// A fresh answer of a feed, parsed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewsFetched {
    /// Where the feed was in the end, after redirects; `None` keeps the address.
    pub url: Option<String>,
    pub title: String,
    pub site_url: Option<String>,
    pub ttl_minutes: Option<u32>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub items: Vec<NewNewsItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewNewsItem {
    pub guid: String,
    pub title: String,
    pub link: Option<String>,
    pub author: Option<String>,
    /// Unix seconds.
    pub published_at: Option<i64>,
    pub summary: String,
    pub content: String,
    /// Plain text of the content, for rules and search.
    pub text: String,
    pub image_url: Option<String>,
}

/// What recording a fetch left to do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewsRecorded {
    /// New items with a link that a subscriber wants the full text of.
    pub fulltext: Vec<(i64, String)>,
    /// New items to announce, per account: only for sources past their first fetch.
    pub announce: Vec<(i64, i64)>,
}

/// One notification: new items in a source or a collection of one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsNotification {
    pub account_id: i64,
    pub source_id: Option<i64>,
    pub collection_id: Option<i64>,
    /// The source's or collection's name.
    pub title: String,
    /// Newest first; one opens the item, more the list.
    pub item_ids: Vec<i64>,
}

/// Cut to at most `max` bytes on a character boundary.
fn capped(mut value: String, max: usize) -> String {
    if value.len() > max {
        let end = (0..=max).rev().find(|&i| value.is_char_boundary(i)).unwrap_or(0);
        value.truncate(end);
    }
    value
}

fn clipped(value: &str, max: usize) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.chars().take(max).collect())
}

fn checked_settings(settings: NewsSourceSettings) -> NewsSourceSettings {
    NewsSourceSettings {
        title: settings.title.as_deref().and_then(|title| clipped(title, TITLE_MAX_CHARS)),
        folder: settings.folder.as_deref().and_then(|folder| clipped(folder, FOLDER_MAX_CHARS)),
        ..settings
    }
}

pub(crate) fn rules_to_json(rules: &Rules) -> String {
    let search_in = match rules.search_in {
        SearchIn::Title => "title",
        SearchIn::TitleAndContent => "titleAndContent",
    };
    json!({ "any": rules.any, "all": rules.all, "exclude": rules.exclude, "searchIn": search_in }).to_string()
}

fn rules_from_json(raw: &str) -> Rules {
    let value: Value = serde_json::from_str(raw).unwrap_or_default();
    let words = |key: &str| -> Vec<String> {
        value[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
    };
    let search_in = if value["searchIn"] == "titleAndContent" { SearchIn::TitleAndContent } else { SearchIn::Title };
    Rules { any: words("any"), all: words("all"), exclude: words("exclude"), search_in }
}

fn check_collection(collection: &NewsCollection) -> Result<NewsCollection> {
    let name = clipped(&collection.name, TITLE_MAX_CHARS)
        .ok_or_else(|| StoreError::Invalid("a collection needs a name".into()))?;
    let words = |list: &[String]| -> Result<Vec<String>> {
        if list.len() > WORDS_MAX {
            return Err(StoreError::Invalid(format!("at most {WORDS_MAX} words per list")));
        }
        Ok(list.iter().filter_map(|word| clipped(word, WORD_MAX_CHARS)).collect())
    };
    let rules = Rules {
        any: words(&collection.rules.any)?,
        all: words(&collection.rules.all)?,
        exclude: words(&collection.rules.exclude)?,
        search_in: collection.rules.search_in,
    };
    Ok(NewsCollection {
        name,
        symbol: collection.symbol.as_deref().and_then(|s| clipped(s, 50)),
        color: collection.color.as_deref().and_then(|s| clipped(s, 50)),
        rules,
        ..collection.clone()
    })
}

/// The longest any subscriber of a feed keeps its items, in seconds.
fn retention_secs(conn: &Connection, feed_id: i64) -> Result<i64> {
    let days: Option<i64> = conn.query_row(
        "SELECT max(max(1, coalesce(CAST(json_extract(a.preferences, '$.newsRetentionDays') AS INTEGER), ?2)))
         FROM news_source s JOIN accounts a ON a.id = s.account_id WHERE s.feed_id = ?1",
        params![feed_id, NEWS_RETENTION_DEFAULT_DAYS],
        |row| row.get(0),
    )?;
    Ok(days.unwrap_or(NEWS_RETENTION_DEFAULT_DAYS) * 86_400)
}

fn item_changes(conn: &Connection, account_id: i64, modseq: i64, ids: &[i64], change: &str) -> Result<()> {
    for id in ids {
        record_change(conn, account_id, modseq, "NewsItem", *id, change)?;
    }
    Ok(())
}

fn feed_item_ids(conn: &Connection, feed_id: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached("SELECT id FROM news_item WHERE feed_id = ?1")?;
    let ids = stmt.query_map([feed_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

const SOURCE_COLUMNS: &str = "s.id, s.kind, s.feed_id, f.url, s.title, s.notify, s.fulltext, s.position, s.folder, \
     f.title, f.site_url, f.icon_url, f.last_fetch_at, f.last_error, coalesce(f.failures, 0), s.created_at, s.mail_rule";

/// The person's (`?1`) source of an item `i`: its feed's, or the newsletter's own.
const MINE: &str = "JOIN news_source s ON s.account_id = ?1 AND (s.feed_id = i.feed_id OR s.id = i.source_id)";
/// Whether the person read item `i` (state `st`): a newsletter is read when its mail is `$seen`.
const READ: &str = "CASE WHEN i.email_id IS NULL THEN coalesce(st.read, 0) ELSE EXISTS (SELECT 1 FROM email_keywords k \
     WHERE k.email_id = i.email_id AND k.keyword = '$seen') END";

fn source_from_row(row: &Row<'_>) -> rusqlite::Result<NewsSource> {
    Ok(NewsSource {
        id: row.get(0)?,
        kind: row.get(1)?,
        feed_id: row.get(2)?,
        url: row.get(3)?,
        settings: NewsSourceSettings {
            title: row.get(4)?,
            notify: row.get(5)?,
            fulltext: row.get(6)?,
            position: row.get(7)?,
            folder: row.get(8)?,
        },
        feed_title: row.get(9)?,
        site_url: row.get(10)?,
        icon_url: row.get(11)?,
        last_fetch_at: row.get(12)?,
        last_error: row.get(13)?,
        failures: row.get(14)?,
        created_at: row.get(15)?,
        mail_rule: row.get::<_, Option<String>>(16)?.and_then(|raw| serde_json::from_str(&raw).ok()),
    })
}

fn load_sources(conn: &Connection, account_id: i64, ids: Option<&[i64]>) -> Result<Vec<NewsSource>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SOURCE_COLUMNS} FROM news_source s LEFT JOIN news_feed f ON f.id = s.feed_id
         WHERE s.account_id = ?1 ORDER BY s.position, s.id"
    ))?;
    let all = stmt.query_map([account_id], source_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(match ids {
        Some(ids) => all.into_iter().filter(|source| ids.contains(&source.id)).collect(),
        None => all,
    })
}

fn collection_from_row(row: &Row<'_>) -> rusqlite::Result<NewsCollection> {
    let source_ids: Option<String> = row.get(4)?;
    let rules: String = row.get(5)?;
    Ok(NewsCollection {
        id: row.get(0)?,
        name: row.get(1)?,
        symbol: row.get(2)?,
        color: row.get(3)?,
        source_ids: source_ids.and_then(|raw| serde_json::from_str(&raw).ok()),
        rules: rules_from_json(&rules),
        notify: row.get(6)?,
        position: row.get(7)?,
    })
}

fn load_collections(conn: &Connection, account_id: i64) -> Result<Vec<NewsCollection>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, symbol, color, source_ids, rules, notify, position FROM news_collection
         WHERE account_id = ?1 ORDER BY position, id",
    )?;
    let rows = stmt.query_map([account_id], collection_from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Whether an item belongs in a collection: one of its sources, and through its rules.
fn in_collection(collection: &NewsCollection, source_id: i64, title: &str, summary: &str, text: &str) -> bool {
    collection.source_ids.as_ref().is_none_or(|ids| ids.contains(&source_id))
        && collection.rules.matches(title, &format!("{summary} {text}"))
}

/// The ids of the person's items through `filter`, newest first.
fn query_items(conn: &Connection, account_id: i64, filter: &NewsItemFilter) -> Result<Vec<i64>> {
    let collection = match filter.collection_id {
        Some(id) => Some(
            load_collections(conn, account_id)?
                .into_iter()
                .find(|collection| collection.id == id)
                .ok_or_else(|| StoreError::NotFound(format!("news collection {id}")))?,
        ),
        None => None,
    };
    let mut values: Vec<rusqlite::types::Value> = vec![account_id.into()];
    let mut bind = |value: rusqlite::types::Value| {
        values.push(value);
        format!("?{}", values.len())
    };
    // The person's own retention, whatever others on the same feed keep; starred items stay.
    let days: i64 = conn
        .query_row(
            "SELECT max(1, coalesce(CAST(json_extract(preferences, '$.newsRetentionDays') AS INTEGER), ?2))
             FROM accounts WHERE id = ?1",
            params![account_id, NEWS_RETENTION_DEFAULT_DAYS],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(NEWS_RETENTION_DEFAULT_DAYS);
    let mut conditions = vec![
        // Starts from the person's own sources: `MINE`'s OR join alone walks every item on the server.
        "(i.feed_id IN (SELECT feed_id FROM news_source WHERE account_id = ?1 AND feed_id IS NOT NULL)
          OR i.source_id IN (SELECT id FROM news_source WHERE account_id = ?1))"
            .to_owned(),
    ];
    conditions.push(format!(
        "(i.feed_id IS NULL OR st.starred_at IS NOT NULL
          OR CASE WHEN i.published_at IS NOT NULL THEN i.published_at ELSE i.seen_at END >= {})",
        bind((now() - days * 86_400).into())
    ));
    if let Some(id) = filter.source_id {
        conditions.push(format!("s.id = {}", bind(id.into())));
    }
    if let Some(ids) = collection.as_ref().and_then(|c| c.source_ids.as_ref()) {
        let ids = serde_json::to_string(ids).unwrap_or_default();
        conditions.push(format!("s.id IN (SELECT value FROM json_each({}))", bind(ids.into())));
    }
    if let Some(read) = filter.read {
        conditions.push(format!("({READ}) = {}", bind(i64::from(read).into())));
    }
    if let Some(starred) = filter.starred {
        conditions.push(format!("(st.starred_at IS NOT NULL) = {}", bind(i64::from(starred).into())));
    }
    if let Some(query) = filter.text.as_deref().and_then(|text| crate::query::fts_terms(text, None)) {
        conditions.push(format!("i.id IN (SELECT rowid FROM news_fts WHERE news_fts MATCH {})", bind(query.into())));
    }
    if let Some(until) = filter.until {
        conditions.push(format!("coalesce(i.published_at, i.created_at) <= {}", bind(until.into())));
    }
    let rules = collection.as_ref().map(|c| &c.rules).filter(|rules| !rules.is_empty());
    let content = if rules.is_some_and(|r| r.search_in == SearchIn::TitleAndContent) {
        // Rules look at the start of the text only: matching runs over every item on every query.
        "substr(i.summary, 1, 5000), substr(i.text, 1, 5000)"
    } else {
        "'', ''"
    };
    let sql = format!(
        "SELECT i.id, i.title, {content} FROM news_item i
         {MINE}
         LEFT JOIN news_item_state st ON st.account_id = ?1 AND st.item_id = i.id
         WHERE {}
         ORDER BY coalesce(i.published_at, i.created_at) DESC, i.id DESC",
        if conditions.is_empty() { "1".to_owned() } else { conditions.join(" AND ") }
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(values), |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?))
    })?;
    let mut ids = Vec::new();
    for row in rows {
        let (id, title, summary, text) = row?;
        if rules.is_none_or(|rules| rules.matches(&title, &format!("{summary} {text}"))) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn indexed(tx: &Connection, id: i64, title: &str, summary: &str, text: &str) -> Result<()> {
    tx.prepare_cached("DELETE FROM news_fts WHERE rowid = ?1")?.execute([id])?;
    tx.prepare_cached("INSERT INTO news_fts (rowid, title, summary, body) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![id, title, summary, text])?;
    Ok(())
}

fn record_fetch(
    tx: &Transaction<'_>,
    feed_id: i64,
    fetched: Option<NewsFetched>,
    next_fetch_at: i64,
) -> Result<(NewsRecorded, Vec<(i64, i64)>)> {
    let now = now();
    let (old_title, old_error): (Option<String>, Option<String>) = tx
        .query_row("SELECT title, last_error FROM news_feed WHERE id = ?1", [feed_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("news feed {feed_id}")))?;
    let mut created = Vec::new();
    let mut updated = Vec::new();
    let mut doomed = Vec::new();
    let mut title = old_title.clone();
    match fetched {
        None => {
            // A 304: what the last fresh answer listed is still listed.
            tx.execute(
                "UPDATE news_item SET seen_at = ?2 WHERE feed_id = ?1
                   AND seen_at = (SELECT max(seen_at) FROM news_item WHERE feed_id = ?1)",
                params![feed_id, now],
            )?;
            tx.execute(
                "UPDATE news_feed SET last_fetch_at = ?2, next_fetch_at = ?3, failures = 0, last_error = NULL
                 WHERE id = ?1",
                params![feed_id, now, next_fetch_at],
            )?;
        }
        Some(fetched) => {
            if let Some(url) = fetched.url.as_deref().filter(|url| url.len() <= URL_MAX_BYTES)
                && let Some(touched) = moved(tx, feed_id, url)?
            {
                return Ok((NewsRecorded::default(), touched));
            }
            title = clipped(&fetched.title, TITLE_MAX_CHARS);
            tx.execute(
                "UPDATE news_feed SET title = ?2, site_url = ?3, ttl_minutes = ?4, etag = ?5, last_modified = ?6,
                     last_fetch_at = ?7, next_fetch_at = ?8, failures = 0, last_error = NULL
                 WHERE id = ?1",
                params![
                    feed_id,
                    title,
                    fetched.site_url.filter(|url| url.len() <= URL_MAX_BYTES),
                    fetched.ttl_minutes,
                    fetched.etag,
                    fetched.last_modified,
                    now,
                    next_fetch_at
                ],
            )?;
            // Older than anyone keeps them: they would only go again at the next cleanup.
            let oldest = now - retention_secs(tx, feed_id)?;
            for mut item in fetched.items {
                // A date in the future would never expire.
                item.published_at = item.published_at.map(|at| at.min(now));
                if item.published_at.is_some_and(|at| at < oldest) || item.guid.len() > GUID_MAX_BYTES {
                    continue;
                }
                item.summary = capped(item.summary, SUMMARY_MAX_BYTES);
                item.content = capped(item.content, CONTENT_MAX_BYTES);
                item.author = item.author.map(|author| capped(author, AUTHOR_MAX_BYTES));
                let item_title = clipped(&item.title, TITLE_MAX_CHARS).unwrap_or_default();
                let link = item.link.filter(|link| link.len() <= URL_MAX_BYTES);
                let image = item.image_url.filter(|url| url.len() <= URL_MAX_BYTES);
                let text: String = item.text.chars().take(TEXT_MAX_CHARS).collect();
                let known: Option<(i64, String, String, String, Option<String>)> = tx
                    .prepare_cached(
                        "SELECT id, title, summary, content, link FROM news_item WHERE feed_id = ?1 AND guid = ?2",
                    )?
                    .query_row(params![feed_id, item.guid], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
                    })
                    .optional()?;
                match known {
                    None => {
                        let id: i64 = tx
                            .prepare_cached(
                                "INSERT INTO news_item (feed_id, guid, title, link, author, published_at, summary,
                                     content, text, image_url, created_at, seen_at)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11) RETURNING id",
                            )?
                            .query_row(
                                params![
                                    feed_id,
                                    item.guid,
                                    item_title,
                                    link,
                                    item.author,
                                    item.published_at,
                                    item.summary,
                                    item.content,
                                    text,
                                    image,
                                    now
                                ],
                                |row| row.get(0),
                            )?;
                        indexed(tx, id, &item_title, &item.summary, &text)?;
                        created.push(id);
                    }
                    Some((id, t, s, c, l))
                        if t != item_title || s != item.summary || c != item.content || l != link =>
                    {
                        tx.prepare_cached(
                            "UPDATE news_item SET title = ?2, link = ?3, author = ?4, published_at = ?5, summary = ?6,
                                 content = ?7, text = coalesce(CASE WHEN fulltext IS NULL THEN ?8 END, text),
                                 image_url = ?9, seen_at = ?10
                             WHERE id = ?1",
                        )?
                        .execute(params![
                            id,
                            item_title,
                            link,
                            item.author,
                            item.published_at,
                            item.summary,
                            item.content,
                            text,
                            image,
                            now
                        ])?;
                        let text: String =
                            tx.query_row("SELECT text FROM news_item WHERE id = ?1", [id], |row| row.get(0))?;
                        indexed(tx, id, &item_title, &item.summary, &text)?;
                        updated.push(id);
                    }
                    Some((id, ..)) => {
                        tx.prepare_cached("UPDATE news_item SET seen_at = ?2 WHERE id = ?1")?
                            .execute(params![id, now])?;
                    }
                }
            }
            doomed = beyond_cap(tx, feed_id)?;
            created.retain(|id| !doomed.contains(id));
            updated.retain(|id| !doomed.contains(id));
        }
    }
    let source_changed = title != old_title || old_error.is_some();
    let subscribers: Vec<(i64, i64, bool, bool)> = {
        let mut stmt = tx.prepare("SELECT id, account_id, primed, fulltext FROM news_source WHERE feed_id = ?1")?;
        stmt.query_map([feed_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let mut recorded = NewsRecorded::default();
    let mut touched = Vec::new();
    let wants_fulltext = subscribers.iter().any(|s| s.3);
    if wants_fulltext {
        for id in &created {
            let link: Option<String> =
                tx.query_row("SELECT link FROM news_item WHERE id = ?1", [id], |row| row.get(0))?;
            if let Some(link) = link {
                recorded.fulltext.push((*id, link));
            }
        }
    }
    for (source_id, account_id, primed, _) in subscribers {
        if created.is_empty() && updated.is_empty() && doomed.is_empty() && !source_changed && primed {
            continue;
        }
        if !primed {
            tx.execute("UPDATE news_source SET primed = 1 WHERE id = ?1", [source_id])?;
        } else {
            recorded.announce.extend(created.iter().map(|id| (account_id, *id)));
        }
        if created.is_empty() && updated.is_empty() && doomed.is_empty() && !source_changed {
            continue;
        }
        let modseq = next_modseq(tx, account_id)?;
        item_changes(tx, account_id, modseq, &created, "created")?;
        item_changes(tx, account_id, modseq, &updated, "updated")?;
        item_changes(tx, account_id, modseq, &doomed, "destroyed")?;
        if source_changed {
            record_change(tx, account_id, modseq, "NewsSource", source_id, "updated")?;
        }
        touched.push((account_id, modseq));
    }
    Ok((recorded, touched))
}

/// Deletes what a feed holds beyond the newest [`FEED_ITEMS_MAX`] that nobody starred; returns their ids.
fn beyond_cap(tx: &Transaction<'_>, feed_id: i64) -> Result<Vec<i64>> {
    let doomed: Vec<i64> = {
        let mut stmt = tx.prepare_cached(
            "SELECT id FROM news_item i WHERE feed_id = ?1
               AND NOT EXISTS (SELECT 1 FROM news_item_state st WHERE st.item_id = i.id AND st.starred_at IS NOT NULL)
             ORDER BY coalesce(published_at, created_at) DESC, id DESC LIMIT -1 OFFSET ?2",
        )?;
        stmt.query_map(params![feed_id, FEED_ITEMS_MAX], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    let mut delete = tx.prepare_cached("DELETE FROM news_item WHERE id = ?1")?;
    for id in &doomed {
        delete.execute([id])?;
    }
    Ok(doomed)
}

/// A feed that answered from another address (a redirect) moves there: one row and one fetch per
/// address. When a feed at that address exists already, the subscribers move over to it and this
/// one goes, with its items and their read and starred marks; returns the accounts touched then.
fn moved(tx: &Transaction<'_>, feed_id: i64, url: &str) -> Result<Option<Vec<(i64, i64)>>> {
    let other: Option<i64> = tx
        .query_row("SELECT id FROM news_feed WHERE url = ?1 AND id != ?2", params![url, feed_id], |row| row.get(0))
        .optional()?;
    let Some(other) = other else {
        tx.execute("UPDATE news_feed SET url = ?2 WHERE id = ?1", params![feed_id, url])?;
        return Ok(None);
    };
    let old_items = feed_item_ids(tx, feed_id)?;
    let new_items = feed_item_ids(tx, other)?;
    let sources: Vec<(i64, i64)> = {
        let mut stmt = tx.prepare("SELECT id, account_id FROM news_source WHERE feed_id = ?1")?;
        stmt.query_map([feed_id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let mut touched = Vec::new();
    for (source_id, account_id) in sources {
        let modseq = next_modseq(tx, account_id)?;
        // Someone subscribed to both keeps the one at the address it answers from.
        if tx.execute("UPDATE OR IGNORE news_source SET feed_id = ?2 WHERE id = ?1", params![source_id, other])? == 1 {
            record_change(tx, account_id, modseq, "NewsSource", source_id, "updated")?;
            item_changes(tx, account_id, modseq, &new_items, "created")?;
        } else {
            tx.execute("DELETE FROM news_source WHERE id = ?1", [source_id])?;
            record_change(tx, account_id, modseq, "NewsSource", source_id, "destroyed")?;
        }
        item_changes(tx, account_id, modseq, &old_items, "destroyed")?;
        touched.push((account_id, modseq));
    }
    tx.execute("DELETE FROM news_feed WHERE id = ?1", [feed_id])?;
    Ok(Some(touched))
}

/// Groups new items into one notification per source or collection, collections first; an item
/// that two of them would announce goes with the first.
/// A newsletter's mail as an item of `source_id`, indexed; `None` when the mail or the source is
/// not the person's, or the mail is an item already.
fn insert_mail_item(tx: &Transaction<'_>, account_id: i64, source_id: i64, email_id: i64) -> Result<Option<i64>> {
    let Some(id): Option<i64> = tx
        .query_row(
            "INSERT INTO news_item (source_id, email_id, guid, title, author, published_at, summary, text,
                 created_at, seen_at)
             SELECT s.id, e.id, 'mail:' || e.id, e.subject,
                    coalesce(json_extract(e.from_addr, '$[0].name'), json_extract(e.from_addr, '$[0].email')),
                    coalesce(e.sent_at, e.received_at), e.preview, e.preview, e.received_at, e.received_at
             FROM emails e JOIN news_source s ON s.id = ?2 AND s.account_id = ?1 AND s.kind = 'mail'
             WHERE e.id = ?3 AND e.account_id = ?1
             ON CONFLICT DO NOTHING
             RETURNING id",
            params![account_id, source_id, email_id],
            |row| row.get(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let (title, summary): (String, String) =
        tx.query_row("SELECT title, summary FROM news_item WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    indexed(tx, id, &title, &summary, &summary)?;
    Ok(Some(id))
}

fn announcements(tx: &Transaction<'_>, account_id: i64, items: &[i64]) -> Result<Vec<NewsNotification>> {
    let sources = load_sources(tx, account_id, None)?;
    let collections = load_collections(tx, account_id)?;
    let mut rows: Vec<(i64, i64, String, String, String)> = Vec::new();
    {
        let mut stmt = tx.prepare_cached(
            "SELECT i.id, s.id, i.title, i.summary, i.text FROM news_item i
             JOIN news_source s ON s.account_id = ?1 AND (s.feed_id = i.feed_id OR s.id = i.source_id)
             WHERE i.id = ?2 AND NOT EXISTS (SELECT 1 FROM news_notified n WHERE n.account_id = ?1 AND n.item_id = i.id)",
        )?;
        for id in items {
            if let Some(row) = stmt
                .query_row(params![account_id, id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
                })
                .optional()?
            {
                rows.push(row);
            }
        }
    }
    // Newest first, as the list shows them.
    rows.sort_by_key(|row| std::cmp::Reverse(row.0));
    let mut taken = HashSet::new();
    let mut out = Vec::new();
    for collection in collections.iter().filter(|c| c.notify) {
        let ids: Vec<i64> = rows
            .iter()
            .filter(|(id, source, title, summary, text)| {
                !taken.contains(id) && in_collection(collection, *source, title, summary, text)
            })
            .map(|row| row.0)
            .collect();
        if !ids.is_empty() {
            taken.extend(ids.iter().copied());
            out.push(NewsNotification {
                account_id,
                source_id: None,
                collection_id: Some(collection.id),
                title: collection.name.clone(),
                item_ids: ids,
            });
        }
    }
    for source in sources.iter().filter(|s| s.settings.notify) {
        let ids: Vec<i64> =
            rows.iter().filter(|row| row.1 == source.id && !taken.contains(&row.0)).map(|row| row.0).collect();
        if !ids.is_empty() {
            taken.extend(ids.iter().copied());
            let title =
                source.settings.title.clone().or_else(|| source.feed_title.clone()).or_else(|| source.url.clone());
            out.push(NewsNotification {
                account_id,
                source_id: Some(source.id),
                collection_id: None,
                title: title.unwrap_or_default(),
                item_ids: ids,
            });
        }
    }
    let mut stmt = tx.prepare_cached("INSERT OR IGNORE INTO news_notified (account_id, item_id) VALUES (?1, ?2)")?;
    for row in &rows {
        stmt.execute(params![account_id, row.0])?;
    }
    Ok(out)
}

/// Sets or clears `$seen` on a newsletter's mail, as a change to the mail by the server.
fn set_seen(tx: &Transaction<'_>, batch: &mut Batch, email_id: i64, seen: bool) -> Result<()> {
    let update = EmailUpdate {
        id: email_id,
        keywords: KeywordsChange::Patch(vec![("$seen".into(), seen)]),
        ..Default::default()
    };
    update_one(tx, batch, &update)
}

/// Records a change of the newsletter item of a mail, if it is one: its `$seen` changed
/// (`updated`), or it is about to go (`destroyed`; the item goes with it).
pub(crate) fn mail_changed(
    tx: &Transaction<'_>,
    account_id: i64,
    modseq: i64,
    email_id: i64,
    change: &str,
) -> Result<()> {
    let item: Option<i64> = tx
        .prepare_cached("SELECT id FROM news_item WHERE email_id = ?1")?
        .query_row([email_id], |row| row.get(0))
        .optional()?;
    if let Some(item) = item {
        record_change(tx, account_id, modseq, "NewsItem", item, change)?;
    }
    Ok(())
}

/// Spam never becomes news: a newsletter's mail marked as spam (`spam`) or now in the Junk or Trash
/// mailbox takes its item with it. "Not spam" or moving it back does not bring the item back.
pub(crate) fn forget_binned_mail(
    tx: &Transaction<'_>,
    account_id: i64,
    modseq: i64,
    email_id: i64,
    spam: bool,
) -> Result<()> {
    let item: Option<i64> = tx
        .prepare_cached("SELECT id FROM news_item WHERE email_id = ?1")?
        .query_row([email_id], |row| row.get(0))
        .optional()?;
    let Some(item) = item else { return Ok(()) };
    let binned = spam
        || tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM email_mailboxes em JOIN mailboxes m ON m.id = em.mailbox_id
                            WHERE em.email_id = ?1 AND m.account_id = ?2 AND m.role IN ('junk', 'trash'))",
            params![email_id, account_id],
            |row| row.get::<_, bool>(0),
        )?;
    if binned {
        tx.execute("DELETE FROM news_item WHERE id = ?1", [item])?;
        record_change(tx, account_id, modseq, "NewsItem", item, "destroyed")?;
    }
    Ok(())
}

impl Store {
    /// The admin's settings for News.
    pub fn news_config(&self) -> NewsConfig {
        self.inner.news.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Puts the admin's settings for News into effect (`[news]`).
    pub fn set_news_config(&self, config: NewsConfig) {
        *self.inner.news.write().unwrap_or_else(|e| e.into_inner()) = config;
    }

    /// Whether the admin switched News on.
    pub fn news_allowed(&self) -> bool {
        self.inner.news.read().unwrap_or_else(|e| e.into_inner()).enabled
    }

    /// Receives every notification about new items from now on.
    pub fn subscribe_news_notifications(&self) -> broadcast::Receiver<NewsNotification> {
        self.inner.news_notifications.subscribe()
    }

    /// The person's sources, in their order; `ids` narrows the list.
    pub async fn news_sources(&self, account_id: i64, ids: Option<Vec<i64>>) -> Result<Vec<NewsSource>> {
        self.read(move |conn| load_sources(conn, account_id, ids.as_deref())).await
    }

    /// Subscribes the person to the feed at `url` (already checked and normalised). The feed is
    /// fetched at the next turn of the scheduler if nobody had it; its items are theirs at once.
    pub async fn create_news_source(&self, account_id: i64, url: &str, settings: NewsSourceSettings) -> Result<i64> {
        if url.len() > URL_MAX_BYTES {
            return Err(StoreError::Invalid("the address is too long".into()));
        }
        let url = url.to_owned();
        let max = i64::from(self.news_config().max_sources);
        let settings = checked_settings(settings);
        let (id, modseq) = self
            .write(move |tx| {
                let count: i64 =
                    tx.query_row("SELECT count(*) FROM news_source WHERE account_id = ?1", [account_id], |row| {
                        row.get(0)
                    })?;
                if count >= max {
                    return Err(StoreError::Rule {
                        code: "overQuota",
                        message: format!("at most {max} sources per account"),
                    });
                }
                let now = now();
                tx.execute("INSERT OR IGNORE INTO news_feed (url, created_at) VALUES (?1, ?2)", params![url, now])?;
                let feed_id: i64 = tx.query_row("SELECT id FROM news_feed WHERE url = ?1", [&url], |row| row.get(0))?;
                let id: i64 = tx
                    .query_row(
                        "INSERT INTO news_source (account_id, kind, feed_id, title, notify, fulltext, position, folder,
                             created_at)
                         VALUES (?1, 'feed', ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                         ON CONFLICT DO NOTHING RETURNING id",
                        params![
                            account_id,
                            feed_id,
                            settings.title,
                            settings.notify,
                            settings.fulltext,
                            settings.position,
                            settings.folder,
                            now
                        ],
                        |row| row.get(0),
                    )
                    .optional()?
                    .ok_or_else(|| StoreError::Conflict(format!("a source for {url}")))?;
                let modseq = next_modseq(tx, account_id)?;
                record_change(tx, account_id, modseq, "NewsSource", id, "created")?;
                item_changes(tx, account_id, modseq, &feed_item_ids(tx, feed_id)?, "created")?;
                Ok((id, modseq))
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(id)
    }

    /// Adds a newsletter source: mail that `rule` matches goes to the Newsletter mailbox from now
    /// on, and each such mail is an item. Mail that came before is the caller's part
    /// ([`Store::newsletter_backlog`]).
    pub async fn create_news_mail_source(
        &self,
        account_id: i64,
        rule: NewsMailRule,
        settings: NewsSourceSettings,
    ) -> Result<i64> {
        let rule = rule.checked()?;
        let max = i64::from(self.news_config().max_sources);
        let settings = checked_settings(settings);
        let (id, modseq) = self
            .write(move |tx| {
                let count: i64 =
                    tx.query_row("SELECT count(*) FROM news_source WHERE account_id = ?1", [account_id], |row| {
                        row.get(0)
                    })?;
                if count >= max {
                    return Err(StoreError::Rule {
                        code: "overQuota",
                        message: format!("at most {max} sources per account"),
                    });
                }
                let id: i64 = tx
                    .query_row(
                        "INSERT INTO news_source (account_id, kind, mail_rule, title, notify, fulltext, position, folder,
                             primed, created_at)
                         VALUES (?1, 'mail', ?2, ?3, ?4, 0, ?5, ?6, 1, ?7)
                         ON CONFLICT DO NOTHING RETURNING id",
                        params![
                            account_id,
                            rule.to_json(),
                            settings.title,
                            settings.notify,
                            settings.position,
                            settings.folder,
                            now()
                        ],
                        |row| row.get(0),
                    )
                    .optional()?
                    .ok_or_else(|| StoreError::Conflict("a source for this mail".into()))?;
                let modseq = next_modseq(tx, account_id)?;
                record_change(tx, account_id, modseq, "NewsSource", id, "created")?;
                Ok((id, modseq))
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(id)
    }

    /// The rules a newsletter source could have for one of the person's mails, the narrowest
    /// first: its list, its sender, its sender's domain.
    pub async fn news_mail_rules_for(&self, account_id: i64, email_id: i64) -> Result<Vec<NewsMailRule>> {
        let record = self.email(account_id, email_id).await?;
        let raw = self.blob(&record.blob).await?;
        let (from, list_id) = mail_keys(&raw);
        let mut rules: Vec<NewsMailRule> = list_id.map(NewsMailRule::ListId).into_iter().collect();
        if let Some(from) = from {
            let domain = from.rsplit_once('@').map(|(_, domain)| NewsMailRule::Domain(domain.to_owned()));
            rules.push(NewsMailRule::Sender(from));
            rules.extend(domain);
        }
        Ok(rules.into_iter().filter_map(|rule| rule.checked().ok()).collect())
    }

    /// The person's newsletter source that takes a mail arriving for them, with the mailbox it goes
    /// to; `None` when none does or News is off. Spam and mail whose From did not authenticate are
    /// never asked about (the caller's part).
    pub async fn newsletter_for(&self, account_id: i64, raw: &[u8]) -> Result<Option<(i64, i64)>> {
        if !self.news_allowed() {
            return Ok(None);
        }
        let rules: Vec<(i64, NewsMailRule)> = self
            .read(move |conn| {
                let mut stmt = conn.prepare_cached(
                    "SELECT id, mail_rule FROM news_source WHERE account_id = ?1 AND kind = 'mail' ORDER BY id",
                )?;
                let rows = stmt.query_map([account_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
                let mut out = Vec::new();
                for row in rows {
                    let (id, raw) = row?;
                    out.extend(serde_json::from_str(&raw).ok().map(|rule| (id, rule)));
                }
                Ok(out)
            })
            .await?;
        if rules.is_empty() {
            return Ok(None);
        }
        let (from, list_id) = mail_keys(raw);
        // The narrowest rule wins: a list before a sender before a domain.
        let rank = |rule: &NewsMailRule| match rule {
            NewsMailRule::ListId(_) => 0,
            NewsMailRule::Sender(_) => 1,
            NewsMailRule::Domain(_) => 2,
        };
        let Some((source_id, _)) = rules
            .iter()
            .filter(|(_, rule)| rule.matches(from.as_deref(), list_id.as_deref()))
            .min_by_key(|(_, rule)| rank(rule))
        else {
            return Ok(None);
        };
        Ok(Some((*source_id, self.newsletter_mailbox(account_id).await?)))
    }

    /// The person's Newsletter mailbox: the one with the role, else a top-level folder named
    /// "Newsletter" without a role (which gets it), else a new one.
    pub async fn newsletter_mailbox(&self, account_id: i64) -> Result<i64> {
        let role = MailboxRole::Newsletter;
        let find = move |conn: &Connection| -> Result<Option<(i64, bool)>> {
            Ok(conn
                .query_row(
                    "SELECT id, role IS NOT NULL FROM mailboxes WHERE account_id = ?1
                       AND (role = ?2 OR (role IS NULL AND parent_id IS NULL AND name = ?3 COLLATE NOCASE))
                     ORDER BY role IS NULL, id LIMIT 1",
                    params![account_id, role.as_str(), "Newsletter"],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?)
        };
        match self.read(find).await? {
            Some((id, true)) => return Ok(id),
            Some((id, false)) => {
                let update = MailboxUpdate { role: Some(Some(role)), ..Default::default() };
                self.update_mailbox(account_id, id, update).await?;
                return Ok(id);
            }
            None => {}
        }
        match self.create_mailbox(account_id, "Newsletter", None, Some(role), 7, true).await {
            Ok(id) => Ok(id),
            // Another delivery made it a moment ago.
            Err(err) => self.read(find).await?.map(|(id, _)| id).ok_or(err),
        }
    }

    /// Makes a delivered mail an item of its newsletter source, announced when the source or a
    /// collection wants that.
    pub async fn add_newsletter_item(&self, account_id: i64, source_id: i64, email_id: i64) -> Result<i64> {
        let (id, modseq, notifications) = self
            .write(move |tx| {
                let id = insert_mail_item(tx, account_id, source_id, email_id)?
                    .ok_or_else(|| StoreError::NotFound(format!("email {email_id} or news source {source_id}")))?;
                let modseq = next_modseq(tx, account_id)?;
                record_change(tx, account_id, modseq, "NewsItem", id, "created")?;
                Ok((id, modseq, announcements(tx, account_id, &[id])?))
            })
            .await?;
        self.notify_change(account_id, modseq);
        for notification in notifications {
            // Nobody listening is fine.
            let _ = self.inner.news_notifications.send(notification);
        }
        Ok(id)
    }

    /// The mail already there that a newsletter source may take, newest first, with its header
    /// block and the source's rule: in the Inbox, not `$junk`, not yet an item, at most
    /// [`NEWSLETTER_BACKLOG`] after a first sieve on From. Whether the rule takes each
    /// ([`NewsMailRule::takes`]) and whether its From authenticated is the caller's part, off the
    /// async runtime (security-audit-0.53.0 NB-1).
    pub async fn newsletter_backlog(
        &self,
        account_id: i64,
        source_id: i64,
    ) -> Result<Option<(NewsMailRule, Vec<(EmailRecord, Vec<u8>)>)>> {
        let found: Option<(NewsMailRule, Vec<i64>)> = self
            .read(move |conn| {
                let rule: Option<NewsMailRule> = conn
                    .query_row(
                        "SELECT mail_rule FROM news_source WHERE id = ?1 AND account_id = ?2 AND kind = 'mail'",
                        params![source_id, account_id],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
                    .and_then(|raw| serde_json::from_str(&raw).ok());
                let Some(rule) = rule else { return Ok(None) };
                // A first sieve on From; the rule itself decides on the header. A List-Id is only in
                // the header, so its sieve lets everything through. `instr` rather than LIKE: no
                // wildcards in the value.
                let (exact, suffix) = match &rule {
                    NewsMailRule::Sender(value) => (Some(value.clone()), None),
                    NewsMailRule::Domain(value) => (None, Some(value.clone())),
                    NewsMailRule::ListId(_) => (None, None),
                };
                let mut stmt = conn.prepare(
                    "SELECT e.id FROM emails e
                       JOIN email_mailboxes m ON m.email_id = e.id
                       JOIN mailboxes b ON b.id = m.mailbox_id AND b.account_id = ?1 AND b.role = 'inbox'
                     WHERE e.account_id = ?1
                       AND NOT EXISTS (SELECT 1 FROM news_item i WHERE i.email_id = e.id)
                       AND NOT EXISTS (SELECT 1 FROM email_keywords k WHERE k.email_id = e.id AND k.keyword = '$junk')
                       AND (?2 IS NULL OR lower(json_extract(e.from_addr, '$[0].email')) = ?2)
                       AND (?3 IS NULL OR instr(lower(json_extract(e.from_addr, '$[0].email')), ?3) > 0)
                     ORDER BY e.received_at DESC LIMIT ?4",
                )?;
                let ids = stmt
                    .query_map(params![account_id, exact, suffix, NEWSLETTER_BACKLOG], |row| row.get(0))?
                    .collect::<rusqlite::Result<Vec<i64>>>()?;
                Ok(Some((rule, ids)))
            })
            .await?;
        let Some((rule, ids)) = found else { return Ok(None) };
        let mut out = Vec::new();
        for record in self.emails_by_ids(account_id, ids).await? {
            let Ok(head) = self.blob_prefix(&record.blob, NEWSLETTER_HEAD_BYTES).await else { continue };
            out.push((record, head));
        }
        Ok(Some((rule, out)))
    }

    /// Moves Inbox mail that was already there to the Newsletter mailbox (its other mailboxes
    /// stay) and makes each an item of `source_id`, without announcing any: it is not new. Mail
    /// that went to Junk or out of the Newsletter mailbox meanwhile is left out. Returns how many
    /// became items.
    pub async fn add_newsletter_backlog(&self, account_id: i64, source_id: i64, email_ids: Vec<i64>) -> Result<usize> {
        if email_ids.is_empty() || !self.news_allowed() {
            return Ok(0);
        }
        let mailbox = self.newsletter_mailbox(account_id).await?;
        let inbox = self
            .read(move |conn| {
                Ok(conn.query_row(
                    "SELECT id FROM mailboxes WHERE account_id = ?1 AND role = 'inbox'",
                    [account_id],
                    |row| row.get::<_, i64>(0),
                )?)
            })
            .await?;
        let mut count = 0;
        // In chunks, so deliveries get the writer in between.
        for chunk in email_ids.chunks(100) {
            let updates = chunk
                .iter()
                .map(|&id| EmailUpdate {
                    id,
                    mailboxes: MailboxesChange::Patch(vec![(inbox, false), (mailbox, true)]),
                    ..Default::default()
                })
                .collect();
            let moved: Vec<i64> = chunk
                .iter()
                .zip(self.update_emails_by_server(account_id, updates).await?)
                .filter_map(|(&id, result)| result.is_ok().then_some(id))
                .collect();
            let (added, modseq) = self
                .write(move |tx| {
                    let mut items = Vec::new();
                    for email_id in moved {
                        // Binned or marked as spam since the move: no item (security-audit-0.53.0 NB-3).
                        let still: bool = tx.query_row(
                            "SELECT EXISTS (SELECT 1 FROM email_mailboxes WHERE email_id = ?1 AND mailbox_id = ?2)
                               AND NOT EXISTS (SELECT 1 FROM email_keywords WHERE email_id = ?1 AND keyword = '$junk')",
                            params![email_id, mailbox],
                            |row| row.get(0),
                        )?;
                        if still {
                            items.extend(insert_mail_item(tx, account_id, source_id, email_id)?);
                        }
                    }
                    if items.is_empty() {
                        return Ok((0, None));
                    }
                    let modseq = next_modseq(tx, account_id)?;
                    for &id in &items {
                        record_change(tx, account_id, modseq, "NewsItem", id, "created")?;
                    }
                    Ok((items.len(), Some(modseq)))
                })
                .await?;
            if let Some(modseq) = modseq {
                self.notify_change(account_id, modseq);
            }
            count += added;
        }
        Ok(count)
    }

    /// Replaces what the person set on a source.
    pub async fn update_news_source(&self, account_id: i64, id: i64, settings: NewsSourceSettings) -> Result<()> {
        let settings = checked_settings(settings);
        let modseq = self
            .write(move |tx| {
                let changed = tx.execute(
                    "UPDATE news_source SET title = ?3, notify = ?4, fulltext = ?5, position = ?6, folder = ?7
                     WHERE id = ?1 AND account_id = ?2",
                    params![
                        id,
                        account_id,
                        settings.title,
                        settings.notify,
                        settings.fulltext,
                        settings.position,
                        settings.folder
                    ],
                )?;
                if changed == 0 {
                    return Err(StoreError::NotFound(format!("news source {id}")));
                }
                let modseq = next_modseq(tx, account_id)?;
                record_change(tx, account_id, modseq, "NewsSource", id, "updated")?;
                Ok(modseq)
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    /// Unsubscribes: the feed's items leave the person's lists with their read and starred marks.
    /// The feed itself goes at the next cleanup once nobody has it.
    pub async fn destroy_news_source(&self, account_id: i64, id: i64) -> Result<()> {
        let modseq = self
            .write(move |tx| {
                let feed_id: Option<i64> = tx
                    .query_row(
                        "SELECT feed_id FROM news_source WHERE id = ?1 AND account_id = ?2",
                        params![id, account_id],
                        |row| row.get(0),
                    )
                    .optional()?
                    .ok_or_else(|| StoreError::NotFound(format!("news source {id}")))?;
                // A newsletter source's items go with it; the mails stay where they are.
                let newsletters: Vec<i64> = {
                    let mut stmt = tx.prepare("SELECT id FROM news_item WHERE source_id = ?1")?;
                    stmt.query_map([id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
                };
                tx.execute("DELETE FROM news_source WHERE id = ?1", [id])?;
                let modseq = next_modseq(tx, account_id)?;
                record_change(tx, account_id, modseq, "NewsSource", id, "destroyed")?;
                item_changes(tx, account_id, modseq, &newsletters, "destroyed")?;
                if let Some(feed_id) = feed_id {
                    let items = feed_item_ids(tx, feed_id)?;
                    tx.execute(
                        "DELETE FROM news_item_state WHERE account_id = ?1
                           AND item_id IN (SELECT id FROM news_item WHERE feed_id = ?2)",
                        params![account_id, feed_id],
                    )?;
                    tx.execute(
                        "DELETE FROM news_notified WHERE account_id = ?1
                           AND item_id IN (SELECT id FROM news_item WHERE feed_id = ?2)",
                        params![account_id, feed_id],
                    )?;
                    item_changes(tx, account_id, modseq, &items, "destroyed")?;
                }
                Ok(modseq)
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    /// The person's collections, in their order.
    pub async fn news_collections(&self, account_id: i64) -> Result<Vec<NewsCollection>> {
        self.read(move |conn| load_collections(conn, account_id)).await
    }

    /// Creates a collection; its `id` is ignored. Returns the new id.
    pub async fn create_news_collection(&self, account_id: i64, collection: NewsCollection) -> Result<i64> {
        let collection = check_collection(&collection)?;
        let (id, modseq) = self
            .write(move |tx| {
                let count: i64 =
                    tx.query_row("SELECT count(*) FROM news_collection WHERE account_id = ?1", [account_id], |row| {
                        row.get(0)
                    })?;
                if count >= NEWS_COLLECTIONS_MAX {
                    return Err(StoreError::Rule {
                        code: "overQuota",
                        message: format!("at most {NEWS_COLLECTIONS_MAX} collections per account"),
                    });
                }
                let id: i64 = tx.query_row(
                    "INSERT INTO news_collection (account_id, name, symbol, color, source_ids, rules, notify, position,
                         created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) RETURNING id",
                    params![
                        account_id,
                        collection.name,
                        collection.symbol,
                        collection.color,
                        collection.source_ids.as_ref().map(|ids| json!(ids).to_string()),
                        rules_to_json(&collection.rules),
                        collection.notify,
                        collection.position,
                        now()
                    ],
                    |row| row.get(0),
                )?;
                let modseq = next_modseq(tx, account_id)?;
                record_change(tx, account_id, modseq, "NewsCollection", id, "created")?;
                Ok((id, modseq))
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(id)
    }

    /// Replaces a collection (the one with `collection.id`).
    pub async fn update_news_collection(&self, account_id: i64, collection: NewsCollection) -> Result<()> {
        let collection = check_collection(&collection)?;
        let modseq = self
            .write(move |tx| {
                let changed = tx.execute(
                    "UPDATE news_collection SET name = ?3, symbol = ?4, color = ?5, source_ids = ?6, rules = ?7,
                         notify = ?8, position = ?9
                     WHERE id = ?1 AND account_id = ?2",
                    params![
                        collection.id,
                        account_id,
                        collection.name,
                        collection.symbol,
                        collection.color,
                        collection.source_ids.as_ref().map(|ids| json!(ids).to_string()),
                        rules_to_json(&collection.rules),
                        collection.notify,
                        collection.position
                    ],
                )?;
                if changed == 0 {
                    return Err(StoreError::NotFound(format!("news collection {}", collection.id)));
                }
                let modseq = next_modseq(tx, account_id)?;
                record_change(tx, account_id, modseq, "NewsCollection", collection.id, "updated")?;
                Ok(modseq)
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    pub async fn destroy_news_collection(&self, account_id: i64, id: i64) -> Result<()> {
        let modseq = self
            .write(move |tx| {
                if tx
                    .execute("DELETE FROM news_collection WHERE id = ?1 AND account_id = ?2", params![id, account_id])?
                    == 0
                {
                    return Err(StoreError::NotFound(format!("news collection {id}")));
                }
                let modseq = next_modseq(tx, account_id)?;
                record_change(tx, account_id, modseq, "NewsCollection", id, "destroyed")?;
                Ok(modseq)
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    /// The person's items with these ids; ids that are not theirs are left out.
    pub async fn news_items(&self, account_id: i64, ids: Vec<i64>) -> Result<Vec<NewsItem>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT i.id, s.id, i.title, i.link, i.author, i.published_at, i.summary, i.content, i.fulltext,
                        i.image_url, i.created_at, {READ}, st.starred_at, i.email_id
                 FROM news_item i
                 {MINE}
                 LEFT JOIN news_item_state st ON st.account_id = ?1 AND st.item_id = i.id
                 WHERE i.id = ?2"
            ))?;
            let mut items = Vec::with_capacity(ids.len());
            for id in ids {
                let item = stmt
                    .query_row(params![account_id, id], |row| {
                        Ok(NewsItem {
                            id: row.get(0)?,
                            source_id: row.get(1)?,
                            title: row.get(2)?,
                            link: row.get(3)?,
                            author: row.get(4)?,
                            published_at: row.get(5)?,
                            summary: row.get(6)?,
                            content: row.get(7)?,
                            fulltext: row.get(8)?,
                            image_url: row.get(9)?,
                            created_at: row.get(10)?,
                            read: row.get(11)?,
                            starred_at: row.get(12)?,
                            email_id: row.get(13)?,
                        })
                    })
                    .optional()?;
                items.extend(item);
            }
            Ok(items)
        })
        .await
    }

    /// The ids of the person's items through `filter`, newest first. A collection is worked out
    /// now, with its rules as they are.
    pub async fn query_news_items(&self, account_id: i64, filter: NewsItemFilter) -> Result<Vec<i64>> {
        self.read(move |conn| query_items(conn, account_id, &filter)).await
    }

    /// Marks one item read or unread, starred or not; `None` leaves that alone.
    pub async fn set_news_item_state(
        &self,
        account_id: i64,
        id: i64,
        read: Option<bool>,
        starred: Option<bool>,
    ) -> Result<()> {
        let modseq = self
            .write(move |tx| {
                let email_id: Option<i64> = tx
                    .query_row(
                        &format!("SELECT i.email_id FROM news_item i {MINE} WHERE i.id = ?2"),
                        params![account_id, id],
                        |row| row.get(0),
                    )
                    .optional()?
                    .ok_or_else(|| StoreError::NotFound(format!("news item {id}")))?;
                let mut batch = Batch { by_hand: false, ..Batch::new(account_id) };
                // A newsletter's read is its mail's `$seen`, changed as the mail (which records the item too).
                let read = match (email_id, read) {
                    (Some(email_id), Some(read)) => {
                        set_seen(tx, &mut batch, email_id, read)?;
                        None
                    }
                    (_, read) => read,
                };
                tx.execute(
                    "INSERT INTO news_item_state (account_id, item_id, read, starred_at)
                     VALUES (?1, ?2, coalesce(?3, 0), CASE WHEN ?4 THEN ?5 END)
                     ON CONFLICT (account_id, item_id) DO UPDATE SET
                         read = coalesce(?3, read),
                         starred_at = CASE WHEN ?4 IS NULL THEN starred_at
                                           WHEN ?4 THEN coalesce(starred_at, ?5) END",
                    params![account_id, id, read, starred, now()],
                )?;
                let modseq = batch.modseq(tx)?;
                record_change(tx, account_id, modseq, "NewsItem", id, "updated")?;
                Ok(modseq)
            })
            .await?;
        self.notify_change(account_id, modseq);
        Ok(())
    }

    /// Marks everything through `filter` as read (unread items only). Returns the items marked.
    pub async fn mark_news_read(&self, account_id: i64, filter: NewsItemFilter) -> Result<Vec<i64>> {
        let filter = NewsItemFilter { read: Some(false), ..filter };
        // The matching runs outside the writer: with rules over long texts it can take a while.
        let ids = self.read(move |conn| query_items(conn, account_id, &filter)).await?;
        if ids.is_empty() {
            return Ok(ids);
        }
        let (ids, modseq) = self
            .write(move |tx| {
                let mut batch = Batch { by_hand: false, ..Batch::new(account_id) };
                let mut marked = Vec::with_capacity(ids.len());
                for id in ids {
                    let email_id: Option<Option<i64>> = tx
                        .prepare_cached("SELECT email_id FROM news_item WHERE id = ?1")?
                        .query_row([id], |row| row.get(0))
                        .optional()?;
                    // Gone since the read (cleanup, cap).
                    let Some(email_id) = email_id else { continue };
                    marked.push(id);
                    match email_id {
                        Some(email_id) => set_seen(tx, &mut batch, email_id, true)?,
                        None => {
                            tx.prepare_cached(
                                "INSERT INTO news_item_state (account_id, item_id, read) VALUES (?1, ?2, 1)
                                 ON CONFLICT (account_id, item_id) DO UPDATE SET read = 1",
                            )?
                            .execute(params![account_id, id])?;
                        }
                    }
                }
                if marked.is_empty() {
                    return Ok((marked, None));
                }
                let modseq = batch.modseq(tx)?;
                item_changes(tx, account_id, modseq, &marked, "updated")?;
                Ok((marked, Some(modseq)))
            })
            .await?;
        if let Some(modseq) = modseq {
            self.notify_change(account_id, modseq);
        }
        Ok(ids)
    }

    /// Feeds someone subscribes to whose turn it is, longest waiting first; at most
    /// [`FEEDS_DUE_PER_ACCOUNT`] of one account (its first subscriber) and [`FEEDS_DUE_PER_HOST`] of one
    /// host, so nobody's slow or ever-new feeds hold up everyone else's.
    pub async fn news_feeds_due(&self, limit: usize) -> Result<Vec<NewsFeedDue>> {
        let now = now();
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "WITH due AS (
                     SELECT id, url, etag, last_modified, ttl_minutes, failures, next_fetch_at,
                            (SELECT min(account_id) FROM news_source s WHERE s.feed_id = f.id) AS owner,
                            substr(url, instr(url, '://') + 3) AS rest
                     FROM news_feed f
                     WHERE next_fetch_at <= ?1 AND EXISTS (SELECT 1 FROM news_source s WHERE s.feed_id = f.id)
                 ), ranked AS (
                     SELECT *,
                            row_number() OVER (PARTITION BY owner ORDER BY next_fetch_at, id) AS by_owner,
                            row_number() OVER (PARTITION BY substr(rest, 1, instr(rest || '/', '/') - 1)
                                               ORDER BY next_fetch_at, id) AS by_host
                     FROM due
                 )
                 SELECT id, url, etag, last_modified, ttl_minutes, failures FROM ranked
                 WHERE by_owner <= ?3 AND by_host <= ?4
                 ORDER BY next_fetch_at, id LIMIT ?2",
            )?;
            let rows =
                stmt.query_map(params![now, limit as i64, FEEDS_DUE_PER_ACCOUNT, FEEDS_DUE_PER_HOST], |row| {
                    Ok(NewsFeedDue {
                        id: row.get(0)?,
                        url: row.get(1)?,
                        etag: row.get(2)?,
                        last_modified: row.get(3)?,
                        ttl_minutes: row.get(4)?,
                        failures: row.get::<_, i64>(5)?.clamp(0, i64::from(u32::MAX)) as u32,
                    })
                })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Asks for a feed at the next turn of the scheduler, whatever its interval says.
    pub async fn refresh_news_feed(&self, feed_id: i64) -> Result<()> {
        self.write(move |tx| {
            Ok(tx.execute("UPDATE news_feed SET next_fetch_at = 0 WHERE id = ?1", [feed_id]).map(|_| ())?)
        })
        .await
    }

    /// Records a good answer of a feed: `fetched`, or `None` for a 304. New items become every
    /// subscriber's; a subscriber's first fetch announces nothing.
    pub async fn record_news_fetch(
        &self,
        feed_id: i64,
        fetched: Option<NewsFetched>,
        next_fetch_at: i64,
    ) -> Result<NewsRecorded> {
        let (recorded, touched) = self.write(move |tx| record_fetch(tx, feed_id, fetched, next_fetch_at)).await?;
        for (account_id, modseq) in touched {
            self.notify_change(account_id, modseq);
        }
        Ok(recorded)
    }

    /// Records a failed fetch; the error is shown with the feed's sources.
    pub async fn record_news_failure(&self, feed_id: i64, error: &str, next_fetch_at: i64) -> Result<()> {
        let error = clipped(error, ERROR_MAX_CHARS).unwrap_or_else(|| "error".into());
        let touched = self
            .write(move |tx| {
                let old: Option<String> = tx
                    .query_row("SELECT last_error FROM news_feed WHERE id = ?1", [feed_id], |row| row.get(0))
                    .optional()?
                    .flatten();
                tx.execute(
                    "UPDATE news_feed SET last_error = ?2, failures = failures + 1, next_fetch_at = ?3, last_fetch_at = ?4
                     WHERE id = ?1",
                    params![feed_id, error, next_fetch_at, now()],
                )?;
                if old.as_deref() == Some(error.as_str()) {
                    return Ok(Vec::new());
                }
                let sources: Vec<(i64, i64)> = {
                    let mut stmt = tx.prepare("SELECT id, account_id FROM news_source WHERE feed_id = ?1")?;
                    stmt.query_map([feed_id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?
                };
                let mut touched = Vec::new();
                for (id, account_id) in sources {
                    let modseq = next_modseq(tx, account_id)?;
                    record_change(tx, account_id, modseq, "NewsSource", id, "updated")?;
                    touched.push((account_id, modseq));
                }
                Ok(touched)
            })
            .await?;
        for (account_id, modseq) in touched {
            self.notify_change(account_id, modseq);
        }
        Ok(())
    }

    /// Keeps the full text of an item: `html` as the page had it, `text` its plain text.
    pub async fn set_news_fulltext(&self, item_id: i64, html: String, text: String) -> Result<()> {
        let text: String = text.chars().take(TEXT_MAX_CHARS).collect();
        let touched = self
            .write(move |tx| {
                let Some((feed_id, title, summary)): Option<(i64, String, String)> = tx
                    .query_row("SELECT feed_id, title, summary FROM news_item WHERE id = ?1", [item_id], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })
                    .optional()?
                else {
                    return Ok(Vec::new());
                };
                tx.execute(
                    "UPDATE news_item SET fulltext = ?2, text = ?3 WHERE id = ?1",
                    params![item_id, html, text],
                )?;
                indexed(tx, item_id, &title, &summary, &text)?;
                let accounts: Vec<i64> = {
                    let mut stmt = tx.prepare("SELECT account_id FROM news_source WHERE feed_id = ?1")?;
                    stmt.query_map([feed_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
                };
                let mut touched = Vec::new();
                for account_id in accounts {
                    let modseq = next_modseq(tx, account_id)?;
                    record_change(tx, account_id, modseq, "NewsItem", item_id, "updated")?;
                    touched.push((account_id, modseq));
                }
                Ok(touched)
            })
            .await?;
        for (account_id, modseq) in touched {
            self.notify_change(account_id, modseq);
        }
        Ok(())
    }

    /// Announces new items, `(account, item)` from [`NewsRecorded::announce`] of a whole round: per
    /// person one notification per source or collection that wants them, each item once. Returns
    /// what was sent out.
    pub async fn announce_news(&self, items: Vec<(i64, i64)>) -> Result<Vec<NewsNotification>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let notifications = self
            .write(move |tx| {
                let mut by_account: HashMap<i64, Vec<i64>> = HashMap::new();
                for (account_id, item_id) in items {
                    by_account.entry(account_id).or_default().push(item_id);
                }
                let mut out = Vec::new();
                for (account_id, items) in by_account {
                    out.extend(announcements(tx, account_id, &items)?);
                }
                Ok(out)
            })
            .await?;
        for notification in &notifications {
            // Nobody listening is fine.
            let _ = self.inner.news_notifications.send(notification.clone());
        }
        Ok(notifications)
    }

    /// The items last announced to the person, newest first (for MCP's `news_notifications`). Items
    /// of feeds they no longer subscribe to are left out.
    pub async fn news_notified_items(&self, account_id: i64, limit: usize) -> Result<Vec<i64>> {
        self.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT n.item_id FROM news_notified n
                 JOIN news_item i ON i.id = n.item_id
                 JOIN news_source s ON s.account_id = n.account_id AND (s.feed_id = i.feed_id OR s.id = i.source_id)
                 WHERE n.account_id = ?1 ORDER BY i.created_at DESC, i.id DESC LIMIT ?2",
            )?;
            let ids = stmt.query_map(params![account_id, limit as i64], |row| row.get(0))?;
            Ok(ids.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// The daily cleanup: feeds nobody subscribes to go with their items; items go once they are
    /// older than every subscriber keeps them and nobody starred them. Never touches mail.
    /// Returns how many items went.
    pub async fn prune_news(&self) -> Result<usize> {
        let now = now();
        let (removed, touched) = self
            .write(move |tx| {
                let mut removed =
                    tx.execute("DELETE FROM news_item WHERE feed_id IN (SELECT id FROM news_feed f
                                  WHERE NOT EXISTS (SELECT 1 FROM news_source s WHERE s.feed_id = f.id))", [])?;
                tx.execute(
                    "DELETE FROM news_feed WHERE NOT EXISTS (SELECT 1 FROM news_source s WHERE s.feed_id = news_feed.id)",
                    [],
                )?;
                let feeds: Vec<i64> = {
                    let mut stmt = tx.prepare("SELECT id FROM news_feed")?;
                    stmt.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
                };
                let mut touched = Vec::new();
                for feed_id in feeds {
                    let oldest = now - retention_secs(tx, feed_id)?;
                    // Dated items by their date; undated ones once the feed no longer lists them, or
                    // they would come back as new with the next fetch.
                    // shortcut: one transaction for all feeds; batch it if the first cleanup of a big server is slow.
                    let doomed: Vec<i64> = {
                        let mut stmt = tx.prepare(
                            "SELECT id FROM news_item i WHERE feed_id = ?1
                               AND CASE WHEN published_at IS NOT NULL THEN published_at < ?2 ELSE seen_at < ?2 END
                               AND NOT EXISTS (SELECT 1 FROM news_item_state st
                                               WHERE st.item_id = i.id AND st.starred_at IS NOT NULL)",
                        )?;
                        stmt.query_map(params![feed_id, oldest], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
                    };
                    if doomed.is_empty() {
                        continue;
                    }
                    let accounts: Vec<i64> = {
                        let mut stmt = tx.prepare("SELECT account_id FROM news_source WHERE feed_id = ?1")?;
                        stmt.query_map([feed_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?
                    };
                    let mut delete = tx.prepare_cached("DELETE FROM news_item WHERE id = ?1")?;
                    for id in &doomed {
                        removed += delete.execute([id])?;
                    }
                    for account_id in accounts {
                        let modseq = next_modseq(tx, account_id)?;
                        item_changes(tx, account_id, modseq, &doomed, "destroyed")?;
                        touched.push((account_id, modseq));
                    }
                }
                Ok((removed, touched))
            })
            .await?;
        for (account_id, modseq) in touched {
            self.notify_change(account_id, modseq);
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::NewsMailRule;

    #[test]
    fn mail_rules_match_their_sender_domain_or_list_only() {
        let domain = NewsMailRule::Domain(" @Shop.Example.com ".into()).checked().unwrap();
        assert_eq!(domain, NewsMailRule::Domain("shop.example.com".into()));
        assert!(domain.matches(Some("letter@shop.example.com"), None));
        assert!(domain.matches(Some("letter@news.shop.example.com"), None));
        assert!(!domain.matches(Some("letter@evilshop.example.com"), None), "only the domain and below it");
        let list = NewsMailRule::ListId("<News.Shop.example.com>".into()).checked().unwrap();
        assert!(list.matches(None, Some("news.shop.example.com")));
        assert!(!list.matches(Some("news.shop.example.com"), None));
        assert!(NewsMailRule::Sender("no address".into()).checked().is_err());
        assert!(NewsMailRule::Domain("a@b.example".into()).checked().is_err());
        assert_eq!(NewsMailRule::Sender("a@b.example".into()).to_json(), r#"{"type":"sender","value":"a@b.example"}"#);
    }
}
