//! Sign-in, sessions and the JSON-RPC frame.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::json;
use uwumail_store::McpPolicy;

use crate::common::*;

fn initialize() -> String {
    json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } })
    .to_string()
}

#[tokio::test]
async fn sign_in_needs_a_token() {
    let s = server().await;
    let request =
        Request::post("/mcp").header(header::CONTENT_TYPE, "application/json").body(Body::from(initialize())).unwrap();
    let (status, headers, _) = raw(&s.router, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let challenge = headers.get(header::WWW_AUTHENTICATE).unwrap().to_str().unwrap();
    assert!(challenge.contains("/.well-known/oauth-protected-resource/mcp"), "{challenge}");

    let request = Request::post("/mcp")
        .header(header::AUTHORIZATION, "Bearer uwu_mcp_nothing")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(initialize()))
        .unwrap();
    assert_eq!(raw(&s.router, request).await.0, StatusCode::UNAUTHORIZED);

    let request = Request::get("/.well-known/oauth-protected-resource/mcp").body(Body::empty()).unwrap();
    let (status, _, body) = raw(&s.router, request).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["resource"].as_str().unwrap().ends_with("/mcp"), "{body}");
}

#[tokio::test]
async fn origin_and_switches() {
    let s = server().await;
    let token = s.token("mini", &["mcp:mail.read"]).await;
    let request = Request::post("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::ORIGIN, "https://evil.example.com")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(initialize()))
        .unwrap();
    assert_eq!(raw(&s.router, request).await.0, StatusCode::FORBIDDEN);

    // The person's own switch off: forbidden.
    s.store.set_mcp_enabled(s.id("mini").await, false).await.unwrap();
    let request = Request::post("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(initialize()))
        .unwrap();
    assert_eq!(raw(&s.router, request).await.0, StatusCode::FORBIDDEN);

    // The server's switch off: there is no endpoint.
    s.store.set_mcp_policy(McpPolicy::default()).await.unwrap();
    let request = Request::post("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(initialize()))
        .unwrap();
    assert_eq!(raw(&s.router, request).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sessions_tools_and_frame() {
    let s = server().await;
    let token = s.token("mini", &["mcp:mail.read"]).await;
    let mut client = s.client(&token).await;
    assert!(client.session.is_some());

    let pong = client.rpc("ping", json!({})).await;
    assert_eq!(pong["result"], json!({}));

    let tools = client.rpc("tools/list", json!({})).await;
    let names: Vec<&str> =
        tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"search_mail"), "{names:?}");
    assert!(!names.contains(&"send_draft"), "{names:?}");
    assert!(!names.contains(&"search_events"), "{names:?}");

    // A tool outside the scopes.
    assert_eq!(client.error("move_emails", json!({ "ids": ["e1"], "mailboxId": "m1" })).await, "scope_missing");

    // Batches are refused; unknown methods answer -32601.
    let (status, _, _) = client.post(json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, _, body) = client.post(json!({ "jsonrpc": "2.0", "id": 2, "method": "nope" })).await;
    assert_eq!(body["error"]["code"], -32601, "{body}");

    // Without a session, or after it ended.
    let session = client.session.take();
    let (status, _, _) = client.post(json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    client.session = session.clone();
    let request = Request::delete("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header("mcp-session-id", session.unwrap())
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = raw(&s.router, request).await;
    assert!(status.is_success(), "{status}");
    let (status, _, _) = client.post(json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Another person's token can't use this session.
    let mut other = s.client(&s.token("nyu", &["mcp:mail.read"]).await).await;
    other.session = client.session.clone();
    let (status, _, _) = other.post(json!({ "jsonrpc": "2.0", "id": 5, "method": "ping" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn activity_is_logged_without_content() {
    let s = server().await;
    let token = s.token("mini", &["mcp:mail.read"]).await;
    let mut client = s.client(&token).await;
    s.deliver("mini", &mail_from("sam@example.net", "Geheimnis", "Der Code ist 4711.", true)).await;
    client.ok("search_mail", json!({ "text": "Geheimnis" })).await;
    let activity = s.store.mcp_activity(s.id("mini").await, None, None, 50).await.unwrap();
    let entry = activity.iter().find(|a| a.tool == "search_mail").expect("logged");
    let dump = serde_json::to_string(entry).unwrap();
    assert!(!dump.contains("Geheimnis") && !dump.contains("4711"), "{dump}");
}

#[tokio::test]
async fn a_network_the_honeypot_blocked_gets_nothing() {
    let s = server().await;
    let token = s.token("mini", &["mcp:mail.read"]).await;
    s.store.add_honeypot_decoy("admin@example.org", "en").await.unwrap();
    let attacker: std::net::IpAddr = "203.0.113.9".parse().unwrap();
    let decoy = s
        .store
        .authenticate_mail("admin@example.org", "x", uwumail_store::AppScope::Mail, "imap", &attacker.to_string())
        .await
        .unwrap();
    assert!(matches!(decoy, uwumail_store::MailAuth::Decoy(_)));
    let mut request = Request::post("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(initialize()))
        .unwrap();
    request.extensions_mut().insert(uwumail_jmap::ClientInfo { ip: attacker, https: true });
    assert_eq!(raw(&s.router, request).await.0, StatusCode::UNAUTHORIZED);
}
