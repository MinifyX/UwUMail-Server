//! Configuration from a TOML file, overridable with `UWUMAIL_*` environment variables.
//!
//! Nested keys use a double underscore: `UWUMAIL_TLS__MODE=self-signed`.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::Deserialize;
use uwumail_smtp::egress::EgressConfig;
use uwumail_smtp::{DeliveryConfig, SmtpConfig, SpamConfig, ToneConfig};

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Public name of this server, e.g. `mail.example.com`. Used in SMTP greetings,
    /// Received headers, MX records and the TLS certificate.
    pub hostname: String,
    pub data_dir: PathBuf,
    pub listen: ListenConfig,
    pub tls: TlsConfig,
    pub http: HttpConfig,
    pub smtp: SmtpConfig,
    pub spam: SpamConfig,
    pub delivery: DeliveryConfig,
    pub tone: ToneConfig,
    /// Name, colour and mascot shown instead of UwUMail's own.
    pub brand: uwumail_smtp::BrandConfig,
    pub gateway: GatewayConfig,
    /// How a message's remote pictures leave the server: straight, or through a VPN's proxy.
    pub egress: EgressConfig,
    /// Reading the text in pictures with Tesseract (docs/jmap-image-text.md).
    pub ocr: uwumail_jmap::ocr::OcrConfig,
    pub log: LogConfig,
    /// What the server reports to other domains: daily TLS reports (RFC 8460).
    pub reports: uwumail_smtp::ReportsConfig,
    /// Prometheus metrics under `/metrics`; the admin panel can change this part.
    pub metrics: uwumail_web::MetricsConfig,
    /// Logging in to the portal at an OpenID Connect provider or with an LDAP directory's password
    /// (docs/login-oidc-ldap.md).
    pub auth: uwumail_web::AuthConfig,
    /// Fetched mailboxes: the clients for signing in at Microsoft and Google (docs/fetch.md).
    pub fetch: FetchConfig,
    /// Parcels found in mail, for the whole server (docs/jmap-shipments.md).
    pub shipments: ShipmentsConfig,
    /// Filing documents to Paperless-ngx and Papra (docs/jmap-uwudocs.md).
    pub filing: FilingConfig,
    /// News: feeds fetched by the server, off unless an admin turns it on (docs/news.md).
    pub news: uwumail_store::NewsConfig,
}

/// `[shipments]` in the configuration.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShipmentsConfig {
    /// Off: no parcels are found, served or shown for anyone; the ones stored stay for later.
    pub enabled: bool,
    /// `[shipments.lookup]`: asking the carriers by number, off unless an admin turns it on.
    pub lookup: uwumail_smtp::parcels::LookupConfig,
}

impl Default for ShipmentsConfig {
    fn default() -> Self {
        ShipmentsConfig { enabled: true, lookup: Default::default() }
    }
}

/// `[filing]` in the configuration.
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FilingConfig {
    /// People's Paperless-ngx or Papra may be in the local network. Off by default.
    pub allow_private: bool,
}

/// `[fetch]` in the configuration.
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FetchConfig {
    pub oauth: uwumail_smtp::provider_oauth::FetchOAuthConfig,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            hostname: String::new(),
            data_dir: PathBuf::from("/data"),
            listen: ListenConfig::default(),
            tls: TlsConfig::default(),
            http: HttpConfig::default(),
            smtp: SmtpConfig::default(),
            spam: SpamConfig::default(),
            delivery: DeliveryConfig::default(),
            tone: ToneConfig::default(),
            brand: uwumail_smtp::BrandConfig::default(),
            gateway: GatewayConfig::default(),
            egress: EgressConfig::default(),
            ocr: uwumail_jmap::ocr::OcrConfig::default(),
            log: LogConfig::default(),
            reports: uwumail_smtp::ReportsConfig::default(),
            metrics: uwumail_web::MetricsConfig::default(),
            auth: uwumail_web::AuthConfig::default(),
            fetch: FetchConfig::default(),
            shipments: ShipmentsConfig::default(),
            filing: FilingConfig::default(),
            news: uwumail_store::NewsConfig::default(),
        }
    }
}

/// A UwUMail Gateway in front of this server.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GatewayConfig {
    /// The pairing code from `uwumail-gateway code`. Used once; afterwards the pairing lives in the
    /// database, so the code may stay here.
    pub code: String,
}

/// Addresses to listen on. An empty string turns a listener off.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ListenConfig {
    pub smtp: String,
    pub submission: String,
    pub submissions: String,
    /// IMAP over TLS for mail apps.
    pub imaps: String,
    /// ManageSieve for mail rules (RFC 5804), with STARTTLS.
    pub managesieve: String,
    pub http: String,
    pub https: String,
    /// Plain HTTP for running behind a reverse proxy that terminates TLS.
    pub proxy: String,
}

impl Default for ListenConfig {
    fn default() -> Self {
        ListenConfig {
            smtp: "[::]:25".into(),
            submission: "[::]:587".into(),
            submissions: "[::]:465".into(),
            imaps: "[::]:993".into(),
            managesieve: "[::]:4190".into(),
            http: "[::]:80".into(),
            https: "[::]:443".into(),
            proxy: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TlsMode {
    /// Let's Encrypt (or another ACME CA) through the HTTP challenge on port 80.
    #[default]
    Acme,
    /// Certificate and key files managed elsewhere, e.g. by a reverse proxy. Reloaded on change.
    Files,
    /// A generated certificate. Only for testing: other servers and apps will complain.
    SelfSigned,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TlsConfig {
    pub mode: TlsMode,
    /// Contact for expiry notices from the certificate authority.
    pub acme_email: String,
    pub acme_directory: String,
    pub cert_file: PathBuf,
    pub key_file: PathBuf,
}

impl Default for TlsConfig {
    fn default() -> Self {
        TlsConfig {
            mode: TlsMode::Acme,
            acme_email: String::new(),
            acme_directory: "https://acme-v02.api.letsencrypt.org/directory".into(),
            cert_file: PathBuf::new(),
            key_file: PathBuf::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpConfig {
    /// Reverse proxies whose X-Forwarded-For and X-Forwarded-Proto headers are believed.
    pub trusted_proxies: Vec<String>,
    /// Whether the webmail is served under `/mail`. On where a webmail was built into the
    /// binary at all; an admin can switch it off for the whole server, and each account has its
    /// own switch on top of this one.
    pub webmail: bool,
}

impl Default for HttpConfig {
    fn default() -> Self {
        HttpConfig { trusted_proxies: Vec::new(), webmail: true }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LogConfig {
    pub format: LogFormat,
    /// `error`, `warn`, `info`, `debug` or `trace`.
    pub level: String,
    /// Sending the log to Grafana Loki. The admin panel can change this part.
    pub loki: uwumail_web::LokiConfig,
}

impl Default for LogConfig {
    fn default() -> Self {
        LogConfig { format: LogFormat::Text, level: "info".into(), loki: uwumail_web::LokiConfig::default() }
    }
}

impl Config {
    pub fn load(path: Option<&Path>) -> anyhow::Result<Config> {
        Self::load_with_overlay(path, &serde_json::Value::Null)
    }

    /// Like [`Config::load`], with settings from the admin panel underneath: the file and the
    /// environment still win.
    pub fn load_with_overlay(path: Option<&Path>, overlay: &serde_json::Value) -> anyhow::Result<Config> {
        let mut figment = Figment::new();
        if overlay.is_object() {
            figment = figment.merge(Serialized::defaults(overlay));
        }
        figment = figment.merge(Self::file_and_environment(path)?);
        let mut config: Config = figment.extract().context("the configuration is invalid")?;
        config.hostname = config.hostname.trim().trim_end_matches('.').to_ascii_lowercase();
        Ok(config)
    }

    /// Only the config file and the `UWUMAIL_*` variables, to see which settings they fix.
    pub fn file_and_environment(path: Option<&Path>) -> anyhow::Result<Figment> {
        let mut figment = Figment::new();
        if let Some(path) = path {
            if !path.exists() {
                bail!("the config file {} does not exist", path.display());
            }
            figment = figment.merge(Toml::file(path));
        }
        // compose.yaml hands the egress variables over even when .env leaves them empty. Empty there means
        // "not set here", so the admin panel can still set them.
        let empty: Vec<String> = std::env::vars()
            .filter_map(|(name, value)| {
                let key = name.strip_prefix("UWUMAIL_")?;
                (key.to_ascii_uppercase().starts_with("EGRESS__") && value.trim().is_empty()).then(|| key.to_owned())
            })
            .collect();
        let env = Env::prefixed("UWUMAIL_")
            .filter(move |key| !empty.iter().any(|name| key.as_str().eq_ignore_ascii_case(name)))
            .split("__")
            .ignore(&["config"]);
        Ok(figment.merge(env))
    }

    /// Checks what cannot be expressed in types.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.hostname.is_empty() {
            bail!("set `hostname` (or UWUMAIL_HOSTNAME) to the public name of this server, e.g. mail.example.com");
        }
        uwumail_store::normalize_domain(&self.hostname)
            .map_err(|_| anyhow::anyhow!("`hostname` '{}' is not a valid host name", self.hostname))?;
        self.brand.validate().map_err(|err| anyhow::anyhow!(err))?;
        if self.tls.mode == TlsMode::Files
            && (self.tls.cert_file.as_os_str().is_empty() || self.tls.key_file.as_os_str().is_empty())
        {
            bail!("TLS mode `files` needs `tls.cert_file` and `tls.key_file`");
        }
        // The spam thresholds only make sense in this order: greylisting below Junk, refusing above it.
        if !(self.spam.junk_score.is_finite() && self.spam.greylist_score.is_finite()) {
            bail!("`spam.junk_score` and `spam.greylist_score` have to be numbers");
        }
        if self.spam.greylist_score > self.spam.junk_score {
            bail!(
                "`spam.greylist_score` ({}) is above `spam.junk_score` ({}), so nothing would ever be greylisted",
                self.spam.greylist_score,
                self.spam.junk_score
            );
        }
        if let Some(reject) = self.spam.reject_score
            && !(reject.is_finite() && reject >= self.spam.junk_score)
        {
            bail!(
                "`spam.reject_score` ({reject}) is below `spam.junk_score` ({}): mail meant for Junk would be refused",
                self.spam.junk_score
            );
        }
        if !self.gateway.code.trim().is_empty() {
            uwumail_tunnel::PairingCode::parse(&self.gateway.code)
                .map_err(|err| anyhow::anyhow!("`gateway.code`: {err}"))?;
        }
        uwumail_smtp::IpNetwork::parse_list(&self.http.trusted_proxies)
            .map_err(|err| anyhow::anyhow!("`http.trusted_proxies`: {err}"))?;
        self.log.loki.target(&self.hostname).map_err(|err| anyhow::anyhow!(err))?;
        uwumail_smtp::egress::Egress::check(&self.egress).map_err(|err| anyhow::anyhow!(err))?;
        self.metrics.check().map_err(|err| anyhow::anyhow!(err))?;
        self.auth.validate().map_err(|err| anyhow::anyhow!(err))?;
        uwumail_news::Allowlist::parse(&self.news.allowlist)
            .map_err(|err| anyhow::anyhow!("`news.allowlist`: {err}"))?;
        if !(5..=1440).contains(&self.news.min_interval_minutes) || self.news.max_sources == 0 {
            bail!("`news.min_interval_minutes` has to be 5 to 1440 and `news.max_sources` at least 1");
        }
        // Behind a reverse proxy the challenge arrives through the proxy listener instead of port 80.
        if self.tls.mode == TlsMode::Acme && self.listen.http.is_empty() && self.listen.proxy.is_empty() {
            bail!(
                "TLS mode `acme` needs the HTTP listener on port 80 (or a proxy listener) for the certificate challenge"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_and_environment_merge() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("uwumail.toml");
        std::fs::write(
            &path,
            "hostname = \"Mail.Example.org.\"\n[tls]\nmode = \"self-signed\"\n[delivery.routes]\n\"b.test\" = \"127.0.0.1:2525\"\n",
        )
        .unwrap();
        let config = Config::load(Some(&path)).unwrap();
        assert_eq!(config.hostname, "mail.example.org");
        assert_eq!(config.tls.mode, TlsMode::SelfSigned);
        assert_eq!(config.delivery.routes["b.test"], "127.0.0.1:2525");
        assert_eq!(config.listen.smtp, "[::]:25");
        assert_eq!(config.listen.managesieve, "[::]:4190");
        config.validate().unwrap();
    }

    #[test]
    #[allow(clippy::result_large_err)]
    fn empty_egress_variables_leave_the_setting_to_the_admin_panel() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("UWUMAIL_HOSTNAME", "mail.example.org");
            jail.set_env("UWUMAIL_EGRESS__PROXY", "");
            jail.set_env("UWUMAIL_EGRESS__FALLBACK", "direct");
            let fixed = Config::file_and_environment(None).unwrap();
            assert!(!fixed.contains("egress.proxy"), "empty means not set here");
            assert!(fixed.contains("egress.fallback"));
            let overlay = serde_json::json!({ "egress": { "proxy": "http://gluetun:8888", "fetch": true } });
            let config = Config::load_with_overlay(None, &overlay).unwrap();
            assert_eq!(config.egress.proxy, "http://gluetun:8888");
            assert!(config.egress.fetch && config.egress.pictures && !config.egress.updates);
            assert_eq!(config.egress.fallback, uwumail_smtp::egress::Fallback::Direct, "the environment wins");
            Ok(())
        });
    }

    #[test]
    fn admin_panel_settings_sit_under_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("uwumail.toml");
        std::fs::write(
            &path,
            "hostname = \"mail.example.org\"
[tone]
language = \"de\"
",
        )
        .unwrap();
        let overlay = serde_json::json!({
            "tone": { "language": "en", "external": "light" },
            "filing": { "allow_private": true },
            "delivery": { "relay": { "host": "relay.example.net", "port": 465, "security": "tls" } },
        });
        let config = Config::load_with_overlay(Some(&path), &overlay).unwrap();
        assert_eq!(config.tone.language, uwumail_smtp::Language::De, "the file wins");
        assert_eq!(config.tone.external, uwumail_smtp::ExternalTone::Light);
        assert!(config.filing.allow_private && !Config::default().filing.allow_private);
        let relay = config.delivery.relay.unwrap();
        assert_eq!((relay.host.as_str(), relay.port), ("relay.example.net", 465));

        let fixed = Config::file_and_environment(Some(&path)).unwrap();
        assert!(fixed.contains("tone.language"));
        assert!(!fixed.contains("tone.external"));
    }

    /// The configuration with one setting read the way an environment variable's text is, without
    /// touching the environment other tests read.
    fn with_env_text(key: &str, text: &str) -> anyhow::Result<Config> {
        let value: figment::value::Value = text.parse().expect("any text is a value");
        Figment::new()
            .merge(Serialized::default("hostname", "mail.example.org"))
            .merge(Serialized::default(key, value))
            .extract()
            .context("the configuration is invalid")
    }

    #[test]
    fn lists_from_the_environment_need_brackets() {
        let config = with_env_text("http.trusted_proxies", "[172.30.25.2, 10.0.0.0/8]").unwrap();
        assert_eq!(config.http.trusted_proxies, ["172.30.25.2", "10.0.0.0/8"]);
        config.validate().unwrap();
        assert!(with_env_text("http.trusted_proxies", "[]").unwrap().http.trusted_proxies.is_empty());
        assert!(with_env_text("http.trusted_proxies", "172.30.25.2").is_err(), "one address is not a list");
        assert!(with_env_text("http.trusted_proxies", "").is_err(), "and neither is nothing");

        // A listener address starts like a list and is still taken as text.
        assert_eq!(with_env_text("listen.proxy", "[::]:8080").unwrap().listen.proxy, "[::]:8080");
        assert_eq!(with_env_text("gateway.code", "").unwrap().gateway.code, "");
        assert_eq!(with_env_text("listen.managesieve", "").unwrap().listen.managesieve, "", "switched off");
    }

    #[test]
    fn metrics_need_a_token_or_networks_once_they_are_on() {
        let with = |metrics: serde_json::Value| {
            let overlay = serde_json::json!({ "hostname": "mail.example.org", "metrics": metrics });
            Config::load_with_overlay(None, &overlay).unwrap()
        };
        assert!(!with(serde_json::json!({})).metrics.enabled, "off unless switched on");
        let error = with(serde_json::json!({ "enabled": true })).validate().unwrap_err().to_string();
        assert!(error.contains("metrics.token"), "{error}");
        with(serde_json::json!({ "enabled": true, "token": "a-long-enough-metrics-token" })).validate().unwrap();
        let networks = with(serde_json::json!({ "enabled": true, "allowed_networks": ["127.0.0.1/32"] }));
        networks.validate().unwrap();
        let error = with(serde_json::json!({ "allowed_networks": ["10.0.0.0/40"] })).validate().unwrap_err();
        assert!(error.to_string().contains("allowed_networks"), "{error}");
        let from_env = with_env_text("metrics.allowed_networks", "[10.0.0.0/8]").unwrap();
        assert_eq!(from_env.metrics.allowed_networks, ["10.0.0.0/8"]);
    }

    #[test]
    fn the_egress_proxy_is_checked_before_the_server_starts() {
        let config = with_env_text("egress.proxy", "http://gluetun:8888").unwrap();
        config.validate().unwrap();
        assert_eq!(config.egress.fallback, uwumail_smtp::egress::Fallback::Block, "blocked unless told otherwise");
        let direct = with_env_text("egress.fallback", "direct").unwrap();
        assert_eq!(direct.egress.fallback, uwumail_smtp::egress::Fallback::Direct);
        assert!(with_env_text("egress.fallback", "sometimes").is_err());
        let error = with_env_text("egress.proxy", "ftp://gluetun").unwrap().validate().unwrap_err().to_string();
        assert!(error.contains("egress.proxy"), "{error}");
    }

    #[test]
    fn a_reverse_proxy_has_to_be_an_address() {
        let config = with_env_text("http.trusted_proxies", "[caddy]").unwrap();
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("http.trusted_proxies"), "{error}");
    }

    #[test]
    fn missing_hostname_is_explained() {
        let error = Config::default().validate().unwrap_err().to_string();
        assert!(error.contains("hostname"));
    }

    #[test]
    fn spam_thresholds_from_the_panel_have_to_stay_in_order() {
        let with = |spam: serde_json::Value| {
            let overlay = serde_json::json!({ "hostname": "mail.example.org", "spam": spam });
            Config::load_with_overlay(None, &overlay).unwrap()
        };
        let config = with(serde_json::json!({}));
        assert!(config.validate().is_ok(), "the defaults are in order");
        assert_eq!(config.spam.reject_score, None, "refusing is off by default");

        let config = with(serde_json::json!({ "junk_score": 6.5, "reject_score": 12.0 }));
        assert!(config.validate().is_ok());
        assert_eq!((config.spam.junk_score, config.spam.reject_score), (6.5, Some(12.0)));
        // Greylisting at the junk score is how it is turned off.
        assert!(with(serde_json::json!({ "greylist_score": 5.0 })).validate().is_ok());

        let error = with(serde_json::json!({ "greylist_score": 6.0 })).validate().unwrap_err().to_string();
        assert!(error.contains("spam.greylist_score"), "{error}");
        let error = with(serde_json::json!({ "reject_score": 4.0 })).validate().unwrap_err().to_string();
        assert!(error.contains("spam.reject_score"), "{error}");
    }

    #[test]
    fn sending_the_log_to_loki_needs_an_address_and_the_privacy_consent() {
        let with = |loki: serde_json::Value| {
            let overlay = serde_json::json!({ "hostname": "mail.example.org", "log": { "loki": loki } });
            Config::load_with_overlay(None, &overlay).unwrap()
        };
        assert!(with(serde_json::json!({})).validate().is_ok(), "off by default");
        let error = with(serde_json::json!({ "enabled": true, "url": "http://loki:3100" })).validate().unwrap_err();
        assert!(error.to_string().contains("privacy_consent"), "{error}");
        let error = with(serde_json::json!({ "enabled": true, "privacy_consent": true })).validate().unwrap_err();
        assert!(error.to_string().contains("log.loki.url"), "{error}");
        let config = with(serde_json::json!({ "enabled": true, "privacy_consent": true, "url": "http://loki:3100" }));
        assert!(config.validate().is_ok());
        assert!(config.log.loki.gateway, "the gateway's lines go along unless switched off");
        assert_eq!(config.log.format, LogFormat::Text, "the rest of `log` stays where it was");

        let from_env = with_env_text("log.loki.labels", "[\"env=home\"]").unwrap();
        assert_eq!(from_env.log.loki.labels, vec!["env=home"]);
    }
}
