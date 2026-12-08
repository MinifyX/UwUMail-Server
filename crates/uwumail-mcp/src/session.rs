//! One MCP session (`Mcp-Session-Id`): the client's capabilities, the write lock, resource
//! subscriptions, the event stream with its buffer for `Last-Event-ID`, and the questions the
//! server asked the client that wait for an answer.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot};

/// How long events stay for a stream that comes back.
const REPLAY: Duration = Duration::from_secs(300);
/// The most events kept for one.
const REPLAY_EVENTS: usize = 500;
/// How long the server waits for the person to answer a question in the client.
pub const ASK_TIMEOUT: Duration = Duration::from_secs(600);

/// One event of the stream: its id and the JSON text.
pub type Event = (u64, String);

pub struct Session {
    pub id: String,
    pub connection_id: i64,
    pub account_id: i64,
    pub protocol: String,
    /// The client can ask the person (`elicitation`, form mode).
    pub ask_form: bool,
    /// The client can open an address for the person (`elicitation`, URL mode).
    pub ask_url: bool,
    pub client_name: Option<String>,
    locked: AtomicBool,
    last_seen: Mutex<Instant>,
    next_event: AtomicU64,
    next_request: AtomicU64,
    events: Mutex<VecDeque<(u64, Instant, String)>>,
    live: broadcast::Sender<(u64, String)>,
    pending: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    pub subscriptions: Mutex<HashSet<String>>,
    /// Resources changed while their last notification was less than 10 seconds ago.
    pub dirty: Mutex<HashMap<String, Instant>>,
    pub sent: Mutex<HashMap<String, Instant>>,
    /// The scopes `tools/list` was last answered with, to tell when they change.
    pub scopes: Mutex<Vec<String>>,
    /// The visible mailboxes when `resources/list` was last answered.
    pub mailboxes: Mutex<Option<Vec<String>>>,
    pub log_level: Mutex<String>,
}

impl Session {
    pub fn new(
        connection_id: i64,
        account_id: i64,
        protocol: String,
        capabilities: &Value,
        client_name: Option<String>,
    ) -> Session {
        let mut bytes = [0u8; 24];
        getrandom::fill(&mut bytes).expect("the system RNG failed");
        let elicitation = capabilities.get("elicitation");
        let (ask_form, ask_url) = match elicitation {
            Some(Value::Object(modes)) if modes.is_empty() => (true, false),
            Some(Value::Object(modes)) => (modes.contains_key("form"), modes.contains_key("url")),
            _ => (false, false),
        };
        Session {
            id: hex::encode(bytes),
            connection_id,
            account_id,
            protocol,
            ask_form,
            ask_url,
            client_name,
            locked: AtomicBool::new(false),
            last_seen: Mutex::new(Instant::now()),
            next_event: AtomicU64::new(1),
            next_request: AtomicU64::new(1),
            events: Mutex::new(VecDeque::new()),
            live: broadcast::channel(256).0,
            pending: Mutex::new(HashMap::new()),
            subscriptions: Mutex::new(HashSet::new()),
            dirty: Mutex::new(HashMap::new()),
            sent: Mutex::new(HashMap::new()),
            scopes: Mutex::new(Vec::new()),
            mailboxes: Mutex::new(None),
            log_level: Mutex::new("info".into()),
        }
    }

    pub fn touch(&self) {
        *self.last_seen.lock().expect("last seen") = Instant::now();
    }

    pub fn idle(&self) -> Duration {
        self.last_seen.lock().expect("last seen").elapsed()
    }

    pub fn locked(&self) -> bool {
        self.locked.load(Ordering::SeqCst)
    }

    pub fn lock(&self) {
        self.locked.store(true, Ordering::SeqCst);
    }

    /// Sends a notification on the session's own stream (`GET /mcp`), kept for a stream that
    /// comes back.
    pub fn notify(&self, message: &Value) {
        let id = self.next_event.fetch_add(1, Ordering::SeqCst);
        let text = message.to_string();
        {
            let mut events = self.events.lock().expect("events");
            events.push_back((id, Instant::now(), text.clone()));
            while events.len() > REPLAY_EVENTS || events.front().is_some_and(|e| e.1.elapsed() > REPLAY) {
                events.pop_front();
            }
        }
        let _ = self.live.send((id, text));
    }

    /// The events after `last` that are still kept, and the live ones from now.
    pub fn listen(&self, last: Option<u64>) -> (Vec<Event>, broadcast::Receiver<Event>) {
        let receiver = self.live.subscribe();
        let replay = match last {
            Some(last) => self
                .events
                .lock()
                .expect("events")
                .iter()
                .filter(|(id, at, _)| *id > last && at.elapsed() <= REPLAY)
                .map(|(id, _, text)| (*id, text.clone()))
                .collect(),
            None => Vec::new(),
        };
        (replay, receiver)
    }

    /// Asks the client something (`elicitation/create`) on the stream of the request being
    /// answered; `None` when it got no answer in time or the stream is gone.
    pub async fn ask(&self, stream: &mpsc::Sender<String>, params: Value) -> Option<Value> {
        let id = format!("uwu-{}", self.next_request.fetch_add(1, Ordering::SeqCst));
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().expect("pending").insert(id.clone(), sender);
        let message =
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": "elicitation/create", "params": params });
        if stream.send(message.to_string()).await.is_err() {
            self.pending.lock().expect("pending").remove(&id);
            return None;
        }
        let answer = tokio::time::timeout(ASK_TIMEOUT, receiver).await.ok().and_then(Result::ok);
        self.pending.lock().expect("pending").remove(&id);
        answer
    }

    /// Asks without waiting for the answer (URL mode: the approval page).
    pub async fn tell(&self, stream: &mpsc::Sender<String>, params: Value) {
        let id = format!("uwu-{}", self.next_request.fetch_add(1, Ordering::SeqCst));
        let message =
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": "elicitation/create", "params": params });
        let _ = stream.send(message.to_string()).await;
    }

    /// An answer of the client to one of the server's questions.
    pub fn answer(&self, id: &Value, message: Value) {
        let Some(id) = id.as_str() else { return };
        if let Some(sender) = self.pending.lock().expect("pending").remove(id) {
            let _ = sender.send(message);
        }
    }
}
