//! The scheduler against a fake server and a real store: one fetch per feed for everyone,
//! announcements, and the cleanup.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;
use uwumail_news::filter::{Rules, SearchIn};
use uwumail_news::{Allowlist, Fetcher, schedule};
use uwumail_smtp::egress::Egress;
use uwumail_store::{NewAccount, NewsCollection, NewsItemFilter, NewsSourceSettings, Role, Store};

use crate::fake::{Fake, ok, serve, status};

fn fetcher() -> Fetcher {
    Fetcher::new(Egress::direct(), Allowlist::parse(&["127.0.0.1/32"]).unwrap())
}

async fn store() -> (Store, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    store.create_domain("example.org").await.unwrap();
    (store, dir)
}

async fn account(store: &Store, name: &str) -> i64 {
    let account = NewAccount {
        address: format!("{name}@example.org"),
        display_name: name.into(),
        password: None,
        role: Role::User,
        quota_bytes: 0,
        protocols: None,
    };
    store.create_account(account).await.unwrap().id
}

/// An RSS feed with the items `(guid, title, days ago)`.
fn rss(items: &[(&str, &str, i64)]) -> Vec<u8> {
    let now = chrono::Utc::now();
    let items: String = items
        .iter()
        .map(|(guid, title, days)| {
            let date = (now - chrono::Duration::days(*days)).to_rfc2822();
            format!("<item><guid>{guid}</guid><title>{title}</title><link>https://example.com/{guid}</link><pubDate>{date}</pubDate></item>")
        })
        .collect();
    format!(r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Example</title>{items}</channel></rss>"#)
        .into_bytes()
}

/// A feed server that answers with the first `version` items of `all`.
async fn feed(all: Vec<(&'static str, &'static str, i64)>) -> (Fake, Arc<AtomicUsize>) {
    let version = Arc::new(AtomicUsize::new(1));
    let seen = version.clone();
    let fake = serve(move |_| ok("application/rss+xml", "", &rss(&all[..seen.load(Ordering::SeqCst)]))).await;
    (fake, version)
}

fn notify() -> NewsSourceSettings {
    NewsSourceSettings { notify: true, ..Default::default() }
}

#[tokio::test]
async fn one_fetch_for_two_accounts_with_their_own_read_marks() {
    let (store, _dir) = store().await;
    let (mini, maxi) = (account(&store, "mini").await, account(&store, "maxi").await);
    let (fake, version) = feed(vec![("a", "First", 1), ("b", "Second", 0)]).await;
    version.store(2, Ordering::SeqCst);
    store.create_news_source(mini, &fake.url("/feed"), Default::default()).await.unwrap();
    store.create_news_source(maxi, &fake.url("/feed"), Default::default()).await.unwrap();

    assert_eq!(schedule::round(&store, &fetcher(), Duration::ZERO).await, 1);
    assert_eq!(fake.requests().len(), 1, "one request for both");
    // Not due again until the interval passed.
    assert_eq!(schedule::round(&store, &fetcher(), Duration::ZERO).await, 0);

    let all = |account| store.query_news_items(account, NewsItemFilter::default());
    let (mine, theirs) = (all(mini).await.unwrap(), all(maxi).await.unwrap());
    assert_eq!(mine.len(), 2);
    assert_eq!(mine, theirs, "the same items, newest first");
    store.set_news_item_state(mini, mine[0], Some(true), None).await.unwrap();
    let unread = |account| store.query_news_items(account, NewsItemFilter { read: Some(false), ..Default::default() });
    assert_eq!(unread(mini).await.unwrap(), vec![mine[1]]);
    assert_eq!(unread(maxi).await.unwrap().len(), 2);
    let items = store.news_items(maxi, vec![mine[0]]).await.unwrap();
    assert!(!items[0].read);
    assert_eq!(items[0].title, "Second");
}

#[tokio::test]
async fn first_fetch_announces_nothing_then_once_per_item() {
    let (store, _dir) = store().await;
    let mini = account(&store, "mini").await;
    let (fake, version) = feed(vec![("a", "Rust 1", 0), ("b", "Rust 2", 0), ("c", "Go", 0)]).await;
    let source = store.create_news_source(mini, &fake.url("/feed"), notify()).await.unwrap();
    let rules = Rules { any: vec!["rust".into()], search_in: SearchIn::Title, ..Default::default() };
    let collection = NewsCollection { name: "Rust".into(), rules, notify: true, ..Default::default() };
    let collection = store.create_news_collection(mini, collection).await.unwrap();
    let mut announced = store.subscribe_news_notifications();

    schedule::round(&store, &fetcher(), Duration::ZERO).await;
    assert!(announced.try_recv().is_err(), "the first fetch announces nothing");
    assert_eq!(store.query_news_items(mini, NewsItemFilter::default()).await.unwrap().len(), 1);

    version.store(3, Ordering::SeqCst);
    let feed_id = store.news_sources(mini, Some(vec![source])).await.unwrap()[0].feed_id.unwrap();
    store.refresh_news_feed(feed_id).await.unwrap();
    schedule::round(&store, &fetcher(), Duration::ZERO).await;
    // "Rust 2" goes with the collection only, "Go" with the source.
    let first = announced.try_recv().unwrap();
    assert_eq!((first.collection_id, first.item_ids.len()), (Some(collection), 1));
    let second = announced.try_recv().unwrap();
    assert_eq!((second.source_id, second.title.as_str(), second.item_ids.len()), (Some(source), "Example", 1));
    assert!(announced.try_recv().is_err());
    let in_collection =
        store.query_news_items(mini, NewsItemFilter { collection_id: Some(collection), ..Default::default() }).await;
    assert_eq!(in_collection.unwrap().len(), 2, "worked out when asked, old items included");

    // Nothing new: nothing announced again.
    store.refresh_news_feed(feed_id).await.unwrap();
    schedule::round(&store, &fetcher(), Duration::ZERO).await;
    assert!(announced.try_recv().is_err());
}

#[tokio::test]
async fn cleanup_keeps_starred_items_and_drops_unsubscribed_feeds() {
    let (store, _dir) = store().await;
    let mini = account(&store, "mini").await;
    let (fake, version) = feed(vec![("old", "Old", 30), ("kept", "Starred", 30), ("new", "New", 1)]).await;
    version.store(3, Ordering::SeqCst);
    let source = store.create_news_source(mini, &fake.url("/feed"), Default::default()).await.unwrap();
    schedule::round(&store, &fetcher(), Duration::ZERO).await;
    let ids = store.query_news_items(mini, NewsItemFilter::default()).await.unwrap();
    assert_eq!(ids.len(), 3);
    let starred =
        store.news_items(mini, ids.clone()).await.unwrap().into_iter().find(|i| i.title == "Starred").unwrap();
    store.set_news_item_state(mini, starred.id, None, Some(true)).await.unwrap();

    assert_eq!(store.prune_news().await.unwrap(), 0, "within 90 days");
    let mut preferences = serde_json::Map::new();
    preferences.insert("newsRetentionDays".into(), json!("7"));
    store.update_preferences(mini, preferences).await.unwrap();
    assert_eq!(store.prune_news().await.unwrap(), 1);
    let left = store.query_news_items(mini, NewsItemFilter::default()).await.unwrap();
    let titles: Vec<String> = store.news_items(mini, left).await.unwrap().into_iter().map(|i| i.title).collect();
    assert_eq!(titles, ["New", "Starred"]);

    store.destroy_news_source(mini, source).await.unwrap();
    assert_eq!(store.prune_news().await.unwrap(), 2, "a feed nobody has goes with its items");
}

#[tokio::test]
async fn each_person_sees_items_within_their_own_retention() {
    let (store, _dir) = store().await;
    let (mini, maxi) = (account(&store, "mini").await, account(&store, "maxi").await);
    let (fake, version) = feed(vec![("old", "Old", 30), ("new", "New", 1)]).await;
    version.store(2, Ordering::SeqCst);
    store.create_news_source(mini, &fake.url("/feed"), Default::default()).await.unwrap();
    store.create_news_source(maxi, &fake.url("/feed"), Default::default()).await.unwrap();
    let mut preferences = serde_json::Map::new();
    preferences.insert("newsRetentionDays".into(), json!(7));
    store.update_preferences(mini, preferences).await.unwrap();
    schedule::round(&store, &fetcher(), Duration::ZERO).await;

    let all = |account| store.query_news_items(account, NewsItemFilter::default());
    assert_eq!(all(maxi).await.unwrap().len(), 2, "kept for 90 days, the default");
    let mine = all(mini).await.unwrap();
    assert_eq!(store.news_items(mini, mine).await.unwrap()[0].title, "New", "only the last 7 days");
    assert_eq!(all(mini).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_redirected_feed_moves_to_its_address_once_for_everyone() {
    let (store, _dir) = store().await;
    let (mini, maxi) = (account(&store, "mini").await, account(&store, "maxi").await);
    let body = rss(&[("a", "First", 1)]);
    let fake = serve(move |head| match head.split_whitespace().nth(1).unwrap_or("/") {
        "/feed" | "/moved" => ok("application/rss+xml", "", &body),
        "/both" => status("301 Moved Permanently", "Location: /feed\r\n"),
        _ => status("301 Moved Permanently", "Location: /moved\r\n"),
    })
    .await;
    // Alone at an old address: the feed takes the new one.
    let alone = store.create_news_source(mini, &fake.url("/old"), Default::default()).await.unwrap();
    let alone_url = || async { store.news_sources(mini, Some(vec![alone])).await.unwrap()[0].url.clone() };
    schedule::round(&store, &fetcher(), Duration::ZERO).await;
    assert_eq!(alone_url().await, Some(fake.url("/moved")), "the redirect target");

    // Two addresses of one feed: the one at the old address moves over, a double subscription goes.
    let kept = store.create_news_source(maxi, &fake.url("/feed"), Default::default()).await.unwrap();
    store.create_news_source(maxi, &fake.url("/both"), Default::default()).await.unwrap();
    let moved = store.create_news_source(mini, &fake.url("/both"), Default::default()).await.unwrap();
    schedule::round(&store, &fetcher(), Duration::ZERO).await;
    let sources = store.news_sources(maxi, None).await.unwrap();
    assert_eq!(sources.iter().map(|s| s.id).collect::<Vec<_>>(), [kept]);
    let mine = store.news_sources(mini, Some(vec![moved])).await.unwrap();
    assert_eq!(mine[0].url, Some(fake.url("/feed")));
    assert_eq!(mine[0].feed_id, sources[0].feed_id);
    let all = |account| store.query_news_items(account, NewsItemFilter::default());
    let of_moved = NewsItemFilter { source_id: Some(moved), ..Default::default() };
    assert_eq!(store.query_news_items(mini, of_moved).await.unwrap(), all(maxi).await.unwrap());
    assert_eq!(all(maxi).await.unwrap().len(), 1, "the items once");
}

fn fetched(range: std::ops::Range<usize>, published_at: i64) -> uwumail_store::NewsFetched {
    uwumail_store::NewsFetched {
        url: None,
        title: "Example".into(),
        site_url: None,
        ttl_minutes: None,
        etag: None,
        last_modified: None,
        items: range
            .map(|i| uwumail_store::NewNewsItem {
                guid: format!("g{i}"),
                title: format!("Item {i}"),
                link: None,
                // Oversized on the newest one only: the test stays small.
                author: Some(if i == 1199 { "x".repeat(10_000) } else { "x".into() }),
                published_at: Some(published_at + i as i64),
                summary: String::new(),
                content: if i == 1199 { "y".repeat(300 * 1024) } else { String::new() },
                text: String::new(),
                image_url: None,
            })
            .collect(),
    }
}

#[tokio::test]
async fn a_feed_keeps_a_bounded_number_of_items_with_dates_never_ahead() {
    let (store, _dir) = store().await;
    let mini = account(&store, "mini").await;
    store.create_news_source(mini, "https://news.example.org/feed", Default::default()).await.unwrap();
    let feed = store.news_feeds_due(10).await.unwrap()[0].id;
    let now = chrono::Utc::now().timestamp();
    // Endless new items, all dated a year ahead.
    store.record_news_fetch(feed, Some(fetched(0..600, now + 365 * 86_400)), 0).await.unwrap();
    store.record_news_fetch(feed, Some(fetched(600..1200, now + 365 * 86_400)), 0).await.unwrap();
    let ids = store.query_news_items(mini, NewsItemFilter::default()).await.unwrap();
    assert_eq!(ids.len(), 1000, "the newest 1000 stay");
    let item = &store.news_items(mini, vec![ids[0]]).await.unwrap()[0];
    assert!(item.published_at.unwrap() <= chrono::Utc::now().timestamp(), "no date in the future");
    assert_eq!(item.content.len(), 256 * 1024);
    assert_eq!(item.author.as_deref().map(str::len), Some(1024));
}

#[tokio::test]
async fn one_account_or_host_cannot_take_a_whole_round() {
    let (store, _dir) = store().await;
    let (mini, maxi) = (account(&store, "mini").await, account(&store, "maxi").await);
    for i in 0..30 {
        store.create_news_source(mini, &format!("https://h{i}.example.org/feed"), Default::default()).await.unwrap();
    }
    for i in 0..12 {
        store.create_news_source(maxi, &format!("https://one.example.net/feed{i}"), Default::default()).await.unwrap();
    }
    let due = store.news_feeds_due(200).await.unwrap();
    let on = |host: &str| due.iter().filter(|f| f.url.contains(host)).count();
    assert_eq!(on(".example.org/"), 25, "per account");
    assert_eq!(on("one.example.net/"), 10, "per host");
}
