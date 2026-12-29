//! The full text of an article, for sources that switched it on (docs/news.md).
//!
//! The page is fetched like a feed — same limits, same check of every address — and its main content
//! kept with `dom_smoothie`, a port of Mozilla's Readability without a JavaScript engine. What comes out
//! is the page's own HTML, links made absolute: it goes through `safe_html` in `uwumail-jmap` like mail
//! before anyone sees it, and its pictures only ever load through the remote picture proxy.

use std::collections::HashMap;

use dom_smoothie::dom_query::Document;

use crate::fetch::{Fetcher, Got, Validators};
use crate::{Error, Result};

const ACCEPT: &str = "text/html, application/xhtml+xml;q=0.9, */*;q=0.5";

static EXTRACTING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// Tags a page may have, and how deep they may nest. Readability costs the square of the depth: a
/// page made for it kept a core busy for hours. Real articles stay far below both.
const MAX_TAGS: usize = 100_000;
const MAX_DEPTH: usize = 500;

/// Elements a page may leave open before it is not even parsed, which costs the square of the depth
/// too. Well above [`MAX_DEPTH`], as `a<b` in a script looks like one.
const MAX_OPEN: usize = 5_000;

/// Elements that have no end tag, or whose end tag is commonly left out: they don't nest by themselves.
const NOT_NESTING: [&str; 27] = [
    "area", "base", "body", "br", "col", "dd", "dt", "embed", "head", "hr", "html", "img", "input", "li", "link",
    "meta", "option", "p", "param", "source", "tbody", "td", "th", "tr", "track", "wbr", "rt",
];

/// Whether a page stays within [`MAX_TAGS`] and [`MAX_OPEN`], as far as one look at its tags tells.
/// An end tag only makes up for a start tag of the same name.
fn worth_parsing(html: &str) -> bool {
    let mut open: HashMap<String, usize> = HashMap::new();
    let (mut tags, mut depth) = (0usize, 0usize);
    for rest in html.split('<').skip(1) {
        tags += 1;
        if tags > MAX_TAGS || depth > MAX_OPEN {
            return false;
        }
        let (closes, rest) = rest.strip_prefix('/').map_or((false, rest), |rest| (true, rest));
        let name = rest.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').next().unwrap_or_default();
        if !name.starts_with(|c: char| c.is_ascii_alphabetic())
            || NOT_NESTING.iter().any(|known| name.eq_ignore_ascii_case(known))
        {
            continue;
        }
        let count = open.entry(name.to_ascii_lowercase()).or_default();
        if !closes {
            *count += 1;
            depth += 1;
        } else if *count > 0 {
            *count -= 1;
            depth -= 1;
        }
    }
    depth <= MAX_OPEN
}

/// Whether a parsed page nests deeper than [`MAX_DEPTH`]. Asked of the tree and not of the text: a
/// stray end tag closes nothing, so counting tags can be fooled, and the stack overflows.
fn too_deep(page: &Document) -> bool {
    page.root().descendants_it().any(|node| node.ancestors_it(Some(MAX_DEPTH + 1)).count() > MAX_DEPTH)
}

/// The main content of the page at `url`, as HTML not yet cleaned.
pub async fn fetch(fetcher: &Fetcher, url: &str) -> Result<String> {
    let Got::Fresh(answer) = fetcher.get(url, ACCEPT, &Validators::default()).await? else {
        return Err(Error::NoArticle("the page did not come".into()));
    };
    // Readability walks the whole tree; that is work for a thread of its own, not the runtime's. One
    // page at a time, for the whole server: whoever stops waiting doesn't stop the thread, so the
    // place is given back by the work itself.
    let place = EXTRACTING.acquire().await.map_err(|err| Error::NoArticle(err.to_string()))?;
    tokio::task::spawn_blocking(move || {
        let _place = place;
        extract(&answer.body, &answer.content_type, &answer.url)
    })
    .await
    .map_err(|err| Error::NoArticle(err.to_string()))?
}

/// The main content of an HTML page that came from `url` with `content_type`.
pub fn extract(body: &[u8], content_type: &str, url: &str) -> Result<String> {
    let html = decode(body, content_type);
    let refused = || Error::NoArticle("the page is nested too deeply or has too many tags".into());
    if !worth_parsing(&html) {
        return Err(refused());
    }
    let page = Document::from(html);
    if too_deep(&page) {
        return Err(refused());
    }
    let mut readability = dom_smoothie::Readability::with_document(page, Some(url), None)
        .map_err(|err| Error::NoArticle(err.to_string()))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_that_cost_too_much_are_left_alone() {
        let page = |html: String| extract(html.as_bytes(), "text/html", "https://news.example/a");
        let started = std::time::Instant::now();
        assert!(page(format!("<body>{}text", "<div>".repeat(1_000_000))).is_err());
        // End tags that close nothing hide no depth.
        assert!(page(format!("<body>{}text", "<div></x>".repeat(20_000))).is_err());
        // Nor do pairs that look closed and are not: this only shows in the tree.
        let crossed = "<x><div></x></div>".repeat(1_000);
        assert!(worth_parsing(&crossed));
        assert!(page(format!("<body>{crossed}text")).is_err());
        assert!(page("<p>a".repeat(MAX_TAGS + 1)).is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
        // Long is fine, and so are paragraphs nobody closed.
        let article = "<p>Ein ganzer Satz, der von etwas erzählt, und noch einer, damit es lang genug ist.<br>";
        assert!(!too_deep(&Document::from(article.repeat(2_000))));
        assert!(page(format!("<html><body><article>{}</article>", article.repeat(200))).is_ok());
    }
}
