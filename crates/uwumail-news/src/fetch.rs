//! Asking a server for a feed or an article page (docs/news.md).
//!
//! Politely: every request carries the ETag and Last-Modified of the last answer, so an unchanged feed
//! costs a 304, and [`next_interval`] waits as long as the feed (`<ttl>`), its server (`Cache-Control`,
//! `Retry-After`) and the admin's minimum ask, longer after errors.
//!
//! Safely: anyone can subscribe to any address, so the server must not become a way into its own
//! network. Names are resolved here and every address checked before connecting, on every redirect;
//! the connection then goes to exactly the address that was checked, so a name that answers differently
//! the second time (DNS rebinding) gets nowhere. Only public addresses, unless the admin allowed a host
//! or network ([`Allowlist`]). Requests leave the way remote pictures do, through `[egress] proxy` when
//! one is set. Answers stop at [`MAX_BYTES`], redirects at [`MAX_REDIRECTS`], everything at a timeout.

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::header::{
    ACCEPT, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, HeaderMap, IF_MODIFIED_SINCE, IF_NONE_MATCH,
    LAST_MODIFIED, LOCATION, RETRY_AFTER, USER_AGENT,
};
use hyper::{Request, StatusCode, Uri};
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::net::TcpStream;
use url::Url;
use uwumail_smtp::egress::{Egress, Purpose, Reach};
use uwumail_smtp::fetch::is_public;

use crate::{Error, Feed, Result, parse};

/// The largest answer taken; anything longer is cut off while it streams in.
pub const MAX_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_REDIRECTS: usize = 5;
/// For a whole request: connecting, redirects and the body.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// For connecting and the answer's headers, each hop: a host that does not answer frees its slot soon.
pub const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a feed is asked for when nothing says otherwise.
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// The longest a feed waits on its own word (`<ttl>`, `max-age`) or after errors.
pub const MAX_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// The longest a `Retry-After` is honoured.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Addresses tried per name.
const MAX_ADDRESSES: usize = 3;
/// What the request says it is: the program, nothing about the server or the people reading.
const AGENT: &str = concat!("UwUMail-News/", env!("CARGO_PKG_VERSION"));
const FEED_ACCEPT: &str = "application/rss+xml, application/atom+xml, application/feed+json, application/xml;q=0.9, text/xml;q=0.9, */*;q=0.5";

/// What the last answer said about itself, sent back on the next request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// What an answer's headers said about when to ask again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timing {
    /// `Cache-Control: max-age`.
    pub max_age: Option<Duration>,
    /// `Retry-After`, in seconds or as a date.
    pub retry_after: Option<Duration>,
}

impl Timing {
    fn of(headers: &HeaderMap) -> Timing {
        let max_age = headers
            .get_all(CACHE_CONTROL)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .find_map(|directive| directive.trim().strip_prefix("max-age=")?.trim_matches('"').parse().ok())
            .map(Duration::from_secs);
        let retry_after = headers.get(RETRY_AFTER).and_then(|value| value.to_str().ok()).and_then(|value| {
            let value = value.trim();
            if let Ok(seconds) = value.parse::<u64>() {
                return Some(Duration::from_secs(seconds));
            }
            let at = chrono::DateTime::parse_from_rfc2822(value).ok()?.timestamp();
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64;
            Some(Duration::from_secs(at.saturating_sub(now).max(0) as u64))
        });
        Timing { max_age, retry_after }
    }
}

/// How long until a feed is asked for again. `failures` counts the errors in a row (0 after a good
/// answer, a 304 included); `ttl_minutes` is the feed's `<ttl>` from its last parse. Never sooner than
/// `min_interval` (the admin's) or than the feed and its server ask; after errors twice as long each
/// time, starting at [`DEFAULT_INTERVAL`].
pub fn next_interval(timing: Timing, ttl_minutes: Option<u32>, failures: u32, min_interval: Duration) -> Duration {
    let base = if failures == 0 {
        let ttl = ttl_minutes.map(|minutes| Duration::from_secs(u64::from(minutes) * 60));
        DEFAULT_INTERVAL.max(timing.max_age.unwrap_or_default()).max(ttl.unwrap_or_default())
    } else {
        DEFAULT_INTERVAL.saturating_mul(1 << (failures - 1).min(16))
    };
    let base = base.min(MAX_INTERVAL).max(min_interval);
    base.max(timing.retry_after.unwrap_or_default().min(MAX_RETRY_AFTER))
}

/// Hosts and networks inside that feeds may come from after all: the admin's, for an intranet's feeds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowlist {
    /// Names in lower case; every address they resolve to is allowed.
    hosts: Vec<String>,
    nets: Vec<(IpAddr, u8)>,
}

impl Allowlist {
    /// Entries like `intranet.example.com`, `10.1.2.3`, `10.0.0.0/8` or `fd00::/8`.
    pub fn parse<S: AsRef<str>>(entries: &[S]) -> std::result::Result<Allowlist, String> {
        let mut allow = Allowlist::default();
        for entry in entries {
            let entry = entry.as_ref().trim();
            if entry.is_empty() {
                continue;
            }
            let (address, bits) = match entry.split_once('/') {
                Some((address, bits)) => (address, Some(bits)),
                None => (entry, None),
            };
            match address.parse::<IpAddr>() {
                Ok(ip) => {
                    let ip = ip.to_canonical();
                    let max = if ip.is_ipv4() { 32 } else { 128 };
                    let bits = match bits {
                        Some(bits) => bits.parse::<u8>().ok().filter(|bits| *bits <= max),
                        None => Some(max),
                    }
                    .ok_or_else(|| format!("{entry} is not a network"))?;
                    allow.nets.push((ip, bits));
                }
                Err(_) if bits.is_none() && !entry.contains(['/', ':', ' ']) => {
                    allow.hosts.push(entry.trim_end_matches('.').to_ascii_lowercase())
                }
                Err(_) => return Err(format!("{entry} is neither a host nor a network")),
            }
        }
        Ok(allow)
    }

    fn allows_host(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.');
        self.hosts.iter().any(|allowed| allowed.eq_ignore_ascii_case(host))
    }

    fn allows_ip(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.nets.iter().any(|&(net, bits)| match (net, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        })
    }

    /// Whether `ip`, one of the addresses of `host`, may be connected to on `port`. Out on the
    /// internet only web ports: no GETs to mail, SSH or admin ports, nor probing them. What the
    /// admin named may use any port.
    fn allows(&self, host_allowed: bool, ip: IpAddr, port: u16) -> bool {
        let ip = ip.to_canonical();
        !ip.is_unspecified()
            && !ip.is_multicast()
            && (host_allowed || self.allows_ip(ip) || (is_public(ip) && matches!(port, 80 | 443)))
    }
}

/// An answer with its body.
#[derive(Debug, Clone)]
pub struct Answer {
    /// Where it came from in the end, after redirects.
    pub url: String,
    /// The whole `Content-Type`, parameters included.
    pub content_type: String,
    pub body: Vec<u8>,
    pub validators: Validators,
    pub timing: Timing,
}

/// What a GET brought.
#[derive(Debug, Clone)]
pub enum Got {
    /// 304: unchanged since the validators were given out.
    NotModified(Timing),
    Fresh(Answer),
}

/// What asking for a feed brought.
#[derive(Debug)]
pub enum Fetched {
    NotModified(Timing),
    Feed {
        feed: Feed,
        /// Where the feed was in the end, after redirects.
        url: String,
        validators: Validators,
        timing: Timing,
    },
}

/// Opens connections to checked addresses only, the way remote pictures leave.
#[derive(Clone)]
struct Connector {
    egress: Egress,
    allow: Arc<Allowlist>,
    /// Names answered here instead of by DNS, like `/etc/hosts`: for tests.
    hosts: Arc<HashMap<String, Vec<IpAddr>>>,
}

impl Connector {
    async fn open(&self, uri: Uri) -> std::io::Result<TcpStream> {
        let denied = |why: &str| std::io::Error::new(std::io::ErrorKind::PermissionDenied, why.to_owned());
        let host = uri.host().ok_or_else(|| denied("no host"))?.trim_start_matches('[').trim_end_matches(']');
        let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("http") { 80 } else { 443 });
        let found: Vec<IpAddr> = match host.parse::<IpAddr>() {
            Ok(ip) => vec![ip],
            Err(_) => match self.hosts.get(&host.to_ascii_lowercase()) {
                Some(ips) => ips.clone(),
                None => tokio::net::lookup_host((host, port)).await?.map(|address| address.ip()).collect(),
            },
        };
        let host_allowed = self.allow.allows_host(host);
        let checked: Vec<IpAddr> =
            found.into_iter().filter(|ip| self.allow.allows(host_allowed, *ip, port)).take(MAX_ADDRESSES).collect();
        if checked.is_empty() {
            return Err(denied("the address leads into a private network or to a port other than 80 and 443"));
        }
        let dialer = self.egress.dialer(Purpose::Pictures);
        let mut last = None;
        for ip in checked {
            // The address itself, not the name: nothing is resolved twice. Addresses inside were checked
            // against the allowlist above and are reached directly, past the proxy.
            let reach = if is_public(ip) { Reach::Public } else { Reach::Any };
            match dialer.clone().reaching(reach).connect(&ip.to_string(), port).await {
                Ok(stream) => return Ok(stream),
                Err(err) => last = Some(err),
            }
        }
        Err(last.unwrap_or_else(|| denied("no address to connect to")))
    }
}

impl tower::Service<Uri> for Connector {
    type Response = TokioIo<TcpStream>;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = std::io::Result<Self::Response>> + Send>>;

    fn poll_ready(&mut self, _: &mut std::task::Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let connector = self.clone();
        Box::pin(async move {
            let stream = connector.open(uri).await?;
            let _ = stream.set_nodelay(true);
            Ok(TokioIo::new(stream))
        })
    }
}

/// Fetches feeds and pages. Cheap to clone; one is enough for the whole server.
#[derive(Clone)]
pub struct Fetcher {
    client: Client<HttpsConnector<Connector>, Empty<Bytes>>,
    timeout: Duration,
}

impl Fetcher {
    pub fn new(egress: Egress, allow: Allowlist) -> Fetcher {
        Fetcher::build(egress, allow, HashMap::new())
    }

    /// Like [`Fetcher::new`], with names that resolve to the given addresses without asking DNS: for tests.
    /// The addresses are checked like any others.
    pub fn with_hosts(egress: Egress, allow: Allowlist, hosts: HashMap<String, Vec<IpAddr>>) -> Fetcher {
        Fetcher::build(egress, allow, hosts)
    }

    fn build(egress: Egress, allow: Allowlist, hosts: HashMap<String, Vec<IpAddr>>) -> Fetcher {
        let hosts = hosts.into_iter().map(|(name, ips)| (name.to_ascii_lowercase(), ips)).collect();
        let connector = Connector { egress, allow: Arc::new(allow), hosts: Arc::new(hosts) };
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(tls)
            .https_or_http()
            .enable_http1()
            .wrap_connector(connector);
        Fetcher { client: Client::builder(TokioExecutor::new()).build(https), timeout: TIMEOUT }
    }

    /// The same fetcher with another limit for a whole request.
    pub fn with_timeout(mut self, timeout: Duration) -> Fetcher {
        self.timeout = timeout;
        self
    }

    /// One GET, following redirects, with the validators if there are any.
    pub async fn get(&self, url: &str, accept: &str, validators: &Validators) -> Result<Got> {
        Ok(self.get_lasting(url, accept, validators).await?.0)
    }

    /// [`Fetcher::get`], and the address to keep asking: where permanent redirects (301, 308) led,
    /// not past a temporary one.
    async fn get_lasting(&self, url: &str, accept: &str, validators: &Validators) -> Result<(Got, String)> {
        tokio::time::timeout(self.timeout, self.follow(url, accept, validators)).await.map_err(|_| Error::Timeout)?
    }

    /// Fetches and parses a feed.
    pub async fn fetch(&self, url: &str, validators: &Validators) -> Result<Fetched> {
        match self.get_lasting(url, FEED_ACCEPT, validators).await? {
            (Got::NotModified(timing), _) => Ok(Fetched::NotModified(timing)),
            (Got::Fresh(Answer { url: base, body, validators, timing, .. }), url) => {
                // Parsing walks the whole document: work for a thread of its own, not the runtime's.
                let feed = tokio::task::spawn_blocking(move || parse(&body, Some(&base)))
                    .await
                    .map_err(|err| Error::NotAFeed(err.to_string()))??;
                Ok(Fetched::Feed { feed, url, validators, timing })
            }
        }
    }

    async fn follow(&self, url: &str, accept: &str, validators: &Validators) -> Result<(Got, String)> {
        let mut current = web_url(url)?;
        // A temporary redirect (a login, a rate limit, a signed CDN address) does not move the feed.
        let mut lasting = current.to_string();
        let mut temporary = false;
        for _ in 0..=MAX_REDIRECTS {
            let mut request = Request::get(current.as_str()).header(USER_AGENT, AGENT).header(ACCEPT, accept);
            // Validators that are not valid header values were never sent by a server; they are dropped.
            if let Some(etag) = validators.etag.as_deref().filter(|v| hyper::header::HeaderValue::from_str(v).is_ok()) {
                request = request.header(IF_NONE_MATCH, etag);
            }
            if let Some(modified) =
                validators.last_modified.as_deref().filter(|v| hyper::header::HeaderValue::from_str(v).is_ok())
            {
                request = request.header(IF_MODIFIED_SINCE, modified);
            }
            let request = request.body(Empty::new()).map_err(|err| Error::Url(err.to_string()))?;
            let response = tokio::time::timeout(HEADER_TIMEOUT, self.client.request(request))
                .await
                .map_err(|_| Error::Timeout)?
                .map_err(|err| failure(&err))?;
            let status = response.status();
            let headers = response.headers();
            let header = |name| headers.get(name).and_then(|v: &hyper::header::HeaderValue| v.to_str().ok());
            if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
                let location = header(LOCATION).ok_or(Error::Status { status: status.as_u16(), retry_after: None })?;
                let next = current.join(location).map_err(|err| Error::Url(err.to_string()))?;
                current = web_url(next.as_str())?;
                let permanent = matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::PERMANENT_REDIRECT);
                temporary |= !permanent;
                if !temporary {
                    lasting = current.to_string();
                }
                continue;
            }
            let timing = Timing::of(headers);
            if status == StatusCode::NOT_MODIFIED {
                return Ok((Got::NotModified(timing), lasting));
            }
            if !status.is_success() {
                return Err(Error::Status { status: status.as_u16(), retry_after: timing.retry_after });
            }
            let validators = Validators {
                etag: header(ETAG).map(str::to_owned),
                last_modified: header(LAST_MODIFIED).map(str::to_owned),
            };
            let content_type = header(CONTENT_TYPE).unwrap_or_default().to_owned();
            let announced = header(CONTENT_LENGTH).and_then(|v| v.parse::<u64>().ok());
            if announced.is_some_and(|length| length > MAX_BYTES as u64) {
                return Err(Error::TooLarge(MAX_BYTES));
            }
            let mut body = response.into_body();
            let mut collected = Vec::new();
            while let Some(frame) = body.frame().await {
                let frame = frame.map_err(|err| Error::Network(err.to_string()))?;
                let Ok(data) = frame.into_data() else { continue };
                if collected.len() + data.len() > MAX_BYTES {
                    return Err(Error::TooLarge(MAX_BYTES));
                }
                collected.extend_from_slice(&data);
            }
            let answer = Answer { url: current.to_string(), content_type, body: collected, validators, timing };
            return Ok((Got::Fresh(answer), lasting));
        }
        Err(Error::Redirects)
    }
}

/// An http(s) address without a login in it.
fn web_url(url: &str) -> Result<Url> {
    let parsed = Url::parse(url.trim()).map_err(|err| Error::Url(err.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::Url(format!("{} is not a web address", parsed.scheme())));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Error::Url("the address may not contain a login".into()));
    }
    if parsed.host().is_none() {
        return Err(Error::Url("the address has no host".into()));
    }
    Ok(parsed)
}

/// A refused address shows as such; everything else as the network failing.
fn failure(err: &(dyn std::error::Error + 'static)) -> Error {
    let mut source = Some(err);
    while let Some(inner) = source {
        if let Some(io) = inner.downcast_ref::<std::io::Error>()
            && io.kind() == std::io::ErrorKind::PermissionDenied
        {
            return Error::Blocked(format!("not allowed: {io}"));
        }
        source = inner.source();
    }
    Error::Network(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_follow_the_feed_the_server_and_errors() {
        let min = Duration::from_secs(15 * 60);
        let none = Timing::default();
        assert_eq!(next_interval(none, None, 0, min), DEFAULT_INTERVAL);
        // A short max-age never makes it sooner than the default, a long one later.
        let short = Timing { max_age: Some(Duration::from_secs(60)), ..none };
        assert_eq!(next_interval(short, None, 0, min), DEFAULT_INTERVAL);
        assert_eq!(next_interval(none, Some(120), 0, min), Duration::from_secs(2 * 3600));
        assert_eq!(next_interval(none, Some(60 * 24 * 365), 0, min), MAX_INTERVAL);
        assert_eq!(next_interval(none, None, 0, Duration::from_secs(3600)), Duration::from_secs(3600));
        // Backoff doubles and stops at a day.
        assert_eq!(next_interval(none, None, 1, min), DEFAULT_INTERVAL);
        assert_eq!(next_interval(none, None, 3, min), DEFAULT_INTERVAL * 4);
        assert_eq!(next_interval(none, None, 40, min), MAX_INTERVAL);
        let later = Timing { retry_after: Some(Duration::from_secs(5 * 3600)), ..none };
        assert_eq!(next_interval(later, None, 1, min), Duration::from_secs(5 * 3600));
    }

    #[test]
    fn headers_tell_when_to_come_back() {
        let mut headers = HeaderMap::new();
        headers.insert(CACHE_CONTROL, "public, max-age=3600".parse().unwrap());
        headers.insert(RETRY_AFTER, "120".parse().unwrap());
        let timing = Timing::of(&headers);
        assert_eq!(timing.max_age, Some(Duration::from_secs(3600)));
        assert_eq!(timing.retry_after, Some(Duration::from_secs(120)));
        headers.insert(RETRY_AFTER, "Wed, 21 Oct 2015 07:28:00 GMT".parse().unwrap());
        assert_eq!(Timing::of(&headers).retry_after, Some(Duration::ZERO));
    }

    #[test]
    fn allowlist_takes_hosts_and_networks() {
        let allow = Allowlist::parse(&["intranet.example.com", "10.0.0.0/8", "fd00::/8", "192.0.2.7"]).unwrap();
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        assert!(allow.allows_host("Intranet.Example.com."));
        assert!(allow.allows(false, ip("10.1.2.3"), 80));
        assert!(allow.allows(false, ip("::ffff:10.1.2.3"), 80));
        assert!(allow.allows(false, ip("fd12::1"), 80));
        assert!(allow.allows(false, ip("192.0.2.7"), 80));
        assert!(!allow.allows(false, ip("192.0.2.8"), 80));
        assert!(!allow.allows(false, ip("127.0.0.1"), 80));
        assert!(allow.allows(true, ip("127.0.0.1"), 80));
        assert!(!allow.allows(true, ip("0.0.0.0"), 80));
        assert!(!allow.allows(true, ip("224.0.0.1"), 80));
        assert!(allow.allows(false, ip("10.1.2.3"), 25), "named networks keep their ports");
        assert!(!allow.allows(false, ip("192.0.2.8"), 25));
        assert!(Allowlist::parse(&["10.0.0.0/33"]).is_err());
        assert!(Allowlist::parse(&["http://x"]).is_err());
        let nothing = Allowlist::default();
        for inside in ["127.0.0.1", "::1", "169.254.169.254", "fe80::1", "fc00::1", "100.64.0.1", "::ffff:192.168.0.1"]
        {
            assert!(!nothing.allows(false, ip(inside), 80), "{inside}");
        }
    }
}
