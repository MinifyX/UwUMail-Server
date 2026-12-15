//! What a spam trap remembers about a catch, and how the filter recognises it again
//! (docs/honeypot.md, part A).

use std::collections::HashSet;
use std::net::IpAddr;

use sha2::{Digest, Sha256};
use uwumail_store::TrapKey;

use super::links::site;
use super::{feeds, lists, network_of, phishing};
use crate::Context;
use crate::checks::Verdict;
use crate::servercheck::is_private;

/// Providers where a domain stands for millions of people: only the exact address is blocked there,
/// even when the downloaded freemail list is off.
const FREEMAIL: &[&str] = &[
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
    "gmx.at",
    "gmx.ch",
    "web.de",
    "t-online.de",
    "proton.me",
    "protonmail.com",
    "mail.ru",
    "outlook.de",
    "hotmail.de",
    "live.de",
    "yahoo.de",
    "ymail.com",
    "posteo.de",
    "posteo.net",
    "mailbox.org",
    "freenet.de",
    "arcor.de",
    "mail.de",
    "email.de",
    "online.de",
    "vodafonemail.de",
    "tutanota.com",
    "tutanota.de",
    "tuta.io",
    "bluewin.ch",
    "orange.fr",
    "laposte.net",
    "libero.it",
    "yandex.ru",
    "zoho.com",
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

/// The senders a trap may block by, and the only ones "does anybody here know them" asks about:
/// only a `From` its domain signed for. Envelope and unsigned `From` are anybody's to forge: one
/// forged mail would bury a bank's or a shop's mail, and a forged contact would pass every block.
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
/// freemail provider), the text's digest and the link hosts. Never this server's own domains, a
/// brand's own sites, or the network of mail that authenticated: that is a provider's or a mail
/// service's, shared with everyone else sending through it.
pub(crate) async fn keys(
    ctx: &Context,
    ip: Option<IpAddr>,
    verdict: Option<&Verdict>,
    link_hosts: &[String],
    text: &str,
) -> Vec<TrapKey> {
    let lists = lists::current(ctx).await;
    let known = &lists.feeds;
    let mut keys = Vec::new();
    let authenticated = verdict.is_some_and(|verdict| verdict.sender_verified);
    if let Some(ip) = ip.filter(|ip| !authenticated && !is_private(*ip)) {
        keys.push(TrapKey { kind: "network", value: network_of(ip) });
    }
    let own = |domain: String| async move { ctx.store.is_local_domain(&domain).await.unwrap_or(true) };
    for sender in &proven(verdict) {
        let Some((_, domain)) = sender.rsplit_once('@').filter(|(_, domain)| domain.contains('.')) else {
            continue;
        };
        if own(domain.to_owned()).await {
            continue;
        }
        keys.push(if listed(&known.freemail, FREEMAIL, domain) {
            TrapKey { kind: "address", value: sender.clone() }
        } else {
            TrapKey { kind: "domain", value: domain.to_owned() }
        });
    }
    // The digest before the links: a catch keeps 12 keys, and filler links must not push it out.
    if let Some(digest) = digest(text) {
        keys.push(TrapKey { kind: "digest", value: digest });
    }
    for host in link_hosts {
        let host = host.to_lowercase();
        if listed(&known.freemail, FREEMAIL, &host)
            || listed(&known.redirectors, &COMMON_LINKS, &host)
            || phishing::own_brand(&site(&host)).is_some()
            || own(host.clone()).await
        {
            continue;
        }
        keys.push(TrapKey { kind: "link", value: host });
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
        assert!(listed(&empty, FREEMAIL, "gmail.com"));
        assert!(listed(&empty, FREEMAIL, "posteo.de"));
        assert!(listed(&empty, &COMMON_LINKS, "docs.google.com"));
        assert!(!listed(&empty, &COMMON_LINKS, "notgoogle.com"));
        assert!(!listed(&empty, FREEMAIL, "spam.test"));
    }
}
