//! From whatever someone pasted to a feed.
//!
//! People paste a site's address far more often than its feed's. So adding a
//! source tries, in order: the address as a feed; the `<link rel="alternate">`
//! feeds the page names; and the usual paths (`/feed`, `/rss.xml`, …) on the
//! same site.

use super::text;
use crate::fetch::{Answer, Fetcher, Got, Validators};
use crate::{Error, Feed, Result, parse};

/// A feed found for an address.
#[derive(Debug)]
pub struct Found {
    pub url: String,
    pub feed: Feed,
    pub validators: Validators,
}

/// Pages as well as feeds: the address may be either.
const ACCEPT: &str = "application/rss+xml, application/atom+xml, application/feed+json, application/xml;q=0.9, text/xml;q=0.9, text/html;q=0.8, */*;q=0.5";

const GUESSES: [&str; 7] = ["/feed", "/rss", "/feed.xml", "/rss.xml", "/atom.xml", "/index.xml", "/feed.json"];

/// Feeds a page may offer to choose from at most; each costs a request.
pub const MAX_FOUND: usize = 8;

/// `<link>` tags of a page that are looked at; real pages have a few dozen.
const MAX_LINK_TAGS: usize = 500;

/// Finds the feed behind `input`: a feed URL, a page URL, or a bare host
/// ("news.example" becomes "https://news.example"). The first of [`discover_all`].
pub async fn discover(fetcher: &Fetcher, input: &str) -> Result<Found> {
    discover_all(fetcher, input).await.map(|mut found| found.swap_remove(0))
}

/// Every feed found for `input`, never none: the address itself when it is a feed; else each
/// feed the page names (at most [`MAX_FOUND`]), so people can choose; else the first of the
/// usual paths that is one.
pub async fn discover_all(fetcher: &Fetcher, input: &str) -> Result<Vec<Found>> {
    // Up to 16 requests: one deadline for all of them, not one each.
    tokio::time::timeout(DEADLINE, search(fetcher, input)).await.map_err(|_| Error::Timeout)?
}

/// How long [`discover_all`] may take in all.
pub const DEADLINE: std::time::Duration = std::time::Duration::from_secs(45);

async fn search(fetcher: &Fetcher, input: &str) -> Result<Vec<Found>> {
    let url = normalise(input)?;
    let Got::Fresh(mut answer) = fetcher.get(&url, ACCEPT, &Validators::default()).await? else {
        return Err(Error::NotAFeed(url));
    };
    let (parsed, body) = parsed(std::mem::take(&mut answer.body), answer.url.clone()).await;
    answer.body = body;
    if let Some(feed) = parsed {
        return Ok(vec![Found { url: answer.url, feed, validators: answer.validators }]);
    }
    let mut found: Vec<Found> = Vec::new();
    for candidate in links_in_page(&answer) {
        if let Some(feed) = feed_at(fetcher, &candidate).await
            && !found.iter().any(|f| f.url == feed.url)
        {
            found.push(feed);
        }
    }
    if found.is_empty() {
        let base = url::Url::parse(&answer.url).map_err(|e| Error::Url(e.to_string()))?;
        for guess in GUESSES.iter().filter_map(|p| base.join(p).ok()) {
            if let Some(feed) = feed_at(fetcher, guess.as_str()).await {
                found.push(feed);
                break;
            }
        }
    }
    if found.is_empty() { Err(Error::NotAFeed(url)) } else { Ok(found) }
}

async fn feed_at(fetcher: &Fetcher, url: &str) -> Option<Found> {
    let Ok(Got::Fresh(answer)) = fetcher.get(url, ACCEPT, &Validators::default()).await else { return None };
    let feed = parsed(answer.body, answer.url.clone()).await.0?;
    Some(Found { url: answer.url, feed, validators: answer.validators })
}

/// Parses on a blocking thread, as [`Fetcher::fetch`] does; hands the body back for a page.
async fn parsed(body: Vec<u8>, url: String) -> (Option<Feed>, Vec<u8>) {
    tokio::task::spawn_blocking(move || (parse(&body, Some(&url)).ok(), body)).await.unwrap_or_default()
}

/// `https://` in front of a bare host, whitespace trimmed, `feed://` taken as
/// `https://`.
pub fn normalise(input: &str) -> Result<String> {
    let input = input.trim();
    if input.is_empty() {
        return Err(Error::Url("empty".into()));
    }
    let input =
        input.strip_prefix("feed://").map(|rest| format!("https://{rest}")).unwrap_or_else(|| input.to_string());
    let with_scheme = if input.contains("://") { input } else { format!("https://{input}") };
    let url = url::Url::parse(&with_scheme).map_err(|e| Error::Url(e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(Error::Url(with_scheme));
    }
    Ok(url.to_string())
}

/// Feeds an HTML page announces in its `<head>`, resolved against the page, at most [`MAX_FOUND`].
pub fn links_in_page(answer: &Answer) -> Vec<String> {
    let html = String::from_utf8_lossy(&answer.body);
    let base = url::Url::parse(&answer.url).ok();
    let lower = html.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut from = 0;
    let mut tags = 0;
    while let Some(at) = lower[from..].find("<link") {
        tags += 1;
        if tags > MAX_LINK_TAGS || found.len() >= MAX_FOUND {
            break;
        }
        let start = from + at;
        let end = lower[start..].find('>').map_or(lower.len(), |e| start + e);
        from = end;
        let tag = &html[start..end];
        let rel = text::attribute(tag, "rel").unwrap_or_default().to_ascii_lowercase();
        let kind = text::attribute(tag, "type").unwrap_or_default().to_ascii_lowercase();
        if !rel.split_whitespace().any(|r| r == "alternate") {
            continue;
        }
        if !(kind.contains("rss") || kind.contains("atom") || kind.contains("feed+json")) {
            continue;
        }
        let Some(href) = text::attribute(tag, "href") else {
            continue;
        };
        let resolved = match &base {
            Some(b) => b.join(&href).map(|u| u.to_string()).unwrap_or(href),
            None => href,
        };
        if !found.contains(&resolved) {
            found.push(resolved);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_of_nothing_but_links_costs_no_time() {
        let link = |n: usize| format!("<link rel=alternate type=application/rss+xml href=/{n}>");
        let page = |body: String| Answer {
            url: "https://news.example/".into(),
            content_type: "text/html".into(),
            body: body.into_bytes(),
            validators: Validators::default(),
            timing: Default::default(),
        };
        let started = std::time::Instant::now();
        assert_eq!(links_in_page(&page((0..80_000).map(link).collect())).len(), MAX_FOUND);
        assert_eq!(links_in_page(&page("<link rel=icon>".repeat(300_000) + &link(1))).len(), 0);
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
    }
}
