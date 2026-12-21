//! Web Push (RFC 8030) for JMAP `PushSubscription` (RFC 8620, section 7.2): a device registers an
//! address at its push service, and the server POSTs a `StateChange` there when something changed,
//! so an app hears of new mail while it is closed. See docs/jmap-push.md.
//!
//! Only the state strings leave the server, never content: encrypted for the device when it gave
//! keys (RFC 8291), and signed with the server's VAPID key (RFC 8292, RFC 9749). The exception
//! is content a subscription named and gave keys for: a verification code (`VerificationCode`) or
//! sender and subject of new mail (`EmailPreview`), so the push service never sees it
//! (docs/jmap-verification.md, docs/jmap-push.md). Changes are
//! collected for a moment and a subscription gets at most one push every few seconds; a push
//! service that answers 404 or 410 ends the subscription, and one that fails is asked again later.

pub(crate) mod ece;
pub(crate) mod vapid;

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde_json::{Map, Value, json};
use tokio::sync::{OnceCell, Semaphore, broadcast, watch};
use uwumail_smtp::egress::Egress;
use uwumail_store::{PushTarget, Store};

use crate::push::{all_types, shared_type_states, type_states};
use crate::{Jmap, ids};
use vapid::Vapid;

/// How changes are bundled: collected for `debounce` after the first one before they are pushed,
/// and at most one push per subscription every `min_interval`; what comes in between waits and goes
/// along with the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushTiming {
    pub debounce: Duration,
    pub min_interval: Duration,
}

impl Default for PushTiming {
    fn default() -> Self {
        PushTiming { debounce: Duration::from_secs(2), min_interval: Duration::from_secs(5) }
    }
}
/// How long push services keep a message for a device that is away. Whatever is older is found by
/// syncing anyway.
const STATE_TTL_SECS: u32 = 12 * 3600;
/// A calendar alert is of no use an hour after it went off.
const ALERT_TTL_SECS: u32 = 3600;
/// The verification code is only of use while the subscription is young (it goes after a day).
const VERIFICATION_TTL_SECS: u32 = 24 * 3600;
/// A verification code is kept by the push service until it expires, but at least a minute (a
/// code about to expire is still worth showing) and at most a day.
const CODE_TTL_MIN_SECS: i64 = 60;
const CODE_TTL_MAX_SECS: i64 = 24 * 3600;
/// Code pushes skip the bundling and go out urgent, so they have limits of their own
/// (security-audit-0.26.0 VC-04): per account at most this many a minute and an hour, whatever the
/// senders; the codes past them are in the mailbox all the same.
const CODE_PUSHES_PER_MINUTE: usize = 20;
const CODE_PUSHES_PER_HOUR: usize = 60;
/// And at most this many code pushes on the way at once, all accounts together. Past that a code
/// is not pushed; the StateChange still tells the device about the mail.
const CODE_PUSHES_IN_FLIGHT: usize = 32;
/// A later StateChange replaces an earlier one still waiting at the push service (RFC 8030, 5.4).
const TOPIC: &str = "jmap-state";
/// How much of a sender's name and of a subject an `EmailPreview` carries: enough for a
/// notification, and small enough for Apple's 4 KB through a relay (docs/jmap-push.md).
const PREVIEW_NAME_CHARS: usize = 60;
const PREVIEW_SUBJECT_CHARS: usize = 120;
const PREVIEW_ADDRESS_CHARS: usize = 120;
/// Expired subscriptions and those whose login ended are dropped this often.
const PURGE_INTERVAL: Duration = Duration::from_secs(3600);
/// New subscriptions per account and hour: each sends one request to an address of the client's
/// choosing.
const MAX_CREATES_PER_HOUR: u32 = 30;

/// One push message: where to, the headers, and the body as it goes out.
#[derive(Debug, Clone)]
pub struct PushMessage {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// How push messages leave the server. The server's own goes over [`Egress::post`]: https only, to
/// public addresses only. Tests hand in their own to reach a push service on the same machine.
pub trait PushTransport: Send + Sync + 'static {
    /// Whether this address may be subscribed at all; the reason why not, when not.
    fn check_url(&self, url: &str) -> Result<(), String>;
    /// POSTs the message; answers the HTTP status, or why there was none.
    fn post(&self, message: PushMessage) -> Pin<Box<dyn Future<Output = Result<u16, String>> + Send + '_>>;
}

/// The way out for the server: [`Egress::post`].
struct EgressTransport(Egress);

impl PushTransport for EgressTransport {
    fn check_url(&self, url: &str) -> Result<(), String> {
        check_push_url(url)
    }

    fn post(&self, message: PushMessage) -> Pin<Box<dyn Future<Output = Result<u16, String>> + Send + '_>> {
        Box::pin(async move {
            // Subscriptions from before the port rule was there are held to it as well.
            check_push_url(&message.url)?;
            self.0.post(&message.url, &message.headers, message.body).await.map_err(|err| err.to_string())
        })
    }
}

/// Where the server's own pushes may go: https on its standard port 443, where every push service
/// listens, to a host that is not in a private network; [`Egress::post`] checks every address it
/// connects to as well. Any other port would let a subscription make the server knock on any port
/// of any public host (security-audit-0.16.0 PROTOCOLS-L3).
fn check_push_url(url: &str) -> Result<(), String> {
    let parsed = uwumail_smtp::fetch::check_url(url, false)?;
    // `port()` is empty for the scheme's own port.
    if parsed.port().is_some() {
        return Err("a push service is reached over https on port 443".into());
    }
    Ok(())
}

/// What the JMAP service keeps for Web Push. Cheap to clone.
#[derive(Clone)]
pub(crate) struct WebPush {
    store: Store,
    transport: Arc<dyn PushTransport>,
    vapid: Arc<OnceCell<Arc<Vapid>>>,
    /// Who the pushes come from, in the VAPID token: the server's own address.
    subject: String,
    /// New subscriptions per account in the current hour.
    creates: Arc<Mutex<HashMap<i64, (u32, Instant)>>>,
    /// Code pushes per account in the last hour (VC-04).
    code_budget: Arc<Mutex<CodeBudget>>,
    /// Code pushes on the way (VC-04).
    code_sends: Arc<Semaphore>,
    /// When each subscription last got an `EmailPreview`, and the previews on the way (PP-3).
    preview_sent: Arc<Mutex<HashMap<i64, Instant>>>,
    preview_sends: Arc<Semaphore>,
    timing: PushTiming,
}

/// When each account last had codes pushed, within the hour: the limits of [`CODE_PUSHES_PER_MINUTE`]
/// and [`CODE_PUSHES_PER_HOUR`].
#[derive(Debug, Default)]
struct CodeBudget(HashMap<i64, VecDeque<Instant>>);

impl CodeBudget {
    /// Whether `account_id` may have another code pushed at `now`, and counts it if so.
    fn take(&mut self, account_id: i64, now: Instant) -> bool {
        const MINUTE: Duration = Duration::from_secs(60);
        const HOUR: Duration = Duration::from_secs(3600);
        self.0.retain(|_, sent| {
            while sent.front().is_some_and(|at| now.duration_since(*at) >= HOUR) {
                sent.pop_front();
            }
            !sent.is_empty()
        });
        let sent = self.0.entry(account_id).or_default();
        let last_minute = sent.iter().rev().take_while(|at| now.duration_since(**at) < MINUTE).count();
        if sent.len() >= CODE_PUSHES_PER_HOUR || last_minute >= CODE_PUSHES_PER_MINUTE {
            return false;
        }
        sent.push_back(now);
        true
    }
}

/// What became of a push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Delivered,
    /// The push service no longer knows the subscription.
    Gone,
    Failed,
}

impl WebPush {
    pub fn new(store: Store, egress: Egress, hostname: &str) -> WebPush {
        WebPush {
            store,
            transport: Arc::new(EgressTransport(egress)),
            vapid: Arc::default(),
            subject: format!("https://{hostname}"),
            creates: Arc::default(),
            code_budget: Arc::default(),
            code_sends: Arc::new(Semaphore::new(CODE_PUSHES_IN_FLIGHT)),
            preview_sent: Arc::default(),
            preview_sends: Arc::new(Semaphore::new(CODE_PUSHES_IN_FLIGHT)),
            timing: PushTiming::default(),
        }
    }

    pub fn with_timing(self, timing: PushTiming) -> WebPush {
        WebPush { timing, ..self }
    }

    pub fn with_transport(self, transport: Arc<dyn PushTransport>) -> WebPush {
        WebPush { transport, ..self }
    }

    pub fn with_egress(self, egress: Egress) -> WebPush {
        self.with_transport(Arc::new(EgressTransport(egress)))
    }

    pub fn check_url(&self, url: &str) -> Result<(), String> {
        self.transport.check_url(url)
    }

    /// The server's VAPID key, read (or made) once.
    pub async fn vapid(&self) -> Option<Arc<Vapid>> {
        let store = self.store.clone();
        let loaded = self
            .vapid
            .get_or_try_init(|| async move {
                let pkcs8 = store.push_vapid_key().await.map_err(|err| err.to_string())?;
                Vapid::from_pkcs8(&pkcs8).map(Arc::new).ok_or_else(|| "the stored VAPID key is unusable".to_owned())
            })
            .await;
        match loaded {
            Ok(vapid) => Some(vapid.clone()),
            Err(err) => {
                tracing::error!(%err, "the VAPID key could not be read");
                None
            }
        }
    }

    /// Counts a new subscription; false when the account made too many this hour.
    pub fn may_create(&self, account_id: i64) -> bool {
        let mut creates = self.creates.lock().unwrap_or_else(|e| e.into_inner());
        creates.retain(|_, (_, since)| since.elapsed() < Duration::from_secs(3600));
        let entry = creates.entry(account_id).or_insert((0, Instant::now()));
        entry.0 += 1;
        entry.0 <= MAX_CREATES_PER_HOUR
    }

    /// Sends a new subscription its verification code (RFC 8620, 7.2.2). Not retried: a code that
    /// does not arrive leaves the subscription unverified, and it goes after a day.
    pub fn send_verification(&self, target: PushTarget) {
        let push = self.clone();
        tokio::spawn(async move {
            let body = json!({
                "@type": "PushVerification",
                "pushSubscriptionId": ids::push_subscription(target.id),
                "verificationCode": target.verification_code,
            });
            let outcome = push.send(&target, &body, "high", VERIFICATION_TTL_SECS, None).await;
            if outcome == Outcome::Gone {
                let _ = push.store.push_gone(target.id).await;
            }
        });
    }

    /// Encrypts, signs and POSTs one message.
    async fn send(&self, target: &PushTarget, body: &Value, urgency: &str, ttl: u32, topic: Option<&str>) -> Outcome {
        let plain = body.to_string().into_bytes();
        let mut headers = vec![
            ("content-type".to_owned(), "application/json".to_owned()),
            ("ttl".to_owned(), ttl.to_string()),
            ("urgency".to_owned(), urgency.to_owned()),
        ];
        if let Some(topic) = topic {
            headers.push(("topic".to_owned(), topic.to_owned()));
        }
        let body = match &target.keys {
            Some(keys) => {
                let (Some(p256dh), Some(auth)) = (decode(&keys.p256dh), decode(&keys.auth)) else {
                    tracing::warn!(subscription = target.id, "a push subscription has keys that do not decode");
                    return Outcome::Gone;
                };
                match ece::encrypt(&plain, &p256dh, &auth) {
                    Ok(sealed) => {
                        headers.push(("content-encoding".to_owned(), "aes128gcm".to_owned()));
                        sealed
                    }
                    Err(err) => {
                        tracing::warn!(subscription = target.id, %err, "a push could not be encrypted");
                        return if err == ece::EceError::BadKeys { Outcome::Gone } else { Outcome::Failed };
                    }
                }
            }
            None => plain,
        };
        let Some(vapid) = self.vapid().await else {
            return Outcome::Failed;
        };
        match vapid.authorization(&target.url, &self.subject, crate::methods::unix_now()) {
            Some(authorization) => headers.push(("authorization".to_owned(), authorization)),
            None => return Outcome::Gone,
        }
        let message = PushMessage { url: target.url.clone(), headers, body };
        match self.transport.post(message).await {
            Ok(status) if (200..300).contains(&status) => Outcome::Delivered,
            Ok(404 | 410) => {
                tracing::info!(subscription = target.id, host = %target.url_shown, "the push service no longer knows a subscription");
                Outcome::Gone
            }
            Ok(status) => {
                tracing::warn!(subscription = target.id, host = %target.url_shown, status, "a push was refused");
                Outcome::Failed
            }
            Err(err) => {
                tracing::warn!(subscription = target.id, host = %target.url_shown, %err, "a push did not go through");
                Outcome::Failed
            }
        }
    }

    /// Sends a StateChange and notes how it went.
    async fn deliver(&self, target: &PushTarget, changed: &Map<String, Value>) {
        let urgent = changed.values().any(|types| types.get("EmailDelivery").is_some());
        let body = json!({ "@type": "StateChange", "changed": changed });
        let outcome =
            self.send(target, &body, if urgent { "high" } else { "normal" }, STATE_TTL_SECS, Some(TOPIC)).await;
        self.note(target, outcome).await;
    }

    /// Sends a CalendarAlert (draft-ietf-jmap-calendars, 6.4): urgent, never replacing another
    /// push, and kept by the push service for an hour at most.
    async fn deliver_alert(&self, target: &PushTarget, alert: &Value) {
        let outcome = self.send(target, alert, "high", ALERT_TTL_SECS, None).await;
        self.note(target, outcome).await;
    }

    /// Notes how a push went.
    async fn note(&self, target: &PushTarget, outcome: Outcome) {
        let result = match outcome {
            Outcome::Delivered => self.store.push_delivered(target.id).await,
            Outcome::Gone => self.store.push_gone(target.id).await,
            Outcome::Failed => self.store.push_failed(target.id).await.map(|dropped| {
                if dropped {
                    tracing::info!(subscription = target.id, "a push subscription failed too often and was dropped");
                }
            }),
        };
        if let Err(err) = result {
            tracing::warn!(%err, "noting how a push went failed");
        }
    }
}

fn decode(value: &str) -> Option<Vec<u8>> {
    let normalized: String = value
        .trim()
        .trim_end_matches('=')
        .chars()
        .map(|c| {
            if c == '+' {
                '-'
            } else if c == '/' {
                '_'
            } else {
                c
            }
        })
        .collect();
    B64.decode(normalized).ok()
}

/// Whether a subscription's keys, as the client sent them, can be encrypted for (RFC 8291): an
/// uncompressed point on P-256 and a 16-byte auth secret.
pub(crate) fn check_keys(p256dh: &str, auth: &str) -> bool {
    match (decode(p256dh), decode(auth)) {
        (Some(p256dh), Some(auth)) => ece::keys_look_right(&p256dh, &auth) && ece::encrypt(b"", &p256dh, &auth).is_ok(),
        _ => false,
    }
}

/// Item ids at most in one news push; push messages are small (4 KB).
const MAX_NEWS_ITEM_IDS: usize = 20;

/// A change waiting to be pushed: the account it happened in, from which state on.
#[derive(Default)]
struct Pending {
    /// Per account: the state before the first change, and the newest.
    accounts: HashMap<i64, (i64, i64)>,
    since: Option<Instant>,
}

/// A StateChange held back for a subscription pushed to a moment ago.
struct Held {
    account_id: i64,
    changed: Map<String, Value>,
    due: Instant,
}

impl Jmap {
    /// Runs until `shutdown`: pushes changes to the verified push subscriptions and drops the ones
    /// that ended.
    pub async fn run_web_push(self, mut shutdown: watch::Receiver<bool>) {
        let push = self.inner.push.clone();
        let PushTiming { debounce, min_interval } = push.timing;
        let store = self.inner.store.clone();
        let mut changes = store.subscribe_changes();
        let mut alerts = store.subscribe_calendar_alerts();
        let mut codes = store.subscribe_verifications();
        let mut news = store.subscribe_news_notifications();
        let mut pending = Pending::default();
        let mut held: HashMap<i64, Held> = HashMap::new();
        let mut last_sent: HashMap<i64, Instant> = HashMap::new();
        let mut next_purge = Instant::now();
        loop {
            let mut wake = next_purge;
            if let Some(since) = pending.since {
                wake = wake.min(since + debounce);
            }
            if let Some(due) = held.values().map(|h| h.due).min() {
                wake = wake.min(due);
            }
            tokio::select! {
                received = changes.recv() => match received {
                    Ok(change) => {
                        let entry = pending.accounts.entry(change.account_id).or_insert((change.modseq - 1, change.modseq));
                        entry.0 = entry.0.min(change.modseq - 1);
                        entry.1 = entry.1.max(change.modseq);
                        // The wait starts with the first change, not with the loop turn.
                        pending.since.get_or_insert_with(Instant::now);
                    }
                    // Some changes went by unseen; the next ones are pushed as usual, and whoever
                    // missed something finds it with the next sync.
                    Err(broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::debug!(missed, "web push missed some changes");
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                alert = alerts.recv() => match alert {
                    Ok(alert) => push.alert(&store, &alert).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                // Not bundled with the changes: a code is wanted now, the StateChange follows anyway.
                found = codes.recv() => match found {
                    Ok(found) => push.code(&store, &found).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                announced = news.recv() => match announced {
                    Ok(announced) => push.news(&store, &announced).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                _ = tokio::time::sleep_until(wake.into()) => {}
                _ = shutdown.changed() => return,
            }
            let now = Instant::now();
            if now >= next_purge {
                next_purge = now + PURGE_INTERVAL;
                match store.purge_push_subscriptions().await {
                    Ok(0) => {}
                    Ok(purged) => tracing::info!(purged, "push subscriptions that ended were dropped"),
                    Err(err) => tracing::warn!(%err, "dropping ended push subscriptions failed"),
                }
                last_sent.retain(|_, at| at.elapsed() < min_interval);
            }
            if pending.since.is_some_and(|since| now >= since + debounce) {
                let accounts = std::mem::take(&mut pending).accounts;
                push.flush(&store, accounts, &mut held, &mut last_sent).await;
            }
            if held.values().any(|h| h.due <= now) {
                push.release(&store, &mut held, &mut last_sent).await;
            }
        }
    }
}

impl WebPush {
    /// Pushes what changed in `accounts` to everyone who follows them.
    async fn flush(
        &self,
        store: &Store,
        accounts: HashMap<i64, (i64, i64)>,
        held: &mut HashMap<i64, Held>,
        last_sent: &mut HashMap<i64, Instant>,
    ) {
        if !store.has_push_subscriptions().await.unwrap_or(false) {
            return;
        }
        let known = all_types();
        // Per account that follows: its StateChange, by the account id it names.
        let mut by_follower: HashMap<i64, Map<String, Value>> = HashMap::new();
        // Per account that follows: the accounts it got new mail in, and since when.
        let mut new_mail: HashMap<i64, Vec<(i64, i64, i64)>> = HashMap::new();
        for (account_id, (since, modseq)) in accounts {
            let Ok(kinds) = store.changed_kinds(account_id, since, modseq).await else { continue };
            if kinds.is_empty() {
                continue;
            }
            // EmailDelivery only for new mail (RFC 8621, 1.5), and only to those who may read the
            // folder it came into: a browser has to show something for every push, and a message
            // marked as read, a draft or a copy in Sent is nothing to show.
            let delivered = if kinds.iter().any(|kind| kind == "Email") {
                store.push_deliveries(account_id, since).await.unwrap_or_default()
            } else {
                Vec::new()
            };
            let Ok(audience) = store.push_audience(account_id).await else { continue };
            for follower in audience {
                if delivered.contains(&follower) {
                    new_mail.entry(follower).or_default().push((account_id, since, modseq));
                }
                let wanted = |kind: &str| {
                    (kind != "EmailDelivery" || delivered.contains(&follower)) && known.iter().any(|k| k == kind)
                };
                let changed = if follower == account_id {
                    type_states(store, account_id, &kinds, modseq, false, wanted).await
                } else {
                    shared_type_states(store, account_id, follower, since, wanted).await
                };
                if !changed.is_empty() {
                    by_follower.entry(follower).or_default().insert(ids::account(account_id), Value::Object(changed));
                }
            }
        }
        if by_follower.is_empty() {
            return;
        }
        let targets = match store.push_targets(by_follower.keys().copied().collect()).await {
            Ok(targets) => targets,
            Err(err) => {
                tracing::warn!(%err, "reading the push subscriptions failed");
                return;
            }
        };
        let previewed = self.previews(store, &targets, &new_mail).await;
        let now = Instant::now();
        let mut sends = Vec::new();
        for target in targets {
            let Some(mut changed) = by_follower.get(&target.account_id).map(|changed| wanted_by(&target, changed))
            else {
                continue;
            };
            // Who got the preview needs no EmailDelivery as well: an app shows a notification for
            // each. A server without previews sends EmailDelivery, so an app can name both; and
            // where no preview went out, EmailDelivery still does (PP-1).
            changed.retain(|account, states| {
                if previewed.contains(&(target.id, account.clone())) {
                    states.as_object_mut().map(|states| states.remove("EmailDelivery"));
                }
                states.as_object().is_some_and(|states| !states.is_empty())
            });
            if changed.is_empty() {
                continue;
            }
            match last_sent.get(&target.id) {
                Some(at) if now < *at + self.timing.min_interval => {
                    let due = *at + self.timing.min_interval;
                    let entry = held.entry(target.id).or_insert_with(|| Held {
                        account_id: target.account_id,
                        changed: Map::new(),
                        due,
                    });
                    merge(&mut entry.changed, changed);
                }
                _ => {
                    // Anything held for it goes along now.
                    let mut changed = changed;
                    if let Some(earlier) = held.remove(&target.id) {
                        let mut all = earlier.changed;
                        merge(&mut all, changed);
                        changed = all;
                    }
                    last_sent.insert(target.id, now);
                    sends.push((target, changed));
                }
            }
        }
        self.send_all(sends);
    }

    /// Pushes sender and subject of the newest new mail to the subscriptions that asked for
    /// `EmailPreview` by name and gave keys, like a code: it is content. One push per account the
    /// mail came into, with how many came; urgent, replacing nothing. At most one per subscription
    /// and `min_interval`, and a bounded number on the way (PP-3): mail beyond that rings as an
    /// ordinary EmailDelivery. Returns the subscriptions and account ids a preview went out for.
    async fn previews(
        &self,
        store: &Store,
        targets: &[PushTarget],
        new_mail: &HashMap<i64, Vec<(i64, i64, i64)>>,
    ) -> HashSet<(i64, String)> {
        let mut previewed = HashSet::new();
        let mut bodies: HashMap<(i64, i64), Option<Value>> = HashMap::new();
        let now = Instant::now();
        let min_interval = self.timing.min_interval;
        for target in targets.iter().filter(|t| wants_named(t, "EmailPreview")) {
            for &(account_id, since, modseq) in new_mail.get(&target.account_id).into_iter().flatten() {
                {
                    let mut sent = self.preview_sent.lock().unwrap_or_else(|e| e.into_inner());
                    sent.retain(|_, at| now.duration_since(*at) < min_interval);
                    if sent.contains_key(&target.id) {
                        continue;
                    }
                }
                let key = (target.account_id, account_id);
                if let std::collections::hash_map::Entry::Vacant(slot) = bodies.entry(key) {
                    let preview = match store.push_preview(account_id, since, modseq, target.account_id).await {
                        Ok(preview) => preview,
                        Err(err) => {
                            tracing::warn!(%err, "reading a push preview failed");
                            None
                        }
                    };
                    slot.insert(preview.map(|p| preview_json(account_id, &p)));
                }
                let Some(Some(body)) = bodies.get(&key).cloned() else { continue };
                let Ok(permit) = self.preview_sends.clone().try_acquire_owned() else {
                    tracing::debug!(subscription = target.id, "too many preview pushes on the way");
                    continue;
                };
                self.preview_sent.lock().unwrap_or_else(|e| e.into_inner()).insert(target.id, now);
                previewed.insert((target.id, ids::account(account_id)));
                let (push, target) = (self.clone(), target.clone());
                tokio::spawn(async move {
                    push.deliver_alert(&target, &body).await;
                    drop(permit);
                });
            }
        }
        previewed
    }

    /// Pushes a calendar alert to the account's subscriptions that asked for `CalendarAlert` (or
    /// for every type; `SpaceReview` and `SpaceYearReview` only where named).
    async fn alert(&self, store: &Store, alert: &uwumail_store::CalendarAlertFired) {
        let Ok(targets) = store.push_targets(vec![alert.account_id]).await else { return };
        let body = crate::calendar_alerts::alert_json(alert);
        let kind = alert.push_type();
        for target in targets {
            // The reviews are new: only to subscriptions that name them, so older apps asking for
            // every type don't show a push they can't read.
            let asked = match &target.types {
                Some(types) => types.iter().any(|t| t == kind),
                None => !["SpaceReview", "SpaceYearReview"].contains(&kind),
            };
            if !target.may_use_dav || !asked {
                continue;
            }
            let (push, mut body) = (self.clone(), body.clone());
            // A task's title (and a review's done tasks) is the person's own text: only where the
            // push service can't read it.
            if target.keys.is_none()
                && let Some(object) = body.as_object_mut()
            {
                object.remove("title");
                object.remove("done");
            }
            tokio::spawn(async move { push.deliver_alert(&target, &body).await });
        }
    }

    /// Tells the account's devices that an AI assistant waits for a yes (docs/jmap-mcp.md): to the
    /// subscriptions that asked for `McpApprovalRequest` (or for every type). The summary names
    /// a recipient and a subject, so it only goes along where the push is encrypted.
    pub(crate) async fn approval(&self, account_id: i64, body: Value) {
        let Ok(targets) = self.store.push_targets(vec![account_id]).await else { return };
        for target in targets {
            if target.types.as_ref().is_some_and(|types| !types.iter().any(|t| t == "McpApprovalRequest")) {
                continue;
            }
            let mut body = body.clone();
            if target.keys.is_none()
                && let Some(object) = body.as_object_mut()
            {
                object.remove("summary");
            }
            let push = self.clone();
            tokio::spawn(async move { push.deliver_alert(&target, &body).await });
        }
    }

    /// Pushes a new verification code to the account's subscriptions that asked for
    /// `VerificationCode` by name and gave keys: the code is content, and without keys the push
    /// service would read it. Urgent, replacing nothing, and kept no longer than the code is good.
    /// Within the limits per account and on the way at once (VC-04).
    async fn code(&self, store: &Store, found: &uwumail_store::VerificationFound) {
        let Ok(targets) = store.push_targets(vec![found.account_id]).await else { return };
        let targets: Vec<PushTarget> = targets.into_iter().filter(wants_codes).collect();
        if targets.is_empty() {
            return;
        }
        let allowed = self.code_budget.lock().unwrap_or_else(|e| e.into_inner()).take(found.account_id, Instant::now());
        if !allowed {
            tracing::debug!(account = found.account_id, "too many verification code pushes, this one is left out");
            return;
        }
        let body = code_json(found);
        let ttl = code_ttl(found.detected.expires_at, crate::methods::unix_now());
        for target in targets {
            let Ok(permit) = self.code_sends.clone().try_acquire_owned() else {
                tracing::debug!(account = found.account_id, "too many verification code pushes on the way");
                return;
            };
            let (push, body) = (self.clone(), body.clone());
            tokio::spawn(async move {
                let outcome = push.send(&target, &body, "high", ttl, None).await;
                push.note(&target, outcome).await;
                drop(permit);
            });
        }
    }

    /// Pushes new news items (docs/news.md) to the account's subscriptions that asked for
    /// `NewsNotification` (or for every type), while the admin has News on. The title names a
    /// source the person chose, so it only goes along where the push is encrypted. One item opens
    /// that item, more the source's or collection's list.
    async fn news(&self, store: &Store, announced: &uwumail_store::NewsNotification) {
        if !store.news_allowed() {
            return;
        }
        let Ok(targets) = store.push_targets(vec![announced.account_id]).await else { return };
        let body = news_json(announced);
        for target in targets {
            if target.types.as_ref().is_some_and(|types| !types.iter().any(|t| t == "NewsNotification")) {
                continue;
            }
            let mut body = body.clone();
            if target.keys.is_none()
                && let Some(object) = body.as_object_mut()
            {
                object.remove("title");
            }
            let push = self.clone();
            tokio::spawn(async move { push.deliver_alert(&target, &body).await });
        }
    }

    /// Pushes what was held back and is due now, to the subscriptions that are still there.
    async fn release(&self, store: &Store, held: &mut HashMap<i64, Held>, last_sent: &mut HashMap<i64, Instant>) {
        let now = Instant::now();
        let due: Vec<i64> = held.iter().filter(|(_, h)| h.due <= now).map(|(id, _)| *id).collect();
        let accounts: HashSet<i64> = due.iter().filter_map(|id| held.get(id)).map(|h| h.account_id).collect();
        let targets = store.push_targets(accounts.into_iter().collect()).await.unwrap_or_default();
        let mut sends = Vec::new();
        for id in due {
            let Some(entry) = held.remove(&id) else { continue };
            if let Some(target) = targets.iter().find(|target| target.id == id) {
                last_sent.insert(id, now);
                sends.push((target.clone(), entry.changed));
            }
        }
        self.send_all(sends);
    }

    /// Sends to several push services at once, each on its own, without waiting for them: a slow
    /// push service holds up nobody else's pushes.
    fn send_all(&self, sends: Vec<(PushTarget, Map<String, Value>)>) {
        for (target, changed) in sends {
            let push = self.clone();
            tokio::spawn(async move { push.deliver(&target, &changed).await });
        }
    }
}

/// The part of a StateChange a subscription asked for with its `types`, and its login may know
/// of: calendars and address books only with the `dav` scope.
fn wanted_by(target: &PushTarget, changed: &Map<String, Value>) -> Map<String, Value> {
    if target.types.is_none() && target.may_use_dav {
        return changed.clone();
    }
    let wanted = |kind: &str| {
        target.types.as_ref().is_none_or(|types| types.iter().any(|t| t == kind))
            && (target.may_use_dav || !crate::methods::DAV_TYPES.contains(&kind))
    };
    let mut out = Map::new();
    for (account, states) in changed {
        let Some(states) = states.as_object() else { continue };
        let kept: Map<String, Value> =
            states.iter().filter(|(kind, _)| wanted(kind)).map(|(k, v)| (k.clone(), v.clone())).collect();
        if !kept.is_empty() {
            out.insert(account.clone(), Value::Object(kept));
        }
    }
    out
}

/// Whether a subscription gets verification codes: only when it named the type, never through
/// "all types", and only encrypted.
fn wants_codes(target: &PushTarget) -> bool {
    wants_named(target, "VerificationCode")
}

/// Whether a subscription gets a push that carries content: only when it named the type, and
/// only encrypted.
fn wants_named(target: &PushTarget, kind: &str) -> bool {
    target.keys.is_some() && target.types.as_ref().is_some_and(|types| types.iter().any(|t| t == kind))
}

/// The push for new mail with what a notification shows: sender and subject of the newest, cut
/// short so the push stays small, and how many came.
fn preview_json(account_id: i64, preview: &uwumail_store::PushPreview) -> Value {
    // Control and direction characters could make a notification misleading (PP-4).
    let clip = |text: &str, max: usize| {
        text.chars()
            .filter(|c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
            .take(max)
            .collect::<String>()
    };
    json!({
        "@type": "EmailPreview",
        "accountId": ids::account(account_id),
        "emailId": ids::email(preview.email_id),
        "threadId": ids::thread(preview.thread_id),
        "count": preview.count,
        "from": preview.from.as_ref().map(|from| json!({
            "name": from.name.as_deref().map(|name| clip(name, PREVIEW_NAME_CHARS)),
            "email": clip(&from.email, PREVIEW_ADDRESS_CHARS),
        })),
        "subject": clip(&preview.subject, PREVIEW_SUBJECT_CHARS),
    })
}

/// The push for a new code: which email, and the same object as its `verification` property.
fn code_json(found: &uwumail_store::VerificationFound) -> Value {
    json!({
        "@type": "VerificationCode",
        "accountId": ids::account(found.account_id),
        "emailId": ids::email(found.email_id),
        "verification": found.detected.to_json(),
    })
}

/// The push for new news items: where they are, how many, and which (newest first).
fn news_json(announced: &uwumail_store::NewsNotification) -> Value {
    json!({
        "@type": "NewsNotification",
        "accountId": ids::account(announced.account_id),
        "sourceId": announced.source_id.map(ids::news_source),
        "collectionId": announced.collection_id.map(ids::news_collection),
        "title": announced.title,
        "count": announced.item_ids.len(),
        "itemIds": announced.item_ids.iter().take(MAX_NEWS_ITEM_IDS).map(|id| ids::news_item(*id)).collect::<Vec<_>>(),
    })
}

/// How long the push service keeps a code: until it expires, within a minute and a day.
fn code_ttl(expires_at: i64, now: i64) -> u32 {
    (expires_at - now).clamp(CODE_TTL_MIN_SECS, CODE_TTL_MAX_SECS) as u32
}

/// Adds `newer` to `into`: per account, the newer state of each type wins.
fn merge(into: &mut Map<String, Value>, newer: Map<String, Value>) {
    for (account, states) in newer {
        match (into.get_mut(&account), states) {
            (Some(Value::Object(existing)), Value::Object(states)) => existing.extend(states),
            (_, states) => {
                into.insert(account, states);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(types: Option<Vec<&str>>) -> PushTarget {
        PushTarget {
            id: 1,
            account_id: 1,
            url: "https://push.example.net/a".into(),
            url_shown: "push.example.net".into(),
            keys: None,
            types: types.map(|types| types.into_iter().map(str::to_owned).collect()),
            verification_code: String::new(),
            may_use_dav: true,
        }
    }

    #[test]
    fn codes_go_only_to_subscriptions_that_named_them_and_gave_keys() {
        let keys = || Some(uwumail_store::PushKeys { p256dh: "p".into(), auth: "a".into() });
        assert!(!wants_codes(&target(None)), "all types does not include codes");
        assert!(!wants_codes(&PushTarget { keys: keys(), ..target(None) }));
        assert!(!wants_codes(&target(Some(vec!["VerificationCode"]))), "not without keys");
        assert!(!wants_codes(&PushTarget { keys: keys(), ..target(Some(vec!["Email"])) }));
        assert!(wants_codes(&PushTarget { keys: keys(), ..target(Some(vec!["Email", "VerificationCode"])) }));
        assert_eq!((code_ttl(1_000, 990), code_ttl(1_000, 100), code_ttl(1_000_000, 0)), (60, 900, 86_400));
    }

    #[test]
    fn code_pushes_are_limited_per_account_per_minute_and_hour() {
        let mut budget = CodeBudget::default();
        let start = Instant::now();
        for _ in 0..CODE_PUSHES_PER_MINUTE {
            assert!(budget.take(1, start));
        }
        assert!(!budget.take(1, start), "a minute's share");
        assert!(budget.take(2, start), "other accounts are not affected");
        let mut at = start;
        for _ in CODE_PUSHES_PER_MINUTE..CODE_PUSHES_PER_HOUR {
            at += Duration::from_secs(4);
            assert!(budget.take(1, at + Duration::from_secs(60)));
        }
        assert!(!budget.take(1, start + Duration::from_secs(1800)), "an hour's share");
        assert!(budget.take(1, start + Duration::from_secs(3600)), "the first ones of the hour are gone");
        // Accounts with nothing left in the hour are forgotten.
        assert!(!budget.0.contains_key(&2));
    }

    #[test]
    fn pushes_go_to_https_on_port_443_only() {
        assert!(check_push_url("https://push.example.net/a/b").is_ok());
        assert!(check_push_url("https://push.example.net:443/a").is_ok());
        for refused in [
            "https://push.example.net:25/a",
            "https://push.example.net:8443/a",
            "http://push.example.net/a",
            "https://127.0.0.1/a",
            "https://[::1]/a",
            "https://192.168.1.2/a",
            "https://localhost/a",
            "https://user@push.example.net/a",
        ] {
            assert!(check_push_url(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn subscriptions_get_the_types_they_asked_for() {
        let Value::Object(changed) = json!({ "a1": { "Email": "5", "Mailbox": "5" }, "a2": { "Mailbox": "9" } }) else {
            unreachable!()
        };
        assert_eq!(wanted_by(&target(None), &changed), changed);
        let only_mail = wanted_by(&target(Some(vec!["Email"])), &changed);
        assert_eq!(Value::Object(only_mail), json!({ "a1": { "Email": "5" } }));
        assert!(wanted_by(&target(Some(vec!["CalendarEvent"])), &changed).is_empty());
    }

    /// A subscription made with an app password or OAuth app without `dav` hears nothing of
    /// calendars and address books, whatever types it asked for.
    #[test]
    fn subscriptions_without_dav_get_no_calendars() {
        let Value::Object(changed) = json!({ "a1": { "Email": "5", "CalendarEvent": "5", "ContactCard": "5" } }) else {
            unreachable!()
        };
        let mail_only = |types| PushTarget { may_use_dav: false, ..target(types) };
        assert_eq!(Value::Object(wanted_by(&mail_only(None), &changed)), json!({ "a1": { "Email": "5" } }));
        let asked = mail_only(Some(vec!["CalendarEvent", "Email"]));
        assert_eq!(Value::Object(wanted_by(&asked, &changed)), json!({ "a1": { "Email": "5" } }));
        assert!(wanted_by(&mail_only(Some(vec!["ContactCard"])), &changed).is_empty());
        assert_eq!(wanted_by(&target(None), &changed), changed);
    }

    #[test]
    fn held_changes_are_merged() {
        let Value::Object(mut into) = json!({ "a1": { "Email": "5", "Mailbox": "5" } }) else { unreachable!() };
        let Value::Object(newer) = json!({ "a1": { "Email": "7" }, "a2": { "Thread": "3" } }) else { unreachable!() };
        merge(&mut into, newer);
        assert_eq!(Value::Object(into), json!({ "a1": { "Email": "7", "Mailbox": "5" }, "a2": { "Thread": "3" } }));
    }

    #[test]
    fn keys_are_read_with_or_without_padding() {
        assert!(check_keys(
            "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4=",
            "BTBZMqHH6r4Tts7J_aSIgg=="
        ));
        assert!(check_keys(
            "BCVxsr7N/eNgVRqvHtD0zTZsEc6+VV+JvLexhqUzORcxaOzi6+AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
            "BTBZMqHH6r4Tts7J_aSIgg"
        ));
        assert!(!check_keys("BCVx", "BTBZMqHH6r4Tts7J_aSIgg"));
        // The right length, but not a point on the curve.
        assert!(!check_keys(&B64.encode([4u8; 65]), "BTBZMqHH6r4Tts7J_aSIgg"));
        assert!(!check_keys("not base64!", "BTBZMqHH6r4Tts7J_aSIgg"));
    }
}
