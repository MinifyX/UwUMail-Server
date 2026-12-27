//! AI access over MCP through the portal API (docs/mcp.md): the person's switch, tokens and their
//! connections, approvals, the activity log, and the admin's limits and per-account switch.

use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;
use uwumail_jmap::{ClientInfo, Jmap};
use uwumail_smtp::{Smtp, SmtpSettings};
use uwumail_store::{MailboxRole, NewAccount, NewMcpActivity, NewMcpApproval, Role, Store};
use uwumail_web::{CSRF_HEADER, Web, WebSettings};

const PASSWORD: &str = "katzenpfote-123";

async fn setup() -> (Router, Store, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    store.create_domain("example.org").await.unwrap();
    for (address, role) in [("nyu@example.org", Role::Admin), ("leni@example.org", Role::User)] {
        store
            .create_account(NewAccount {
                address: address.into(),
                display_name: address.split('@').next().unwrap().into(),
                password: Some(PASSWORD.into()),
                role,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap();
    }
    let smtp = Smtp::new(
        store.clone(),
        SmtpSettings {
            hostname: "mail.example.org".into(),
            smtp: Default::default(),
            spam: Default::default(),
            delivery: Default::default(),
            tone: Default::default(),
            server_tls: None,
        },
    )
    .unwrap();
    let jmap = Jmap::new(smtp.clone());
    let web = Web::new(
        smtp,
        WebSettings {
            hostname: "mail.example.org".into(),
            started: Instant::now(),
            logs: None,
            loki: None,
            config: None,
            certificate: None,
            webmail: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        },
    );
    web.set_mcp(uwumail_mcp::Mcp::new(jmap.clone()), jmap);
    let egress = uwumail_smtp::egress::Egress::direct();
    web.set_assist(uwumail_assist::Assist::new(store.clone(), egress, "mail.example.org"));
    (web.router(), store, dir)
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    body: Option<Value>,
    auth: &(String, String),
) -> (StatusCode, Value) {
    let mut request =
        Request::builder().method(method).uri(path).header(header::COOKIE, &auth.0).header(CSRF_HEADER, &auth.1);
    let body = match body {
        Some(body) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    let mut request = request.body(body).unwrap();
    request.extensions_mut().insert(ClientInfo { https: true, ..ClientInfo::default() });
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn login(app: &Router, login: &str) -> (String, String) {
    let mut request = Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "login": login, "password": PASSWORD }).to_string()))
        .unwrap();
    request.extensions_mut().insert(ClientInfo { https: true, ..ClientInfo::default() });
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_owned();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    (cookie, body["csrfToken"].as_str().unwrap().to_owned())
}

async fn account_id(store: &Store, login: &str) -> i64 {
    store.person(login).await.unwrap().unwrap().account.id
}

/// The admin allows MCP for the server and the person switches it on.
async fn switch_on(app: &Router, admin: &(String, String), person: &(String, String)) {
    let (status, policy) = call(app, "GET", "/api/admin/ai/mcp", None, admin).await;
    assert_eq!(status, StatusCode::OK);
    let mut policy = policy;
    policy["enabled"] = json!(true);
    let (status, _) = call(app, "PUT", "/api/admin/ai/mcp", Some(policy), admin).await;
    assert_eq!(status, StatusCode::OK);
    let (status, view) = call(app, "PUT", "/api/account/ai", Some(json!({ "enabled": true })), person).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["allowed"], true);
}

#[tokio::test]
async fn switches_and_policy() {
    let (app, _store, _dir) = setup().await;
    let admin = login(&app, "nyu@example.org").await;
    let leni = login(&app, "leni@example.org").await;

    let (status, view) = call(&app, "GET", "/api/account/ai", None, &leni).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&view["enabled"], &view["serverEnabled"], &view["allowed"], &view["available"]),
        (&json!(false), &json!(false), &json!(false), &json!(true))
    );
    assert_eq!(view["endpoint"], "https://mail.example.org/mcp");
    assert!(view["scopes"].as_array().unwrap().iter().any(|s| s == "mcp:contacts.write"));
    // Junk and Trash are hidden from a new connection at first.
    let hidden: Vec<&str> = view["folders"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["hiddenAtFirst"] == true)
        .map(|f| f["role"].as_str().unwrap())
        .collect();
    assert_eq!(hidden.len(), 2);
    assert!(hidden.contains(&"junk") && hidden.contains(&"trash"), "{hidden:?}");

    // The person's switch alone is not enough while the server's is off.
    let (status, view) = call(&app, "PUT", "/api/account/ai", Some(json!({ "enabled": true })), &leni).await;
    assert_eq!((status, &view["enabled"], &view["allowed"]), (StatusCode::OK, &json!(true), &json!(false)));

    // Only admins see and change the limits, and a limit out of range is refused.
    let (status, _) = call(&app, "GET", "/api/admin/ai/mcp", None, &leni).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, policy) = call(&app, "GET", "/api/admin/ai/mcp", None, &admin).await;
    assert_eq!((status, &policy["callsPerMinute"]), (StatusCode::OK, &json!(60)));
    let mut bad = policy.clone();
    bad["callsPerMinute"] = json!(0);
    let (status, _) = call(&app, "PUT", "/api/admin/ai/mcp", Some(bad), &admin).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let mut good = policy;
    good["enabled"] = json!(true);
    good["connectionIdleDays"] = json!(14);
    let (status, saved) = call(&app, "PUT", "/api/admin/ai/mcp", Some(good), &admin).await;
    assert_eq!((status, &saved["enabled"], &saved["connectionIdleDays"]), (StatusCode::OK, &json!(true), &json!(14)));
    let (_, view) = call(&app, "GET", "/api/account/ai", None, &leni).await;
    assert_eq!((&view["allowed"], &view["connectionIdleDays"]), (&json!(true), &json!(14)));

    // The admin's switch for one account wins over the person's.
    let (status, _) =
        call(&app, "PATCH", "/api/admin/people/leni@example.org", Some(json!({ "mcpBlocked": true })), &admin).await;
    assert_eq!(status, StatusCode::OK);
    let (_, view) = call(&app, "GET", "/api/account/ai", None, &leni).await;
    assert_eq!((&view["adminBlocked"], &view["allowed"]), (&json!(true), &json!(false)));
    let (status, person) = call(&app, "GET", "/api/admin/people/leni@example.org/ai", None, &admin).await;
    assert_eq!((status, &person["adminBlocked"], &person["enabled"]), (StatusCode::OK, &json!(true), &json!(true)));
    let (status, body) = call(
        &app,
        "POST",
        "/api/account/ai/connections",
        Some(json!({ "name": "n8n", "scopes": ["mcp:mail.read"] })),
        &leni,
    )
    .await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::CONFLICT, Some("aiAccessOff")));

    // Each switch is in the change log.
    let (_, log) = call(&app, "GET", "/api/admin/audit", None, &admin).await;
    let actions: Vec<String> = log["entries"]
        .as_array()
        .or(log.as_array())
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap_or_default().to_owned())
        .collect();
    for action in ["account.mcp", "server.mcp", "account.update"] {
        assert!(actions.iter().any(|a| a == action), "{action} missing in {actions:?}");
    }
}

#[tokio::test]
async fn tokens_and_connections() {
    let (app, store, _dir) = setup().await;
    let admin = login(&app, "nyu@example.org").await;
    let leni = login(&app, "leni@example.org").await;
    let leni_id = account_id(&store, "leni@example.org").await;
    switch_on(&app, &admin, &leni).await;

    let (status, body) = call(
        &app,
        "POST",
        "/api/account/ai/connections",
        Some(json!({ "name": "Open WebUI", "scopes": ["mcp:mail.write", "mcp:contacts.read", "mcp:prm.read"] })),
        &leni,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let secret = body["secret"].as_str().unwrap();
    assert!(secret.starts_with("uwu_mcp_") && secret.len() > 30, "{secret}");
    let connection = &body["connection"];
    let id = connection["id"].as_i64().unwrap();
    // The read scope comes with the write scope; unknown names are dropped.
    assert_eq!(connection["scopes"], json!(["mcp:contacts.read", "mcp:mail.read", "mcp:mail.write"]));
    assert_eq!(connection["kind"], "token");
    assert_eq!(connection["folders"]["hidden"].as_array().unwrap().len(), 2);
    assert!(connection["endsAt"].as_i64().unwrap() > connection["createdAt"].as_i64().unwrap());

    // The secret is shown once: the list has the connection but no secret, and the token is no
    // app password of the security page.
    let (_, list) = call(&app, "GET", "/api/account/ai/connections", None, &leni).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert!(!list.to_string().contains(secret));
    let (_, security) = call(&app, "GET", "/api/account/security", None, &leni).await;
    assert_eq!(security["appPasswords"], json!([]));
    assert!(store.mcp_connection_for_token(secret, 30).await.unwrap().is_some());

    // No scope at all is refused.
    let (status, _) = call(
        &app,
        "POST",
        "/api/account/ai/connections",
        Some(json!({ "name": "Nothing", "scopes": ["openid"] })),
        &leni,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Editing: name, scopes and folders; folders of someone else are dropped.
    let admin_inbox = store
        .mailboxes(account_id(&store, "nyu@example.org").await)
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.role == Some(MailboxRole::Inbox))
        .unwrap()
        .id;
    let own_inbox =
        store.mailboxes(leni_id).await.unwrap().into_iter().find(|m| m.role == Some(MailboxRole::Inbox)).unwrap().id;
    let (status, changed) = call(
        &app,
        "PATCH",
        &format!("/api/account/ai/connections/p{id}"),
        Some(json!({ "name": "n8n", "scopes": ["mcp:calendar.write"], "folders": { "hidden": [own_inbox, admin_inbox] } })),
        &leni,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    assert_eq!(changed["name"], "n8n");
    assert_eq!(changed["scopes"], json!(["mcp:calendar.read", "mcp:calendar.write"]));
    assert_eq!(changed["folders"]["hidden"], json!([own_inbox]));
    // Showing a hidden folder is more access: like a new scope, it needs AI access to be on.
    let path = format!("/api/account/ai/connections/{id}");
    let show = json!({ "folders": { "hidden": [] } });
    call(&app, "PUT", "/api/account/ai", Some(json!({ "enabled": false })), &leni).await;
    let (status, body) = call(&app, "PATCH", &path, Some(show.clone()), &leni).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::CONFLICT, Some("aiAccessOff")));
    let (status, _) = call(&app, "PATCH", &path, Some(json!({ "folders": { "hidden": [own_inbox] } })), &leni).await;
    assert_eq!(status, StatusCode::OK, "hiding as much as before is no more access");
    call(&app, "PUT", "/api/account/ai", Some(json!({ "enabled": true })), &leni).await;

    // Nobody else changes or ends it.
    let (status, _) = call(&app, "DELETE", &format!("/api/account/ai/connections/{id}"), None, &admin).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The admin sees the connection, without its scopes, and the calls per day.
    store
        .record_mcp_activity(NewMcpActivity {
            account_id: leni_id,
            connection_id: id,
            connection: "n8n".into(),
            session: "s1".into(),
            tool: "search_mail".into(),
            result: "ok".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let (status, person) = call(&app, "GET", "/api/admin/people/leni@example.org/ai", None, &admin).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(person["connections"][0]["name"], "n8n");
    assert!(person["connections"][0].get("scopes").is_none());
    assert_eq!(person["callsPerDay"][0]["calls"], 1);
    assert!(person.get("activity").is_none());

    // Ending it: the token stops working at once.
    let (status, _) = call(&app, "DELETE", &format!("/api/account/ai/connections/{id}"), None, &leni).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(store.mcp_connection_for_token(secret, 30).await.unwrap().is_none());
    let (_, list) = call(&app, "GET", "/api/account/ai/connections", None, &leni).await;
    assert_eq!(list, json!([]));

    // The admin can disconnect one as well.
    let (_, body) = call(
        &app,
        "POST",
        "/api/account/ai/connections",
        Some(json!({ "name": "Script", "scopes": ["mcp:mail.read"] })),
        &leni,
    )
    .await;
    let id = body["connection"]["id"].as_i64().unwrap();
    let path = format!("/api/admin/people/leni@example.org/ai/connections/{id}");
    let (status, _) = call(&app, "DELETE", &path, None, &leni).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&app, "DELETE", &path, None, &admin).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(store.mcp_connections(leni_id).await.unwrap().is_empty());
}

#[tokio::test]
async fn approvals_and_activity() {
    let (app, store, _dir) = setup().await;
    let admin = login(&app, "nyu@example.org").await;
    let leni = login(&app, "leni@example.org").await;
    let leni_id = account_id(&store, "leni@example.org").await;
    switch_on(&app, &admin, &leni).await;
    let (_, body) = call(
        &app,
        "POST",
        "/api/account/ai/connections",
        Some(json!({ "name": "Claude", "scopes": ["mcp:rules.vacation"] })),
        &leni,
    )
    .await;
    let connection = body["connection"]["id"].as_i64().unwrap();

    let approval = |kind: &str, action: Value| NewMcpApproval {
        account_id: leni_id,
        connection_id: connection,
        connection: "Claude".into(),
        kind: kind.into(),
        details: json!({ "isEnabled": true, "subject": "Away", "textBody": "<b>back</b> soon" }),
        action,
        activity_id: None,
    };
    let declined = store.create_mcp_approval(approval("vacation", json!({})), 20, 5).await.unwrap();
    let approved =
        store.create_mcp_approval(approval("vacation", json!({ "using": [], "calls": [] })), 20, 5).await.unwrap();
    let changed = store
        .create_mcp_approval(
            approval("send", json!({ "bind": [{ "account": leni_id, "email": 999_999, "blob": "gone" }] })),
            20,
            5,
        )
        .await
        .unwrap();

    let (status, list) = call(&app, "GET", "/api/account/ai/approvals", None, &leni).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 3);
    assert!(list.as_array().unwrap().iter().all(|a| a["status"] == "pending"));
    // The action itself stays on the server.
    assert!(list[0].get("action").is_none());

    // Both kinds of id work, and nobody else sees it.
    let (status, one) = call(&app, "GET", &format!("/api/account/ai/approvals/q{}", declined.id), None, &leni).await;
    assert_eq!((status, &one["details"]["subject"]), (StatusCode::OK, &json!("Away")));
    let (status, _) = call(&app, "GET", &format!("/api/account/ai/approvals/{}", declined.id), None, &admin).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let decide = |id: i64, approve: bool| {
        let app = app.clone();
        let leni = leni.clone();
        async move {
            call(&app, "POST", &format!("/api/account/ai/approvals/q{id}"), Some(json!({ "approve": approve })), &leni)
                .await
        }
    };
    let (status, body) = decide(declined.id, false).await;
    assert_eq!((status, &body["status"]), (StatusCode::OK, &json!("declined")), "{body}");
    assert_eq!(body["approval"]["status"], "declined");
    let (status, body) = decide(declined.id, true).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::CONFLICT, Some("notPending")));
    let (status, body) = decide(approved.id, true).await;
    assert_eq!((status, &body["status"]), (StatusCode::OK, &json!("approved")), "{body}");
    // The draft changed since: nothing happens.
    let (status, body) = decide(changed.id, true).await;
    assert_eq!((status, &body["status"]), (StatusCode::OK, &json!("changed")), "{body}");

    // Activity: by connection and by conversation, newest first.
    for (session, tool) in [("s1", "search_mail"), ("s1", "move_mail"), ("s2", "read_mail")] {
        store
            .record_mcp_activity(NewMcpActivity {
                account_id: leni_id,
                connection_id: connection,
                connection: "Claude".into(),
                session: session.into(),
                tool: tool.into(),
                ids: vec!["M1".into()],
                result: "ok".into(),
                ..Default::default()
            })
            .await
            .unwrap();
    }
    let (status, all) = call(&app, "GET", "/api/account/ai/activity", None, &leni).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert_eq!(all[0]["tool"], "read_mail");
    assert_eq!(all[0]["undoable"], false);
    let (_, first) = call(&app, "GET", "/api/account/ai/activity?session=s1", None, &leni).await;
    assert_eq!(
        first.as_array().unwrap().iter().map(|e| e["tool"].as_str().unwrap()).collect::<Vec<_>>(),
        ["move_mail", "search_mail"]
    );
    let (_, limited) =
        call(&app, "GET", &format!("/api/account/ai/activity?connection=p{connection}&limit=1"), None, &leni).await;
    assert_eq!(limited.as_array().unwrap().len(), 1);
    let (_, none) = call(&app, "GET", "/api/account/ai/activity", None, &admin).await;
    assert_eq!(none, json!([]));
}

/// Paperless-ngx and Papra in the local network need no own AI providers (docs/jmap-uwudocs.md).
#[tokio::test]
async fn the_local_network_is_allowed_without_own_providers() {
    let (app, store, _dir) = setup().await;
    let admin = login(&app, "nyu@example.org").await;
    let mut policy = json!(store.assist_policy().await.unwrap());
    policy["allowPersonal"] = json!(false);
    policy["allowPersonalPrivate"] = json!(true);
    let (status, _) = call(&app, "PUT", "/api/admin/assist/policy", Some(policy), &admin).await;
    assert_eq!(status, StatusCode::OK);
    let policy = store.assist_policy().await.unwrap();
    assert!(!policy.allow_personal && policy.allow_personal_private);
}
