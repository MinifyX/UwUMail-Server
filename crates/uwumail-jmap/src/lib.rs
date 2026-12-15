//! JMAP for the UwUMail server: RFC 8620 (core), RFC 8621 (mail, submission,
//! vacation responses), RFC 9661 (Sieve scripts), JMAP Calendars on the CalDAV calendars, RFC 9610
//! (JMAP Contacts) on the CardDAV address books, push over EventSource and Web Push (RFC 8030).
//!
//! [`Jmap::router`] serves:
//!
//! | Route | Purpose |
//! | --- | --- |
//! | `GET /.well-known/jmap`, `GET /jmap/session` | Session resource |
//! | `POST /jmap/api` | Method calls |
//! | `POST /jmap/upload/{accountId}` | Blob upload |
//! | `GET /jmap/download/{accountId}/{blobId}/{name}` | Blob download |
//! | `GET /jmap/eventsource` | Push |
//! | `GET /jmap/ws` | Requests and push over a WebSocket (RFC 8887) |
//! | `POST /jmap/assist/stream` | `Assist/compose` and `Assist/summarize` as server-sent events |
//! | `POST /jmap/token` | A new app password for a program, to send as a bearer token |
//! | `GET /jmap/image/{accountId}?url=` | A message's remote picture, fetched by the server |
//! | `POST /jmap/image/{accountId}/sizes` | The sizes of a message's remote pictures, as they become known |
//! | `GET /jmap/picture/{accountId}?email=` | The picture of a sender: a person's, or a company's logo |
//! | `GET /avatar/{hash}` | Libravatar: the public pictures of this server's addresses |
//!
//! `Email/unsubscribe` has the server send a newsletter's one-click unsubscription (RFC 8058).
//! `Email/imageText` reads the text in a message's pictures with OCR (docs/jmap-image-text.md).
//!
//! [`Jmap::run_web_push`] pushes changes to the push subscriptions (RFC 8620, 7.2) over Web Push.

mod api;
mod assist_stream;
pub mod auth;
pub mod availability;
mod blob;
mod bridge;
pub mod calendar_alerts;
pub mod dates;
mod email;
mod error;
pub mod ids;
mod jscal;
mod jscontact;
mod mcp;
mod methods;
pub mod ocr;
mod pictures;
mod push;
mod remote;
pub mod safe_html;
mod scheduled;
mod session;
mod sharing;
mod timezones;
mod token;
mod webpush;
mod ws;

use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{any, get, post};
use uwumail_smtp::Smtp;
use uwumail_smtp::avatars::{AvatarNet, Avatars, LiveNet};
use uwumail_smtp::egress::Egress;
use uwumail_smtp::pictures::SenderPictures;
use uwumail_smtp::remote_images::RemoteImages;
use uwumail_store::Store;

pub use auth::{AuthError, Authenticator, ClientInfo, Login};
pub use mcp::{CallResult, first_error, mcp_login};
pub use methods::unsubscribe::UnsubscribeTransport;
pub use push::MAX_PUSH_CONNECTIONS;
pub use webpush::{PushMessage, PushTiming, PushTransport};

/// The admin panel's spam filter settings (Spamfilter → Einstellungen) for `SpamSettings/get` and
/// `/set` (docs/jmap-spam-admin.md). The portal checks, applies and logs them; the server hands in its
/// way of doing so, so JMAP changes them exactly like the page.
pub trait SpamSettingsAccess: Send + Sync + 'static {
    /// `{ "values": { key: value }, "locked": [keys the config file holds], "specs": [...] }`.
    fn view(&self) -> SettingsFuture<'_, serde_json::Value, String>;
    /// Changes some of them on behalf of `account` from address `ip`; an error is a JMAP SetError type
    /// and its description.
    fn change(
        &self,
        account: uwumail_store::Account,
        ip: String,
        changes: serde_json::Map<String, serde_json::Value>,
    ) -> SettingsFuture<'_, (), (&'static str, String)>;
}

/// What [`SpamSettingsAccess`] hands back.
pub type SettingsFuture<'a, T, E> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, E>> + Send + 'a>>;

/// Tells a person that a program created an app password for their account at `/jmap/token`:
/// account, the app password's name and the client's IP. The server hands in the portal's notice
/// (a mail and the activity entry); without one only the activity entry is written.
pub type AppPasswordNotice = Arc<
    dyn Fn(uwumail_store::Account, String, String) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

pub const MAX_UPLOAD_BYTES: usize = 50 * 1024 * 1024;
pub const MAX_REQUEST_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_CALLS_IN_REQUEST: usize = 64;
pub const MAX_OBJECTS_IN_GET: usize = 500;
pub const MAX_OBJECTS_IN_SET: usize = 500;
/// The furthest ahead a message may be scheduled with EmailSubmission: 30 days (`maxDelayedSend`).
pub const MAX_DELAYED_SEND_SECS: i64 = 30 * 24 * 3600;

#[derive(Clone)]
pub struct Jmap {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub store: Store,
    pub smtp: Smtp,
    pub auth: auth::Authenticator,
    /// The way out for a message's remote pictures.
    pub egress: Egress,
    /// A message's remote pictures, fetched once for everyone and kept a while.
    pub remote_images: RemoteImages,
    /// Reads the text in a message's pictures (`Email/imageText`).
    pub ocr: Arc<ocr::Ocr>,
    /// Logos and website icons of company senders, fetched the same way.
    pub pictures: Arc<SenderPictures>,
    /// Pictures of people from elsewhere: linked contact photos and Libravatar.
    pub avatars: Arc<Avatars>,
    /// The addresses this server answers Libravatar for, by their hashes.
    pub libravatar: pictures::Provider,
    /// How a person hears of an app password created at `/jmap/token`.
    pub notice: Option<AppPasswordNotice>,
    /// Wakes the sender of held submissions when one was added.
    pub wake: tokio::sync::Notify,
    /// Push subscriptions: the VAPID key and the way out to push services.
    pub push: webpush::WebPush,
    /// One-click unsubscriptions sent lately, for their limits.
    pub unsubscribes: methods::unsubscribe::Unsubscribes,
    /// Where they go instead of the egress, in tests.
    pub unsubscribe_transport: Option<Arc<dyn UnsubscribeTransport>>,
    /// Reminder mails of calendar alerts sent lately, for their limits.
    pub reminders: calendar_alerts::ReminderLimits,
    /// The AI assistant (docs/jmap-assist.md), when the server has one.
    pub assist: Option<uwumail_assist::Assist>,
    /// The backups, for people to find their own mail in them (docs/jmap-backups.md).
    pub backups: Option<uwumail_backup::Backups>,
    /// The event streams and WebSockets open per account.
    pub push_connections: push::Connections,
    /// News feed lookups: the fetcher and each account's recent lookups.
    pub news: methods::news::NewsLookups,
    /// The spam filter settings for admins, when the server handed in a way to change them.
    pub spam_settings: Option<Arc<dyn SpamSettingsAccess>>,
    /// Request counters of the Bridge API (docs/bridge-api.md).
    pub bridge_limits: bridge::BridgeLimits,
}

/// Where remote pictures (`images`) and what OCR read in pictures (`ocr`) are kept: `cache/…` in the
/// data directory, which backups leave out.
fn cache_dir(store: &Store, name: &str) -> Option<std::path::PathBuf> {
    let data = store.data_dir();
    (!data.as_os_str().is_empty()).then(|| data.join("cache").join(name))
}

impl Jmap {
    pub fn new(smtp: Smtp) -> Jmap {
        Jmap::with_webmail(smtp, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)))
    }

    /// The same, but told whether the webmail is switched on: only then does signing in with the
    /// portal's session work here.
    pub fn with_webmail(smtp: Smtp, webmail: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Jmap {
        let store = smtp.store().clone();
        let mut auth = auth::Authenticator::new(store.clone());
        auth.watch_webmail(webmail);
        let egress = Egress::direct();
        let pictures = Arc::new(SenderPictures::new(egress.clone()));
        let avatars = Arc::new(Avatars::new(Arc::new(LiveNet::new(egress.clone()))));
        let push = webpush::WebPush::new(store.clone(), egress.clone(), smtp.hostname());
        let remote_images = RemoteImages::new(egress.clone(), cache_dir(&store, "images"));
        let ocr = Arc::new(ocr::Ocr::new(ocr::OcrConfig::default(), cache_dir(&store, "ocr")));
        Jmap {
            inner: Arc::new(Inner {
                auth,
                libravatar: pictures::Provider::new(store.clone()),
                store,
                smtp,
                egress,
                remote_images,
                ocr,
                pictures,
                avatars,
                notice: None,
                wake: tokio::sync::Notify::new(),
                push,
                unsubscribes: Default::default(),
                unsubscribe_transport: None,
                reminders: Default::default(),
                assist: None,
                backups: None,
                push_connections: Default::default(),
                news: Default::default(),
                spam_settings: None,
                bridge_limits: Default::default(),
            }),
        }
    }

    /// Remote pictures and sender pictures leave through `egress` instead of straight from the server.
    /// Called before the router is built.
    pub fn with_egress(self, egress: Egress) -> Jmap {
        let inner = Arc::into_inner(self.inner).expect("the egress is set before anything else holds the JMAP service");
        let pictures = Arc::new(SenderPictures::new(egress.clone()));
        let avatars = Arc::new(Avatars::new(Arc::new(LiveNet::new(egress.clone()))));
        let push = inner.push.clone().with_egress(egress.clone());
        let remote_images = RemoteImages::new(egress.clone(), cache_dir(&inner.store, "images"));
        let news = Default::default();
        Jmap { inner: Arc::new(Inner { egress, remote_images, pictures, avatars, push, news, ..inner }) }
    }

    /// Reads text in pictures as `config` says (the `[ocr]` section, docs/jmap-image-text.md). Called
    /// before the router is built.
    pub fn with_ocr(self, config: ocr::OcrConfig) -> Jmap {
        let inner = Arc::into_inner(self.inner).expect("OCR is set up before anything else holds the JMAP service");
        let ocr = Arc::new(ocr::Ocr::new(config, cache_dir(&inner.store, "ocr")));
        Jmap { inner: Arc::new(Inner { ocr, ..inner }) }
    }

    /// Pictures of people from elsewhere (linked contact photos, Libravatar) come through `net`
    /// instead of the egress and DNS: for tests. Called after [`Jmap::with_egress`] and before the
    /// router is built.
    pub fn with_avatar_net(self, net: Arc<dyn AvatarNet>) -> Jmap {
        let inner =
            Arc::into_inner(self.inner).expect("the network is set before anything else holds the JMAP service");
        Jmap { inner: Arc::new(Inner { avatars: Arc::new(Avatars::new(net)), ..inner }) }
    }

    /// Push messages (docs/jmap-push.md) leave through `transport` instead of the egress, which
    /// reaches public https addresses only. For tests with a push service on the same machine;
    /// called after [`Jmap::with_egress`] and before the router is built.
    pub fn with_push_transport(self, transport: Arc<dyn PushTransport>) -> Jmap {
        let inner =
            Arc::into_inner(self.inner).expect("the transport is set before anything else holds the JMAP service");
        let push = inner.push.clone().with_transport(transport);
        Jmap { inner: Arc::new(Inner { push, ..inner }) }
    }

    /// One-click unsubscriptions (docs/jmap-unsubscribe.md) are sent through `transport` instead of the
    /// egress, which reaches public https addresses only. For tests with a newsletter on the same
    /// machine; called before the router is built.
    pub fn with_unsubscribe_transport(self, transport: Arc<dyn UnsubscribeTransport>) -> Jmap {
        let inner =
            Arc::into_inner(self.inner).expect("the transport is set before anything else holds the JMAP service");
        Jmap { inner: Arc::new(Inner { unsubscribe_transport: Some(transport), ..inner }) }
    }

    /// Bundles pushes with other waits than the usual two seconds and five seconds between pushes:
    /// for tests. Called before the router is built.
    pub fn with_push_timing(self, timing: PushTiming) -> Jmap {
        let inner = Arc::into_inner(self.inner).expect("the timing is set before anything else holds the JMAP service");
        let push = inner.push.clone().with_timing(timing);
        Jmap { inner: Arc::new(Inner { push, ..inner }) }
    }

    /// Hands in how people hear of app passwords created at `/jmap/token`. Called before the router
    /// is built.
    pub fn with_notice(self, notice: AppPasswordNotice) -> Jmap {
        let inner = Arc::into_inner(self.inner).expect("the notice is set before anything else holds the JMAP service");
        Jmap { inner: Arc::new(Inner { notice: Some(notice), ..inner }) }
    }

    /// Reads the text in a message's own pictures with this service's OCR, for the AI assistant
    /// (`Assist::with_image_text`, docs/llm.md): what `Email/imageText` reads without `remote`.
    pub fn image_text_reader(&self) -> uwumail_assist::ImageText {
        let (ocr, store) = (self.inner.ocr.clone(), self.inner.store.clone());
        Arc::new(move |account_id, email_id, how| {
            let (ocr, store) = (ocr.clone(), store.clone());
            Box::pin(
                async move { methods::image_text::texts_for_assist(&ocr, &store, account_id, email_id, how).await },
            )
        })
    }

    /// Lets admins read and change the spam filter settings over JMAP (`SpamSettings/get`, `/set`).
    /// Called before the router is built.
    pub fn with_spam_settings(self, access: Arc<dyn SpamSettingsAccess>) -> Jmap {
        let inner =
            Arc::into_inner(self.inner).expect("the settings are set before anything else holds the JMAP service");
        Jmap { inner: Arc::new(Inner { spam_settings: Some(access), ..inner }) }
    }

    /// Offers the AI assistant (`urn:uwumail:jmap:assist`). Called before the router is built.
    pub fn with_assist(self, assist: uwumail_assist::Assist) -> Jmap {
        let inner =
            Arc::into_inner(self.inner).expect("the assistant is set before anything else holds the JMAP service");
        Jmap { inner: Arc::new(Inner { assist: Some(assist), ..inner }) }
    }

    /// Lets people search their own mail in the backups (`urn:uwumail:jmap:backups`). Called
    /// before the router is built.
    pub fn with_backups(self, backups: uwumail_backup::Backups) -> Jmap {
        let inner =
            Arc::into_inner(self.inner).expect("the backups are set before anything else holds the JMAP service");
        Jmap { inner: Arc::new(Inner { backups: Some(backups), ..inner }) }
    }

    /// The API and uploads read their bodies themselves, after the login and up to
    /// [`MAX_REQUEST_BYTES`] and [`MAX_UPLOAD_BYTES`].
    pub fn router(&self) -> Router {
        Router::new()
            .route("/.well-known/jmap", get(session::handle))
            .route("/jmap/session", get(session::handle))
            .route("/jmap/api", post(api::handle))
            .route("/jmap/api/", post(api::handle))
            .route("/jmap/upload/{account}", post(blob::upload))
            .route("/jmap/upload/{account}/", post(blob::upload))
            .route("/jmap/download/{account}/{blob}/{name}", get(blob::download))
            .route("/jmap/eventsource", get(push::handle))
            .route("/jmap/eventsource/", get(push::handle))
            // `any`: HTTP/1.1 upgrades with GET, HTTP/2 WebSockets (RFC 8441) with CONNECT.
            .route("/jmap/ws", any(ws::handle))
            .route("/jmap/assist/stream", post(assist_stream::handle))
            .route("/jmap/token", post(token::handle).layer(DefaultBodyLimit::max(16 * 1024)))
            .route("/jmap/image/{account}", get(remote::image))
            .route("/jmap/image/{account}/sizes", post(remote::sizes).layer(DefaultBodyLimit::max(1024 * 1024)))
            .route("/jmap/picture/{account}", get(remote::picture))
            .route("/avatar/{hash}", get(pictures::libravatar))
            .with_state(self.clone())
    }
}
