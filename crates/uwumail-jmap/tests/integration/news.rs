//! News over JMAP (docs/news.md): the switch, sources found from a page, items with their marks,
//! collections, OPML and push. Feeds come from a fake server on 127.0.0.1, which the admin's
//! allowlist lets in; names and addresses are made up.

use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uwumail_news::{Allowlist, Fetcher};
use uwumail_smtp::egress::Egress;
use uwumail_store::NewsConfig;

use crate::common::{PASSWORD, Server, args, basic, server};

const MINI: &str = "mini@example.org";
const NEWS: &str = "urn:uwumail:jmap:news";
const USING: [&str; 2] = ["urn:ietf:params:jmap:core", NEWS];

const RSS: &str = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Katzen</title>
<link>https://cats.example.com/</link>
<item><guid>a</guid><title>Neue Kratzbäume</title><link>https://cats.example.com/a</link>
<pubDate>Wed, 09 Dec 2026 10:00:00 GMT</pubDate>
<description><![CDATA[<p>Kratzbaum <img src="https://img.example.com/k.png"><script>alert(1)</script></p>]]></description></item>
<item><guid>b</guid><title>Futter im Test</title><link>https://cats.example.com/b</link>
<pubDate>Thu, 10 Dec 2026 10:00:00 GMT</pubDate><description>Futter</description></item>
</channel></rss>"#;

const ATOM: &str = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><title>Katzen (Atom)</title>
<id>urn:example:cats</id><updated>2026-12-10T10:00:00Z</updated></feed>"#;

const PAGE: &str = r#"<html><head>
<link rel="alternate" type="application/rss+xml" href="/rss.xml">
<link rel="alternate" type="application/atom+xml" href="/atom.xml">
</head></html>"#;

/// A web server with a page naming two feeds; returns its base address.
async fn feeds() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&head);
                let path = head.split_whitespace().nth(1).unwrap_or("/");
                let (status, kind, body) = match path {
                    "/rss.xml" => ("200 OK", "application/rss+xml", RSS),
                    "/atom.xml" => ("200 OK", "application/atom+xml", ATOM),
                    "/" => ("200 OK", "text/html", PAGE),
                    _ => ("404 Not Found", "text/plain", "no"),
                };
                let answer = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    format!("http://{address}")
}

fn switch_on(server: &Server, max_sources: u32) {
    server.store.set_news_config(NewsConfig {
        enabled: true,
        max_sources,
        allowlist: vec!["127.0.0.1/32".into()],
        ..NewsConfig::default()
    });
}

async fn call(server: &Server, name: &str, arguments: Value) -> Value {
    let responses = server.api_using(MINI, &USING, json!([[name, arguments, "0"]])).await;
    args(&responses, 0, name).clone()
}

/// Fetches what is due, as the scheduler does every minute.
async fn fetch_round(server: &Server) {
    let fetcher = Fetcher::new(Egress::direct(), Allowlist::parse(&["127.0.0.1/32"]).unwrap());
    uwumail_news::schedule::round(&server.store, &fetcher, Duration::from_secs(300)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn switched_off_there_is_no_news() {
    let server = server().await;
    let account = server.account_id(MINI).await;
    let session = server.session_of(MINI).await;
    assert!(session["capabilities"].get(NEWS).is_none(), "{session}");
    assert!(session["primaryAccounts"].get(NEWS).is_none());
    let responses = server.api_using(MINI, &USING, json!([["NewsSource/get", { "accountId": account }, "0"]])).await;
    assert_eq!(responses[0][0], "error");
    assert_eq!(responses[0][1]["type"], "accountNotSupportedByMethod");

    switch_on(&server, 500);
    let on = server.session_of(MINI).await;
    assert_eq!(on["primaryAccounts"][NEWS], json!(account));
    assert_eq!(on["accounts"][&account]["accountCapabilities"][NEWS]["maxSources"], 500);
    assert_ne!(on["state"], session["state"], "switching News changes the session state");
}

#[tokio::test(flavor = "multi_thread")]
async fn feed_lookups_are_limited_per_account() {
    let server = server().await;
    switch_on(&server, 500);
    let account = server.account_id(MINI).await;
    // Addresses that fail before anything is fetched still count.
    let calls: Vec<Value> = (0..31)
        .map(|n| json!(["NewsSource/discover", { "accountId": account, "url": "not an address" }, n.to_string()]))
        .collect();
    let responses = server.api_using(MINI, &USING, Value::Array(calls)).await;
    assert_eq!(responses[29][1]["type"], "feedNotFound", "{}", responses[29]);
    assert_eq!(responses[30][1]["type"], "rateLimit", "{}", responses[30]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sources_items_collections_and_opml() {
    let server = server().await;
    switch_on(&server, 2);
    let account = server.account_id(MINI).await;
    let base = feeds().await;

    // A page naming two feeds: discover offers both, create asks to choose.
    let found = call(&server, "NewsSource/discover", json!({ "accountId": account, "url": format!("{base}/") })).await;
    assert_eq!(found["feeds"].as_array().unwrap().len(), 2, "{found}");
    assert_eq!(found["feeds"][0]["title"], "Katzen");
    let set = call(
        &server,
        "NewsSource/set",
        json!({ "accountId": account, "create": { "x": { "url": format!("{base}/") } } }),
    )
    .await;
    assert_eq!(set["notCreated"]["x"]["type"], "multipleFeeds", "{set}");
    assert_eq!(set["notCreated"]["x"]["feeds"].as_array().unwrap().len(), 2);

    let before = call(&server, "NewsItem/query", json!({ "accountId": account })).await["queryState"].clone();
    let set = call(
        &server,
        "NewsSource/set",
        json!({ "accountId": account, "create": { "x": { "url": format!("{base}/rss.xml"), "folder": "Tiere" } } }),
    )
    .await;
    let source = set["created"]["x"]["id"].as_str().unwrap_or_else(|| panic!("{set}")).to_owned();
    assert!(source.starts_with("ns"));

    // Pushed as a NewsItem change once the feed comes in.
    let request = Request::get("/jmap/eventsource/?types=NewsItem&closeafter=state&ping=0")
        .header(header::AUTHORIZATION, basic(MINI, PASSWORD))
        .body(Body::empty())
        .unwrap();
    let response = server.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let push = tokio::spawn(async move { to_bytes(response.into_body(), 1024 * 1024).await.unwrap() });
    fetch_round(&server).await;
    let pushed = tokio::time::timeout(Duration::from_secs(10), push).await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&pushed).contains("\"NewsItem\""));

    let query = call(&server, "NewsItem/query", json!({ "accountId": account })).await;
    let ids: Vec<String> = serde_json::from_value(query["ids"].clone()).unwrap();
    assert_eq!(ids.len(), 2, "{query}");
    let changes =
        call(&server, "NewsItem/queryChanges", json!({ "accountId": account, "sinceQueryState": before })).await;
    assert_eq!(changes["added"].as_array().unwrap().len(), 2, "{changes}");

    // Newest first; the HTML is cleaned and its pictures go through the proxy.
    let got = call(
        &server,
        "NewsItem/get",
        json!({ "accountId": account, "ids": ids, "properties": ["title", "sourceId", "isRead", "contentHtml"] }),
    )
    .await;
    assert_eq!(got["list"][0]["title"], "Futter im Test");
    assert_eq!(got["list"][1]["sourceId"], json!(source));
    let html = got["list"][1]["contentHtml"].as_str().unwrap();
    assert!(html.contains(&format!("/jmap/image/{account}?url=https%3A%2F%2Fimg.example.com%2Fk.png")), "{html}");
    assert!(!html.contains("script"), "{html}");
    // Bodies only for a few items per call.
    let many: Vec<String> = (1..=21).map(|n| format!("ni{n}")).collect();
    let responses = server
        .api_using(
            MINI,
            &USING,
            json!([["NewsItem/get", { "accountId": account, "ids": many, "properties": ["contentHtml"] }, "0"]]),
        )
        .await;
    assert_eq!(responses[0][0], "error");
    assert_eq!(responses[0][1]["type"], "requestTooLarge");

    // Starred, filtered, marked all read with the ids to undo it.
    let set =
        call(&server, "NewsItem/set", json!({ "accountId": account, "update": { &ids[1]: { "isStarred": true } } }))
            .await;
    assert!(set["updated"].get(&ids[1]).is_some(), "{set}");
    let starred =
        call(&server, "NewsItem/query", json!({ "accountId": account, "filter": { "isStarred": true } })).await;
    assert_eq!(starred["ids"], json!([ids[1]]));
    let marked = call(&server, "NewsItem/markAllRead", json!({ "accountId": account, "sourceId": source })).await;
    assert_eq!(marked["markedIds"].as_array().unwrap().len(), 2, "{marked}");
    let unread = call(&server, "NewsItem/query", json!({ "accountId": account, "filter": { "isUnread": true } })).await;
    assert_eq!(unread["ids"], json!([]));

    // A collection with a rule is worked out when asked.
    let set = call(
        &server,
        "NewsCollection/set",
        json!({ "accountId": account, "create": { "c": { "name": "Futter", "rules": { "any": ["futter"] } } } }),
    )
    .await;
    let collection = set["created"]["c"]["id"].as_str().unwrap_or_else(|| panic!("{set}")).to_owned();
    let inside =
        call(&server, "NewsItem/query", json!({ "accountId": account, "filter": { "collectionId": collection } }))
            .await;
    assert_eq!(inside["ids"], json!([ids[0]]));

    // Export keeps the folder; import is held to the admin's limit of two sources.
    let export = call(&server, "NewsOpml/export", json!({ "accountId": account })).await;
    let blob = export["blobId"].as_str().unwrap();
    let hash = uwumail_store::BlobHash::parse(&blob[1..]).unwrap();
    let opml = String::from_utf8(server.store.blob(&hash).await.unwrap()).unwrap();
    assert!(opml.contains("Tiere") && opml.contains("/rss.xml"), "{opml}");
    let upload = br#"<opml version="2.0"><body><outline text="Mehr">
        <outline type="rss" text="Eins" xmlUrl="https://one.example.com/feed"/>
        <outline type="rss" text="Zwei" xmlUrl="https://two.example.com/feed"/></outline></body></opml>"#;
    let hash = server.store.upload(server.id(MINI).await, upload, "text/x-opml").await.unwrap();
    let import = call(&server, "NewsOpml/import", json!({ "accountId": account, "blobId": format!("b{hash}") })).await;
    assert_eq!(import["created"].as_array().unwrap().len(), 1, "{import}");
    assert_eq!(import["notCreated"]["https://two.example.com/feed"]["type"], "overQuota");
    let sources = call(&server, "NewsSource/get", json!({ "accountId": account })).await;
    assert_eq!(sources["list"][1]["folder"], "Mehr", "{sources}");

    // One set looks up a few addresses at most; the rest are refused before anything is fetched.
    let create: serde_json::Map<String, Value> =
        (0..6).map(|i| (format!("u{i}"), json!({ "url": format!("{base}/{i}") }))).collect();
    let set = call(&server, "NewsSource/set", json!({ "accountId": account, "create": create })).await;
    assert_eq!(set["notCreated"]["u5"]["type"], "rateLimit", "{set}");
    assert_eq!(set["notCreated"]["u0"]["type"], "overQuota", "{set}");

    // Unsubscribing takes the items along.
    call(&server, "NewsSource/set", json!({ "accountId": account, "destroy": [source] })).await;
    let left = call(&server, "NewsItem/query", json!({ "accountId": account })).await;
    assert_eq!(left["ids"], json!([]));
}

/// The newsletter bridge (docs/news.md): a source made from a mail, its items read as the mail is
/// `$seen`, both ways, with both kinds of change pushed, and gone with the mail.
#[tokio::test(flavor = "multi_thread")]
async fn newsletters_are_read_as_their_mail() {
    let server = server().await;
    switch_on(&server, 500);
    let account = server.account_id(MINI).await;
    let mail = |name: &str, arguments: Value| {
        let calls = json!([[name, arguments, "0"]]);
        let server = &server;
        let name = name.to_owned();
        async move {
            let using = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail", NEWS];
            let responses = server.api_using(MINI, &using, calls).await;
            args(&responses, 0, &name).clone()
        }
    };
    let email = server
        .deliver(
            MINI,
            "From: Shop <Letter@news.shop.test>\nTo: mini@example.org\nSubject: Neue Kratzbäume\n\
             List-Id: Shop news <news.shop.test>\n\nDiese Woche im Angebot.\n",
        )
        .await;

    // "Read in News" offers the list, the sender and its domain, narrowest first.
    let suggested = call(&server, "NewsSource/suggest", json!({ "accountId": account, "emailId": email })).await;
    assert_eq!(
        suggested["matchers"],
        json!([
            { "type": "listId", "value": "news.shop.test", "sourceId": null },
            { "type": "sender", "value": "letter@news.shop.test", "sourceId": null },
            { "type": "domain", "value": "news.shop.test", "sourceId": null },
        ]),
        "{suggested}"
    );
    let matcher = json!({ "type": "listId", "value": "news.shop.test" });
    let set = call(
        &server,
        "NewsSource/set",
        json!({ "accountId": account, "create": { "m": { "kind": "mail", "matcher": matcher, "title": "Shop", "notify": true } } }),
    )
    .await;
    let source = set["created"]["m"]["id"].as_str().unwrap_or_else(|| panic!("{set}")).to_owned();
    assert_eq!(set["created"]["m"]["kind"], "mail");
    let again = call(
        &server,
        "NewsSource/set",
        json!({ "accountId": account, "create": { "m": { "kind": "mail", "matcher": matcher } } }),
    )
    .await;
    assert_eq!(again["notCreated"]["m"]["type"], "alreadyExists", "{again}");
    let suggested = call(&server, "NewsSource/suggest", json!({ "accountId": account, "emailId": email })).await;
    assert_eq!(suggested["matchers"][0]["sourceId"], json!(source));

    // What delivery does for a matching mail: an item, announced as the source wants.
    let mut announced = server.store.subscribe_news_notifications();
    let (mini, number) = (server.id(MINI).await, email[1..].parse().unwrap());
    let source_number: i64 = source[2..].parse().unwrap();
    server.store.add_newsletter_item(mini, source_number, number).await.unwrap();
    assert_eq!(announced.try_recv().unwrap().source_id, Some(source_number));
    let query = call(&server, "NewsItem/query", json!({ "accountId": account })).await;
    let item = query["ids"][0].as_str().unwrap_or_else(|| panic!("{query}")).to_owned();
    let got = call(&server, "NewsItem/get", json!({ "accountId": account, "ids": [item] })).await;
    assert_eq!(got["list"][0]["emailId"], json!(email));
    assert_eq!(got["list"][0]["sourceId"], json!(source));
    assert_eq!(got["list"][0]["isRead"], false);

    // Read in News: the mail is $seen, and both changed.
    let news_state = got["state"].clone();
    let email_state = mail("Email/get", json!({ "accountId": account, "ids": [] })).await["state"].clone();
    call(&server, "NewsItem/set", json!({ "accountId": account, "update": { &item: { "isRead": true } } })).await;
    let got = mail("Email/get", json!({ "accountId": account, "ids": [email], "properties": ["keywords"] })).await;
    assert_eq!(got["list"][0]["keywords"]["$seen"], true, "{got}");
    let changed = mail("Email/changes", json!({ "accountId": account, "sinceState": email_state })).await;
    assert_eq!(changed["updated"], json!([email]));
    let changed = call(&server, "NewsItem/changes", json!({ "accountId": account, "sinceState": news_state })).await;
    assert_eq!(changed["updated"], json!([item]));

    // Unread as mail: unread in News, and the item changed.
    let news_state = changed["newState"].clone();
    let patch = json!({ "keywords/$seen": null });
    mail("Email/set", json!({ "accountId": account, "update": { &email: patch } })).await;
    let unread = call(&server, "NewsItem/query", json!({ "accountId": account, "filter": { "isUnread": true } })).await;
    assert_eq!(unread["ids"], json!([item]));
    let changed = call(&server, "NewsItem/changes", json!({ "accountId": account, "sinceState": news_state })).await;
    assert_eq!(changed["updated"], json!([item]));

    // Mark all read reaches the mail too.
    call(&server, "NewsItem/markAllRead", json!({ "accountId": account, "sourceId": source })).await;
    let got = mail("Email/get", json!({ "accountId": account, "ids": [email], "properties": ["keywords"] })).await;
    assert_eq!(got["list"][0]["keywords"]["$seen"], true, "{got}");

    // Spam never becomes news: marking a newsletter as spam takes its item.
    let spam = server
        .deliver(MINI, "From: Shop <letter@news.shop.test>\nTo: mini@example.org\nSubject: Gewinn\n\nKlick.\n")
        .await;
    let spam_item = server.store.add_newsletter_item(mini, source_number, spam[1..].parse().unwrap()).await.unwrap();
    let news_state = call(&server, "NewsItem/get", json!({ "accountId": account, "ids": [] })).await["state"].clone();
    mail("Email/set", json!({ "accountId": account, "update": { &spam: { "keywords/$junk": true } } })).await;
    assert_eq!(call(&server, "NewsItem/query", json!({ "accountId": account })).await["ids"], json!([item]));
    let changed = call(&server, "NewsItem/changes", json!({ "accountId": account, "sinceState": news_state })).await;
    assert_eq!(changed["destroyed"], json!([format!("ni{spam_item}")]), "{changed}");

    // The cleanup leaves mail alone; deleting the mail takes the item.
    server.store.prune_news().await.unwrap();
    assert_eq!(call(&server, "NewsItem/query", json!({ "accountId": account })).await["ids"], json!([item]));
    let news_state = call(&server, "NewsItem/get", json!({ "accountId": account, "ids": [] })).await["state"].clone();
    mail("Email/set", json!({ "accountId": account, "destroy": [email] })).await;
    assert_eq!(call(&server, "NewsItem/query", json!({ "accountId": account })).await["ids"], json!([]));
    let changed = call(&server, "NewsItem/changes", json!({ "accountId": account, "sinceState": news_state })).await;
    assert_eq!(changed["destroyed"], json!([item]));
}

/// Marking a sender as a newsletter takes the mail already there too (docs/news.md): only what
/// arrived authenticated through this server's SMTP, only from the Inbox, never Junk, and without
/// announcing old mail.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_newsletter_source_takes_the_mail_already_there() {
    let server = server().await;
    switch_on(&server, 500);
    let account = server.account_id(MINI).await;
    let mini = server.id(MINI).await;
    let stored = |from: &str, results: &str, role: uwumail_store::MailboxRole| {
        let raw = format!(
            "Received: from mx.example.net by mail.example.org (UwUMail) with ESMTPS id abc; Mon, 30 Nov 2026 10:00:00 +0000\n\
             Authentication-Results: mail.example.org; {results}\n\
             From: Shop <{from}>\nTo: mini@example.org\nSubject: Angebote\n\nDiese Woche.\n"
        );
        let request = uwumail_store::IngestRequest {
            account_id: mini,
            raw: raw.replace('\n', "\r\n").into_bytes(),
            mailboxes: vec![uwumail_store::MailboxTarget::Role(role)],
            keywords: vec![],
            received_at: None,
        };
        let store = server.store.clone();
        async move { store.ingest_marked(request, true).await.unwrap().id }
    };
    let pass = "spf=pass smtp.mailfrom=news.shop.test; dkim=pass header.d=news.shop.test; dmarc=pass header.from=news.shop.test";
    let fail = "spf=fail smtp.mailfrom=news.shop.test; dkim=none; dmarc=fail header.from=news.shop.test";
    use uwumail_store::MailboxRole::{Archive, Inbox, Junk};
    let older = stored("letter@news.shop.test", pass, Inbox).await;
    let archived = stored("letter@news.shop.test", pass, Archive).await;
    let forged = stored("letter@news.shop.test", fail, Inbox).await;
    let junk = stored("letter@news.shop.test", pass, Junk).await;
    let other = stored("friend@shop.test", pass, Inbox).await;
    let unsigned = server.deliver(MINI, "From: letter@news.shop.test\nTo: mini@example.org\nSubject: Hi\n\nHi\n").await;

    let mut announced = server.store.subscribe_news_notifications();
    let matcher = json!({ "type": "sender", "value": "letter@news.shop.test" });
    let set = call(
        &server,
        "NewsSource/set",
        json!({ "accountId": account, "create": { "m": { "kind": "mail", "matcher": matcher, "notify": true } } }),
    )
    .await;
    let source: i64 = set["created"]["m"]["id"].as_str().unwrap_or_else(|| panic!("{set}"))[2..].parse().unwrap();

    let items = server.store.query_news_items(mini, uwumail_store::NewsItemFilter::default()).await.unwrap();
    let items = server.store.news_items(mini, items).await.unwrap();
    assert_eq!(items.iter().map(|i| (i.source_id, i.email_id)).collect::<Vec<_>>(), vec![(source, Some(older))]);
    assert!(announced.try_recv().is_err(), "old mail is not announced");
    let newsletter = server.store.newsletter_mailbox(mini).await.unwrap();
    let filed: Vec<i64> = server.store.emails_in_mailbox(newsletter, 50).await.unwrap().iter().map(|e| e.id).collect();
    assert_eq!(filed, vec![older], "only the authenticated mail moved");
    let inbox = server.store.mailboxes(mini).await.unwrap().into_iter().find(|m| m.role == Some(Inbox)).unwrap().id;
    let left: Vec<i64> = server.store.emails_in_mailbox(inbox, 50).await.unwrap().iter().map(|e| e.id).collect();
    for id in [forged, other, unsigned[1..].parse().unwrap()] {
        assert!(left.contains(&id), "{id} stays in the inbox");
    }
    let junk_box = server.store.mailboxes(mini).await.unwrap().into_iter().find(|m| m.role == Some(Junk)).unwrap().id;
    assert_eq!(server.store.emails_in_mailbox(junk_box, 50).await.unwrap()[0].id, junk, "Junk stays Junk");
    let archive = server.store.mailboxes(mini).await.unwrap().into_iter().find(|m| m.role == Some(Archive)).unwrap().id;
    assert_eq!(server.store.emails_in_mailbox(archive, 50).await.unwrap()[0].id, archived, "only the Inbox is sorted");
}
