//! SEARCH: criteria checked against a mailbox's messages. Text in the body goes through the
//! store's full-text index; header fields other than the usual ones are read from the message.

use std::collections::{HashMap, HashSet};

use mail_parser::DateTime;
use uwumail_store::{EmailAddress, ImapEmail, Store};

use crate::command::SearchKey;
use crate::mime;

/// What the criteria need besides the message rows, gathered once per SEARCH.
#[derive(Default)]
pub struct Prepared {
    /// Email ids per full-text term.
    text: HashMap<String, HashSet<i64>>,
    /// The header fields per email id, name and value in lower case, only when a HEADER key asks
    /// for them. Read once per message, not once per key and message (security-audit-0.16.0
    /// PANIC-4).
    headers: HashMap<i64, Vec<(String, String)>>,
    /// The day in the Date header as the sender wrote it, per email id, only where a SENT* key asks
    /// for a day so close that the sender's time zone decides.
    sent_days: HashMap<i64, i64>,
}

impl Prepared {
    /// The day a message was sent. RFC 3501, 6.4.4: "disregarding time and timezone".
    fn sent_day(&self, email: &ImapEmail) -> i64 {
        self.sent_days.get(&email.email_id).copied().unwrap_or_else(|| day(email.sent_at.unwrap_or(email.received_at)))
    }
}

fn walk<'a>(key: &'a SearchKey, visit: &mut impl FnMut(&'a SearchKey)) {
    visit(key);
    match key {
        SearchKey::And(keys) => keys.iter().for_each(|key| walk(key, visit)),
        SearchKey::Or(left, right) => {
            walk(left, visit);
            walk(right, visit);
        }
        SearchKey::Not(inner) => walk(inner, visit),
        _ => {}
    }
}

/// Looks up full-text terms and, if needed, message headers.
pub async fn prepare(
    store: &Store,
    account_id: i64,
    key: &SearchKey,
    emails: &[ImapEmail],
) -> uwumail_store::Result<Prepared> {
    let mut terms = Vec::new();
    let mut names = HashSet::new();
    let mut sent = HashSet::new();
    walk(key, &mut |key| match key {
        SearchKey::Body(term) | SearchKey::Text(term) => terms.push(term.clone()),
        SearchKey::Header(name, _) => {
            names.insert(name.to_ascii_lowercase());
        }
        SearchKey::SentBefore(day) | SearchKey::SentOn(day) | SearchKey::SentSince(day) => {
            sent.insert(*day);
        }
        _ => {}
    });
    let mut prepared = Prepared::default();
    for term in terms {
        if prepared.text.contains_key(&term) {
            continue;
        }
        let ids = store.search_emails(account_id, &term).await?.into_iter().collect();
        prepared.text.insert(term, ids);
    }
    for email in emails {
        // No time zone is further than a day away.
        let near = email.sent_at.map(day).filter(|at| (at - 1..=at + 1).any(|day| sent.contains(&day)));
        if !names.is_empty() || near.is_some() {
            let raw = store.blob(&email.blob).await?;
            // Only the top header and only the asked fields: the bodies and the other fields of a
            // whole mailbox would be held in memory at once.
            let header = 0..mime::header_end(&raw, &(0..raw.len()));
            let fields = mime::fields(&raw, &header);
            if near.is_some()
                && let Some(date) = mime::field(&fields, "Date").and_then(DateTime::parse_rfc822)
                && date.is_valid()
            {
                prepared.sent_days.insert(email.email_id, day(date.to_timestamp_local()));
            }
            if names.is_empty() {
                continue;
            }
            let fields = fields
                .into_iter()
                .map(|field| (field.name.to_ascii_lowercase(), field.value.to_lowercase()))
                .filter(|(name, _)| names.contains(name))
                .collect();
            prepared.headers.insert(email.email_id, fields);
        }
    }
    Ok(prepared)
}

fn contains(haystack: &str, needle: &str) -> bool {
    needle.is_empty() || haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn addresses_contain(list: &[EmailAddress], needle: &str) -> bool {
    list.iter().any(|address| {
        contains(&address.email, needle) || address.name.as_deref().is_some_and(|name| contains(name, needle))
    })
}

fn day(unix: i64) -> i64 {
    unix.div_euclid(86_400)
}

pub struct Target<'a> {
    pub msn: u32,
    pub email: &'a ImapEmail,
}

pub struct Scope {
    pub largest_msn: u32,
    pub largest_uid: u32,
    pub now: i64,
}

pub fn matches(key: &SearchKey, target: &Target<'_>, scope: &Scope, prepared: &Prepared) -> bool {
    let email = target.email;
    let has = |keyword: &str| email.keywords.iter().any(|k| k == keyword);
    match key {
        SearchKey::All => true,
        SearchKey::And(keys) => keys.iter().all(|key| matches(key, target, scope, prepared)),
        SearchKey::Or(left, right) => matches(left, target, scope, prepared) || matches(right, target, scope, prepared),
        SearchKey::Not(inner) => !matches(inner, target, scope, prepared),
        SearchKey::SequenceSet(set) => set.contains(target.msn, scope.largest_msn),
        SearchKey::Uid(set) => set.contains(email.uid, scope.largest_uid),
        SearchKey::Sorted { uid, set } => set.contains(if *uid { email.uid } else { target.msn }),
        SearchKey::Keyword(keyword) => has(keyword),
        SearchKey::Unkeyword(keyword) => !has(keyword),
        // No message is recent: this server does not keep \Recent.
        SearchKey::New | SearchKey::Recent => false,
        SearchKey::Old => true,
        SearchKey::Bcc(text) => addresses_contain(&email.bcc, text),
        SearchKey::Cc(text) => addresses_contain(&email.cc, text),
        SearchKey::From(text) => addresses_contain(&email.from, text),
        SearchKey::To(text) => addresses_contain(&email.to, text),
        SearchKey::Subject(text) => contains(&email.subject, text),
        SearchKey::Body(text) | SearchKey::Text(text) => {
            text.trim().is_empty() || prepared.text.get(text).is_some_and(|ids| ids.contains(&email.email_id))
        }
        SearchKey::Header(field, text) => prepared.headers.get(&email.email_id).is_some_and(|fields| {
            let text = text.to_lowercase();
            fields.iter().any(|(name, value)| name.eq_ignore_ascii_case(field) && value.contains(&text))
        }),
        SearchKey::Before(d) => day(email.received_at) < *d,
        SearchKey::On(d) => day(email.received_at) == *d,
        SearchKey::Since(d) => day(email.received_at) >= *d,
        SearchKey::SentBefore(d) => prepared.sent_day(email) < *d,
        SearchKey::SentOn(d) => prepared.sent_day(email) == *d,
        SearchKey::SentSince(d) => prepared.sent_day(email) >= *d,
        SearchKey::Larger(size) => email.size > *size,
        SearchKey::Smaller(size) => email.size < *size,
        SearchKey::ModSeq(modseq) => email.modseq >= *modseq,
        SearchKey::Younger(seconds) => scope.now.saturating_sub(email.received_at) <= *seconds as i64,
        SearchKey::Older(seconds) => scope.now.saturating_sub(email.received_at) > *seconds as i64,
    }
}

/// The criteria with every set sorted once, so matching looks a number up instead of walking the
/// whole set per message (a saved `$` result is one range per message).
pub fn sort_sets(key: SearchKey, scope: &Scope) -> SearchKey {
    match key {
        SearchKey::SequenceSet(set) => SearchKey::Sorted { uid: false, set: set.sorted(scope.largest_msn) },
        SearchKey::Uid(set) => SearchKey::Sorted { uid: true, set: set.sorted(scope.largest_uid) },
        SearchKey::And(keys) => SearchKey::And(keys.into_iter().map(|key| sort_sets(key, scope)).collect()),
        SearchKey::Or(left, right) => {
            SearchKey::Or(Box::new(sort_sets(*left, scope)), Box::new(sort_sets(*right, scope)))
        }
        SearchKey::Not(inner) => SearchKey::Not(Box::new(sort_sets(*inner, scope))),
        other => other,
    }
}

/// Whether the criteria ask about modseqs, which makes SEARCH answer with the highest one.
pub fn uses_modseq(key: &SearchKey) -> bool {
    let mut found = false;
    walk(key, &mut |key| found |= matches!(key, SearchKey::ModSeq(_)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{SeqNum, SequenceSet};
    use uwumail_store::BlobHash;

    fn email(uid: u32, subject: &str, from: &str, keywords: &[&str], received_at: i64) -> ImapEmail {
        ImapEmail {
            uid,
            email_id: uid as i64 + 100,
            modseq: uid as u64,
            keywords: keywords.iter().map(|k| k.to_string()).collect(),
            blob: BlobHash::of(b"x"),
            size: 1000 * uid as u64,
            received_at,
            sent_at: None,
            subject: subject.into(),
            from: vec![EmailAddress {
                name: Some(format!("{} Katze", from.split('@').next().unwrap_or_default())),
                email: from.into(),
            }],
            to: vec![],
            cc: vec![],
            bcc: vec![],
        }
    }

    #[test]
    fn criteria_combine() {
        let day = 86_400 * 20_000;
        let emails = [
            email(1, "Katzenfutter", "nyu@example.net", &["$seen"], day),
            email(2, "Rechnung", "shop@example.com", &[], day + 86_400),
            email(3, "Re: Katzenfutter", "leni@example.org", &["$flagged"], day + 2 * 86_400),
        ];
        let scope = Scope { largest_msn: 3, largest_uid: 3, now: day + 2 * 86_400 + 60 };
        let prepared = Prepared::default();
        let found = |key: SearchKey| -> Vec<u32> {
            emails
                .iter()
                .enumerate()
                .filter(|(i, email)| matches(&key, &Target { msn: *i as u32 + 1, email }, &scope, &prepared))
                .map(|(_, email)| email.uid)
                .collect()
        };
        assert_eq!(found(SearchKey::Subject("katzen".into())), vec![1, 3]);
        assert_eq!(found(SearchKey::From("NYU KATZE".into())), vec![1]);
        assert_eq!(found(SearchKey::Unkeyword("$seen".into())), vec![2, 3]);
        assert_eq!(
            found(SearchKey::Or(Box::new(SearchKey::Keyword("$flagged".into())), Box::new(SearchKey::Larger(1500)))),
            vec![2, 3]
        );
        assert_eq!(found(SearchKey::Since(20_001)), vec![2, 3]);
        assert_eq!(found(SearchKey::On(20_000)), vec![1]);
        assert_eq!(found(SearchKey::Younger(3600)), vec![3]);
        // A received time far out of range overflowed the subtraction (security-audit-0.16.0 PANIC-I1).
        let odd = email(4, "Zeitreise", "nyu@example.net", &[], i64::MIN);
        assert!(!matches(&SearchKey::Younger(3600), &Target { msn: 4, email: &odd }, &scope, &prepared));
        assert_eq!(found(SearchKey::SequenceSet(SequenceSet(vec![(SeqNum::Value(2), SeqNum::Largest)]))), vec![2, 3]);
        assert_eq!(
            found(SearchKey::Not(Box::new(SearchKey::Uid(SequenceSet(vec![(SeqNum::Largest, SeqNum::Largest)]))))),
            vec![1, 2]
        );
        assert!(uses_modseq(&SearchKey::And(vec![SearchKey::All, SearchKey::ModSeq(2)])));
        let sorted = sort_sets(
            SearchKey::Not(Box::new(SearchKey::Uid(SequenceSet(vec![(SeqNum::Largest, SeqNum::Largest)])))),
            &scope,
        );
        assert!(matches!(&sorted, SearchKey::Not(inner) if matches!(**inner, SearchKey::Sorted { uid: true, .. })));
        assert_eq!(found(sorted), vec![1, 2]);
        let sorted = sort_sets(SearchKey::SequenceSet(SequenceSet(vec![(SeqNum::Value(2), SeqNum::Largest)])), &scope);
        assert_eq!(found(sorted), vec![2, 3]);
    }

    /// A saved `$` result is one range per message; walking it for every message of a big mailbox
    /// took minutes.
    #[test]
    fn a_long_set_is_looked_up_not_walked() {
        let count = 50_000;
        let emails: Vec<ImapEmail> = (1..=count).map(|uid| email(uid, "", "nyu@example.net", &[], 0)).collect();
        let scope = Scope { largest_msn: count, largest_uid: count, now: 0 };
        let every_other =
            SequenceSet((1..=count).step_by(2).map(|uid| (SeqNum::Value(uid), SeqNum::Value(uid))).collect());
        let key = sort_sets(SearchKey::Uid(every_other), &scope);
        let prepared = Prepared::default();
        let started = std::time::Instant::now();
        let found = emails
            .iter()
            .enumerate()
            .filter(|(i, email)| matches(&key, &Target { msn: *i as u32 + 1, email }, &scope, &prepared))
            .count();
        assert!(started.elapsed() < std::time::Duration::from_secs(1), "took {:?}", started.elapsed());
        assert_eq!(found, count as usize / 2);
    }
}
