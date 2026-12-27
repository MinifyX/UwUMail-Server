//! The web portal of the UwUMail server.
//!
//! - `/api/...` is a JSON API for the portal, logged in with a session cookie.
//!   Requests that change something need the session's CSRF token in the
//!   `X-CSRF-Token` header.
//! - `/`, `/login`, `/account/...`, `/admin/...`, `/setup`, `/password/{token}` and
//!   `/forwarding/{token}` and `/oauth/authorize` serve the React app from `web/`, embedded into the binary at build time.
//! - `/mail` serves the webmail, built from its own repository, when the build has one and it is on.

mod alert_texts;
mod alerts;
mod assets;
mod cloudflare;
mod error;
pub mod external;
pub mod gateway;
mod health;
pub mod host;
mod jwt;
mod login;
mod logs;
pub mod loki;
pub mod metrics;
mod notices;
pub mod profile_signing;
mod routes;
mod session;
pub mod settings;
mod update_run;
mod updates;
pub mod vpn;
mod webauthn;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::Router;
use axum::routing::{delete, get, patch, post, put};
use uwumail_smtp::dnscheck::{DnsChecker, DomainReport};
use uwumail_smtp::{AuthLimiter, Smtp};
use uwumail_store::Store;

pub use error::{ApiError, ApiResult};
pub use external::{AuthConfig, ExternalLogin, LdapConfig, OidcConfig};
pub use health::{CertificateSource, CertificateStatus};
pub use logs::{LogBuffer, LogLine, LogSource};
pub use loki::{Loki, LokiConfig};
pub use metrics::{MetricsConfig, MetricsGate};
pub use routes::settings::OVERLAY_KEY as SETTINGS_OVERLAY_KEY;
pub use session::{Admin, CSRF_HEADER, SESSION_LIFETIME_SECS, Session};

use std::sync::atomic::{AtomicBool, Ordering};

pub struct WebSettings {
    pub hostname: String,
    pub started: Instant,
    /// The newest server log lines, when the server keeps them.
    pub logs: Option<Arc<LogBuffer>>,
    /// Sending the log to Grafana Loki, when the server can.
    pub loki: Option<Arc<Loki>>,
    /// Changing server settings from the admin panel, when the server allows it.
    pub config: Option<Arc<dyn settings::SettingsBackend>>,
    /// The certificate in use, for the health overview.
    pub certificate: Option<CertificateSource>,
    /// Whether the webmail is served. Shared with the settings backend, so changing it in the
    /// admin panel takes effect without a restart.
    pub webmail: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct Web {
    inner: Arc<Inner>,
}

struct Inner {
    smtp: Smtp,
    settings: WebSettings,
    /// The store's, shared with every mail protocol.
    limiter: Arc<AuthLimiter>,
    dns: Option<DnsChecker>,
    /// The latest DNS check of each domain.
    reports: Mutex<HashMap<String, DomainReport>>,
    /// When DNS checks and the delivery probe last ran.
    last_health_check: Mutex<Option<i64>>,
    /// Held while an admin-requested check runs, so clicks do not pile up.
    health_check: tokio::sync::Mutex<()>,
    /// Held while the update run is looked after, so two looks never start a step twice.
    update_turn: tokio::sync::Mutex<()>,
    login: login::LoginState,
    /// The one-time code of the setup assistant while the server has no admin.
    setup_code: Mutex<Option<String>>,
    /// The latest run of the setup checks.
    server_check: Mutex<Option<uwumail_smtp::servercheck::ServerCheck>>,
    /// The sending addresses with their reverse names for the Microsoft checklist, and when.
    microsoft_addresses: Mutex<Option<(i64, Vec<uwumail_smtp::servercheck::AddressReport>)>>,
    /// Apple configuration profiles waiting for their one download, by token.
    apple_profiles: Mutex<HashMap<String, routes::apps::PendingProfile>>,
    /// The UwUMail Gateway, once the server plugged it in.
    gateway: std::sync::OnceLock<Arc<dyn gateway::GatewayBackend>>,
    /// The helper on the machine, once the server plugged it in.
    host: std::sync::OnceLock<Arc<dyn host::HostBackend>>,
    /// Backups, once the server plugged them in.
    backups: std::sync::OnceLock<uwumail_backup::Backups>,
    /// The way out for a message's remote pictures, once the server plugged it in.
    egress: std::sync::OnceLock<uwumail_smtp::egress::Egress>,
    /// The AI assistant (docs/llm.md), when the server has one.
    assist: std::sync::OnceLock<uwumail_assist::Assist>,
    /// The MCP endpoint (docs/mcp.md) and the JMAP it runs on, once the server plugged them in.
    mcp: std::sync::OnceLock<(uwumail_mcp::Mcp, uwumail_jmap::Jmap)>,
    /// The certificate and key Apple configuration profiles are signed with, once plugged in.
    profile_key: std::sync::OnceLock<profile_signing::ProfileKeySource>,
    /// How calendars and contacts are fetched from other providers, when not over the egress
    /// (tests hand in a server of their own).
    dav_transport: std::sync::OnceLock<Arc<dyn uwumail_dav::client::Transport>>,
    /// When each account last asked other providers for calendars, to keep that polite.
    remote_calls: Mutex<HashMap<(i64, &'static str), Vec<i64>>>,
    /// Accounts moving calendars and contacts over from another provider right now.
    remote_imports: Arc<Mutex<std::collections::HashSet<i64>>>,
    /// Admin alerts: the last health overview and the lock around a look.
    alerts: alerts::AlertState,
    /// Who may read `/metrics`, once the server plugged it in.
    metrics: std::sync::OnceLock<Arc<metrics::MetricsGate>>,
    /// Logging in elsewhere (OpenID Connect, LDAP), once plugged in or first needed.
    external_login: std::sync::OnceLock<Arc<external::ExternalLogin>>,
    /// How the OpenID Connect provider is asked, when not over the egress (tests hand in their own).
    oidc_transport: std::sync::OnceLock<Arc<dyn uwumail_dav::client::Transport>>,
    /// When each network registered OAuth apps, or was refused a code or token (routes/oauth.rs).
    oauth_attempts: Mutex<HashMap<(&'static str, std::net::IpAddr), Vec<i64>>>,
}

/// A move from another provider under way, from [`Web::start_remote_import`].
pub(crate) struct RemoteImportGuard {
    running: Arc<Mutex<std::collections::HashSet<i64>>>,
    account_id: i64,
}

impl Drop for RemoteImportGuard {
    fn drop(&mut self) {
        self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&self.account_id);
    }
}

impl Web {
    /// Tells a person, by mail and in their activity list, that a program created an app password
    /// for their account over JMAP (`/jmap/token`), exactly like one made in the portal.
    pub async fn notify_app_password_created(&self, account: &uwumail_store::Account, name: String, ip: &str) {
        let notice = notices::Notice::AppPasswordCreated { name };
        notices::notify(self, account, notice, notices::Origin { actor: "", ip }).await;
    }

    pub fn new(smtp: Smtp, settings: WebSettings) -> Web {
        let dns =
            DnsChecker::new().inspect_err(|err| tracing::warn!(%err, "DNS checks of domains are not available")).ok();
        let limiter = smtp.store().auth_limiter().clone();
        let web = Web {
            inner: Arc::new(Inner {
                smtp,
                settings,
                limiter,
                dns,
                reports: Mutex::default(),
                last_health_check: Mutex::default(),
                health_check: tokio::sync::Mutex::default(),
                update_turn: tokio::sync::Mutex::default(),
                login: login::LoginState::default(),
                setup_code: Mutex::default(),
                server_check: Mutex::default(),
                microsoft_addresses: Mutex::default(),
                apple_profiles: Mutex::default(),
                gateway: std::sync::OnceLock::new(),
                host: std::sync::OnceLock::new(),
                backups: std::sync::OnceLock::new(),
                egress: std::sync::OnceLock::new(),
                assist: std::sync::OnceLock::new(),
                mcp: std::sync::OnceLock::new(),
                profile_key: std::sync::OnceLock::new(),
                dav_transport: std::sync::OnceLock::new(),
                remote_calls: Mutex::default(),
                remote_imports: Arc::default(),
                alerts: alerts::AlertState::default(),
                metrics: std::sync::OnceLock::new(),
                external_login: std::sync::OnceLock::new(),
                oidc_transport: std::sync::OnceLock::new(),
                oauth_attempts: Mutex::default(),
            }),
        };
        // A fetched mailbox whose sign-in ended, or whose provider stopped taking its password, is
        // found out by the fetch run or a delivery; the person hears of it like of a login change.
        let weak = Arc::downgrade(&web.inner);
        web.inner.smtp.provider_oauth().on_notice(move |notice| {
            let Some(inner) = weak.upgrade() else { return };
            let web = Web { inner };
            tokio::spawn(async move { web.notify_fetch(notice).await });
        });
        web
    }

    /// Tells the person about one of their fetched mailboxes, by mail and in the activity list.
    pub async fn notify_fetch(&self, notice: uwumail_smtp::provider_oauth::FetchNotice) {
        use uwumail_smtp::provider_oauth::FetchNoticeKind;
        let account = match self.store().account_by_id(notice.account_id).await {
            Ok(Some(account)) => account,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(%err, "finding the owner of a fetched mailbox failed");
                return;
            }
        };
        let kind = match notice.kind {
            FetchNoticeKind::LoginExpired(provider) => {
                notices::Notice::FetchSignInExpired { address: notice.address, provider: provider.name().to_owned() }
            }
            FetchNoticeKind::PasswordRefused => notices::Notice::FetchPasswordRefused { address: notice.address },
        };
        notices::notify(self, &account, kind, notices::Origin { actor: "", ip: "" }).await;
    }

    /// Whether this build contains the web app. Without it the server shows a simple landing page.
    pub fn has_app() -> bool {
        assets::index().is_some()
    }

    /// Whether the webmail is served right now: built into this binary and switched on.
    pub(crate) fn webmail_enabled(&self) -> bool {
        assets::has_webmail() && self.inner.settings.webmail.load(Ordering::Relaxed)
    }

    pub(crate) fn store(&self) -> &Store {
        self.inner.smtp.store()
    }

    pub(crate) fn smtp(&self) -> &Smtp {
        &self.inner.smtp
    }

    pub(crate) fn dns(&self) -> Option<&DnsChecker> {
        self.inner.dns.as_ref()
    }

    pub(crate) fn report(&self, domain: &str) -> Option<DomainReport> {
        self.inner.reports.lock().expect("reports poisoned").get(domain).cloned()
    }

    pub(crate) fn keep_report(&self, report: DomainReport) {
        self.inner.reports.lock().expect("reports poisoned").insert(report.domain.clone(), report);
    }

    pub(crate) fn forget_report(&self, domain: &str) {
        self.inner.reports.lock().expect("reports poisoned").remove(domain);
    }

    pub(crate) fn last_health_check(&self) -> Option<i64> {
        *self.inner.last_health_check.lock().expect("health check time poisoned")
    }

    pub(crate) fn mark_health_checked(&self) {
        *self.inner.last_health_check.lock().expect("health check time poisoned") = Some(health::unix_now());
    }

    /// Lets the portal show and pair the UwUMail Gateway. Only the first call counts.
    pub fn set_gateway(&self, gateway: Arc<dyn gateway::GatewayBackend>) {
        let _ = self.inner.gateway.set(gateway);
    }

    /// Lets the portal set up and run backups. Only the first call counts.
    pub fn set_backups(&self, backups: uwumail_backup::Backups) {
        let _ = self.inner.backups.set(backups);
    }

    pub(crate) fn backups(&self) -> Option<&uwumail_backup::Backups> {
        self.inner.backups.get()
    }

    /// Lets the portal show how remote pictures leave the server. Only the first call counts.
    pub fn set_egress(&self, egress: uwumail_smtp::egress::Egress) {
        let _ = self.inner.egress.set(egress);
    }

    /// Lets Apple configuration profiles be signed with the server's certificate (docs/calendars.md
    /// explains why it matters). Only the first call counts.
    pub fn set_profile_key(&self, source: profile_signing::ProfileKeySource) {
        let _ = self.inner.profile_key.set(source);
    }

    pub(crate) fn profile_key(&self) -> Option<&profile_signing::ProfileKeySource> {
        self.inner.profile_key.get()
    }

    /// Lets the portal set up the AI assistant. Only the first call counts.
    pub fn set_assist(&self, assist: uwumail_assist::Assist) {
        let _ = self.inner.assist.set(assist);
    }

    pub(crate) fn assist(&self) -> Option<&uwumail_assist::Assist> {
        self.inner.assist.get()
    }

    /// How admins read and change the spam filter settings over JMAP: through the page's own checks
    /// and change log (`Jmap::with_spam_settings`). `None` without a config file the portal can change.
    pub fn jmap_spam_settings(&self) -> Option<std::sync::Arc<dyn uwumail_jmap::SpamSettingsAccess>> {
        let access = std::sync::Arc::new(routes::settings::JmapSpamSettings(self.clone()));
        self.settings().config.is_some().then_some(access as _)
    }

    /// Lets the portal manage AI assistants over MCP: ending sessions and undoing through `mcp`,
    /// deciding approvals through `jmap`. Only the first call counts.
    pub fn set_mcp(&self, mcp: uwumail_mcp::Mcp, jmap: uwumail_jmap::Jmap) {
        let _ = self.inner.mcp.set((mcp, jmap));
    }

    pub(crate) fn mcp(&self) -> Option<&uwumail_mcp::Mcp> {
        self.inner.mcp.get().map(|(mcp, _)| mcp)
    }

    pub(crate) fn mcp_jmap(&self) -> Option<&uwumail_jmap::Jmap> {
        self.inner.mcp.get().map(|(_, jmap)| jmap)
    }

    pub(crate) fn egress(&self) -> Option<&uwumail_smtp::egress::Egress> {
        self.inner.egress.get()
    }

    /// Fetches calendars and contacts from elsewhere through `transport` instead of the egress.
    /// Only the first call counts.
    pub fn set_dav_transport(&self, transport: Arc<dyn uwumail_dav::client::Transport>) {
        let _ = self.inner.dav_transport.set(transport);
    }

    /// The way to other providers' calendars: the egress's route for fetching, like fetched
    /// mailboxes, or straight out when the server plugged in no egress.
    pub(crate) fn dav_transport(&self) -> Arc<dyn uwumail_dav::client::Transport> {
        if let Some(transport) = self.inner.dav_transport.get() {
            return transport.clone();
        }
        let dialer = match self.egress() {
            Some(egress) => egress.dialer(uwumail_smtp::egress::Purpose::Fetch),
            None => uwumail_smtp::egress::Egress::direct().dialer(uwumail_smtp::egress::Purpose::Fetch),
        };
        Arc::new(uwumail_dav::client::HttpsTransport::new(&dialer))
    }

    /// Counts one request of an account to another provider; `false` past `per_hour` of them.
    pub(crate) fn allow_remote_call(&self, account_id: i64, per_hour: usize) -> bool {
        self.allow_call(account_id, "remote", per_hour)
    }

    /// Counts one call of an account of the kind `kind`; `false` past `per_hour` of them. Each kind
    /// has a budget of its own.
    pub(crate) fn allow_call(&self, account_id: i64, kind: &'static str, per_hour: usize) -> bool {
        let now = health::unix_now();
        let mut calls = self.inner.remote_calls.lock().expect("remote calls poisoned");
        calls.retain(|_, times| times.last().is_some_and(|last| now - last < 3600));
        let times = calls.entry((account_id, kind)).or_default();
        times.retain(|at| now - at < 3600);
        if times.len() >= per_hour {
            return false;
        }
        times.push(now);
        true
    }

    /// Marks a move from another provider as running for this account until the guard is dropped,
    /// or `None` when one is running already: each holds what it fetched in memory until it is
    /// stored (security-audit-0.16.0 PROTOCOLS-12).
    pub(crate) fn start_remote_import(&self, account_id: i64) -> Option<RemoteImportGuard> {
        let running = self.inner.remote_imports.clone();
        if !running.lock().expect("remote imports poisoned").insert(account_id) {
            return None;
        }
        Some(RemoteImportGuard { running, account_id })
    }

    /// Serves `/metrics` to whom `gate` lets in; the server changes the gate with the settings.
    /// Only the first call counts; without one `/metrics` does not exist.
    pub fn set_metrics_gate(&self, gate: Arc<metrics::MetricsGate>) {
        let _ = self.inner.metrics.set(gate);
    }

    pub(crate) fn metrics_gate(&self) -> Option<&Arc<metrics::MetricsGate>> {
        self.inner.metrics.get()
    }

    /// Hands the portal the settings for logging in elsewhere, shared with the server's settings,
    /// and lets the store check directory passwords with them. Only the first call counts.
    pub fn set_external_login(&self, external: Arc<external::ExternalLogin>) {
        if self.inner.external_login.set(external.clone()).is_ok() {
            self.store().set_external_passwords(external);
        }
    }

    /// Logging in elsewhere: what was plugged in, or settings of its own that start switched off.
    pub fn external_login(&self) -> Arc<external::ExternalLogin> {
        self.inner
            .external_login
            .get_or_init(|| {
                let external = Arc::new(external::ExternalLogin::new());
                self.store().set_external_passwords(external.clone());
                external
            })
            .clone()
    }

    /// Asks the OpenID Connect provider through `transport` instead of the egress. Only the first
    /// call counts.
    pub fn set_oidc_transport(&self, transport: Arc<dyn uwumail_dav::client::Transport>) {
        let _ = self.inner.oidc_transport.set(transport);
    }

    /// The way to the OpenID Connect provider: the egress's route for the server's own requests,
    /// https to public addresses only, except for the provider's own host when the admin said it is in
    /// the local network.
    pub(crate) fn oidc_transport(&self) -> Arc<dyn uwumail_dav::client::Transport> {
        let lan = self.external_login().config().oidc.lan_host();
        self.oidc_transport_for(lan.into_iter().collect())
    }

    /// The way to an OpenID Connect provider whose `lan_hosts` may be in the local network.
    pub(crate) fn oidc_transport_for(&self, lan_hosts: Vec<String>) -> Arc<dyn uwumail_dav::client::Transport> {
        if let Some(transport) = self.inner.oidc_transport.get() {
            return transport.clone();
        }
        let dialer = match self.egress() {
            Some(egress) => egress.dialer(uwumail_smtp::egress::Purpose::Updates),
            None => uwumail_smtp::egress::Egress::direct().dialer(uwumail_smtp::egress::Purpose::Updates),
        };
        let public = uwumail_dav::client::HttpsTransport::new(&dialer);
        if lan_hosts.is_empty() {
            return Arc::new(public);
        }
        let lan = uwumail_dav::client::HttpsTransport::new(&dialer.reaching(uwumail_smtp::egress::Reach::Lan));
        Arc::new(external::LanRoute { hosts: lan_hosts, lan: Box::new(lan), public: Box::new(public) })
    }

    pub(crate) fn oauth_attempts(&self) -> &Mutex<HashMap<(&'static str, std::net::IpAddr), Vec<i64>>> {
        &self.inner.oauth_attempts
    }

    pub(crate) fn gateway(&self) -> Option<&Arc<dyn gateway::GatewayBackend>> {
        self.inner.gateway.get()
    }

    /// Lets the portal look after the machine the server runs on. Only the first call counts.
    pub fn set_host(&self, host: Arc<dyn host::HostBackend>) {
        let _ = self.inner.host.set(host);
    }

    pub(crate) fn update_turn(&self) -> &tokio::sync::Mutex<()> {
        &self.inner.update_turn
    }

    pub(crate) fn host(&self) -> Option<&Arc<dyn host::HostBackend>> {
        self.inner.host.get()
    }

    pub(crate) fn settings(&self) -> &WebSettings {
        &self.inner.settings
    }

    pub(crate) fn login_state(&self) -> &login::LoginState {
        &self.inner.login
    }

    pub(crate) fn limiter(&self) -> &Arc<AuthLimiter> {
        &self.inner.limiter
    }

    /// Hands every network the portal turns away to `reporter` as well, so it can be kept out at
    /// the UwUMail Gateway instead of arriving here again.
    pub fn report_blocks_to(&self, reporter: Option<uwumail_smtp::Reporter>) {
        self.inner.limiter.report_to(reporter);
    }

    pub fn router(&self) -> Router {
        let api = Router::new()
            .route("/api/info", get(routes::auth::info))
            // The look of the portal and the webmail, for everyone, logged in or not.
            .route("/branding.css", get(routes::branding::stylesheet))
            .route("/branding/logo", get(routes::branding::logo))
            // Nyu's painted poses, only in the officially built image (routes/nyu.rs).
            .route("/nyu/{name}", get(routes::nyu::file))
            // For Prometheus, off unless switched on (docs/metrics.md).
            .route("/metrics", get(metrics::handler))
            .route("/api/session", get(routes::auth::session))
            .route("/api/auth/login", post(routes::auth::login))
            .route("/api/auth/logout", post(routes::auth::logout))
            .route("/api/auth/second-factor", post(routes::auth::second_factor))
            .route("/api/setup", get(routes::setup::status).post(routes::setup::complete))
            .route("/api/setup/code", post(routes::setup::verify_code))
            .route("/api/setup/backup/look", post(routes::setup::backup_look))
            .route("/api/setup/backup/restore", post(routes::setup::backup_restore))
            .route("/api/admin/setup/check", get(routes::setup::last_check).post(routes::setup::run_check))
            .route("/api/admin/setup/reachability", post(routes::gateway::reachability))
            .route("/api/admin/host", get(routes::host::show))
            .route(
                "/api/admin/gateway",
                get(routes::gateway::show).post(routes::gateway::pair).delete(routes::gateway::forget),
            )
            .route("/api/admin/gateway/cloudflare", post(routes::gateway::cloudflare))
            .route("/api/admin/setup/test-mail", post(routes::setup::send_test_mail))
            .route("/api/admin/setup/test-mail/{id}", get(routes::setup::test_mail_status))
            .route("/api/auth/passkey/options", post(routes::auth::passkey_options))
            .route("/api/auth/passkey", post(routes::auth::passkey_login))
            .route("/api/auth/oidc/start", get(routes::external_login::oidc_start))
            .route("/api/auth/oidc/callback", get(routes::external_login::oidc_callback))
            .route("/api/oauth/authorize", get(routes::oauth::authorize_info).post(routes::oauth::authorize_decide))
            .route("/api/account/oauth-grants", get(routes::oauth::grants))
            .route("/api/account/oauth-grants/{id}", delete(routes::oauth::revoke_grant))
            .route("/api/admin/people/{login}/oauth-grants/{id}", delete(routes::oauth::admin_revoke_grant))
            .route("/api/admin/people/{login}/auth-source", put(routes::external_login::set_auth_source))
            .route("/api/admin/auth/ldap/test", post(routes::external_login::test_ldap))
            .route("/api/admin/auth/oidc/test", post(routes::external_login::test_oidc))
            .route("/api/account", get(routes::account::profile))
            .route("/api/account/preferences", patch(routes::account::update_preferences))
            .route("/api/account/identities", get(routes::account::identities))
            .route("/api/account/identities/{id}", patch(routes::account::update_identity))
            .route("/api/account/signatures", get(routes::signatures::show).put(routes::signatures::update))
            .route("/api/account/webmail", get(routes::webmail::access))
            .route("/api/account/security", get(routes::security::overview))
            .route("/api/account/password", post(routes::security::change_password))
            .route("/api/account/totp", post(routes::security::start_totp).delete(routes::security::disable_totp))
            .route("/api/account/totp/confirm", post(routes::security::confirm_totp))
            .route("/api/account/recovery-codes", post(routes::security::new_recovery_codes))
            .route("/api/account/apps-need-app-password", put(routes::security::set_apps_need_app_password))
            .route("/api/account/app-passwords", post(routes::security::create_app_password))
            .route("/api/account/app-passwords/{id}", delete(routes::security::revoke_app_password))
            .route("/api/account/apple-profiles", post(routes::apps::create_apple_profile))
            .route("/api/apple-profiles/{token}", get(routes::apps::download_apple_profile))
            .route("/mail/config-v1.1.xml", get(routes::apps::autoconfig))
            .route("/.well-known/autoconfig/mail/config-v1.1.xml", get(routes::apps::autoconfig))
            .route("/autodiscover/autodiscover.xml", post(routes::apps::autodiscover))
            .route("/Autodiscover/Autodiscover.xml", post(routes::apps::autodiscover))
            .route(
                "/.well-known/oauth-authorization-server",
                get(routes::oauth::metadata).options(routes::oauth::preflight),
            )
            .route("/.well-known/openid-configuration", get(routes::oauth::metadata).options(routes::oauth::preflight))
            .merge(
                Router::new()
                    .route("/scim/v2/ServiceProviderConfig", get(routes::scim::service_provider_config))
                    .route("/scim/v2/ResourceTypes", get(routes::scim::resource_types))
                    .route("/scim/v2/Schemas", get(routes::scim::schemas))
                    .route("/scim/v2/Users", get(routes::scim::list_users).post(routes::scim::create_user))
                    .route(
                        "/scim/v2/Users/{id}",
                        get(routes::scim::get_user)
                            .put(routes::scim::put_user)
                            .patch(routes::scim::patch_user)
                            .delete(routes::scim::delete_user),
                    )
                    .route("/scim/v2/Groups", get(routes::scim::list_groups).post(routes::scim::create_group))
                    .route(
                        "/scim/v2/Groups/{id}",
                        get(routes::scim::get_group)
                            .put(routes::scim::put_group)
                            .patch(routes::scim::patch_group)
                            .delete(routes::scim::delete_group),
                    )
                    .layer(axum::extract::DefaultBodyLimit::max(routes::scim::MAX_BODY)),
            )
            .route("/oauth/token", post(routes::oauth::token).options(routes::oauth::preflight))
            .route("/oauth/register", post(routes::oauth::register).options(routes::oauth::preflight))
            .route("/oauth/revoke", post(routes::oauth::revoke).options(routes::oauth::preflight))
            .route("/oauth/app-password", post(routes::oauth::app_password).options(routes::oauth::preflight))
            .route("/oauth/jwks", get(routes::oauth::jwks).options(routes::oauth::preflight))
            .route(
                "/oauth/userinfo",
                get(routes::oauth::userinfo).post(routes::oauth::userinfo).options(routes::oauth::preflight),
            )
            .route("/api/account/sessions/{id}", delete(routes::security::end_session))
            .route("/api/account/sessions/end-others", post(routes::security::end_other_sessions))
            .route("/api/account/passkeys/options", post(routes::security::passkey_options))
            .route("/api/account/forwarding", get(routes::mailbox::forwarding))
            .route("/api/account/forwarding/targets", post(routes::mailbox::add_target))
            .route("/api/account/forwarding/targets/{id}", delete(routes::mailbox::remove_target))
            .route("/api/account/forwarding/keep-copy", put(routes::mailbox::set_keep_copy))
            .route("/api/account/vacation", get(routes::mailbox::vacation).put(routes::mailbox::set_vacation))
            .route("/api/account/assist", get(routes::assist::account_view))
            .route("/api/account/assist/providers", post(routes::assist::create_own_provider))
            .route(
                "/api/account/assist/providers/{id}",
                patch(routes::assist::update_own_provider).delete(routes::assist::delete_own_provider),
            )
            .route("/api/account/assist/providers/{id}/models", post(routes::assist::own_models))
            .route("/api/account/assist/providers/{id}/chatgpt/login", post(routes::assist::chatgpt_login))
            .route("/api/account/assist/providers/{id}/chatgpt/poll", post(routes::assist::chatgpt_poll))
            .route("/api/account/assist/settings", put(routes::assist::set_settings))
            .route("/api/account/assist/usage", get(routes::assist::account_usage))
            .route("/api/admin/assist", get(routes::assist::admin_view))
            .route("/api/admin/assist/policy", put(routes::assist::set_policy))
            .route("/api/admin/assist/providers", post(routes::assist::create_provider))
            .route(
                "/api/admin/assist/providers/{id}",
                patch(routes::assist::update_provider).delete(routes::assist::delete_provider),
            )
            .route("/api/admin/assist/providers/{id}/models", post(routes::assist::admin_models))
            .route("/api/admin/assist/usage", get(routes::assist::admin_usage))
            .route("/api/account/ai", get(routes::mcp::show).put(routes::mcp::set_enabled))
            .route("/api/account/ai/connections", get(routes::mcp::connections).post(routes::mcp::create_token))
            .route(
                "/api/account/ai/connections/{id}",
                patch(routes::mcp::update_connection).delete(routes::mcp::delete_connection),
            )
            .route("/api/account/ai/approvals", get(routes::mcp::approvals))
            .route("/api/account/ai/approvals/{id}", get(routes::mcp::approval).post(routes::mcp::decide))
            .route("/api/account/ai/activity", get(routes::mcp::activity))
            .route("/api/account/ai/activity/undo-session", post(routes::mcp::undo_session))
            .route("/api/account/ai/activity/{id}/undo", post(routes::mcp::undo))
            .route("/api/admin/ai/mcp", get(routes::mcp::admin_policy).put(routes::mcp::admin_set_policy))
            .route("/api/admin/people/{login}/ai", get(routes::mcp::admin_account))
            .route("/api/admin/people/{login}/ai/connections/{id}", delete(routes::mcp::admin_disconnect))
            .route("/api/account/fetch", get(routes::fetch::list).post(routes::fetch::create))
            .route("/api/account/fetch/discover", post(routes::fetch::discover))
            .route("/api/account/fetch/provider", post(routes::fetch::detect))
            .route("/api/account/fetch/oauth/start", post(routes::fetch::start_sign_in))
            .route("/api/account/fetch/oauth/callback", get(routes::fetch::oauth_callback))
            .route("/api/account/fetch/oauth/flows/{flow}", get(routes::fetch::sign_in_status))
            .route("/api/account/fetch/{id}", patch(routes::fetch::update).delete(routes::fetch::delete))
            .route("/api/account/fetch/{id}/run", post(routes::fetch::fetch_now))
            .route("/api/account/fetch/{id}/existing", post(routes::fetch::take_existing))
            .route("/api/account/moving", get(routes::moving::list).post(routes::moving::create))
            .route("/api/account/moving/{id}", delete(routes::moving::finish))
            .route("/api/account/moving/{id}/sync", post(routes::moving::sync))
            .route("/api/account/moving/{id}/pause", post(routes::moving::pause))
            .route("/api/account/moving/{id}/skipped", get(routes::moving::skipped))
            .route("/api/account/calendars", get(routes::calendars::list))
            .route("/api/account/calendars/builtin", put(routes::calendars::builtin))
            .route("/api/account/calendars/catalog", get(routes::calendars::catalog))
            .route("/api/account/calendars/{id}/shares", put(routes::calendars::share))
            .route("/api/account/calendars/{id}/shares/{account}", delete(routes::calendars::unshare))
            .route("/api/account/shared-calendars/{id}", delete(routes::calendars::leave))
            .route(
                "/api/account/calendars/import",
                post(routes::calendar_import::import_file)
                    .layer(axum::extract::DefaultBodyLimit::max(routes::calendar_import::MAX_UPLOAD_BYTES)),
            )
            .route("/api/account/calendars/import-url", post(routes::calendar_import::import_url))
            .route("/api/account/calendars/remote", post(routes::calendar_import::import_remote))
            .route("/api/account/calendar-subscriptions", post(routes::calendar_import::subscribe))
            .route(
                "/api/account/calendar-subscriptions/{id}",
                patch(routes::calendar_import::update_subscription).delete(routes::calendar_import::unsubscribe),
            )
            .route("/api/account/calendar-subscriptions/{id}/refresh", post(routes::calendar_import::refresh))
            .route(
                "/api/account/picture",
                get(routes::pictures::own)
                    .put(routes::pictures::upload_own)
                    .patch(routes::pictures::change_own)
                    .delete(routes::pictures::remove_own)
                    .layer(axum::extract::DefaultBodyLimit::max(routes::pictures::MAX_PICTURE_BYTES)),
            )
            .route("/api/account/picture/file", get(routes::pictures::own_file))
            .route(
                "/api/admin/people/{login}/picture",
                get(routes::pictures::service_picture)
                    .put(routes::pictures::upload_service)
                    .patch(routes::pictures::change_service)
                    .delete(routes::pictures::remove_service)
                    .layer(axum::extract::DefaultBodyLimit::max(routes::pictures::MAX_PICTURE_BYTES)),
            )
            .route("/api/admin/people/{login}/picture/file", get(routes::pictures::service_file_get))
            .route(
                "/api/admin/domains/{name}/groups/{local}/picture",
                get(routes::pictures::group_picture)
                    .put(routes::pictures::upload_group)
                    .patch(routes::pictures::change_group)
                    .delete(routes::pictures::remove_group)
                    .layer(axum::extract::DefaultBodyLimit::max(routes::pictures::MAX_PICTURE_BYTES)),
            )
            .route("/api/admin/domains/{name}/groups/{local}/picture/file", get(routes::pictures::group_file))
            .route(
                "/api/admin/domains/{name}/logo",
                get(routes::pictures::domain_logo)
                    .put(routes::pictures::upload_domain_logo)
                    .delete(routes::pictures::remove_domain_logo)
                    .layer(axum::extract::DefaultBodyLimit::max(routes::pictures::MAX_PICTURE_BYTES)),
            )
            .route("/api/admin/domains/{name}/logo/file", get(routes::pictures::domain_logo_file))
            .route("/api/admin/domains/{name}/public-pictures", put(routes::pictures::set_domain_public))
            .route("/api/admin/pictures", get(routes::pictures::server).put(routes::pictures::set_server))
            .route("/api/account/addresses", get(routes::own::addresses))
            .route("/api/account/aliases", post(routes::own::create_alias))
            .route("/api/account/aliases/{address}", delete(routes::own::delete_alias))
            .route("/api/account/masked", get(routes::masked::list).post(routes::masked::create))
            .route("/api/account/masked/{id}", patch(routes::masked::update).delete(routes::masked::delete))
            .route("/api/account/storage", get(routes::own::storage))
            .route("/api/account/sharing", get(routes::sharing::show))
            .route("/api/account/sharing/{mailbox}", put(routes::sharing::share))
            .route("/api/account/sharing/{mailbox}/{login}", delete(routes::sharing::unshare))
            .route("/api/account/greylist", get(routes::greylist::waiting))
            .route("/api/account/greylist/{id}", post(routes::greylist::decide))
            .route("/api/account/spam", get(routes::spam::account_overview))
            .route("/api/account/spam/learn-folders", post(routes::spam::account_learn))
            .route("/api/account/spam/limits", put(routes::spam::account_set_limits))
            .route(
                "/api/account/spam/senders",
                get(routes::spam::account_senders).post(routes::spam::account_add_sender),
            )
            .route("/api/account/spam/senders/{id}", delete(routes::spam::account_remove_sender))
            .route("/api/account/spam/rules", get(routes::rules::account_list).post(routes::rules::account_create))
            .route("/api/account/spam/rules/bulk", post(routes::rules::account_bulk))
            .route("/api/account/spam/rules/findings", get(routes::rules::account_findings))
            .route("/api/account/spam/rules/check", post(routes::rules::account_check))
            .route("/api/account/spam/rules/import", post(routes::rules::account_import))
            .route("/api/account/spam/rules/export", get(routes::rules::account_export))
            .route("/api/account/spam/rules/{type}/{id}", patch(routes::rules::account_change))
            .route("/api/account/spam/words", get(routes::words::account_words).post(routes::words::account_add_words))
            .route("/api/account/spam/words/{id}", delete(routes::words::account_remove_word))
            .route("/api/account/spam/word-sources", post(routes::words::account_subscribe))
            .route("/api/account/spam/word-sources/{id}", delete(routes::words::account_unsubscribe))
            .route("/api/account/spam/word-sources/{id}/refresh", post(routes::words::account_refresh_source))
            .route("/api/account/mailboxes/{role}/empty", post(routes::own::empty_mailbox))
            .route("/api/forwarding-links/{token}", get(routes::mailbox::show_link))
            .route("/api/forwarding-links/{token}/confirm", post(routes::mailbox::confirm_link))
            .route("/api/forwarding-links/{token}/decline", post(routes::mailbox::decline_link))
            .route("/api/account/passkeys", post(routes::security::add_passkey))
            .route("/api/account/passkeys/{id}", delete(routes::security::remove_passkey))
            .route("/api/password-links/{token}", get(routes::links::show).post(routes::links::choose))
            .route("/api/admin/overview", get(routes::admin::overview))
            .route("/api/admin/alerts", get(routes::alerts::list))
            .route("/api/admin/alerts/{id}/acknowledge", post(routes::alerts::acknowledge))
            .route("/api/admin/stats", get(routes::stats::show))
            .route("/api/admin/microsoft/issues", get(routes::microsoft::issues))
            .route("/api/admin/microsoft/issues/{id}/resolve", post(routes::microsoft::resolve))
            .route("/api/admin/microsoft/checklist", get(routes::microsoft::checklist).post(routes::microsoft::check))
            .route("/api/admin/health", get(routes::admin::health))
            .route("/api/admin/health/check", post(routes::admin::check_health))
            .route("/api/admin/updates", get(routes::updates::show).put(routes::updates::save))
            .route("/api/admin/updates/check", post(routes::updates::check))
            .route("/api/admin/updates/run", post(routes::updates::start))
            .route("/api/admin/updates/run/step", post(routes::updates::step))
            .route("/api/admin/backups", get(routes::backups::show).put(routes::backups::save))
            .route("/api/admin/backups/test", post(routes::backups::test))
            .route("/api/admin/backups/forget-host-key", post(routes::backups::forget_host_key))
            .route("/api/admin/backups/run", post(routes::backups::run))
            .route("/api/admin/backups/snapshots", get(routes::backups::snapshots))
            .route("/api/admin/backups/restore", post(routes::backups::restore).delete(routes::backups::forget_restore))
            .route("/api/admin/backups/recovery-key", post(routes::backups::recovery_key))
            .route("/api/admin/backups/mailbox", delete(routes::backups::close_snapshot))
            .route("/api/admin/backups/mailbox/open", post(routes::backups::open_snapshot))
            .route("/api/admin/backups/mailbox/restore", post(routes::backups::restore_mailbox))
            .route(
                "/api/admin/moves",
                get(routes::moves::list)
                    .post(routes::moves::create)
                    .layer(axum::extract::DefaultBodyLimit::max(routes::moves::MAX_LIST_BYTES)),
            )
            .route("/api/admin/moves/discover", post(routes::moves::discover))
            .route(
                "/api/admin/moves/csv",
                post(routes::moves::read_csv)
                    .layer(axum::extract::DefaultBodyLimit::max(routes::moves::MAX_LIST_BYTES)),
            )
            .route(
                "/api/admin/moves/{id}",
                get(routes::moves::detail).patch(routes::moves::change).delete(routes::moves::remove),
            )
            .route("/api/admin/moves/{id}/pause", post(routes::moves::pause))
            .route("/api/admin/moves/{id}/resume", post(routes::moves::resume))
            .route("/api/admin/moves/{id}/finish", post(routes::moves::finish))
            .route("/api/admin/moves/{id}/mx", post(routes::moves::mx))
            .route("/api/admin/moves/{id}/links", post(routes::moves::links))
            .route(
                "/api/admin/moves/{id}/mailboxes",
                post(routes::moves::add_mailboxes)
                    .layer(axum::extract::DefaultBodyLimit::max(routes::moves::MAX_LIST_BYTES)),
            )
            .route("/api/admin/moves/{id}/mailboxes/{mailbox}", delete(routes::moves::remove_mailbox))
            .route("/api/admin/moves/{id}/mailboxes/{mailbox}/retry", post(routes::moves::retry_mailbox))
            .route("/api/admin/moves/{id}/mailboxes/{mailbox}/pause", post(routes::moves::pause_mailbox))
            .route("/api/admin/moves/{id}/mailboxes/{mailbox}/skipped", get(routes::moves::skipped_mailbox))
            .route(
                "/api/admin/moves/{id}/mailboxes/{mailbox}/import",
                post(routes::moves::upload)
                    .layer(axum::extract::DefaultBodyLimit::max(routes::moves::MAX_UPLOAD_BYTES)),
            )
            .route("/api/admin/domains", get(routes::domains::list).post(routes::domains::create))
            .route("/api/admin/domains/{name}", get(routes::domains::detail).delete(routes::domains::remove))
            .route("/api/admin/domains/{name}/catch-all", put(routes::domains::set_catch_all))
            .route(
                "/api/admin/domains/{name}/signature",
                get(routes::signatures::show_domain).put(routes::signatures::update_domain),
            )
            .route("/api/admin/domains/{name}/forwards", put(routes::domains::set_forward_address))
            .route("/api/admin/domains/{name}/forwards/{local}", delete(routes::domains::remove_forward_address))
            .route("/api/admin/domains/{name}/self-service", put(routes::own::set_domain_self_service))
            .route("/api/admin/domains/{name}/check", post(routes::domains::check))
            .route("/api/admin/domains/{name}/mta-sts", put(routes::reports::set_mode))
            .route("/api/admin/domains/{name}/reports", get(routes::reports::domain_reports))
            .route("/api/admin/reports", get(routes::reports::overview))
            .route("/api/admin/reports/sent", get(routes::reports::sent))
            .route("/api/admin/domains/{name}/reports/{kind}", get(routes::reports::list))
            .route("/api/admin/domains/{name}/reports/{kind}/{id}", get(routes::reports::detail))
            .route("/.well-known/mta-sts.txt", get(routes::reports::policy))
            .route("/api/admin/domains/{name}/dns/cloudflare", post(routes::domains::cloudflare))
            .route("/api/admin/domains/{name}/bimi", get(routes::bimi::show).put(routes::bimi::update))
            .route("/api/admin/domains/{name}/bimi/logo.svg", get(routes::bimi::preview))
            .route(
                "/api/admin/domains/{name}/bimi/svg",
                put(routes::bimi::upload)
                    .delete(routes::bimi::remove_svg)
                    .layer(axum::extract::DefaultBodyLimit::max(4 * uwumail_smtp::bimi::MAX_SVG_INPUT)),
            )
            .route(
                "/api/admin/domains/{name}/bimi/certificate",
                put(routes::bimi::upload_certificate).delete(routes::bimi::remove_certificate),
            )
            .route("/api/admin/domains/{name}/bimi/check", post(routes::bimi::check))
            // BIMI logos and certificates, for every receiver (docs/bimi.md).
            .route("/bimi/{file}", get(routes::bimi::public_file))
            .route("/api/admin/domains/{name}/dkim/rotate", post(routes::domains::rotate_keys))
            .route("/api/admin/domains/{name}/dkim/activate", post(routes::domains::activate_keys))
            .route("/api/admin/domains/{name}/dkim/{selector}", delete(routes::domains::remove_key))
            .route("/api/admin/audit", get(routes::admin::audit))
            .route("/api/admin/queue", get(routes::queue::list))
            .route("/api/admin/queue/refused", get(routes::queue::refused).delete(routes::queue::clear_refused))
            .route("/api/admin/queue/refused/{id}/resend", post(routes::queue::resend_refused))
            .route("/api/admin/queue/{id}/retry", post(routes::queue::retry))
            .route("/api/admin/queue/{id}", delete(routes::queue::drop))
            .route("/api/admin/logs", get(routes::queue::logs))
            .route("/api/admin/blocks", get(routes::blocks::list))
            .route("/api/admin/blocks/unblock", post(routes::blocks::unblock))
            .route("/api/admin/blocks/exempt", put(routes::blocks::set_exempt))
            .route("/api/admin/honeypot", get(routes::honeypot::overview))
            .route("/api/admin/honeypot/mails/{event_id}", get(routes::honeypot::mail))
            .route("/api/admin/honeypot/decoys", post(routes::honeypot::add_decoy))
            .route("/api/admin/honeypot/decoys/{login}", delete(routes::honeypot::delete_decoy))
            .route("/api/admin/honeypot/baits", post(routes::honeypot::add_bait))
            .route("/api/admin/honeypot/baits/{login}", delete(routes::honeypot::delete_bait))
            .route("/api/admin/honeypot/unblock", post(routes::honeypot::unblock))
            .route("/api/admin/honeypot/trap-blocks/delete", post(routes::honeypot::delete_trap_block))
            .route("/api/admin/sending/suspensions", get(routes::sending::suspensions))
            .route("/api/admin/sending/suspensions/{account_id}/lift", post(routes::sending::lift))
            .route("/api/admin/abuse-reports", get(routes::sending::abuse_reports))
            .route("/api/admin/logs/loki", get(routes::settings::loki_status))
            .route("/api/admin/logs/loki/test", post(routes::settings::loki_test))
            .route("/api/admin/settings", get(routes::settings::show).patch(routes::settings::update))
            .route(
                "/api/admin/branding/logo",
                axum::routing::put(routes::branding::upload_logo).delete(routes::branding::remove_logo),
            )
            .route("/api/admin/branding/palette", get(routes::branding::preview))
            .route("/api/admin/egress", get(routes::egress::show))
            .route("/api/admin/egress/test", post(routes::egress::test))
            .route(
                "/api/admin/uwuauth",
                get(routes::uwuauth::status).post(routes::uwuauth::pair).delete(routes::uwuauth::unpair),
            )
            .route("/api/admin/vpn", get(routes::vpn::show).put(routes::vpn::save))
            .route("/api/admin/vpn/apply", post(routes::vpn::apply))
            .route("/api/admin/vpn/stop", post(routes::vpn::stop))
            .route("/api/admin/vpn/remove", post(routes::vpn::remove))
            .route("/api/admin/vpn/files", post(routes::vpn::files))
            .route("/api/admin/vpn/use-gluetun", post(routes::vpn::use_gluetun))
            .route("/api/admin/spam", get(routes::spam::admin_overview))
            .route("/api/admin/spam/learn-folders", post(routes::spam::admin_learn))
            .route("/api/admin/spam/log", get(routes::spam::admin_log).delete(routes::spam::admin_clear_log))
            .route(
                "/api/admin/spam/senders",
                get(routes::spam::admin_senders_view).post(routes::spam::admin_add_sender),
            )
            .route("/api/admin/spam/senders/{id}", delete(routes::spam::admin_remove_sender))
            .route("/api/admin/spam/rules", get(routes::rules::admin_list).post(routes::rules::admin_create))
            .route("/api/admin/spam/rules/bulk", post(routes::rules::admin_bulk))
            .route("/api/admin/spam/rules/findings", get(routes::rules::admin_findings))
            .route("/api/admin/spam/rules/check", post(routes::rules::admin_check))
            .route("/api/admin/spam/rules/import", post(routes::rules::admin_import))
            .route("/api/admin/spam/rules/export", get(routes::rules::admin_export))
            .route("/api/admin/spam/rules/{type}/{id}", patch(routes::rules::admin_change))
            .route("/api/admin/spam/scopes", get(routes::rules::admin_scopes))
            .route("/api/admin/spam/words", get(routes::words::admin_words).post(routes::words::admin_add_words))
            .route("/api/admin/spam/words/{id}", delete(routes::words::admin_remove_word))
            .route("/api/admin/spam/word-sources", post(routes::words::admin_subscribe))
            .route("/api/admin/spam/word-sources/{id}", delete(routes::words::admin_unsubscribe))
            .route("/api/admin/spam/word-sources/{id}/refresh", post(routes::words::admin_refresh_source))
            .route("/api/admin/spam/antivirus", get(routes::spam::admin_antivirus))
            .route("/api/admin/spam/antivirus/test", post(routes::spam::admin_antivirus_test))
            .route("/api/admin/spam/feeds", get(routes::words::admin_feeds))
            .route("/api/admin/spam/feeds/{key}/refresh", post(routes::words::admin_refresh_feed))
            .route("/api/admin/people", get(routes::people::list).post(routes::people::create))
            .route(
                "/api/admin/people/{login}",
                get(routes::people::detail).patch(routes::people::update).delete(routes::people::trash),
            )
            .route("/api/admin/people/{login}/restore", post(routes::people::restore))
            .route("/api/admin/people/{login}/purge", post(routes::people::purge))
            .route("/api/admin/people/{login}/password-link", post(routes::people::password_link))
            .route("/api/admin/people/{login}/password", put(routes::people::set_password))
            .route("/api/admin/people/{login}/reset-second-factors", post(routes::people::reset_second_factors))
            .route("/api/admin/people/{login}/external-forwarding", put(routes::mailbox::set_external_forwarding))
            .route("/api/admin/people/{login}/alias-limit", put(routes::own::set_alias_limit))
            .route("/api/admin/people/{login}/send-as-domains", put(routes::people::set_send_as_domains))
            .route("/api/admin/people/{login}/app-passwords", post(routes::people::create_app_password))
            .route("/api/admin/people/{login}/app-passwords/{id}", delete(routes::people::revoke_app_password))
            .route("/api/admin/people/{login}/aliases", post(routes::people::add_alias))
            .route("/api/admin/people/{login}/aliases/{address}", delete(routes::people::remove_alias))
            .route("/api/admin/domains/{name}/groups", post(routes::groups::create_group))
            .route(
                "/api/admin/domains/{name}/groups/{local}",
                patch(routes::groups::update_group).delete(routes::groups::remove_group),
            )
            .route("/api/admin/domains/{name}/masked-policy", put(routes::domains::set_masked_policy))
            .route("/api/admin/domains/{name}/kind", put(routes::domains::set_kind))
            .route("/api/admin/people/{login}/masked-policy", put(routes::people::set_masked_policy))
            .route(
                "/api/admin/shared-mailboxes",
                get(routes::groups::shared_mailboxes).post(routes::groups::create_shared_mailbox),
            )
            .route("/api/admin/shared-mailboxes/{login}/members", put(routes::groups::set_shared_mailbox_members))
            .route(
                "/api/admin/people/{login}/shared-mailbox",
                post(routes::groups::make_shared_mailbox).delete(routes::groups::end_shared_mailbox),
            )
            .route("/api", get(routes::not_found))
            .route(
                "/api/{*rest}",
                get(routes::not_found)
                    .post(routes::not_found)
                    .patch(routes::not_found)
                    .put(routes::not_found)
                    .delete(routes::not_found),
            )
            .with_state(self.clone());

        let mut app = Router::new();
        if Web::has_app() {
            for path in [
                "/",
                "/login",
                "/setup",
                "/password/{token}",
                "/forwarding/{token}",
                // The consent page of the OAuth provider (docs/oauth.md).
                "/oauth/authorize",
                "/account",
                "/account/{*rest}",
                "/admin",
                "/admin/{*rest}",
            ] {
                app = app.route(path, get(routes::app_page));
            }
            app = app.route("/assets/{*path}", get(routes::asset));
            for file in assets::root_files() {
                app = app.route(file.path, get(move || async move { assets::respond(file) }));
            }
        }
        // The webmail is a second app under /mail, built from its own repository. It routes
        // itself, so every path below hands out the same page.
        if assets::has_webmail() {
            app = app.route("/mail", get(routes::webmail::page));
            // With the slash as well. It is the address the webmail is built with, so it is what a
            // bookmark and a link from the page itself hold — and a wildcard wants at least one
            // character after the slash, so neither route would have caught it on its own.
            app = app.route("/mail/", get(routes::webmail::page));
            // One wildcard for everything below: the handler tells a file of the build from a
            // path the webmail routes itself. Two overlapping wildcards would not be allowed here.
            app = app.route("/mail/{*rest}", get(routes::webmail::below));
        }
        // The webmail routes need the state; the portal ones do not, so it is applied once here.
        api.merge(app.with_state(self.clone()))
            .layer(axum::middleware::from_fn_with_state(self.clone(), routes::honeypot::fake_portal))
    }
}
