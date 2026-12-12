//! The scheduler: fetches every feed whose turn it is, once per address however many people
//! subscribed, records what came, fetches full text for sources that want it, announces new items,
//! and once a day cleans up (docs/news.md). Runs only while the admin has News switched on; the
//! cleanup runs either way.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{StreamExt, stream};
use tokio::sync::watch;
use tokio::time::Instant;
use uwumail_smtp::egress::Egress;
use uwumail_store::{NewNewsItem, NewsFeedDue, NewsFetched, Store};

use crate::feed::text;
use crate::fetch::{Fetched, Fetcher, Timing, Validators, next_interval};
use crate::{Allowlist, Error, fulltext};

/// How often the list of feeds is looked at. Each feed has its own interval on top.
const TICK: Duration = Duration::from_secs(60);
/// Feeds asked for in one round; the rest wait for the next.
const PER_ROUND: usize = 200;
/// Feeds asked for at the same time.
const PARALLEL: usize = 4;
/// How long a round starts feeds.
const ROUND_TIME: Duration = Duration::from_secs(4 * 60);
/// Article pages fetched per feed and round; more wait for no one, they are only skipped.
const FULLTEXT_PER_FEED: usize = 20;
/// Time for all article pages of one feed and round; what is left then is skipped.
const FULLTEXT_TIME: Duration = Duration::from_secs(60);
const TEXT_MAX_CHARS: usize = 50_000;
const CLEANUP_EVERY: Duration = Duration::from_secs(24 * 3600);

/// Fetches and cleans up until `shutdown` changes.
pub async fn run(store: Store, egress: Egress, mut shutdown: watch::Receiver<bool>) {
    let mut fetcher: Option<(Vec<String>, Fetcher)> = None;
    // Not right at the start, which is busy enough.
    let mut next_cleanup = Instant::now() + Duration::from_secs(600);
    loop {
        tokio::select! {
            _ = tokio::time::sleep(TICK) => {}
            _ = shutdown.changed() => return,
        }
        if Instant::now() >= next_cleanup {
            next_cleanup = Instant::now() + CLEANUP_EVERY;
            match store.prune_news().await {
                Ok(0) => {}
                Ok(removed) => tracing::info!(removed, "removed old news items"),
                Err(err) => tracing::warn!(%err, "cleaning up news failed"),
            }
        }
        let config = store.news_config();
        if !config.enabled {
            continue;
        }
        // Built again only when the admin changed the allowlist; the egress changes in place.
        if fetcher.as_ref().is_none_or(|(allowlist, _)| *allowlist != config.allowlist) {
            let allow = Allowlist::parse(&config.allowlist).unwrap_or_else(|err| {
                tracing::warn!(%err, "the news allowlist is not valid, nothing inside is allowed");
                Allowlist::default()
            });
            fetcher = Some((config.allowlist.clone(), Fetcher::new(egress.clone(), allow)));
        }
        let Some((_, fetcher)) = &fetcher else { continue };
        let min_interval = Duration::from_secs(u64::from(config.min_interval_minutes) * 60);
        round(&store, fetcher, min_interval).await;
    }
}

/// One round: every feed whose turn it is, then one announcement per source or collection.
/// Returns how many feeds were asked for.
pub async fn round(store: &Store, fetcher: &Fetcher, min_interval: Duration) -> usize {
    let due = match store.news_feeds_due(PER_ROUND).await {
        Ok(due) => due,
        Err(err) => {
            tracing::warn!(%err, "reading the feeds due failed");
            return 0;
        }
    };
    // Slow feeds hold their slot up to TIMEOUT plus FULLTEXT_TIME: past the deadline no more feeds
    // start, the rest stay due and come first next round.
    let deadline = Instant::now() + ROUND_TIME;
    let started = std::sync::atomic::AtomicUsize::new(0);
    let announce: Vec<Vec<(i64, i64)>> = stream::iter(due)
        .take_while(|_| std::future::ready(Instant::now() < deadline))
        .inspect(|_| {
            started.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        })
        .map(|feed| fetch_one(store, fetcher, feed, min_interval))
        .buffer_unordered(PARALLEL)
        .collect()
        .await;
    if let Err(err) = store.announce_news(announce.into_iter().flatten().collect()).await {
        tracing::warn!(%err, "announcing new news items failed");
    }
    started.into_inner()
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default()
}

fn at(wait: Duration) -> i64 {
    unix_now() + wait.as_secs() as i64
}

/// Fetches one feed and records the outcome. Returns the new items to announce.
async fn fetch_one(store: &Store, fetcher: &Fetcher, due: NewsFeedDue, min_interval: Duration) -> Vec<(i64, i64)> {
    let validators = Validators { etag: due.etag.clone(), last_modified: due.last_modified.clone() };
    let recorded = match fetcher.fetch(&due.url, &validators).await {
        Ok(Fetched::NotModified(timing)) => {
            let next = at(next_interval(timing, due.ttl_minutes, 0, min_interval));
            store.record_news_fetch(due.id, None, next).await
        }
        Ok(Fetched::Feed { feed, url, validators, timing }) => {
            let next = at(next_interval(timing, feed.ttl_minutes, 0, min_interval));
            // Plain text of up to every item: work for a thread of its own, not the runtime's.
            let fetched = tokio::task::spawn_blocking(move || NewsFetched {
                url: Some(url),
                title: feed.title,
                site_url: feed.site_url,
                ttl_minutes: feed.ttl_minutes,
                etag: validators.etag,
                last_modified: validators.last_modified,
                items: feed.items.into_iter().map(item).collect(),
            })
            .await;
            let Ok(fetched) = fetched else {
                tracing::warn!(feed = due.id, "reading a fetched feed failed");
                return Vec::new();
            };
            store.record_news_fetch(due.id, Some(fetched), next).await
        }
        Err(err) => {
            let retry_after = match &err {
                Error::Status { retry_after, .. } => *retry_after,
                _ => None,
            };
            let timing = Timing { max_age: None, retry_after };
            let next = at(next_interval(timing, None, due.failures.saturating_add(1), min_interval));
            if let Err(err) = store.record_news_failure(due.id, &err.to_string(), next).await {
                tracing::warn!(%err, feed = due.id, "recording a failed fetch failed");
            }
            return Vec::new();
        }
    };
    let recorded = match recorded {
        Ok(recorded) => recorded,
        Err(err) => {
            tracing::warn!(%err, feed = due.id, "recording a fetched feed failed");
            return Vec::new();
        }
    };
    // One feed's article pages may not hold a slot of the round for long, whoever asked for them.
    let deadline = Instant::now() + FULLTEXT_TIME;
    for (item_id, link) in recorded.fulltext.into_iter().take(FULLTEXT_PER_FEED) {
        let Ok(page) = tokio::time::timeout_at(deadline, fulltext::fetch(fetcher, &link)).await else {
            tracing::debug!(feed = due.id, "no time left for more full texts");
            break;
        };
        match page {
            Ok(html) => {
                let plain = text::plain(&html, TEXT_MAX_CHARS);
                if let Err(err) = store.set_news_fulltext(item_id, html, plain).await {
                    tracing::warn!(%err, item = item_id, "keeping a full text failed");
                }
            }
            Err(err) => tracing::debug!(%err, item = item_id, "no full text"),
        }
    }
    recorded.announce
}

fn item(item: crate::Item) -> NewNewsItem {
    let text =
        text::plain(if item.content_html.is_empty() { &item.summary } else { &item.content_html }, TEXT_MAX_CHARS);
    NewNewsItem {
        guid: item.guid,
        title: item.title,
        link: item.link,
        author: item.author,
        published_at: item.published_at.map(|ms| ms / 1000),
        summary: item.summary,
        content: item.content_html,
        text,
        image_url: item.image_url,
    }
}
