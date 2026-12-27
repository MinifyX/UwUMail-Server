//! A decoy login in the portal opens a webmail session into the fake mailbox: the webmail's few
//! endpoints answer, everything else (admin above all) sees no session, and the network is shut
//! for real accounts, sessions it already had included.

use axum::http::StatusCode;
use serde_json::json;

use super::blocks::{ADMIN, SCANNER, admin, call, setup, try_login};

#[tokio::test]
async fn a_webmail_decoy_session_sees_the_fake_mailbox_and_nothing_else() {
    let (app, store, _dir) = setup().await;
    store.add_honeypot_decoy("admin@example.org", "de").await.unwrap();

    // A real session from the address the attacker comes from, made before the attack.
    let neighbour = SCANNER;
    let (status, body, real) = try_login(&app, neighbour, "minifyx@example.org", "katzenpfote-123").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (real, real_csrf) = (real.unwrap(), body["csrfToken"].as_str().unwrap().to_owned());

    let (status, body, cookie) = try_login(&app, SCANNER, "admin@example.org", "irgendwas").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["account"]["login"].as_str(), body["account"]["role"].as_str()),
        (Some("admin@example.org"), Some("user"))
    );
    let webmail = body["webmail"].clone(); // false here only because tests are built without web/dist
    let (cookie, csrf) = (cookie.unwrap(), body["csrfToken"].as_str().unwrap().to_owned());
    let fake = Some((cookie.as_str(), csrf.as_str()));
    assert!(!store.auth_limiter().is_blocked(SCANNER.parse().unwrap()), "not counted as an unknown login");

    // What the webmail asks.
    let (status, body, _) = call(&app, SCANNER, "GET", "/api/session", None, fake).await;
    assert_eq!((status, body["account"]["login"].as_str()), (StatusCode::OK, Some("admin@example.org")));
    let (status, body, _) = call(&app, SCANNER, "GET", "/api/account/webmail", None, fake).await;
    assert_eq!((status, &body["allowed"]), (StatusCode::OK, &webmail));
    let (status, ..) =
        call(&app, SCANNER, "PATCH", "/api/account/preferences", Some(json!({"theme": "dark"})), fake).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body, _) = call(&app, SCANNER, "POST", "/api/account/mailboxes/trash/empty", None, fake).await;
    assert_eq!((status, body["removed"].as_i64()), (StatusCode::OK, Some(0)));
    let (status, ..) =
        call(&app, SCANNER, "POST", "/api/account/mailboxes/trash/empty", None, Some((&cookie, "falsch"))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "the CSRF token still counts");

    // Nothing else opens, admin least of all.
    for (method, path) in [
        ("GET", "/api/admin/honeypot"),
        ("GET", "/api/admin/honeypot/mails/1"),
        ("GET", "/api/admin/blocks"),
        ("GET", "/api/admin/people"),
        ("POST", "/api/admin/honeypot/unblock"),
        ("GET", "/api/account"),
    ] {
        let body = (method == "POST").then(|| json!({ "network": "203.0.113.0/24" }));
        let (status, ..) = call(&app, SCANNER, method, path, body, fake).await;
        assert!(
            matches!(status, StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED),
            "{method} {path}: {status}"
        );
        assert_ne!(status, StatusCode::OK);
    }

    // Logged and alarmed; the network is shut for real accounts, its old sessions too.
    let events = store.honeypot_events(Some(SCANNER.into()), None, 100).await.unwrap();
    assert!(events.iter().any(|e| e.kind == "login" && e.protocol == "web"));
    assert!(events.iter().any(|e| e.kind == "request" && e.detail == "GET /api/session"));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    assert_eq!(store.honeypot_alert(now).await.unwrap().expect("the alarm is on").last_ip, SCANNER);
    assert!(store.is_honeypot_blocked(SCANNER));
    let (_, body, _) = call(&app, neighbour, "GET", "/api/session", None, Some((&real, &real_csrf))).await;
    assert!(body.is_null(), "a session from the blocked network is refused: {body}");
    let (status, ..) = try_login(&app, SCANNER, "minifyx@example.org", "katzenpfote-123").await;
    assert_ne!(status, StatusCode::OK);

    // The admin lifts the block: the old session works again.
    let (admin_cookie, admin_csrf) = admin(&app).await;
    let (status, overview, _) =
        call(&app, ADMIN, "GET", "/api/admin/honeypot", None, Some((&admin_cookie, &admin_csrf))).await;
    assert_eq!(status, StatusCode::OK);
    let network = overview["blocks"][0]["network"].as_str().unwrap().to_owned();
    let unblock = Some(json!({ "network": network }));
    let (status, ..) =
        call(&app, ADMIN, "POST", "/api/admin/honeypot/unblock", unblock, Some((&admin_cookie, &admin_csrf))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body, _) = call(&app, neighbour, "GET", "/api/session", None, Some((&real, &real_csrf))).await;
    assert_eq!(body["account"]["login"].as_str(), Some("minifyx@example.org"));

    // Logout ends the fake session.
    let (status, ..) = call(&app, SCANNER, "POST", "/api/auth/logout", None, fake).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body, _) = call(&app, SCANNER, "GET", "/api/session", None, fake).await;
    assert!(body.is_null(), "{body}");
}

#[tokio::test]
async fn an_admin_behind_a_blocked_network_can_still_lift_the_block_and_nothing_else() {
    let (app, store, _dir) = setup().await;
    store.add_honeypot_decoy("admin@example.org", "de").await.unwrap();
    let (status, body, cookie) = try_login(&app, SCANNER, "nyu@example.org", "katzenpfote-123").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (cookie, csrf) = (cookie.unwrap(), body["csrfToken"].as_str().unwrap().to_owned());
    let mine = Some((cookie.as_str(), csrf.as_str()));
    let (status, ..) = try_login(&app, SCANNER, "admin@example.org", "irgendwas").await;
    assert_eq!(status, StatusCode::OK);
    assert!(store.is_honeypot_blocked(SCANNER));

    // No new credentials for the blocked network.
    let (status, body, _) = call(&app, SCANNER, "POST", "/oauth/token", Some(json!({})), None).await;
    assert_eq!((status, body["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_grant")));
    let (status, ..) = call(&app, SCANNER, "POST", "/oauth/app-password", Some(json!({})), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, ..) = call(&app, SCANNER, "GET", "/api/admin/people", None, mine).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body, _) = call(&app, SCANNER, "GET", "/api/session", None, mine).await;
    assert_eq!((status, body["account"]["login"].as_str()), (StatusCode::OK, Some("nyu@example.org")));
    let (status, overview, _) = call(&app, SCANNER, "GET", "/api/admin/honeypot", None, mine).await;
    assert_eq!(status, StatusCode::OK);
    let unblock = Some(json!({ "network": overview["blocks"][0]["network"] }));
    let (status, ..) = call(&app, SCANNER, "POST", "/api/admin/honeypot/unblock", unblock, mine).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, ..) = call(&app, SCANNER, "GET", "/api/admin/people", None, mine).await;
    assert_eq!(status, StatusCode::OK);
}
