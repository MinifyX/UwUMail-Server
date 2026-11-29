//! The one look back after the update to 0.39.0: mail the old weights let into an inbox is scored
//! again from what the spam history kept, and what is junk by the new weights goes to Junk.
//!
//! Nothing is asked again over the network; the history's hits are weighed anew. A person's own
//! Bayes knowledge and word lists are not in the history, so only the message's score counts.

use std::collections::{BTreeMap, HashMap, HashSet};

use uwumail_store::{DeliveredEmail, EmailUpdate, MailboxRole, MailboxesChange, SpamLogHit};

use super::LEARNED_RULES;
use crate::Smtp;
use crate::checks::normalized_address;
use crate::sender_lists::{Decision, Lists, Sender};

/// Set by migration 0101, removed when the look back is done.
const MARKER: &str = "spam.recheck";
/// As far back as the spam history reaches by default.
const SINCE_SECS: i64 = 30 * 24 * 3600;

/// What the hits of an old decision are worth now: on the message's own merits, and all in all.
fn rescored(hits: &[SpamLogHit], junk_score: f32) -> (f32, f32) {
    let now = |hit: &SpamLogHit| match hit.rule.as_str() {
        "SPAMHAUS_ZEN" | "SPAMHAUS_DBL" | "URIBL_BLACK" | "SURBL_ABUSE" => 5.0,
        "PROVIDER_JUNK" => 4.0,
        "BAYES_HAM" => hit.points / 2.0,
        _ => hit.points,
    };
    let own: f32 = hits.iter().filter(|hit| !LEARNED_RULES.contains(&hit.rule.as_str())).map(now).sum();
    let learned: f32 = hits
        .iter()
        .filter(|hit| LEARNED_RULES.contains(&hit.rule.as_str()))
        // Junk by its own evidence: no bonus for the sender or the wording any more.
        .filter(|hit| own < junk_score || hit.points > 0.0)
        .map(now)
        .sum();
    (own, own + learned)
}

/// The address in a From header as the history keeps it.
fn address_of(header: &str) -> Option<String> {
    let inner = header.rsplit_once('<').map_or(header, |(_, rest)| rest.split('>').next().unwrap_or(rest));
    normalized_address(inner.trim())
}

/// Whether a sender list lets this sender into the person's inbox whatever the score says.
async fn allowed(smtp: &Smtp, mail: &DeliveredEmail) -> bool {
    let domains: Vec<String> = mail
        .recipients
        .iter()
        .filter_map(|recipient| recipient.address.rsplit_once('@').map(|(_, domain)| domain.to_ascii_lowercase()))
        .collect();
    if domains.is_empty() {
        // An entry that does not say who got the mail cannot be checked against anyone's lists.
        return true;
    }
    let Ok(entries) = smtp.inner.store.sender_lists_for(domains.clone(), vec![mail.account_id]).await else {
        // Not knowing is no reason to move someone's mail.
        return true;
    };
    // The history does not say whether SPF or DKIM vouched for the From; taking it as vouched for
    // can only leave more mail where it is.
    let sender = Sender {
        ip: mail.client_ip.parse().ok(),
        envelope: normalized_address(&mail.envelope_from),
        from: address_of(&mail.header_from),
        from_verified: true,
    };
    let lists = Lists::of(entries, mail.reverse_name.iter().map(|name| name.to_ascii_lowercase()).collect());
    domains.iter().any(|domain| matches!(lists.decide(&sender, mail.account_id, domain), Decision::Allow(_)))
}

/// Looks once at what reached the inboxes lately and moves what is junk by today's weights; then lets
/// the Bayes filter learn from every Junk folder and inbox as they are now. Does nothing once done.
pub async fn run_recheck(smtp: Smtp) {
    let store = &smtp.inner.store;
    if !matches!(store.setting(MARKER).await, Ok(Some(_))) {
        return;
    }
    let config = smtp.spam_settings();
    let mut junk: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    // Junk by the server's measure and without what was learned: only these count for the sender,
    // as at delivery. A person's stricter limit moves their mail and says nothing about the sender.
    let mut convicted = HashSet::new();
    if config.enabled {
        let delivered = match store.delivered_in_inboxes(SINCE_SECS).await {
            Ok(delivered) => delivered,
            Err(err) => {
                tracing::warn!(%err, "reading the spam history for the look back failed");
                return;
            }
        };
        let mut limits = HashMap::new();
        for mail in delivered {
            let (own, points) = rescored(&mail.hits, config.junk_score);
            if own >= config.junk_score {
                convicted.insert(mail.email_id);
            }
            let limit = match limits.get(&mail.account_id) {
                Some(limit) => *limit,
                None => {
                    let own = store.spam_limits(mail.account_id).await.ok().and_then(|limits| limits.junk);
                    *limits.entry(mail.account_id).or_insert(own.unwrap_or(config.junk_score))
                }
            };
            if points >= limit && !allowed(&smtp, &mail).await {
                junk.entry(mail.account_id).or_default().push(mail.email_id);
            }
        }
    }
    let mut moved = 0;
    for (account, mut ids) in junk {
        ids.sort_unstable();
        ids.dedup();
        let Ok(mailboxes) = store.mailboxes(account).await else { continue };
        let Some(folder) = mailboxes.into_iter().find(|mailbox| mailbox.role == Some(MailboxRole::Junk)) else {
            continue;
        };
        let updates = ids
            .iter()
            .map(|&id| EmailUpdate { id, mailboxes: MailboxesChange::Replace(vec![folder.id]), ..Default::default() })
            .collect();
        match store.update_emails_by_server(account, updates).await {
            Ok(results) => {
                ids = ids.into_iter().zip(results).filter_map(|(id, result)| result.is_ok().then_some(id)).collect();
                moved += ids.len();
                ids.retain(|id| convicted.contains(id));
                if let Err(err) = store.count_as_junk(ids).await {
                    tracing::warn!(account, %err, "counting moved mail for its senders failed");
                }
            }
            Err(err) => tracing::warn!(account, %err, "moving old spam to Junk failed"),
        }
    }
    if config.bayes
        && let Ok(accounts) = store.accounts().await
    {
        for account in accounts {
            let queued = store.queue_bayes_from_folders(
                account.id,
                uwumail_store::BAYES_WANTED_AFTER_SECS,
                uwumail_store::BAYES_FOLDER_LIMIT,
            );
            if let Err(err) = queued.await {
                tracing::warn!(account = account.id, %err, "queueing the folders for the Bayes filter failed");
            }
        }
    }
    if let Err(err) = store.delete_setting(MARKER).await {
        tracing::warn!(%err, "the look back at delivered mail will run again");
    }
    tracing::info!(moved, "looked back at delivered mail with the new spam weights");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(rule: &str, points: f32) -> SpamLogHit {
        SpamLogHit { rule: rule.into(), points, detail: None }
    }

    #[test]
    fn old_hits_are_weighed_like_new_mail() {
        // One strong listing used to drown in what the filter had learned.
        let listed = [hit("URIBL_BLACK", 4.0), hit("BAYES_HAM", -3.0), hit("KNOWN_GOOD_SENDER", -2.5)];
        assert_eq!(rescored(&listed, 5.0), (5.0, 5.0));
        // Below the limit on its own, the bonuses still count, the Bayes one at half.
        let newsletter = [hit("MANY_LINKS", 2.0), hit("BAYES_HAM", -3.0), hit("KNOWN_GOOD_SENDER", -2.5)];
        assert_eq!(rescored(&newsletter, 5.0), (2.0, -2.0));
        // What spoke against a message keeps speaking against it.
        let spam = [hit("SPAMHAUS_ZEN", 4.0), hit("BAYES_SPAM", 3.5), hit("KNOWN_JUNK_SENDER", 3.0)];
        assert_eq!(rescored(&spam, 5.0), (5.0, 11.5));
    }

    #[test]
    fn the_from_address_is_read_with_and_without_a_name() {
        assert_eq!(address_of("Oma <Oma@Example.com>").as_deref(), Some("oma@example.com"));
        assert_eq!(address_of("oma@example.com").as_deref(), Some("oma@example.com"));
        assert_eq!(address_of("nobody"), None);
    }
}
