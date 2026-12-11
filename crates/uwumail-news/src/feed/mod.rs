//! Parsing, discovery, filter rules and OPML, taken over from UwUNews' `uwunews-feed` (commit 0b3ed8f);
//! only its blocking fetcher was replaced by [`crate::fetch`].

pub mod discover;
pub mod opml;
pub mod parse;
pub(crate) mod text;

/// The rules of collections live with the store, which works collections out when asked.
pub use uwumail_store::news_filter as filter;
