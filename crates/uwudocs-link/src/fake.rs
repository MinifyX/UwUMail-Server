//! An in-process UwUDocs for tests: opens `POST /api/sealed` with its transport key the way
//! UwUDocs' `sealed.rs` does, checks the intake token, opens the file with the intake key and
//! keeps it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::crypto::ServerKey;
use crate::wire::{IntakeHead, RequestHead, ResponseHead, frame, unframe};

type Received = Arc<Mutex<Vec<(IntakeHead, Vec<u8>)>>>;

struct Keys {
    transport: ServerKey,
    intake: ServerKey,
    token: String,
    received: Received,
}

pub struct Fake {
    pub url: String,
    /// The pairing code UwUDocs would show.
    pub code: String,
    received: Received,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fake {
    /// Listens on a free local port and takes files sent with `token`.
    pub async fn start(token: &str) -> Fake {
        let keys = Arc::new(Keys {
            transport: ServerKey::generate(),
            intake: ServerKey::generate(),
            token: token.to_owned(),
            received: Received::default(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a local port");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let code = crate::encode_code(&url, &keys.transport.public_bytes(), token, &keys.intake.public_bytes());
        let received = keys.received.clone();
        let app = Router::new()
            .route("/api/sealed", axum::routing::post(sealed))
            .layer(axum::extract::DefaultBodyLimit::disable())
            .with_state(keys);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Fake { url, code, received, task }
    }

    /// The files taken so far, opened.
    pub fn received(&self) -> Vec<(IntakeHead, Vec<u8>)> {
        self.received.lock().expect("received lock").clone()
    }
}

async fn sealed(State(keys): State<Arc<Keys>>, body: Bytes) -> Response {
    let Ok((plain, reply_key)) = keys.transport.open_request(&body) else {
        return (StatusCode::BAD_REQUEST, "cannot open").into_response();
    };
    let (status, reply) = intake(&keys, &plain);
    let head = serde_json::to_vec(&ResponseHead { status, headers: HashMap::new() }).expect("head");
    reply_key.seal(&frame(&head, reply.as_bytes())).into_response()
}

fn intake(keys: &Keys, plain: &[u8]) -> (u16, String) {
    let Some((head, body)) = unframe(plain) else { return (400, r#"{"error":"bad frame"}"#.into()) };
    let Ok(head) = serde_json::from_slice::<RequestHead>(head) else { return (400, r#"{"error":"bad head"}"#.into()) };
    if head.method != "POST" || head.path != "/api/intake" {
        return (404, r#"{"error":"not found"}"#.into());
    }
    if head.headers.get("x-intake-token") != Some(&keys.token) {
        return (401, r#"{"error":"unauthorized"}"#.into());
    }
    let Ok((file, _)) = keys.intake.open_request(body) else { return (400, r#"{"error":"cannot open file"}"#.into()) };
    let Some((head, bytes)) = unframe(&file) else { return (400, r#"{"error":"bad file"}"#.into()) };
    let Ok(head) = serde_json::from_slice::<IntakeHead>(head) else {
        return (400, r#"{"error":"bad file head"}"#.into());
    };
    keys.received.lock().expect("received lock").push((head, bytes.to_vec()));
    (200, "{}".into())
}
