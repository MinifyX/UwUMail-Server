//! `POST /jmap/image/{accountId}/sizes`: the sizes of a message's remote pictures, one line of JSON
//! each (docs/jmap-remote.md). The fetching itself is tested in uwumail-smtp's `remote_images`.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};

use uwumail_smtp::egress::{Egress, EgressConfig};

use crate::common::{PASSWORD, basic, server, server_with};

fn sizes(account: &str, login: &str, body: String) -> Request<Body> {
    Request::post(format!("/jmap/image/{account}/sizes"))
        .header(header::AUTHORIZATION, basic(login, PASSWORD))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn sizes_are_told_line_by_line_and_only_for_the_web() {
    let server = server().await;
    let session = server.session_of("mini@example.org").await;
    let announced = session["capabilities"]["urn:uwumail:jmap:remote"]["imageSizesUrl"].as_str().unwrap();
    assert!(announced.ends_with("/jmap/image/{accountId}/sizes"), "{announced}");
    let account = server.account_id("mini@example.org").await;
    let urls = json!({ "urls": ["http://127.0.0.1/admin.png", "file:///etc/passwd", "http://127.0.0.1/admin.png"] });
    let (status, body) = server.request(sizes(&account, "mini@example.org", urls.to_string())).await;
    assert_eq!(status, StatusCode::OK);
    let mut lines: Vec<Value> =
        String::from_utf8(body).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    lines.sort_by_key(|line| line["url"].as_str().unwrap_or_default().to_owned());
    assert_eq!(
        lines,
        [
            json!({ "url": "file:///etc/passwd", "failed": true }),
            json!({ "url": "http://127.0.0.1/admin.png", "failed": true }),
        ],
        "each address once, and nothing from inside"
    );

    let many = json!({ "urls": (0..201).map(|n| format!("https://pictures.example/{n}.png")).collect::<Vec<_>>() });
    assert_eq!(server.request(sizes(&account, "mini@example.org", many.to_string())).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(server.request(sizes(&account, "mini@example.org", "[]".into())).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        server.request(sizes(&account, "nyu@example.org", urls.to_string())).await.0,
        StatusCode::NOT_FOUND,
        "not someone else's account"
    );
    let anonymous = Request::post(format!("/jmap/image/{account}/sizes")).body(Body::from(urls.to_string())).unwrap();
    assert_eq!(server.request(anonymous).await.0, StatusCode::UNAUTHORIZED);
}

fn picture(account: &str, url: &str) -> Request<Body> {
    Request::get(format!("/jmap/image/{account}?url={url}"))
        .header(header::AUTHORIZATION, basic("mini@example.org", PASSWORD))
        .body(Body::empty())
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn trackers_are_told_in_the_session_and_refused_while_enforced() {
    let egress = Egress::direct();
    let server = server_with({
        let egress = egress.clone();
        move |jmap| jmap.with_egress(egress)
    })
    .await;
    let session = server.session_of("mini@example.org").await;
    assert_eq!(
        session["capabilities"]["urn:uwumail:jmap:remote"]["trackers"],
        json!({ "block": true, "enforced": false, "extra": [] })
    );
    let account = server.account_id("mini@example.org").await;
    // Refused before the egress is asked, so not even its name is looked up.
    let tracker = "https://u1.ct.sendgrid.invalid/wf/open%3Fupn%3Dx";

    egress
        .reconfigure(&EgressConfig {
            trackers_enforce: true,
            trackers_extra: vec!["pixel.example.net".into()],
            ..EgressConfig::default()
        })
        .unwrap();
    let enforced = server.session_of("mini@example.org").await;
    assert_eq!(
        enforced["capabilities"]["urn:uwumail:jmap:remote"]["trackers"],
        json!({ "block": true, "enforced": true, "extra": ["pixel.example.net"] })
    );
    assert_ne!(enforced["state"], session["state"], "clients learn the admin changed it");
    let suffix = |state: &str| state.rsplit_once("-t").unwrap().1[..8].to_owned();
    let (_, body) = server
        .api_as(&basic("mini@example.org", PASSWORD), &["urn:ietf:params:jmap:core"], json!([["Core/echo", {}, "0"]]))
        .await;
    assert_eq!(suffix(body["sessionState"].as_str().unwrap()), suffix(enforced["state"].as_str().unwrap()));

    let (status, body) = server.request(picture(&account, tracker)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["detail"], "Tracker blocked.");
    let urls = json!({ "urls": ["https://pixel.example.net/a.gif"] });
    let (status, body) = server.request(sizes(&account, "mini@example.org", urls.to_string())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({ "url": "https://pixel.example.net/a.gif", "failed": true })
    );
}
