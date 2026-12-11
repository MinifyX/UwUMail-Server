//! News for UwUMail (docs/news.md): everything done with a feed before it reaches the store.
//!
//! - [`feed`]: taken over from UwUNews' `uwunews-feed`. [`parse`] turns RSS 0.9x/1.0/2.0, Atom and JSON
//!   Feed bytes into one shape, [`Feed`] with its [`Item`]s; [`discover`] finds the feed behind a web
//!   page; [`filter`] decides whether an item belongs in a collection; [`opml`] reads and writes the
//!   subscription lists other readers export.
//! - [`fetch`] asks a server for a feed: politely (conditional GET, the feed's own idea of how often),
//!   within limits, and only on the internet unless the admin allowed a host or network inside.
//! - [`fulltext`] fetches an article's page and keeps its main content, for sources that want it.
//!
//! - [`schedule`] runs it all on the server: fetches what is due, hands it to the store (which decides
//!   what is new and what was already announced), full text, notifications, the daily cleanup.

pub mod feed;
pub mod fetch;
pub mod fulltext;
pub mod schedule;

pub use feed::parse::{Feed, Item, parse};
pub use feed::{discover, filter, opml};
pub use fetch::{Allowlist, Fetched, Fetcher, Got, Timing, Validators};
pub use filter::{Rules, SearchIn};

use std::time::Duration;

/// What can go wrong between a URL and a parsed feed or article. Shown to people as a feed's last error.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not a valid address: {0}")]
    Url(String),
    #[error("{0}")]
    Blocked(String),
    #[error("the server could not be reached: {0}")]
    Network(String),
    #[error("no answer in time")]
    Timeout,
    #[error("the server answered {status}")]
    Status { status: u16, retry_after: Option<Duration> },
    #[error("too many redirects")]
    Redirects,
    #[error("the answer is larger than {0} bytes")]
    TooLarge(usize),
    #[error("not a feed: {0}")]
    NotAFeed(String),
    #[error("not an OPML file: {0}")]
    Opml(String),
    #[error("no article found on the page: {0}")]
    NoArticle(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A stable key for one item of one feed: the feed's id and the item's [`Item::guid`]. The feed keeps
/// two feeds that reuse the same GUID apart.
pub fn item_key(feed_id: &str, guid: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(feed_id.as_bytes());
    hash.update([0]);
    hash.update(guid.as_bytes());
    hash.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect()
}
