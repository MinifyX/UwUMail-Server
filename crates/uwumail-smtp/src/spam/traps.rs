//! What a spam trap remembers about a catch, and how the filter recognises it again
//! (docs/honeypot.md, part A).

use std::collections::HashSet;
use std::net::IpAddr;

use sha2::{Digest, Sha256};
use uwumail_store::TrapKey;

use super::{feeds, lists, network_of};
use crate::Context;
use crate::checks::Verdict;
use crate::servercheck::is_private;

/// Providers where a domain stands for millions of people: only the exact address is blocked there,
/// even when the downloaded freemail list is off.
const FREEMAIL: [&str; 16] = [
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "yahoo.com",
    "icloud.com",
    "me.com",
    "aol.com",
    "gmx.de",
    "gmx.net",
    "web.de",
    "t-online.de",
    "proton.me",
    "protonmail.com",
    "mail.ru",
];

/// Link domains that turn up in spam and wanted mail alike; blocking one would bury half the inbox.
const COMMON_LINKS: [&str; 24] = [
    "google.com",
    "googleapis.com",
    "gstatic.com",
    "youtube.com",
    "microsoft.com",
    "office.com",
    "sharepoint.com",
    "live.com",
    "apple.com",
    "icloud.com",
    "amazon.com",
    "amazonaws.com",
    "facebook.com",
    "instagram.com",
    "whatsapp.com",
    "linkedin.com",
    "x.com",
    "twitter.com",
    "github.com",
    "cloudflare.com",
    "dropbox.com",
    "wikipedia.org",
    "w3.org",
    "list-manage.com",
];

/// Shorter texts look alike too often to block by their digest.
const DIGEST_MIN_CHARS: usize = 80;

/// The envelope and `From` senders, for "does anybody here know them".
pub(crate) fn senders(mail_from: &str, verdict: Option<&Verdict>) -> Vec<String> {
    let mut senders = vec![mail_from.trim().to_lowercase()];
    if let Some(from) = verdict.and_then(|verdict| verdict.from_address.as_deref()) {
        senders.push(from.trim().to_lowercase());
    }
    senders.retain(|sender| !sender.is_empty());
    senders.dedup();
    senders
}

/// The senders a trap may block by: only a `From` its domain signed for. Envelope and unsigned
/// `From` are anybody's to forge, and one forged mail would bury a bank's or a shop's mail.
pub(crate) fn proven(verdict: Option<&Verdict>) -> Vec<String> {
    verdict
        .filter(|verdict| verdict.from_verified)
        .and_then(|verdict| verdict.from_address.as_deref())
        .map(|from| vec![from.trim().to_lowercase()])
        .unwrap_or_default()
}

fn listed(set: &HashSet<String>, builtin: &[&str], domain: &str) -> bool {
    feeds::listed(set, domain).is_some()
        || builtin.iter().any(|known| domain == *known || domain.ends_with(&format!(".{known}")))
}

/// What a message is recognised by: the sending network, the sender's domain (its address at a
/// freemail provider), the link hosts and the text's digest. Never this server's own domains.
pub(crate) async fn keys(
    ctx: &Context,
    ip: Option<IpAddr>,
    proven: &[String],
    link_hosts: &[String],
    text: &str,
) -> Vec<TrapKey> {
    let lists = lists::current(ctx).await;
    let known = &lists.feeds;
    let mut keys = Vec::new();
    if let Some(ip) = ip.filter(|ip| !is_private(*ip)) {
        keys.push(TrapKey { kind: "network", value: network_of(ip) });
    }
    let own = |domain: String| async move { ctx.store.is_local_domain(&domain).await.unwrap_or(true) };
    for sender in proven {
        let Some((_, domain)) = sender.rsplit_once('@').filter(|(_, domain)| domain.contains('.')) else {
            continue;
        };
        if own(domain.to_owned()).await {
            continue;
        }
        keys.push(if listed(&known.freemail, &FREEMAIL, domain) {
            TrapKey { kind: "address", value: sender.clone() }
        } else {
            TrapKey { kind: "domain", value: domain.to_owned() }
        });
    }
    for host in link_hosts {
        let host = host.to_lowercase();
        if listed(&known.freemail, &FREEMAIL, &host)
            || listed(&known.redirectors, &COMMON_LINKS, &host)
            || own(host.clone()).await
        {
            continue;
        }
        keys.push(TrapKey { kind: "link", value: host });
    }
    if let Some(digest) = digest(text) {
        keys.push(TrapKey { kind: "digest", value: digest });
    }
    keys.dedup();
    keys
}

/// The text with case and spacing evened out, hashed; nothing for a short text.
fn digest(text: &str) -> Option<String> {
    let normal = text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    (normal.chars().count() >= DIGEST_MIN_CHARS).then(|| hex::encode(Sha256::digest(normal.as_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_digest_ignores_case_and_spacing_and_skips_short_texts() {
        let long = "Sie haben gewonnen! Klicken Sie hier, um Ihren Preis von 1000 Euro abzuholen, bevor er verfällt.";
        let messy = long.to_uppercase().replace(' ', "  \n ");
        assert_eq!(digest(long), digest(&messy));
        assert!(digest(long).is_some());
        assert_eq!(digest("hallo"), None);
    }

    #[test]
    fn big_providers_and_common_links_are_recognised_with_subdomains() {
        let empty = HashSet::new();
        assert!(listed(&empty, &FREEMAIL, "gmail.com"));
        assert!(listed(&empty, &COMMON_LINKS, "docs.google.com"));
        assert!(!listed(&empty, &COMMON_LINKS, "notgoogle.com"));
        assert!(!listed(&empty, &FREEMAIL, "spam.test"));
    }
}
