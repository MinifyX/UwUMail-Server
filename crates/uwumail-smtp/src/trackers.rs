//! Tracking pixels in mail: the URL rules the readers use to leave them unfetched (docs/jmap-remote.md).
//!
//! The readers (webmail and apps) keep the same list and rules in `trackers.ts`; keep both identical.
//! Here they check the admin's extra patterns and let the picture proxy refuse trackers while the admin
//! enforces blocking. The stored mail is never changed.

use serde::Serialize;
use url::Url;

/// Open-pixel paths of the big sending services. Never their click paths: links are left alone.
pub const BUILTIN: &[&str] = &[
    // SendGrid (also Braze on SendGrid), on its own and on customers' link domains.
    "*/wf/open",
    "list-manage.com/track/open.php",
    "mandrillapp.com/track/open.php",
    "awstrack.me/I0/",
    // Salesforce Marketing Cloud.
    "*/open.aspx",
    // HubSpot.
    "*/e1t/o/",
    "*/e2t/o/",
    "substack.com/o/",
    "customeriomail.com/e/o/",
    // Brevo (Sendinblue).
    "*/tr/op/",
];

/// What the readers are told in the session (`trackers` in the remote capability).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TrackerPolicy {
    /// The server's default: block trackers.
    pub block: bool,
    /// Blocking is forced on for everyone, and the picture proxy refuses trackers.
    pub enforced: bool,
    /// The admin's patterns on top of [`BUILTIN`].
    pub extra: Vec<String>,
}

/// Checks one pattern: `host` or `host/path-prefix`, `*` as the host only with a prefix of 3 or more.
pub fn parse_pattern(pattern: &str) -> Result<(), String> {
    let bad = || Err(format!("{pattern} is not a host or host/path"));
    if pattern.len() > 100 {
        return bad();
    }
    let (host, path) = match pattern.find('/') {
        Some(at) => pattern.split_at(at),
        None => (pattern, ""),
    };
    let path_ok = path.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'?' | b'#' | b'*'));
    let host_ok = if host == "*" { path.len() >= 3 } else { is_dns_name(host) };
    if host_ok && path_ok { Ok(()) } else { bad() }
}

fn is_dns_name(host: &str) -> bool {
    host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// Whether an `<img>` address is a tracker by [`BUILTIN`] or the admin's `extra`.
pub fn matches(url: &str, extra: &[String]) -> bool {
    let Ok(url) = Url::parse(url) else { return false };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else { return false };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    // The raw path as the URL parser serializes it, never decoded; the query plays no part.
    let path = url.path();
    BUILTIN.iter().copied().chain(extra.iter().map(String::as_str)).any(|pattern| {
        let (want, prefix) = match pattern.find('/') {
            Some(at) => pattern.split_at(at),
            None => (pattern, ""),
        };
        let host_matches =
            want == "*" || host == want || host.strip_suffix(want).is_some_and(|rest| rest.ends_with('.'));
        host_matches && path.starts_with(prefix)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_table() {
        let none: Vec<String> = Vec::new();
        for url in [
            "https://u1.ct.sendgrid.net/wf/open?upn=x",
            "https://links.shop.example/wf/open?upn=x",
            "https://shop.us1.list-manage.com/track/open.php?u=1",
            "https://mandrillapp.com/track/open.php?u=1",
            "https://a.r.us-east-1.awstrack.me/I0/0100/a",
            "https://click.e.shop.example/open.aspx?x",
            "https://t.sidekickopen01.com/e1t/o/5/a",
            "https://email.mg1.substack.com/o/eJx",
            "https://e.customeriomail.com/e/o/eyJ",
            "https://x.r.sh.d.sendibt3.com/tr/op/a",
        ] {
            assert!(matches(url, &none), "{url}");
        }
        for url in [
            "https://u1.ct.sendgrid.net/ls/click?upn=x",
            "https://shop.us1.list-manage.com/track/click?u=1",
            "https://a.r.us-east-1.awstrack.me/L0/https:%2F%2Fshop.example",
            "https://t.sidekickopen01.com/e1t/c/5/a",
            "https://cdn.shop.example/images/logo.png",
        ] {
            assert!(!matches(url, &none), "{url}");
        }

        let host = vec!["pixel.example.net".to_owned()];
        assert!(matches("https://pixel.example.net/a.gif", &host));
        assert!(matches("https://a.pixel.example.net/b", &host));
        assert!(matches("https://PIXEL.example.net./a.gif", &host), "case and a trailing dot do not hide it");
        assert!(!matches("https://notpixel.example.net/a.gif", &host));
        assert!(!matches("ftp://pixel.example.net/a", &host));
        let path = vec!["news.example.org/t/".to_owned()];
        assert!(matches("https://news.example.org/t/1.gif", &path));
        assert!(!matches("https://news.example.org/tx/1.gif", &path));
    }

    #[test]
    fn patterns_are_checked() {
        for good in BUILTIN.iter().copied().chain(["pixel.example.net", "news.example.org/t/", "*/abc"]) {
            assert_eq!(parse_pattern(good), Ok(()), "{good}");
        }
        let long = format!("{}.example", "a".repeat(100));
        for bad in [
            "http://a.example",
            "*",
            "*/o",
            "a.example/x?y",
            "bad host.example",
            "localhost",
            "Pixel.example.net",
            "a.example:8080",
            "*.example.net",
            long.as_str(),
        ] {
            assert!(parse_pattern(bad).is_err(), "{bad}");
        }
    }
}
