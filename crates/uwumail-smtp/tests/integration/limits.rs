//! `Recipient/limits` underneath: the size another server announces in its EHLO (OMXP draft,
//! 02-limits.md section 6), and this server's own limit for its own domains.

use std::net::Ipv4Addr;

use uwumail_smtp::{RecipientLimit, SmtpConfig};

use crate::dane::server_with;

#[tokio::test(flavor = "multi_thread")]
async fn the_size_comes_from_the_other_servers_ehlo() {
    let (b, _) = server_with("b.test", "nyu", 0, false, true).await;
    let (a, _) = server_with("a.test", "mini", b.mx.port(), false, true).await;
    a.smtp.dns_cache().pin_mx("b.test", &[(10, "mx.b.test")]);
    a.smtp.dns_cache().pin_ipv4("mx.b.test", &[Ipv4Addr::LOCALHOST]);
    let size = SmtpConfig::default().max_message_size as u64;
    let expected = RecipientLimit { transport: "smtp", max_message_size: Some(size), source: Some("smtp-size") };
    assert_eq!(a.smtp.recipient_limit(1, "B.test").await, expected);
    // Kept per domain: asked again, the other server is not.
    drop(b);
    assert_eq!(a.smtp.recipient_limit(1, "b.test").await, expected);
    let own = RecipientLimit { transport: "local", max_message_size: Some(size), source: None };
    assert_eq!(a.smtp.recipient_limit(1, "a.test").await, own);
}

/// Like delivery: a domain whose MX points inside is not asked, and nothing is guessed.
#[tokio::test(flavor = "multi_thread")]
async fn an_mx_on_a_private_address_is_not_asked() {
    let (b, _) = server_with("b.test", "nyu", 0, false, true).await;
    let (a, _) = server_with("a.test", "mini", b.mx.port(), false, false).await;
    a.smtp.dns_cache().pin_mx("b.test", &[(10, "mx.b.test")]);
    a.smtp.dns_cache().pin_ipv4("mx.b.test", &[Ipv4Addr::LOCALHOST]);
    let limit = a.smtp.recipient_limit(1, "b.test").await;
    assert_eq!(limit, RecipientLimit { transport: "smtp", max_message_size: None, source: None });
}
