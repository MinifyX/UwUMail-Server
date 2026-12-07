//! A server with JMAP and MCP on a fresh store, two people, and a fake MCP client.

#![allow(dead_code)]

use std::collections::BTreeMap;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use uwumail_jmap::Jmap;
use uwumail_mcp::Mcp;
use uwumail_smtp::avatars::{AvatarNet, BoxFuture, SrvRecords};
use uwumail_smtp::egress::EgressError;
use uwumail_smtp::{DeliveryConfig, Smtp, SmtpConfig, SmtpSettings, ToneConfig};
use uwumail_store::{
    IngestRequest, MailboxRole, MailboxTarget, McpFolders, McpPolicy, NewAccount, NewMcpConnection, Role, Store,
};

pub const PASSWORD: &str = "katzenpfote-123";
pub const HOST: &str = "mail.example.org";

pub struct Server {
    pub jmap: Jmap,
    pub mcp: Mcp,
    pub router: Router,
    pub store: Store,
    pub dir: tempfile::TempDir,
}

pub async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    store.create_domain("example.org").await.unwrap();
    for user in ["mini", "nyu"] {
        store
            .create_account(NewAccount {
                address: format!("{user}@example.org"),
                display_name: user.to_uppercase(),
                password: Some(PASSWORD.into()),
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap();
    }
    let smtp = Smtp::new(
        store.clone(),
        SmtpSettings {
            hostname: HOST.into(),
            smtp: SmtpConfig::default(),
            spam: Default::default(),
            delivery: DeliveryConfig::default(),
            tone: ToneConfig::default(),
            server_tls: None,
        },
    )
    .unwrap();
    let jmap = Jmap::new(smtp).with_avatar_net(std::sync::Arc::new(NoNet));
    let mcp = Mcp::new(jmap.clone());
    store.set_mcp_policy(McpPolicy { enabled: true, ..McpPolicy::default() }).await.unwrap();
    for user in ["mini", "nyu"] {
        let id = store.account(&address(user)).await.unwrap().unwrap().id;
        store.set_mcp_enabled(id, true).await.unwrap();
    }
    Server { router: jmap.router().merge(mcp.router()), jmap, mcp, store, dir }
}

impl Server {
    pub async fn id(&self, login: &str) -> i64 {
        self.store.account(&address(login)).await.unwrap().unwrap().id
    }

    /// A token connection with these scopes and the default folders (Junk and Trash hidden).
    pub async fn token(&self, login: &str, scopes: &[&str]) -> String {
        self.token_with(login, scopes, None).await
    }

    pub async fn token_with(&self, login: &str, scopes: &[&str], hidden: Option<Vec<i64>>) -> String {
        let account = self.id(login).await;
        let hidden = match hidden {
            Some(hidden) => hidden,
            None => {
                let boxes = self.store.mailboxes(account).await.unwrap();
                boxes
                    .iter()
                    .filter(|m| matches!(m.role, Some(MailboxRole::Junk) | Some(MailboxRole::Trash)))
                    .map(|m| m.id)
                    .collect()
            }
        };
        let created = self
            .store
            .create_mcp_token(
                account,
                NewMcpConnection {
                    name: "Claude".into(),
                    scopes: uwumail_mcp::expand_scopes(scopes),
                    folders: McpFolders { hidden },
                    shared: BTreeMap::new(),
                },
                10,
            )
            .await
            .unwrap();
        created.secret
    }

    pub async fn mailbox(&self, login: &str, role: MailboxRole) -> i64 {
        let account = self.id(login).await;
        self.store.mailboxes(account).await.unwrap().into_iter().find(|m| m.role == Some(role)).unwrap().id
    }

    /// Stores a mail as this server's SMTP delivery would (`smtp_delivered`), into the inbox.
    pub async fn deliver(&self, login: &str, raw: &str) -> i64 {
        self.deliver_to(login, raw, MailboxRole::Inbox, &[]).await
    }

    pub async fn deliver_to(&self, login: &str, raw: &str, role: MailboxRole, keywords: &[&str]) -> i64 {
        self.store
            .ingest_marked(
                IngestRequest {
                    account_id: self.id(login).await,
                    raw: raw.replace('\n', "\r\n").into_bytes(),
                    mailboxes: vec![MailboxTarget::Role(role)],
                    keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
                    received_at: None,
                },
                true,
            )
            .await
            .unwrap()
            .id
    }

    /// Makes `address` known to `login`: written to, and authenticated mail received.
    pub async fn know(&self, login: &str, address: &str) {
        let account = self.id(login).await;
        self.store.note_written_to(account, vec![address.to_owned()]).await.unwrap();
        self.store.note_authenticated_from(account, address).await.unwrap();
    }

    pub async fn client(&self, token: &str) -> Client {
        let mut client = Client {
            router: self.router.clone(),
            token: token.to_owned(),
            session: None,
            answers: Vec::new(),
            asked: Default::default(),
        };
        let (status, _, body) = client
            .post(json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "fake-client", "version": "1" },
            } }))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        client
    }

    /// A client that can ask the person (form elicitation): it answers every question with
    /// `answer` (`accept`, `decline`).
    pub async fn asking_client(&self, token: &str, answer: &str) -> Client {
        let mut client = Client {
            router: self.router.clone(),
            token: token.to_owned(),
            session: None,
            answers: Vec::new(),
            asked: Default::default(),
        };
        let (status, _, body) = client
            .post(json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": { "elicitation": { "form": {}, "url": {} } },
                "clientInfo": { "name": "fake-client", "version": "1" },
            } }))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        client.answers = vec![answer.to_owned()];
        client
    }

    /// JMAP as the person (Basic auth), for checking what the tools did.
    pub async fn jmap(&self, login: &str, using: &[&str], calls: Value) -> Vec<Value> {
        use base64::Engine;
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{}:{PASSWORD}", address(login)))
        );
        let mut all = vec!["urn:ietf:params:jmap:core"];
        all.extend_from_slice(using);
        let body = json!({ "using": all, "methodCalls": calls });
        let request = Request::post("/jmap/api")
            .header(header::AUTHORIZATION, auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let bytes = to_bytes(response.into_body(), 64 << 20).await.unwrap();
        let value: Value =
            serde_json::from_slice(&bytes).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&bytes)));
        assert!(value["methodResponses"].is_array(), "{value}");
        value["methodResponses"].as_array().unwrap().clone()
    }
}

pub struct Client {
    pub router: Router,
    pub token: String,
    pub session: Option<String>,
    /// What to answer the server's questions with, in turn (the last one repeats).
    pub answers: Vec<String>,
    /// The questions the server asked so far.
    pub asked: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl Client {
    pub fn questions_seen(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn request(&self, method: &str, body: Option<Value>) -> axum::http::request::Builder {
        let mut builder = Request::builder()
            .method(method)
            .uri("/mcp")
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-11-25");
        if body.is_some() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        if let Some(session) = &self.session {
            builder = builder.header("mcp-session-id", session);
        }
        builder
    }

    /// Posts one message; answers status, headers and the body (JSON, or the last SSE answer).
    pub async fn post(&mut self, message: Value) -> (StatusCode, axum::http::HeaderMap, Value) {
        let request = self.request("POST", Some(message.clone())).body(Body::from(message.to_string())).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        if let Some(session) = headers.get("mcp-session-id") {
            self.session = Some(session.to_str().unwrap().to_owned());
        }
        let is_sse =
            headers.get(header::CONTENT_TYPE).is_some_and(|v| v.to_str().unwrap().starts_with("text/event-stream"));
        if !is_sse {
            let bytes = to_bytes(response.into_body(), 64 << 20).await.unwrap();
            return (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null));
        }
        // An event stream: answer the server's questions while it runs.
        let mut stream = response.into_body().into_data_stream();
        let mut buffer = String::new();
        let mut asked = 0usize;
        while let Some(chunk) = stream.next().await {
            buffer.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
            while let Some(end) = buffer.find("\n\n") {
                let event: String = buffer.drain(..end + 2).collect();
                let data: String = event
                    .lines()
                    .filter_map(|l| l.strip_prefix("data:"))
                    .map(|l| l.trim_start())
                    .collect::<Vec<_>>()
                    .join("\n");
                if data.is_empty() {
                    continue;
                }
                let value: Value = serde_json::from_str(&data).unwrap();
                if value.get("method").and_then(Value::as_str) == Some("elicitation/create") {
                    if value["params"]["mode"] == "url" {
                        continue;
                    }
                    let action =
                        self.answers.get(asked).or(self.answers.last()).cloned().unwrap_or_else(|| "decline".into());
                    asked += 1;
                    self.asked.lock().unwrap().push(value["params"]["message"].as_str().unwrap_or("").to_owned());
                    let reply =
                        json!({ "jsonrpc": "2.0", "id": value["id"], "result": { "action": action, "content": {} } });
                    let request =
                        self.request("POST", Some(reply.clone())).body(Body::from(reply.to_string())).unwrap();
                    let answer = self.router.clone().oneshot(request).await.unwrap();
                    assert_eq!(answer.status(), StatusCode::ACCEPTED);
                    continue;
                }
                if value.get("id").is_some() && (value.get("result").is_some() || value.get("error").is_some()) {
                    return (status, headers, value);
                }
            }
        }
        panic!("the event stream ended without an answer");
    }

    pub async fn rpc(&mut self, method: &str, params: Value) -> Value {
        let (status, _, body) =
            self.post(json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    /// A tool's result (`content`, `structuredContent`, `isError`).
    pub async fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let body = self.rpc("tools/call", json!({ "name": name, "arguments": arguments })).await;
        assert!(body.get("result").is_some(), "{body}");
        body["result"].clone()
    }

    /// A tool that must work: its structured content.
    pub async fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.tool(name, arguments).await;
        assert_eq!(result["isError"], false, "{name}: {result}");
        result["structuredContent"].clone()
    }

    /// A tool that must fail: its error code.
    pub async fn error(&mut self, name: &str, arguments: Value) -> String {
        let result = self.tool(name, arguments).await;
        assert_eq!(result["isError"], true, "{name}: {result}");
        result["structuredContent"]["error"].as_str().unwrap().to_owned()
    }

    pub fn text(result: &Value) -> String {
        result["content"][0]["text"].as_str().unwrap_or("").to_owned()
    }
}

/// A mail from a stranger, written as this server's SMTP stores it.
pub fn mail_from(from: &str, subject: &str, body: &str, authenticated: bool) -> String {
    let domain = from.rsplit_once('@').map(|(_, d)| d.trim_end_matches('>')).unwrap_or("example.net");
    let results = if authenticated {
        format!("spf=pass smtp.mailfrom={domain}; dkim=pass header.d={domain}; dmarc=pass header.from={domain}")
    } else {
        format!("spf=fail smtp.mailfrom={domain}; dkim=none; dmarc=fail header.from={domain}")
    };
    format!(
        "Received: from mx.{domain} by {HOST} (UwUMail) with ESMTPS id abc; Mon, 30 Nov 2026 10:00:00 +0000\n\
         Authentication-Results: {HOST}; {results}\n\
         Received: from client by mx.{domain}; Mon, 30 Nov 2026 09:59:00 +0000\n\
         From: {from}\nTo: mini@example.org\nSubject: {subject}\nDate: Mon, 30 Nov 2026 10:00:00 +0000\n\
         Message-ID: <{}@{domain}>\nContent-Type: text/plain; charset=utf-8\n\n{body}\n",
        subject.len() * 7 + body.len()
    )
}

/// The internet people's pictures come from, where nothing answers.
pub struct NoNet;

impl AvatarNet for NoNet {
    fn get<'a>(&'a self, _url: &'a str, _max: usize) -> BoxFuture<'a, Result<(String, Vec<u8>), EgressError>> {
        Box::pin(async { Err(EgressError::Status(404)) })
    }

    fn srv<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Result<SrvRecords, ()>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// A request to `/mcp` or elsewhere with any headers, answering status, headers and body.
pub async fn raw(router: &Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Value) {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 64 << 20).await.unwrap();
    (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

pub fn address(login: &str) -> String {
    if login.contains('@') { login.to_owned() } else { format!("{login}@example.org") }
}

/// The mail with this text left mini's drafts for Sent: it was submitted.
pub async fn assert_sent(s: &Server, text: &str) {
    let account = s.id("mini").await;
    let sent = s.mailbox("mini", MailboxRole::Sent).await;
    let found = s
        .jmap("mini", &["urn:ietf:params:jmap:mail"], json!([["Email/query", { "accountId": format!("a{account}"), "filter": { "text": text, "inMailbox": format!("m{sent}") } }, "0"]]))
        .await;
    let ids = found[0][1]["ids"].as_array().unwrap_or_else(|| panic!("{found:?}"));
    assert_eq!(ids.len(), 1, "{found:?}");
    let id: i64 = ids[0].as_str().unwrap()[1..].parse().unwrap();
    assert!(!s.store.email(account, id).await.unwrap().keywords.iter().any(|k| k == "$draft"));
}
