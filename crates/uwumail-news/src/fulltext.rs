//! The full text of an article, for sources that switched it on (docs/news.md).
//!
//! The page is fetched like a feed — same limits, same check of every address — and its main content
//! kept with `dom_smoothie`, a port of Mozilla's Readability without a JavaScript engine. What comes out
//! is the page's own HTML, links made absolute: it goes through `safe_html` in `uwumail-jmap` like mail
//! before anyone sees it, and its pictures only ever load through the remote picture proxy.

use crate::fetch::{Fetcher, Got, Validators};
use crate::{Error, Result};

const ACCEPT: &str = "text/html, application/xhtml+xml;q=0.9, */*;q=0.5";

/// The main content of the page at `url`, as HTML not yet cleaned.
pub async fn fetch(fetcher: &Fetcher, url: &str) -> Result<String> {
    let Got::Fresh(answer) = fetcher.get(url, ACCEPT, &Validators::default()).await? else {
        return Err(Error::NoArticle("the page did not come".into()));
    };
    // Readability walks the whole tree; that is work for a thread of its own, not the runtime's.
    tokio::task::spawn_blocking(move || extract(&answer.body, &answer.content_type, &answer.url))
        .await
        .map_err(|err| Error::NoArticle(err.to_string()))?
}

/// The main content of an HTML page that came from `url` with `content_type`.
pub fn extract(body: &[u8], content_type: &str, url: &str) -> Result<String> {
    let html = decode(body, content_type);
    let mut readability =
        dom_smoothie::Readability::new(html, Some(url), None).map_err(|err| Error::NoArticle(err.to_string()))?;
    let article = readability.parse().map_err(|err| Error::NoArticle(err.to_string()))?;
    Ok(article.content.to_string())
}

/// The page as text, in the charset its `Content-Type` names; UTF-8 otherwise.
// shortcut: a charset named only in a <meta> tag is not looked at; decode it there if pages show garbled.
fn decode(body: &[u8], content_type: &str) -> String {
    let charset = content_type
        .split(';')
        .find_map(|part| part.trim().strip_prefix("charset=").or_else(|| part.trim().strip_prefix("CHARSET=")))
        .and_then(|label| encoding_rs::Encoding::for_label(label.trim_matches('"').as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    charset.decode(body).0.into_owned()
}
