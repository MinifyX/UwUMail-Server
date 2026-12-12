//! How large a message a recipient's server takes, to warn while writing instead of bouncing after
//! sending (OMXP draft, 02-limits.md section 6). For other servers: `EHLO` at the domain's first MX,
//! its `SIZE` (RFC 1870), `QUIT` without a transaction. Never `VRFY`, `RCPT TO` or anything else
//! that asks about an address; the answer is kept per domain.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mail_auth::IpLookupStrategy;
use tokio::sync::Semaphore;

use crate::client::Client;
use crate::{Context, Smtp};

/// How long an answer is kept: a day for a size, an hour when there was none or the server could
/// not be asked, so one domain is asked at most that often.
const FOUND_TTL: Duration = Duration::from_secs(24 * 3600);
const MISSED_TTL: Duration = Duration::from_secs(3600);
/// Domains remembered at most; past that the cache starts over.
const MAX_CACHED: usize = 10_000;
/// Servers asked at the same time, for everyone.
const MAX_PROBES: usize = 4;
/// Servers an account may have asked per hour, so a person can't make this server knock on
/// thousands of mail servers.
const MAX_PROBES_PER_ACCOUNT_HOUR: u32 = 200;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// How mail to a recipient leaves this server, and the largest message it can be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipientLimit {
    /// `"local"` for a domain of this server, `"smtp"` for every other.
    pub transport: &'static str,
    /// In bytes, when known.
    pub max_message_size: Option<u64>,
    /// `"smtp-size"` when the size came from the other server's `SIZE`.
    pub source: Option<&'static str>,
}

impl RecipientLimit {
    fn smtp(size: Option<u64>) -> RecipientLimit {
        RecipientLimit { transport: "smtp", max_message_size: size, source: size.map(|_| "smtp-size") }
    }
}

pub(crate) struct SizeProbes {
    /// Per domain: when it was asked and what it said.
    cache: Mutex<HashMap<String, (Instant, Option<u64>)>>,
    /// Per account: the start of its hour and the servers asked in it.
    accounts: Mutex<HashMap<i64, (Instant, u32)>>,
    permits: Semaphore,
}

impl Default for SizeProbes {
    fn default() -> SizeProbes {
        SizeProbes { cache: Mutex::default(), accounts: Mutex::default(), permits: Semaphore::new(MAX_PROBES) }
    }
}

impl SizeProbes {
    fn cached(&self, domain: &str) -> Option<Option<u64>> {
        let cache = self.cache.lock().expect("size cache poisoned");
        let (at, size) = cache.get(domain)?;
        let ttl = if size.is_some() { FOUND_TTL } else { MISSED_TTL };
        (at.elapsed() < ttl).then_some(*size)
    }

    fn remember(&self, domain: &str, size: Option<u64>) {
        let mut cache = self.cache.lock().expect("size cache poisoned");
        if cache.len() >= MAX_CACHED && !cache.contains_key(domain) {
            cache.clear();
        }
        cache.insert(domain.to_owned(), (Instant::now(), size));
    }

    /// Counts one server asked for `account`, or says no when its hour is used up.
    fn take(&self, account: i64) -> bool {
        let mut accounts = self.accounts.lock().expect("size accounts poisoned");
        if accounts.len() >= MAX_CACHED {
            accounts.retain(|_, (start, _)| start.elapsed() < Duration::from_secs(3600));
        }
        let entry = accounts.entry(account).or_insert((Instant::now(), 0));
        if entry.0.elapsed() >= Duration::from_secs(3600) {
            *entry = (Instant::now(), 0);
        }
        if entry.1 >= MAX_PROBES_PER_ACCOUNT_HOUR {
            return false;
        }
        entry.1 += 1;
        true
    }
}

/// Whether `domain` looks like a host name worth looking up: no IP literals, no single labels.
fn plausible(domain: &str) -> bool {
    domain.len() <= 253
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

impl Smtp {
    /// The limit for mail from `account` to someone at `domain`. Asks the other server only when
    /// nothing is known about it yet; a size this server does not know is `None`, never a guess.
    pub async fn recipient_limit(&self, account: i64, domain: &str) -> RecipientLimit {
        let ctx = &self.inner;
        let domain = domain.trim_end_matches('.').to_ascii_lowercase();
        if ctx.store.is_local_domain(&domain).await.unwrap_or(false) {
            let size = ctx.live().smtp.max_message_size as u64;
            return RecipientLimit { transport: "local", max_message_size: Some(size), source: None };
        }
        let live = ctx.live();
        // shortcut: mail through a route or relay is not probed; the relay's own SIZE would be the
        // limit to ask for, add that if people use relays with small limits.
        if !plausible(&domain) || live.delivery.relay.is_some() || live.delivery.routes.contains_key(&domain) {
            return RecipientLimit::smtp(None);
        }
        let probes = &ctx.size_probes;
        if let Some(size) = probes.cached(&domain) {
            return RecipientLimit::smtp(size);
        }
        if !probes.take(account) {
            return RecipientLimit::smtp(None);
        }
        let Ok(_permit) = probes.permits.acquire().await else { return RecipientLimit::smtp(None) };
        // Someone else may have asked while this waited.
        if let Some(size) = probes.cached(&domain) {
            return RecipientLimit::smtp(size);
        }
        // Until the answer is in, others asking get "unknown" instead of asking again.
        probes.remember(&domain, None);
        let size = probe(ctx, &domain).await;
        probes.remember(&domain, size);
        RecipientLimit::smtp(size)
    }
}

/// `EHLO` at the first MX host of `domain` and the `SIZE` it announces, if any.
async fn probe(ctx: &Context, domain: &str) -> Option<u64> {
    let live = ctx.live();
    let auth = &ctx.authenticator;
    let host = match auth.mx_lookup(domain, Some(&ctx.dns.mx)).await {
        Ok(records) => {
            let mut records: Vec<_> = records.rrset.iter().collect();
            records.sort_by_key(|mx| mx.preference);
            records.first()?.exchanges.first()?.trim_end_matches('.').to_owned()
        }
        // No MX: the domain itself (RFC 5321, section 5.1).
        Err(_) => domain.to_owned(),
    };
    // Null MX (RFC 7505): takes no mail at all, nothing to ask.
    if host.is_empty() {
        return None;
    }
    let ips = auth
        .ip_lookup(&host, IpLookupStrategy::Ipv4thenIpv6, 1, Some(&ctx.dns.ipv4), Some(&ctx.dns.ipv6))
        .await
        .ok()?;
    // Like delivery: a domain's DNS must not point this server at itself or the local network.
    let ip = ips.into_iter().find(|ip| live.delivery.allow_private_mx || crate::fetch::is_public(*ip))?;
    let mut client = Client::connect(ctx, SocketAddr::new(ip, live.delivery.mx_port), CONNECT_TIMEOUT, COMMAND_TIMEOUT)
        .await
        .ok()?;
    if client.read_reply().await.ok()?.code != 220 {
        return None;
    }
    let (reply, caps) = client.ehlo(&ctx.hostname).await.ok()?;
    client.quit().await;
    // `SIZE` without a number or `SIZE 0` sets no limit (RFC 1870, section 4).
    caps.size.filter(|size| reply.is_positive() && *size > 0).map(|size| size as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_host_names_are_looked_up() {
        assert!(plausible("mail.example.com"));
        assert!(!plausible("localhost"));
        assert!(!plausible("[192.0.2.1]"));
        assert!(!plausible("-bad.example"));
        assert!(!plausible("a..example"));
    }

    #[test]
    fn an_account_asks_a_limited_number_of_servers_per_hour() {
        let probes = SizeProbes::default();
        for _ in 0..MAX_PROBES_PER_ACCOUNT_HOUR {
            assert!(probes.take(1));
        }
        assert!(!probes.take(1));
        assert!(probes.take(2), "other accounts are not affected");
    }
}
