//! How much an incoming message looks like spam, and what should happen with it.
//!
//! The score is a sum of small judgements: every rule adds or takes away points and says why, so
//! the portal can show what happened instead of only the result. Nothing here reads the message
//! text yet, that comes with the rule set; this is what can be told from the sending server, the
//! authentication results and how that sender behaved before.
//!
//! A rule never punishes a question that could not be asked. A blocklist that refuses to answer,
//! a resolver that is down or a missing DMARC record are worth nothing, in either direction.

mod attachments;
mod bayes;
mod content;
mod feeds;
mod html;
pub(crate) mod links;
mod lists;
mod parcels;
pub mod phishing;
mod recheck;
pub(crate) mod spamnet;
mod uri_lists;
mod words;

pub use bayes::run_learning;
pub(crate) use bayes::takes_more_ham;
pub use feeds::{FEEDS, Feed, feed, run_list_updates};
pub(crate) use feeds::{refresh_feed, refresh_word_source};
pub use recheck::run_recheck;
pub use spamnet::{SpamNetStatus, run_spamnet};
pub(crate) use spamnet::{spamnet_status, sync_spamnet};

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use mail_auth::ResolverCache;
use serde::Serialize;
use uwumail_store::Greylist;

use crate::Context;
use crate::checks::Verdict;
use crate::config::SpamConfig;
use crate::dnscheck::{
    BLOCKLISTS, Blocklist, ListingStatus, blocklist_status_with, domain_list_answers_with, reverse_names_with,
};
use crate::fetched;
use crate::reachability::generic_reverse_name;
use crate::servercheck::is_private;

/// Content examinations running at once, one per core.
fn examinations() -> &'static tokio::sync::Semaphore {
    static EXAMINATIONS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    EXAMINATIONS.get_or_init(|| {
        tokio::sync::Semaphore::new(std::thread::available_parallelism().map_or(2, std::num::NonZero::get))
    })
}

/// How long a blocklist answer is reused, so a sender delivering a lot is not looked up again and
/// again. An unusable answer is retried sooner, because it is usually a resolver problem here.
const LISTING_TTL: Duration = Duration::from_secs(3600);
const UNKNOWN_TTL: Duration = Duration::from_secs(600);

pub(crate) type BlocklistCache = crate::dns::TtlCache<(IpAddr, &'static str), ListingStatus>;
pub(crate) type DomainCache = crate::dns::TtlCache<String, DomainListing>;
pub(crate) use uri_lists::UriCache;

/// Spamhaus' list of domains seen in spam, phishing and malware, asked about link domains.
const DBL_ZONE: &str = "dbl.spamhaus.org";

/// What Spamhaus DBL says about a domain, from harmless to worst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DomainListing {
    Clean,
    /// The question was refused or got no answer, which says nothing.
    Unknown,
    /// A real domain that spammers abuse, e.g. a hacked site.
    Abused,
    Spam,
    /// Phishing, malware or a botnet's control server.
    Malicious,
}

/// What DBL's answers mean. 127.0.1.2 lists a spam domain, .4 to .6 phishing, malware and botnet
/// domains, .102 to .106 legitimate domains that are being abused. 127.0.1.255 and 127.255.255.x
/// mean the question was not allowed or not understood.
fn domain_listing(codes: &[Ipv4Addr]) -> DomainListing {
    codes
        .iter()
        .map(|code| match code.octets() {
            [127, 0, 1, 4..=6] => DomainListing::Malicious,
            [127, 0, 1, 2..=99] => DomainListing::Spam,
            [127, 0, 1, 102..=199] => DomainListing::Abused,
            _ => DomainListing::Unknown,
        })
        .max()
        .unwrap_or(DomainListing::Clean)
}

fn domain_rule(listing: DomainListing) -> Option<(&'static str, f32)> {
    match listing {
        DomainListing::Malicious => Some(("SPAMHAUS_DBL_MALICIOUS", 6.0)),
        DomainListing::Spam => Some(("SPAMHAUS_DBL", 5.0)),
        DomainListing::Abused => Some(("SPAMHAUS_DBL_ABUSED", 1.5)),
        DomainListing::Clean | DomainListing::Unknown => None,
    }
}

/// Asks Spamhaus DBL about link domains at the same time, reusing recent answers.
async fn domain_listings(ctx: &Context, domains: &[String]) -> Vec<(String, DomainListing)> {
    let mut answers = Vec::with_capacity(domains.len());
    let mut asking = tokio::task::JoinSet::new();
    for domain in domains {
        match ctx.domain_cache.get(domain) {
            Some(listing) => answers.push((domain.clone(), listing)),
            None => {
                let resolver = ctx.authenticator.resolver().clone();
                let domain = domain.clone();
                asking.spawn(async move {
                    let codes = in_time(domain_list_answers_with(&resolver, &domain, DBL_ZONE)).await.flatten();
                    let listing = codes.map_or(DomainListing::Unknown, |codes| domain_listing(&codes));
                    (domain, listing)
                });
            }
        }
    }
    while let Some(joined) = asking.join_next().await {
        let Ok((domain, listing)) = joined else { continue };
        let ttl = if listing == DomainListing::Unknown { UNKNOWN_TTL } else { LISTING_TTL };
        ctx.domain_cache.insert(domain.clone(), listing, Instant::now() + ttl);
        answers.push((domain, listing));
    }
    answers.sort_by_key(|(domain, _)| domains.iter().position(|known| known == domain));
    answers
}

/// A question the filter asks never holds up the SMTP dialogue for long. A resolver that does not
/// answer in time means the question was not asked, which is worth no points in either direction.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

async fn in_time<T>(lookup: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(LOOKUP_TIMEOUT, lookup).await.ok()
}

/// The rules that come from what the filter learned: the sender's reputation and the Bayes filter.
const LEARNED_RULES: [&str; 4] = ["KNOWN_GOOD_SENDER", "KNOWN_JUNK_SENDER", "BAYES_SPAM", "BAYES_HAM"];

/// From this score on the message's own merits, a message teaches the Bayes filter what spam is
/// without anyone marking it.
pub(crate) const AUTOLEARN_SPAM: f32 = 8.0;

/// One reason the score is what it is.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub rule: &'static str,
    pub points: f32,
    /// What exactly was seen, e.g. the reverse name or which blocklist answered.
    pub detail: Option<String>,
}

/// What the filter thinks of a message.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Score {
    pub points: f32,
    pub hits: Vec<Hit>,
    /// The message's Bayes tokens, to weigh them against a person's own knowledge too.
    #[serde(skip)]
    pub(crate) tokens: Vec<i64>,
    /// The chance of spam by what the whole server learned, when it learned enough.
    #[serde(skip)]
    pub(crate) server_chance: Option<f64>,
    /// The subject and visible text, to look for a domain's and a person's own word lists too.
    #[serde(skip)]
    pub(crate) subject: String,
    #[serde(skip)]
    pub(crate) text: String,
    /// How many points the Bayes filter may add at most, when it is held back (see [`bayes_ceiling`]).
    #[serde(skip)]
    pub(crate) bayes_ceiling: Option<f32>,
    /// The sending server's own name, when DNS gave one. Only a missing or a generic name costs
    /// points, so this is kept for the history rather than for the score.
    #[serde(skip)]
    pub(crate) reverse_name: Option<String>,
    /// What the Spam-Netz would get to hear of this message, when it is on.
    #[serde(skip)]
    pub(crate) spamnet: Option<spamnet::Features>,
}

/// The compiled word lists and built-in lists, kept between messages.
pub(crate) type CompiledLists = lists::Cache;

impl Score {
    fn add(&mut self, rule: &'static str, points: f32, detail: Option<String>) {
        self.points += points;
        self.hits.push(Hit { rule, points, detail });
    }

    /// Takes back what the Spam-Netz list gave.
    pub(crate) fn without_spamnet(&mut self) {
        let (spamnet, kept): (Vec<Hit>, Vec<Hit>) =
            std::mem::take(&mut self.hits).into_iter().partition(|hit| hit.rule.starts_with("SPAMNET_"));
        self.points -= spamnet.iter().map(|hit| hit.points).sum::<f32>();
        self.hits = kept;
    }

    /// The score on the message's own merits, without what the filter learned: the sender's
    /// reputation and the Bayes filter. Both are fed from this, so what was learned cannot keep
    /// itself going: a sender that was filed as junk and has since fixed its setup recovers instead of
    /// staying junk for good.
    pub fn points_on_its_own(&self) -> f32 {
        self.hits.iter().filter(|hit| !LEARNED_RULES.contains(&hit.rule)).map(|hit| hit.points).sum()
    }

    /// The rules that fired, for the `X-Spam-Status` header: `none` when nothing did, the way
    /// SpamAssassin writes it, so a filter looking for a word after `tests=` always finds one.
    pub fn tests(&self) -> String {
        if self.hits.is_empty() {
            return "none".into();
        }
        self.hits.iter().map(|hit| hit.rule).collect::<Vec<_>>().join(",")
    }
}

/// What the score means on its own, before greylisting has a say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Deliver,
    /// Not bad enough for Junk, but not trusted either: worth greylisting an unknown sender.
    Suspicious,
    Junk,
    Reject,
}

pub fn outcome(config: &SpamConfig, points: f32) -> Outcome {
    if let Some(reject) = config.reject_score
        && points >= reject
    {
        return Outcome::Reject;
    }
    if points >= config.junk_score {
        return Outcome::Junk;
    }
    if points >= config.greylist_score {
        return Outcome::Suspicious;
    }
    Outcome::Deliver
}

/// What the score means for one person with their own limits. They choose when their mail goes to
/// Junk, and may refuse more than the server does, but not less.
pub fn personal_outcome(config: &SpamConfig, limits: uwumail_store::SpamLimits, points: f32) -> Outcome {
    let reject = match (limits.reject, config.reject_score) {
        (Some(own), Some(server)) => Some(own.min(server)),
        (own, server) => own.or(server),
    };
    if reject.is_some_and(|reject| points >= reject) {
        return Outcome::Reject;
    }
    if points >= limits.junk.unwrap_or(config.junk_score) {
        return Outcome::Junk;
    }
    Outcome::Deliver
}

/// The network a sending server belongs to: a /24 or /64. Senders retry from a neighbouring
/// address often enough that a single address is too narrow to recognise them by.
pub fn network_of(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            format!("{a}.{b}.{c}.0/24")
        }
        IpAddr::V6(v6) => {
            let parts = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", parts[0], parts[1], parts[2], parts[3])
        }
    }
}

/// Who a message counts for in the reputation: the From domain when DMARC vouches for it, the
/// sending network otherwise, because an unauthenticated domain name can be anyone's.
///
/// The network is only as right as the address the server sees: the connection's own, the server a
/// trusted relay talked to (from its Received header), or the sender the UwUMail Gateway reports
/// through the tunnel. Were that address ever wrong, e.g. the gateway's own, every sender without
/// DMARC would share one reputation, and one wave of spam would spoil it for all of them. Changes
/// to relays or the tunnel therefore touch this too.
/// A fetched message without an address the provider stood behind has neither: it counts for
/// nobody's reputation, because the only network involved was the provider's own.
pub fn reputation_subject(ip: Option<IpAddr>, verdict: Option<&Verdict>) -> Option<String> {
    match (verdict, ip) {
        (Some(Verdict { dmarc_passed: true, from_domain: Some(domain), .. }), _) if !domain.is_empty() => {
            Some(format!("domain:{domain}"))
        }
        (_, Some(ip)) => Some(format!("network:{}", network_of(ip))),
        (_, None) => None,
    }
}

/// A server announces itself with a name it owns. An address literal, something without a dot or
/// our own name are all things a normal mail server does not say.
fn helo_looks_wrong(helo: &str, hostname: &str) -> bool {
    let helo = helo.trim();
    helo.is_empty()
        || helo.starts_with('[')
        || !helo.contains('.')
        || helo.parse::<IpAddr>().is_ok()
        || helo.eq_ignore_ascii_case(hostname)
}

/// What a listing on each blocklist is worth. Spamhaus ZEN is the most careful of the three, and
/// the only one that answers for IPv6 at all.
fn blocklist_rule(list: &Blocklist) -> (&'static str, f32) {
    match list.zone {
        "zen.spamhaus.org" => ("SPAMHAUS_ZEN", 5.0),
        "bl.spamcop.net" => ("SPAMCOP", 2.5),
        _ => ("BARRACUDA", 2.0),
    }
}

/// Asks every blocklist about `ip` at the same time, reusing recent answers. A list that does not
/// answer in time counts as unknown for a while, so a broken resolver slows down one message and
/// not every one after it.
async fn listings(ctx: &Context, ip: IpAddr) -> Vec<(&'static Blocklist, ListingStatus)> {
    let mut answers = Vec::with_capacity(BLOCKLISTS.len());
    let mut asking = tokio::task::JoinSet::new();
    for list in BLOCKLISTS {
        match ctx.blocklist_cache.get(&(ip, list.zone)) {
            Some(status) => answers.push((list, status)),
            None => {
                let resolver = ctx.authenticator.resolver().clone();
                asking.spawn(async move {
                    let listing = in_time(blocklist_status_with(&resolver, ip, list)).await;
                    (list, listing.map_or(ListingStatus::Unknown, |listing| listing.status))
                });
            }
        }
    }
    while let Some(joined) = asking.join_next().await {
        let Ok((list, status)) = joined else { continue };
        let ttl = if status == ListingStatus::Unknown { UNKNOWN_TTL } else { LISTING_TTL };
        ctx.blocklist_cache.insert((ip, list.zone), status, Instant::now() + ttl);
        answers.push((list, status));
    }
    // Answers arrive in any order; the score should read the same every time.
    answers.sort_by_key(|(list, _)| BLOCKLISTS.iter().position(|known| known.zone == list.zone));
    answers
}

/// Where a message came from, as far as this server could find out.
#[derive(Debug, Clone, Copy, Default)]
pub struct Source<'a> {
    /// The server that sent it. Missing for a message fetched from another provider's mailbox when
    /// the provider did not put its name to an address: then every rule that judges a sending
    /// server is left out rather than guessed at.
    pub ip: Option<IpAddr>,
    /// The name that server greeted with, empty when nobody said.
    pub helo: &'a str,
    /// What SPF, DKIM and DMARC said, when they were asked at all.
    pub verdict: Option<&'a Verdict>,
    /// Where a fetched message has been; see [`crate::fetched`].
    pub fetched: Option<&'a fetched::Provenance>,
    /// A message one of our own people submitted to go out: there is no other server, so nothing
    /// that judges one (greeting, address, reverse name, reputation) applies.
    pub outbound: bool,
}

/// Scores a message from another server, or one taken out of a mailbox elsewhere.
///
/// Mail from our own network is not judged at all: a relay in front is looked through already
/// (the address here is the server it talked to), so what is left is a scanner, a NAS or another
/// machine in the house, which has no reverse name, no blocklist entry and usually no DKIM.
pub async fn score(ctx: &Context, config: &SpamConfig, source: Source<'_>, raw: &[u8]) -> Option<Score> {
    let Source { ip, helo, verdict, fetched, outbound } = source;
    if ip.is_some_and(is_private) {
        return None;
    }
    let mut score = Score::default();

    if let Some(verdict) = verdict {
        authentication_rules(&mut score, &Authentication::of(verdict));
    }

    // A fetched message only answers for a greeting somebody wrote down; not knowing one says
    // nothing about it, while an SMTP client that greets with nothing has something to hide.
    if !outbound && (fetched.is_none() || !helo.is_empty()) && helo_looks_wrong(helo, &ctx.hostname) {
        score.add("HELO_NOT_A_NAME", 1.0, Some(helo.trim().to_owned()));
    }

    let blocklists = async {
        match ip {
            Some(ip) if config.blocklists => listings(ctx, ip).await,
            _ => Vec::new(),
        }
    };
    let reverse = async {
        match ip {
            Some(ip) => in_time(reverse_names_with(ctx.authenticator.resolver(), ip)).await,
            None => None,
        }
    };
    // What the message itself shows, read on a blocking thread because big messages take a moment,
    // and then what the domain blocklist says about its links.
    let message = async {
        let examination = if raw.len() <= content::MAX_MESSAGE {
            let (raw, now) = (raw.to_vec(), crate::now());
            let dmarc_passed = verdict.is_some_and(|verdict| verdict.dmarc_passed);
            let key = if config.bayes { bayes::context_key(ctx).await } else { None };
            // One reading per core at most: a burst of big messages waits its turn instead of
            // taking every core from delivery, IMAP and JMAP (security-audit-0.16.0 SMTP-2).
            let _turn = examinations().acquire().await;
            tokio::task::spawn_blocking(move || content::examine(&raw, now, dmarc_passed, key.as_ref()))
                .await
                .unwrap_or_default()
        } else {
            content::Examination::default()
        };
        let hosts = &examination.link_domains;
        let dbl = async { if config.blocklists { domain_listings(ctx, hosts).await } else { Vec::new() } };
        let uri = async { if config.uri_blocklists { uri_lists::listings(ctx, hosts).await } else { Vec::new() } };
        let (domains, uri) = tokio::join!(dbl, uri);
        let chance = if examination.tokens.is_empty() { None } else { server_chance(ctx, &examination.tokens).await };
        (examination, domains, uri, chance)
    };
    let (names, listed, (examination, domains, uri, chance)) = tokio::join!(reverse, blocklists, message);
    let content::Examination {
        hits: content_hits,
        tokens,
        subject,
        text,
        urls,
        link_hosts,
        files,
        from_domain,
        from_address,
        reply_to_domain,
        digests,
        ..
    } = examination;

    // No answer at all is not the same as no reverse name, so a timeout costs nothing.
    if let (Some(names), Some(ip)) = (names, ip) {
        score.reverse_name = names.first().cloned();
        match names.first() {
            None => score.add("NO_REVERSE_DNS", 1.5, None),
            Some(name) if generic_reverse_name(name, ip) => {
                score.add("GENERIC_REVERSE_DNS", 1.0, Some(name.clone()));
            }
            Some(_) => {}
        }
    }

    for (list, status) in listed {
        if status == ListingStatus::Listed {
            let (rule, points) = blocklist_rule(list);
            score.add(rule, points, Some(list.name.to_owned()));
        }
    }

    for hit in content_hits {
        // Submitted mail gets its Date and Message-ID from this server after the scan (RFC 6409 §8).
        if outbound && matches!(hit.rule, "MISSING_DATE" | "MISSING_MESSAGE_ID") {
            continue;
        }
        score.add(hit.rule, hit.points, hit.detail);
    }
    for (domain, listing) in domains {
        if let Some((rule, points)) = domain_rule(listing)
            && !score.hits.iter().any(|hit| hit.rule == rule)
        {
            score.add(rule, points, Some(domain));
        }
    }
    for (domain, list, answer) in uri {
        for (rule, points) in list.rules(answer) {
            if !score.hits.iter().any(|hit| hit.rule == rule) {
                score.add(rule, points, Some(domain.clone()));
            }
        }
    }

    // The whole server's word lists, where a domain's and a person's own count per recipient, and what
    // the built-in lists know.
    let lists = lists::current(ctx).await;
    if !subject.is_empty() || !text.is_empty() {
        let found = lists.words.server.find(&subject, &text);
        note_word_hits(ctx, found.ids.clone());
        if found.points > 0.0 {
            score.add("BAD_WORDS", tenths(found.points), Some(found.detail()));
        }
    }
    let known = &lists.feeds;
    if let Some(url) = urls.iter().find(|url| known.malware_links.contains(*url)) {
        let host = url::Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned));
        score.add("MALWARE_LINK", 10.0, host);
    }
    if let Some((name, _)) =
        files.iter().find(|(_, hashes)| hashes.iter().any(|hash| known.malware_files.contains(hash)))
    {
        score.add("MALWARE_ATTACHMENT", 10.0, Some(name.clone()));
    }
    if let Some(domain) = from_domain.as_deref().and_then(|domain| feeds::listed(&known.disposable, domain)) {
        score.add("DISPOSABLE_FROM", 1.5, Some(domain.to_owned()));
    }
    // A sender that is no freemail address, whose replies go to one: the classic of scams.
    if let Some(reply_to) = reply_to_domain.as_deref()
        && from_domain.as_deref().is_some_and(|from| feeds::listed(&known.freemail, from).is_none())
        && let Some(provider) = feeds::listed(&known.freemail, reply_to)
    {
        score.add("FREEMAIL_REPLYTO", 2.0, Some(provider.to_owned()));
    }
    if let Some(host) = link_hosts.iter().find_map(|host| feeds::listed(&known.redirectors, host)) {
        score.add("LINK_SHORTENER", 0.5, Some(host.to_owned()));
    }
    let spamnet_config = ctx.spamnet();
    if !outbound && (spamnet_config.fetch || spamnet_config.report) {
        let features = spamnet::Features::of(
            digests,
            &link_hosts,
            ip,
            from_address.as_deref(),
            verdict.is_some_and(|verdict| verdict.dmarc_passed),
        );
        if spamnet_config.fetch {
            spamnet::add_findings(ctx, &features, &mut score).await;
        }
        score.spamnet = Some(features);
    }
    score.subject = subject;
    score.text = text;

    // What a fetched message brings from where it has been: the provider's verdict, and its own
    // findings where this server could not make them. With an address the provider put its name to,
    // SPF, DKIM and DMARC were checked above like for any other message and are not counted again.
    if let Some(provenance) = fetched {
        let own_dkim_passed = verdict.is_some_and(|verdict| verdict.sender_verified);
        for (rule, points, detail) in provenance.rules(ip.is_some(), own_dkim_passed) {
            score.add(rule, points, detail);
        }
    }

    // The sender's reputation is read first: whether the Bayes filter is held back depends on it.
    let reputation = match reputation_subject(ip, verdict) {
        Some(subject) => match ctx.store.reputation(subject).await {
            Ok(reputation) if reputation.is_known() => Some(reputation),
            Ok(_) => None,
            Err(err) => {
                tracing::warn!(%err, "reading the reputation of a sender failed");
                None
            }
        },
        None => None,
    };
    let history = reputation.map(|reputation| History::of(reputation.junk_share()));

    // What the whole server's Bayes filter learned; a person's own knowledge is weighed per recipient.
    // Last of the message's own rules, because how far it may go depends on them.
    score.bayes_ceiling = bayes_ceiling(verdict.is_some_and(|verdict| verdict.dmarc_passed), &score, history, chance);
    if let Some(chance) = chance {
        let points = bayes_points(config, &score, chance, score.bayes_ceiling.unwrap_or(f32::MAX));
        let detail = Some(format!("{:.0} %", chance * 100.0));
        if points > 0.0 {
            score.add("BAYES_SPAM", points, detail);
        } else if points < 0.0 {
            score.add("BAYES_HAM", points, detail);
        }
    }
    score.tokens = tokens;
    score.server_chance = chance;

    if let Some(reputation) = reputation {
        match History::of(reputation.junk_share()) {
            History::Good if convicted(config, &score) => {}
            History::Good => {
                score.add("KNOWN_GOOD_SENDER", -2.5, Some(format!("{} delivered before", reputation.good)))
            }
            History::Junk => score.add("KNOWN_JUNK_SENDER", 3.0, Some(format!("{} of them junk", reputation.junk))),
            History::Mixed => {}
        }
    }

    Some(score)
}

/// What a sender's known history says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum History {
    /// At most a tenth of its mail ended up as junk.
    Good,
    Mixed,
    /// Half of it or more.
    Junk,
}

impl History {
    fn of(junk_share: f32) -> History {
        if junk_share <= 0.1 {
            History::Good
        } else if junk_share >= 0.5 {
            History::Junk
        } else {
            History::Mixed
        }
    }
}

/// What SPF, DKIM and DMARC said, as far as the score cares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Authentication {
    pub spf_failed: bool,
    pub dkim_failed: bool,
    pub dmarc_failed: bool,
    pub dmarc_passed: bool,
    /// SPF or DKIM vouched for the sender.
    pub sender_verified: bool,
}

impl Authentication {
    fn of(verdict: &Verdict) -> Authentication {
        Authentication {
            spf_failed: verdict.spf_failed,
            dkim_failed: verdict.dkim_failed,
            dmarc_failed: verdict.dmarc_failed,
            dmarc_passed: verdict.dmarc_passed,
            sender_verified: verdict.sender_verified,
        }
    }
}

fn authentication_rules(score: &mut Score, auth: &Authentication) {
    if auth.dmarc_failed {
        score.add("DMARC_FAIL", 2.5, None);
    }
    if auth.spf_failed {
        score.add("SPF_FAIL", 2.0, None);
    }
    if auth.dkim_failed {
        score.add("DKIM_FAIL", 1.0, None);
    }
    if !auth.sender_verified {
        score.add("NO_AUTH", 1.0, None);
    }
}

/// What the filter can tell about a message on its own, without the network and without anything
/// it learned: the authentication results it is handed and the message's content. This is the part
/// of [`score`] the corpus test in `tests/corpus` measures; blocklists, the sender's reputation, the
/// Bayes filter and downloaded lists come on top of it in real delivery.
pub fn score_offline(raw: &[u8], now: i64, auth: Authentication) -> Score {
    let mut score = Score::default();
    authentication_rules(&mut score, &auth);
    let examination = content::examine(raw, now, auth.dmarc_passed, None);
    for hit in examination.hits {
        score.add(hit.rule, hit.points, hit.detail);
    }
    score.subject = examination.subject;
    score.text = examination.text;
    score
}

/// The most the Bayes filter adds to a mail DMARC vouches for that trips nothing else.
///
/// Word statistics learned from a few hundred marked mails are good at telling one newsletter from
/// another and bad at telling a newsletter someone wants from one they do not. On real mail, the
/// filter at full strength (+5) put authenticated, otherwise spotless newsletters and receipts into
/// Junk on its own; held to this, they are at most greylisted, while a message with anything else
/// against it still gets the full weight.
pub(crate) const BAYES_ALONE_MAX: f32 = 3.5;

/// How sure the server's Bayes filter must be to go past [`BAYES_ALONE_MAX`] for a sender without a
/// known good history.
const SERVER_BAYES_SURE: f64 = 0.99;

/// The ceiling holds back word statistics for a mail DMARC vouches for with nothing else against
/// it — but DMARC costs a spammer nothing on a fresh domain. So it only holds for a sender with a
/// known good history, or while the filter is not all but certain; never for a sender whose mail
/// mostly ended up as junk (security review 0.22 SPAM-2).
fn bayes_ceiling(dmarc_passed: bool, score: &Score, history: Option<History>, chance: Option<f64>) -> Option<f32> {
    let spotless = dmarc_passed && score.points_on_its_own() <= 1.0;
    let vouched = match history {
        Some(History::Good) => true,
        Some(History::Junk) => false,
        Some(History::Mixed) | None => chance.is_none_or(|chance| chance < SERVER_BAYES_SURE),
    };
    (spotless && vouched).then_some(BAYES_ALONE_MAX)
}

/// How sure a person's own Bayes knowledge must be to go past [`BAYES_ALONE_MAX`]: what the server
/// learned from everyone stays held back, but someone who keeps moving one newsletter to Junk
/// should not get it greylisted forever.
const OWN_BAYES_SURE: f64 = 0.99;

fn personal_ceiling(ceiling: Option<f32>, own: f64) -> f32 {
    if own >= OWN_BAYES_SURE { f32::MAX } else { ceiling.unwrap_or(f32::MAX) }
}

/// The chance of spam by what the whole server's Bayes filter learned, when it learned enough.
async fn server_chance(ctx: &Context, tokens: &[i64]) -> Option<f64> {
    let totals = ctx.store.bayes_totals(None).await.ok()?;
    if !bayes::has_learned_enough(totals) {
        return None;
    }
    let counts = ctx.store.bayes_counts(None, tokens.to_vec()).await.ok()?;
    bayes::spam_chance(tokens, &counts, totals)
}

/// How many points a person's own Bayes knowledge adds to or takes from the server's verdict for them,
/// once they marked enough mail themselves.
pub(crate) async fn personal_bayes_points(ctx: &Context, config: &SpamConfig, score: &Score, account_id: i64) -> f32 {
    if !config.bayes || score.tokens.is_empty() {
        return 0.0;
    }
    let Ok(totals) = ctx.store.bayes_totals(Some(account_id)).await else { return 0.0 };
    if !bayes::has_learned_enough(totals) {
        return 0.0;
    }
    let Ok(counts) = ctx.store.bayes_counts(Some(account_id), score.tokens.clone()).await else { return 0.0 };
    let Some(own) = bayes::spam_chance(&score.tokens, &counts, totals) else { return 0.0 };
    let blended = bayes::blended(score.server_chance, Some((own, totals))).unwrap_or(own);
    let ceiling = personal_ceiling(score.bayes_ceiling, own);
    let server: f32 = score.hits.iter().filter(|hit| hit.rule.starts_with("BAYES_")).map(|hit| hit.points).sum();
    bayes_points(config, score, blended, ceiling) - server
}

/// Junk by what the message itself shows, before anything learned is counted.
fn convicted(config: &SpamConfig, score: &Score) -> bool {
    score.points_on_its_own() >= config.junk_score
}

/// The Bayes points for a chance. A message that is junk by its own evidence gets no bonus for
/// sounding like wanted mail or for who sent it: spam through a hijacked or listed sender reads like
/// the newsletters people keep, and the learned bonuses used to pull exactly that back into the inbox.
fn bayes_points(config: &SpamConfig, score: &Score, chance: f64, ceiling: f32) -> f32 {
    let points = bayes::points(chance).min(ceiling);
    if points < 0.0 && convicted(config, score) { 0.0 } else { points }
}

fn tenths(points: f32) -> f32 {
    (points * 10.0).round() / 10.0
}

/// Counts that these word list entries matched, without holding up the message.
fn note_word_hits(ctx: &Context, ids: Vec<i64>) {
    if ids.is_empty() {
        return;
    }
    let store = ctx.store.clone();
    tokio::spawn(async move {
        if let Err(err) = store.note_rule_hits(Vec::new(), ids).await {
            tracing::debug!(%err, "counting word list hits failed");
        }
    });
}

/// How many points a domain's and a person's own word lists add for one recipient, within what word lists
/// may add together.
pub(crate) async fn personal_word_points(ctx: &Context, score: &Score, account_id: i64, domain: &str) -> f32 {
    if score.subject.is_empty() && score.text.is_empty() {
        return 0.0;
    }
    let lists = lists::current(ctx).await;
    let found: Vec<_> = [lists.words.domains.get(domain), lists.words.accounts.get(&account_id)]
        .into_iter()
        .flatten()
        .map(|scope| scope.find(&score.subject, &score.text))
        .collect();
    note_word_hits(ctx, found.iter().flat_map(|found| found.ids.iter().copied()).collect());
    let own = found.iter().map(|found| found.points).sum::<f32>();
    let server: f32 = score.hits.iter().filter(|hit| hit.rule == "BAD_WORDS").map(|hit| hit.points).sum();
    tenths(own.min((uwumail_store::WORD_POINTS_MAX - server).max(0.0)))
}

/// Asks a suspicious sender to come back later, unless it already did. `Some(seconds)` means the
/// message should be refused for now.
pub async fn greylist_wait(
    ctx: &Context,
    config: &SpamConfig,
    ip: IpAddr,
    sender: &str,
    recipient: &str,
) -> Option<i64> {
    let network = network_of(ip);
    let sender = sender.to_ascii_lowercase();
    let recipient = recipient.to_ascii_lowercase();
    let delay = config.greylist_delay_secs as i64;
    match ctx.store.greylist(network, sender, recipient, delay).await {
        Ok(Greylist::Wait { seconds }) => Some(seconds.max(1)),
        Ok(Greylist::Pass) => None,
        // A storage problem must not swallow mail: let it through and say so.
        Err(err) => {
            tracing::warn!(%err, "greylisting is not working, letting the message through");
            None
        }
    }
}

/// The headers that tell a mail app, and a curious person, what the filter thought.
pub fn headers(score: &Score, junk: bool, threshold: f32) -> String {
    let status = if junk { "Yes" } else { "No" };
    format!(
        "X-Spam-Score: {:.1}\r\nX-Spam-Status: {status}, score={:.1} required={:.1} tests={}\r\n",
        score.points,
        score.points,
        threshold,
        score.tests()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(dmarc_passed: bool, domain: Option<&str>) -> Verdict {
        Verdict {
            header: String::new(),
            action: crate::checks::Action::Accept,
            sender_verified: dmarc_passed,
            dmarc_passed,
            dkim_aligned: false,
            spf_aligned: false,
            spf_failed: false,
            dkim_failed: false,
            dmarc_failed: false,
            from_domain: domain.map(str::to_owned),
            from_address: None,
            from_verified: dmarc_passed,
            face_signed: false,
            verification_signed: false,
        }
    }

    #[test]
    fn networks_group_neighbouring_addresses() {
        assert_eq!(network_of("192.0.2.77".parse().unwrap()), "192.0.2.0/24");
        assert_eq!(network_of("2001:db8:1:2:3:4:5:6".parse().unwrap()), "2001:db8:1:2::/64");
    }

    #[test]
    fn a_person_moves_their_own_limits_but_cannot_refuse_less() {
        let mut config = SpamConfig::default();
        let own = |junk, reject| uwumail_store::SpamLimits { junk, reject };
        assert_eq!(personal_outcome(&config, own(None, None), 6.0), Outcome::Junk);
        assert_eq!(personal_outcome(&config, own(Some(8.0), None), 6.0), Outcome::Deliver);
        assert_eq!(personal_outcome(&config, own(Some(8.0), Some(20.0)), 19.0), Outcome::Junk);
        assert_eq!(personal_outcome(&config, own(Some(8.0), Some(20.0)), 20.0), Outcome::Reject);
        assert_eq!(personal_outcome(&config, own(Some(3.0), None), 4.0), Outcome::Junk, "stricter than the server");
        config.reject_score = Some(15.0);
        assert_eq!(personal_outcome(&config, own(None, Some(30.0)), 16.0), Outcome::Reject, "the server still refuses");
        assert_eq!(personal_outcome(&config, own(Some(40.0), None), 16.0), Outcome::Reject);
    }

    #[test]
    fn thresholds_decide_in_the_right_order() {
        let mut config = SpamConfig::default();
        assert_eq!(outcome(&config, 0.0), Outcome::Deliver);
        assert_eq!(outcome(&config, 1.9), Outcome::Deliver);
        assert_eq!(outcome(&config, 2.0), Outcome::Suspicious);
        assert_eq!(outcome(&config, 4.9), Outcome::Suspicious);
        assert_eq!(outcome(&config, 5.0), Outcome::Junk);
        // Refusing stays off until it is asked for, however bad the score is.
        assert_eq!(outcome(&config, 99.0), Outcome::Junk);
        config.reject_score = Some(12.0);
        assert_eq!(outcome(&config, 11.9), Outcome::Junk);
        assert_eq!(outcome(&config, 12.0), Outcome::Reject);
    }

    #[test]
    fn a_greeting_has_to_be_a_name_that_is_not_ours() {
        let ours = "mail.uwu.test";
        assert!(helo_looks_wrong("", ours));
        assert!(helo_looks_wrong("localhost", ours));
        assert!(helo_looks_wrong("[192.0.2.1]", ours));
        assert!(helo_looks_wrong("192.0.2.1", ours));
        assert!(helo_looks_wrong("MAIL.UWU.TEST", ours));
        assert!(!helo_looks_wrong("mail.example.com", ours));
    }

    #[test]
    fn reputation_follows_the_domain_only_when_dmarc_vouches_for_it() {
        let ip: IpAddr = "192.0.2.77".parse().unwrap();
        let network = || Some("network:192.0.2.0/24".to_owned());
        assert_eq!(reputation_subject(Some(ip), None), network());
        assert_eq!(
            reputation_subject(Some(ip), Some(&verdict(true, Some("example.com")))),
            Some("domain:example.com".to_owned())
        );
        // Without DMARC the From domain could be anyone's, so the network counts instead.
        assert_eq!(reputation_subject(Some(ip), Some(&verdict(false, Some("example.com")))), network());
        assert_eq!(reputation_subject(Some(ip), Some(&verdict(true, None))), network());

        // A fetched message without an address the provider stood behind counts for nobody: there
        // is no network of the sender's, and the From domain alone could be anyone's.
        assert_eq!(reputation_subject(None, None), None);
        assert_eq!(reputation_subject(None, Some(&verdict(false, Some("example.com")))), None);
        assert_eq!(
            reputation_subject(None, Some(&verdict(true, Some("example.com")))),
            Some("domain:example.com".to_owned()),
            "unless DMARC vouches for the domain, which travels with the message"
        );
    }

    #[test]
    fn a_clean_message_says_that_no_rule_fired() {
        let headers = headers(&Score::default(), false, 5.0);
        assert!(headers.contains("X-Spam-Status: No, score=0.0 required=5.0 tests=none\r\n"), "{headers}");
    }

    #[test]
    fn the_header_says_what_fired() {
        let mut score = Score::default();
        score.add("SPF_FAIL", 2.0, None);
        score.add("SPAMHAUS_ZEN", 4.0, Some("Spamhaus ZEN".to_owned()));
        let headers = headers(&score, true, 5.0);
        assert!(headers.contains("X-Spam-Score: 6.0\r\n"));
        assert!(headers.contains("X-Spam-Status: Yes, score=6.0 required=5.0 tests=SPF_FAIL,SPAMHAUS_ZEN\r\n"));
    }

    #[test]
    fn the_reputation_is_counted_without_its_own_points() {
        let mut score = Score::default();
        score.add("NO_REVERSE_DNS", 1.5, None);
        score.add("KNOWN_JUNK_SENDER", 3.0, None);
        // Junk because of its past, but on its own merits this message is fine.
        assert_eq!(outcome(&SpamConfig::default(), score.points), Outcome::Suspicious);
        assert!((score.points_on_its_own() - 1.5).abs() < f32::EPSILON);
        assert_eq!(outcome(&SpamConfig::default(), score.points_on_its_own()), Outcome::Deliver);
    }

    #[test]
    fn domain_blocklist_answers_are_read_by_how_bad_they_are() {
        let code = |last: u8| Ipv4Addr::new(127, 0, 1, last);
        assert_eq!(domain_listing(&[]), DomainListing::Clean);
        assert_eq!(domain_listing(&[code(2)]), DomainListing::Spam);
        assert_eq!(domain_listing(&[code(4)]), DomainListing::Malicious);
        assert_eq!(domain_listing(&[code(102), code(5)]), DomainListing::Malicious);
        assert_eq!(domain_listing(&[code(103)]), DomainListing::Abused);
        // Refused or not understood: never a listing.
        assert_eq!(domain_listing(&[code(255)]), DomainListing::Unknown);
        assert_eq!(domain_listing(&[Ipv4Addr::new(127, 255, 255, 254)]), DomainListing::Unknown);
        assert_eq!(domain_rule(DomainListing::Unknown), None);
    }

    /// Spamhaus lists dbltest.com as a spam domain for testing; run with
    /// `cargo test -p uwumail-smtp domain_blocklist_test_entry -- --ignored`.
    #[tokio::test]
    #[ignore = "needs the internet and a resolver Spamhaus answers"]
    async fn domain_blocklist_test_entry() {
        let resolver = mail_auth::MessageAuthenticator::new_system_conf().unwrap();
        let codes = domain_list_answers_with(resolver.resolver(), "dbltest.com", DBL_ZONE).await.unwrap();
        assert_eq!(domain_listing(&codes), DomainListing::Spam);
    }

    #[test]
    fn word_statistics_alone_do_not_junk_an_authenticated_spotless_mail() {
        let mut score = Score::default();
        score.add("HTML_ONLY", 0.5, None);
        assert_eq!(bayes_ceiling(true, &score, None, Some(0.95)), Some(BAYES_ALONE_MAX));
        assert_eq!(bayes_ceiling(false, &score, None, Some(0.95)), None, "without DMARC it counts in full");
        // Security review SPAM-2: a fresh authenticated domain gets the full weight once the filter is
        // all but certain; a sender with a good history keeps the ceiling, a junk one never has it.
        assert_eq!(bayes_ceiling(true, &score, None, Some(0.995)), None);
        assert_eq!(bayes_ceiling(true, &score, Some(History::Mixed), Some(0.995)), None);
        assert_eq!(bayes_ceiling(true, &score, Some(History::Good), Some(0.995)), Some(BAYES_ALONE_MAX));
        assert_eq!(bayes_ceiling(true, &score, Some(History::Junk), Some(0.9)), None);
        assert_eq!(History::of(0.05), History::Good);
        assert_eq!(History::of(0.3), History::Mixed);
        assert_eq!(History::of(0.6), History::Junk);
        score.add("PHISHING_LINK_TEXT", 3.0, None);
        assert_eq!(
            bayes_ceiling(true, &score, Some(History::Good), Some(0.9)),
            None,
            "nor with anything else against it"
        );
        assert!(BAYES_ALONE_MAX < SpamConfig::default().junk_score);
        // What the person taught themselves, when it is sure, goes all the way.
        assert_eq!(personal_ceiling(Some(BAYES_ALONE_MAX), 0.995), f32::MAX);
        assert_eq!(personal_ceiling(Some(BAYES_ALONE_MAX), 0.9), BAYES_ALONE_MAX);
        assert_eq!(personal_ceiling(None, 0.5), f32::MAX);
    }

    #[test]
    fn a_known_good_sender_outweighs_a_small_complaint() {
        let mut score = Score::default();
        score.add("NO_AUTH", 1.0, None);
        score.add("KNOWN_GOOD_SENDER", -2.5, None);
        assert!(score.points < 0.0);
        assert_eq!(outcome(&SpamConfig::default(), score.points), Outcome::Deliver);
    }
}
