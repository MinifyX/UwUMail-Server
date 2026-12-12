use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

use uwumail_news::fetch::MAX_BYTES;
use uwumail_news::{Allowlist, Error, Fetched, Fetcher, Validators};
use uwumail_smtp::egress::Egress;

use crate::fake::{Fake, ok, serve, status};

const RSS: &[u8] = br#"<?xml version="1.0"?><rss version="2.0"><channel><title>T</title><ttl>90</ttl>
    <item><guid>a</guid><title>A</title></item></channel></rss>"#;

/// A fetcher that may reach the fake server on 127.0.0.1, and nothing else inside.
fn fetcher() -> Fetcher {
    Fetcher::new(Egress::direct(), Allowlist::parse(&["127.0.0.1/32"]).unwrap())
}

#[tokio::test]
async fn conditional_get_answers_not_modified() {
    let fake = serve(|head| {
        if head.to_ascii_lowercase().contains("if-none-match: \"v1\"") {
            status("304 Not Modified", "Cache-Control: max-age=7200\r\n")
        } else {
            ok("application/rss+xml", "ETag: \"v1\"\r\nLast-Modified: Wed, 21 Oct 2026 07:28:00 GMT\r\n", RSS)
        }
    })
    .await;
    let fetcher = fetcher();
    let Fetched::Feed { feed, validators, url, .. } =
        fetcher.fetch(&fake.url("/feed"), &Validators::default()).await.unwrap()
    else {
        panic!("a feed the first time");
    };
    assert_eq!(feed.items.len(), 1);
    assert_eq!(feed.ttl_minutes, Some(90));
    assert_eq!(url, fake.url("/feed"));
    assert_eq!(validators.etag.as_deref(), Some("\"v1\""));
    let Fetched::NotModified(timing) = fetcher.fetch(&fake.url("/feed"), &validators).await.unwrap() else {
        panic!("unchanged the second time");
    };
    assert_eq!(timing.max_age, Some(Duration::from_secs(7200)));
    let second = fake.requests()[1].to_ascii_lowercase();
    assert!(second.contains("if-modified-since: wed, 21 oct 2026 07:28:00 gmt"), "{second}");
    assert!(second.contains(&format!("user-agent: uwumail-news/{}", env!("CARGO_PKG_VERSION"))), "{second}");
}

#[tokio::test]
async fn redirect_into_a_private_network_is_blocked() {
    // The fake itself is allowed; where it sends the fetcher is not, by address or by name.
    for target in ["http://10.0.0.1/feed", "http://192.168.1.1/feed", "http://[::1]/feed", "http://inside.test/feed"] {
        let location = format!("Location: {target}\r\n");
        let fake = serve(move |_| status("302 Found", &location)).await;
        let hosts = HashMap::from([("inside.test".to_owned(), vec!["127.0.0.2".parse::<IpAddr>().unwrap()])]);
        let fetcher = Fetcher::with_hosts(Egress::direct(), Allowlist::parse(&["127.0.0.1/32"]).unwrap(), hosts);
        let err = fetcher.fetch(&fake.url("/feed"), &Validators::default()).await.unwrap_err();
        assert!(matches!(err, Error::Blocked(_)), "{target}: {err:?}");
        assert_eq!(fake.requests().len(), 1);
    }
    // Without the allowlist, the fake on 127.0.0.1 is out of reach too.
    let fake = serve(|_| ok("application/rss+xml", "", RSS)).await;
    let closed = Fetcher::new(Egress::direct(), Allowlist::default());
    let err = closed.fetch(&fake.url("/feed"), &Validators::default()).await.unwrap_err();
    assert!(matches!(err, Error::Blocked(_)), "{err:?}");
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn redirects_are_followed_a_few_times() {
    let fake = serve(|head| {
        let path = head.split_whitespace().nth(1).unwrap_or("/");
        let n: usize = path.trim_start_matches("/r").parse().unwrap_or(0);
        match path {
            "/feed" => ok("application/rss+xml", "", RSS),
            _ if n < 3 => status("301 Moved Permanently", &format!("Location: /r{}\r\n", n + 1)),
            "/r3" => status("302 Found", "Location: /feed\r\n"),
            _ => status("302 Found", &format!("Location: /r{}\r\n", n + 1)),
        }
    })
    .await;
    let fetcher = fetcher();
    let Fetched::Feed { url, .. } = fetcher.fetch(&fake.url("/r0"), &Validators::default()).await.unwrap() else {
        panic!("a feed after redirects");
    };
    // The last hop was temporary: the feed stays where the permanent ones led.
    assert_eq!(url, fake.url("/r3"));
    // /r10 goes on for good.
    let err = fetcher.fetch(&fake.url("/r10"), &Validators::default()).await.unwrap_err();
    assert!(matches!(err, Error::Redirects), "{err:?}");
}

#[tokio::test]
async fn too_large_answers_are_cut_off() {
    // Announced too long, and streamed past the limit without a length.
    let announced = serve(|_| {
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", MAX_BYTES + 1).into_bytes()
    })
    .await;
    let streamed = serve(|_| {
        let mut answer = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        answer.resize(answer.len() + MAX_BYTES + 1, b'x');
        answer
    })
    .await;
    let fetcher = fetcher();
    for fake in [&announced, &streamed] {
        let err = fetcher.fetch(&fake.url("/feed"), &Validators::default()).await.unwrap_err();
        assert!(matches!(err, Error::TooLarge(MAX_BYTES)), "{err:?}");
    }
}

#[tokio::test]
async fn errors_carry_retry_after_and_slow_servers_time_out() {
    let fake = serve(|_| status("429 Too Many Requests", "Retry-After: 600\r\n")).await;
    let err = fetcher().fetch(&fake.url("/feed"), &Validators::default()).await.unwrap_err();
    assert!(matches!(err, Error::Status { status: 429, retry_after: Some(d) } if d == Duration::from_secs(600)));

    // Accepts and never answers.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/feed", silent.local_addr().unwrap());
    let err = fetcher().with_timeout(Duration::from_millis(200)).fetch(&url, &Validators::default()).await.unwrap_err();
    assert!(matches!(err, Error::Timeout), "{err:?}");
    drop(silent);
}

#[tokio::test]
async fn broken_xml_and_entity_bombs_are_no_feeds() {
    let bomb = br#"<?xml version="1.0"?>
<!DOCTYPE rss [
  <!ENTITY a "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa">
  <!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">
  <!ENTITY c "&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;">
  <!ENTITY d "&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;">
  <!ENTITY e "&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;">
  <!ENTITY secret SYSTEM "file:///etc/passwd">
]>
<rss version="2.0"><channel><title>&e;</title><item><guid>x</guid><title>&secret;</title>
<description>&e;</description></item></channel></rss>"#;
    let fake = serve(move |head| {
        if head.starts_with("GET /broken") {
            ok("application/rss+xml", "", b"<rss version=\"2.0\"><channel><title>T</title><item>")
        } else {
            ok("application/rss+xml", "", bomb)
        }
    })
    .await;
    let fetcher = fetcher();
    let err = fetcher.fetch(&fake.url("/broken"), &Validators::default()).await.unwrap_err();
    assert!(matches!(err, Error::NotAFeed(_)), "{err:?}");
    // Entities a document declares are never expanded, nor files read: either no feed or one without them.
    match fetcher.fetch(&fake.url("/bomb"), &Validators::default()).await {
        Err(err) => assert!(matches!(err, Error::NotAFeed(_)), "{err:?}"),
        Ok(Fetched::Feed { feed, .. }) => {
            let text = format!("{feed:?}");
            assert!(text.len() < 10_000 && !text.contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
            assert!(!text.contains("root:"));
        }
        Ok(other) => panic!("{other:?}"),
    }
}

/// A fetcher that reaches the fake under `name`, as if DNS said so; the name is allowed.
pub fn named(fake: &Fake, name: &str) -> Fetcher {
    let hosts = HashMap::from([(name.to_owned(), vec![fake.address.ip()])]);
    Fetcher::with_hosts(Egress::direct(), Allowlist::parse(&[name]).unwrap(), hosts)
}
