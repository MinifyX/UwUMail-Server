//! How far to trust a mail (docs/mcp.md, "Every mail says how far to trust it"), from what the
//! server's own SMTP wrote on top of it and from the person's history with the sender.

use serde_json::{Value, json};
use uwumail_store::{EmailRecord, Store};

/// The trust facts of one mail.
#[derive(Debug, Clone, PartialEq)]
pub struct Trust {
    /// `known`, `contact`, `self` or `unknown`.
    pub sender: &'static str,
    pub authenticated: bool,
    pub dmarc: Option<String>,
    pub spf: Option<String>,
    pub dkim: Option<String>,
    pub spam_score: Option<f64>,
    /// `clean`, `warning` or `spam`.
    pub spam_level: &'static str,
    pub warning: Option<String>,
    /// A draft here that may carry someone else's text: a reply, a forward or attachments.
    pub quotes: bool,
}

impl Trust {
    /// Whether reading this mail's content locks the session for writing: anyone but the person
    /// and those they wrote to (an address book entry is no trust: the assistant can make one).
    pub fn locks(&self) -> bool {
        self.quotes || !matches!(self.sender, "known" | "self") || !self.authenticated || self.spam_level != "clean"
    }

    pub fn to_json(&self) -> Value {
        json!({
            "sender": self.sender,
            "authenticated": self.authenticated,
            "dmarc": self.dmarc, "spf": self.spf, "dkim": self.dkim,
            "spam": { "score": self.spam_score, "level": self.spam_level },
            "warning": self.warning,
        })
    }

    /// For the fence: `known`, `unauthenticated`, …
    pub fn label(&self) -> &'static str {
        if self.spam_level == "spam" {
            "spam"
        } else if self.sender == "self" {
            "self"
        } else if !self.authenticated {
            "unauthenticated"
        } else {
            self.sender
        }
    }
}

/// The headers of a raw message, unfolded, in order.
pub fn headers(raw: &[u8]) -> Vec<(String, String)> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").or_else(|| raw.windows(2).position(|w| w == b"\n\n"));
    let head = String::from_utf8_lossy(&raw[..end.unwrap_or(raw.len()).min(256 * 1024)]);
    let mut out: Vec<(String, String)> = Vec::new();
    for line in head.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.starts_with([' ', '\t']) {
            if let Some(last) = out.last_mut() {
                last.1.push(' ');
                last.1.push_str(line.trim());
            }
        } else if let Some((name, value)) = line.split_once(':') {
            out.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    out
}

/// Whether a message's text quotes or forwards another.
fn quotes_text(raw: &[u8]) -> bool {
    mail_parser::MessageParser::default().parse(raw).and_then(|m| m.body_text(0).map(|t| t.into_owned())).is_some_and(
        |text| text.lines().any(|line| line.starts_with('>')) || text.contains(crate::tools::mail::FORWARDED),
    )
}

/// Works out the trust facts of `record`, a mail of `mail_account` that the person (`person`)
/// sees. `in_junk`: it lies in a Junk folder. `mismatched`: links whose text shows another host.
pub async fn assess(
    store: &Store,
    hostname: &str,
    person: i64,
    record: &EmailRecord,
    raw: &[u8],
    in_junk: bool,
    mismatched: &[(String, String)],
) -> Trust {
    let all_headers = headers(raw);
    let delivered: &[(String, String)] = if record.smtp_delivered { &all_headers } else { &[] };
    let trusted = uwumail_assist::trusted_headers(delivered, Some(hostname));
    let auth = uwumail_assist::authentication(trusted, Some(hostname), &record.from);
    let authenticated = uwumail_assist::spam::authentic(&auth);
    let (score, required, _) = uwumail_assist::spam_status(trusted);
    let from = record.from.first().map(|a| a.email.trim().to_lowercase()).unwrap_or_default();
    let sender = if from.is_empty() {
        "unknown"
    } else if store.account_owns_address(person, &from).await.unwrap_or(false) {
        // Written here, or arrived authenticated: a forged own address is a stranger. Written
        // here only counts in the person's own account: in a shared one, a member put it there.
        let own_account = store.email(person, record.id).await.is_ok();
        if authenticated || (!record.smtp_delivered && own_account) { "self" } else { "unknown" }
    } else if store.known_addresses(person, vec![from.clone()]).await.is_ok_and(|k| k.contains(&from)) {
        "known"
    } else if store.contact_address_set(person, vec![from.clone()]).await.is_ok_and(|k| k.contains(&from)) {
        "contact"
    } else {
        "unknown"
    };
    let quotes = sender == "self"
        && record.keywords.iter().any(|k| k == "$draft")
        && (record.has_attachment || !record.in_reply_to.is_empty() || quotes_text(raw));
    let required = required.unwrap_or(5.0);
    let spam_level = match score {
        _ if in_junk => "spam",
        Some(score) if score >= required => "spam",
        Some(score) if score >= required / 2.0 => "warning",
        _ => "clean",
    };
    let mut warnings = Vec::new();
    if auth.dmarc.as_deref().is_some_and(|d| d != "pass" && d != "none") {
        warnings.push("The sender's domain failed DMARC.".to_owned());
    } else if sender != "self" && !authenticated && record.smtp_delivered {
        warnings.push("The sender could not be verified.".to_owned());
    }
    if let Some((shown, target)) = mismatched.first() {
        warnings.push(format!("The link text shows {shown}, the link goes to {target}."));
    }
    if spam_level == "spam" {
        warnings.push("The spam filter thinks this is spam.".to_owned());
    }
    Trust {
        sender,
        authenticated: authenticated || sender == "self",
        dmarc: auth.dmarc,
        spf: auth.spf,
        dkim: auth.dkim,
        spam_score: score.map(|s| (s * 10.0).round() / 10.0),
        spam_level,
        warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        quotes,
    }
}
