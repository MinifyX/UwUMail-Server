//! The rule check ("Regelprüfung", docs/spam-filter.md): which allowed and blocked senders change
//! nothing, which a server or domain block overrides, which allow and block overlap, and which are
//! listed twice. It ranks and matches the way [`crate::sender_lists`] decides, so a rule it calls
//! superfluous really can go: it only says so when it can prove it, and stays quiet otherwise.

use std::collections::HashMap;
use std::net::IpAddr;

use serde::Serialize;
use uwumail_store::{
    ListOwner, ListScope, Rule, RuleList, RuleQuery, RuleScope, RuleType, ScopeFilter, SenderKind, Store, StoreError,
    guess_sender_kind, normalize_sender, normalize_word, pattern_matches,
};

use crate::sender_lists::specificity_of;

/// Overlaps reported for one rule at most; a wide pattern can touch hundreds of entries.
const MAX_CONFLICTS: usize = 5;
/// Blocks named for a partly overridden allow at most.
const MAX_PARTLY: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FindingKind {
    /// Inside another rule with the same effect that decides at least as early: deleting it changes nothing.
    Redundant,
    /// An allow a server or domain block overrides, fully or partly.
    Ineffective,
    /// An allow and a block that both decide and overlap partly.
    Conflict,
    /// The same rule again in the same list.
    Duplicate,
}

/// The other rule a finding names.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Involved {
    #[serde(rename = "type")]
    pub rule_type: RuleType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list: Option<RuleList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub value: String,
    pub scope: RuleScope,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub kind: FindingKind,
    #[serde(rename = "type")]
    pub rule_type: RuleType,
    /// The rule the finding is about; 0 for one not saved yet.
    pub id: i64,
    pub other: Involved,
    /// Ineffective: whether the block covers the whole allow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full: Option<bool>,
    /// Conflict: whether this rule wins where the two overlap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wins: Option<bool>,
}

impl Finding {
    /// Whether deleting the rule changes nothing, so a cleanup may take it.
    pub fn removable(&self) -> bool {
        matches!(self.kind, FindingKind::Redundant | FindingKind::Duplicate)
    }

    /// Whether a person may see it: a server's or domain's rule only when it overrides theirs. An allow
    /// up there that their block overlaps changes nothing for them, and naming it would show the
    /// server's allows to anyone who blocks a wide pattern.
    fn shown_to(&self, own: ListScope) -> bool {
        self.kind != FindingKind::Conflict || self.other.scope.scope() == own
    }

    /// For a person: of a server or domain rule only its value and scope.
    pub fn redacted(mut self, own: ListScope) -> Finding {
        if self.other.scope.scope() != own {
            self.other.id = None;
            self.other.list = None;
            self.other.kind = None;
        }
        self
    }
}

/// A rule not saved yet, normalized the way saving it would, to [`check`] before it is added. `scope`
/// names whose list it goes on.
pub fn candidate(
    rule_type: RuleType,
    list: RuleList,
    kind: Option<SenderKind>,
    value: &str,
    scope: RuleScope,
    expires_at: Option<i64>,
) -> Result<Rule, StoreError> {
    let (kind, value, list) = match rule_type {
        RuleType::Sender => {
            let kind = kind.unwrap_or_else(|| guess_sender_kind(value));
            let list = if list == RuleList::Allow { RuleList::Allow } else { RuleList::Block };
            (kind.as_str().to_owned(), normalize_sender(kind, value)?, list)
        }
        RuleType::Word => {
            let pattern = normalize_word(value)?;
            let kind = if pattern.starts_with('/') { "regex" } else { "word" };
            (kind.to_owned(), pattern, RuleList::Points)
        }
    };
    Ok(Rule {
        rule_type,
        id: 0,
        list,
        kind,
        value,
        note: String::new(),
        points: None,
        scope,
        expires_at,
        hits: 0,
        last_hit_at: None,
        created_at: 0,
        created_by: String::new(),
    })
}

/// Every finding over these rules: an admin's whole set, or a person's own list with the server's and
/// their domain's rules. Rules that ran out are left out.
pub fn findings(rules: &[Rule], now: i64) -> Vec<Finding> {
    findings_in(rules, now, |_| true)
}

/// [`findings`] about the rules of the scopes `wanted` takes only; the others are still compared with.
fn findings_in(rules: &[Rule], now: i64, wanted: impl Fn(ListScope) -> bool) -> Vec<Finding> {
    let checker = Checker::new(rules.iter().collect(), now);
    let mut found = Vec::new();
    for index in 0..checker.entries.len() {
        if wanted(checker.entries[index].scope) {
            checker.about(index, &mut found);
        }
    }
    found
}

/// The findings about one rule not saved yet (see [`candidate`]), against the rules there are. When a
/// rule is edited, leave it out of `rules`.
pub fn check(rules: &[Rule], candidate: &Rule, now: i64) -> Vec<Finding> {
    let mut all: Vec<&Rule> = rules.iter().collect();
    all.push(candidate);
    let checker = Checker::new(all, now);
    let mut found = Vec::new();
    if let Some(index) = checker.entries.iter().position(|entry| std::ptr::eq(entry.rule, candidate)) {
        checker.about(index, &mut found);
    }
    found
}

/// Whose rules a check looks at: an admin all of them, a person their own with the server's and their
/// domain's, since those decide before or after theirs.
pub async fn rules_for(store: &Store, owner: ListOwner, login: &str) -> Result<Vec<Rule>, StoreError> {
    let ListOwner::Account(account) = owner else {
        return store.all_rules(RuleQuery::default()).await;
    };
    let mut scopes = vec![ListScope::Account(account), ListScope::Server];
    if let Some((_, name)) = login.rsplit_once('@')
        && let Some(domain) = store.domain(name).await?
    {
        scopes.push(ListScope::Domain(domain.id));
    }
    let mut rules = Vec::new();
    for scope in scopes {
        rules.extend(store.all_rules(RuleQuery { scope: ScopeFilter::One(scope), ..RuleQuery::default() }).await?);
    }
    Ok(rules)
}

/// What the check has to say for one view: everything for an admin; for a person only about their own
/// rules, and of a server or domain rule only its value and scope.
pub fn findings_for(rules: &[Rule], owner: ListOwner, now: i64) -> Vec<Finding> {
    match owner {
        ListOwner::Admin => findings(rules, now),
        ListOwner::Account(account) => {
            let own = ListScope::Account(account);
            // Only about the person's own rules: the server's and the domain's are not checked against
            // each other on every request a person makes.
            findings_in(rules, now, |scope| scope == own)
                .into_iter()
                .filter(|finding| finding.shown_to(own))
                .map(|f| f.redacted(own))
                .collect()
        }
    }
}

/// [`check`] for one view: a person's new rule against their own, the server's and their domain's
/// rules, redacted the same way. `except` is the rule being edited.
pub fn check_for(
    rules: &[Rule],
    owner: ListOwner,
    candidate: &Rule,
    except: Option<(RuleType, i64)>,
    now: i64,
) -> Vec<Finding> {
    let others: Vec<Rule> = rules.iter().filter(|rule| Some((rule.rule_type, rule.id)) != except).cloned().collect();
    let found = check(&others, candidate, now);
    match owner {
        ListOwner::Admin => found,
        ListOwner::Account(account) => {
            let own = ListScope::Account(account);
            found.into_iter().filter(|finding| finding.shown_to(own)).map(|finding| finding.redacted(own)).collect()
        }
    }
}

/// What a rule matches, in a form that can be compared.
#[derive(Debug, Clone)]
enum Shape {
    /// Addresses as `*` globs; empty when that cannot be said.
    Mail(Vec<String>),
    Net {
        v6: bool,
        bits: u128,
        prefix: u32,
    },
    Host {
        name: String,
        wildcard: bool,
    },
    /// A server entry that could not be read.
    Server,
    Word,
}

impl Shape {
    fn of(rule: &Rule) -> Shape {
        let value = rule.value.as_str();
        match rule.kind.as_str() {
            "address" if value.contains('*') => Shape::Mail(Vec::new()),
            "address" | "pattern" => Shape::Mail(vec![value.to_owned()]),
            "domain" => Shape::Mail(vec![format!("*@{value}"), format!("*@*.{value}")]),
            "host" => match value.strip_prefix("*.") {
                Some(parent) => Shape::Host { name: parent.to_owned(), wildcard: true },
                None => Shape::Host { name: value.to_owned(), wildcard: false },
            },
            "ip" => {
                let (address, prefix) = match value.split_once('/') {
                    Some((address, prefix)) => (address, prefix.parse::<u32>().ok()),
                    None => (value, None),
                };
                match address.parse::<IpAddr>() {
                    Ok(IpAddr::V4(ip)) => {
                        Shape::Net { v6: false, bits: u32::from(ip).into(), prefix: prefix.unwrap_or(32) }
                    }
                    Ok(IpAddr::V6(ip)) => Shape::Net { v6: true, bits: u128::from(ip), prefix: prefix.unwrap_or(128) },
                    Err(_) => Shape::Server,
                }
            }
            "word" | "regex" => Shape::Word,
            _ => Shape::Server,
        }
    }

    /// 0 for the sender's address, 1 for the sending server, 2 for words.
    fn dimension(&self) -> usize {
        match self {
            Shape::Mail(_) => 0,
            Shape::Net { .. } | Shape::Host { .. } | Shape::Server => 1,
            Shape::Word => 2,
        }
    }
}

fn masked(bits: u128, prefix: u32, v6: bool) -> u128 {
    let width = if v6 { 128 } else { 32 };
    let prefix = prefix.min(width);
    if prefix == 0 { 0 } else { bits & (u128::MAX << (128 - prefix)) >> (128 - width) }
}

/// Whether everything `inner` matches, `outer` matches too. Only says yes when sure.
fn contains(outer: &Shape, inner: &Shape) -> bool {
    match (outer, inner) {
        (Shape::Mail(outer), Shape::Mail(inner)) => {
            !outer.is_empty()
                && !inner.is_empty()
                // A glob matched as text, its '*' a letter no part of `outer` has: then `outer` matches
                // whatever the '*' stands for.
                && inner.iter().all(|glob| outer.iter().any(|wide| pattern_matches(wide, glob)))
        }
        (Shape::Net { v6, bits, prefix }, Shape::Net { v6: inner_v6, bits: inner_bits, prefix: inner_prefix }) => {
            v6 == inner_v6 && prefix <= inner_prefix && masked(*inner_bits, *prefix, *v6) == *bits
        }
        (Shape::Host { name, wildcard: false }, Shape::Host { name: inner, wildcard: false }) => name == inner,
        (Shape::Host { name, wildcard: true }, Shape::Host { name: inner, wildcard }) => {
            (*wildcard && inner == name) || inner.ends_with(&format!(".{name}"))
        }
        _ => false,
    }
}

/// Whether the two may match the same message. Says yes unless sure they cannot.
fn may_overlap(a: &Shape, b: &Shape) -> bool {
    match (a, b) {
        (Shape::Word, _) | (_, Shape::Word) => false,
        (Shape::Mail(a), Shape::Mail(b)) => {
            a.is_empty() || b.is_empty() || a.iter().any(|a| b.iter().any(|b| globs_meet(a, b)))
        }
        (Shape::Net { v6, .. }, Shape::Net { v6: other, .. }) if v6 != other => false,
        (Shape::Net { .. }, Shape::Net { .. }) => contains(a, b) || contains(b, a),
        (Shape::Host { name: a, wildcard: false }, Shape::Host { name: b, wildcard: false }) => a == b,
        (Shape::Host { name: exact, wildcard: false }, Shape::Host { name: parent, wildcard: true })
        | (Shape::Host { name: parent, wildcard: true }, Shape::Host { name: exact, wildcard: false }) => {
            exact.ends_with(&format!(".{parent}"))
        }
        (Shape::Host { name: a, .. }, Shape::Host { name: b, .. }) => {
            a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
        }
        // An address and a server, or a server's address and its name: one message can have both.
        _ => true,
    }
}

/// Whether one message may match both entries. A message has one sending address but may have two
/// confirmed names, and a block may match its envelope sender while an allow matches its From: only two
/// networks, or two allows (both by From), can be told apart.
fn co_match(a: &Entry<'_>, b: &Entry<'_>) -> bool {
    match (&a.shape, &b.shape) {
        (Shape::Net { .. }, Shape::Net { .. }) => may_overlap(&a.shape, &b.shape),
        (Shape::Mail(_), Shape::Mail(_)) if !a.block && !b.block => may_overlap(&a.shape, &b.shape),
        _ => true,
    }
}

/// Whether some address (exactly one '@') fits both globs. Linear: a person's lists can hold a thousand
/// patterns, and every allow is compared with every block.
fn globs_meet(a: &str, b: &str) -> bool {
    let ats = |glob: &str| glob.matches('@').count();
    match (ats(a), ats(b)) {
        (x, y) if x > 1 || y > 1 => false,
        (1, 1) if a.contains('*') && b.contains('*') => {
            // The '@' of both is the address's one '@', so the parts on each side have to meet.
            let ((a_local, a_domain), (b_local, b_domain)) =
                (a.split_once('@').unwrap_or_default(), b.split_once('@').unwrap_or_default());
            plain_globs_meet(a_local, b_local) && plain_globs_meet(a_domain, b_domain)
        }
        (x, _) if !a.contains('*') => x == 1 && pattern_matches(b, a),
        (_, y) if !b.contains('*') => y == 1 && pattern_matches(a, b),
        // At most one has an '@' and both a '*': the start of one, every middle part of both, an '@'
        // when neither has one and the end of one, in this order, fit both.
        _ => plain_globs_meet(a, b),
    }
}

/// Whether some text fits both globs, which have no '@' a '*' would have to stand for.
fn plain_globs_meet(a: &str, b: &str) -> bool {
    match (a.contains('*'), b.contains('*')) {
        (false, _) => pattern_matches(b, a),
        (_, false) => pattern_matches(a, b),
        _ => {
            let (a_start, b_start) = (a.split('*').next().unwrap_or_default(), b.split('*').next().unwrap_or_default());
            let (a_end, b_end) = (a.rsplit('*').next().unwrap_or_default(), b.rsplit('*').next().unwrap_or_default());
            (a_start.starts_with(b_start) || b_start.starts_with(a_start))
                && (a_end.ends_with(b_end) || b_end.ends_with(a_end))
        }
    }
}

/// How a rule ranks within its list, as `sender_lists` ranks: the narrower first, a block before an
/// allow as narrow.
type Key = (u32, bool);

struct Entry<'a> {
    rule: &'a Rule,
    scope: ListScope,
    block: bool,
    key: Key,
    shape: Shape,
    /// The domain an address or domain entry sits in, for the index.
    anchor: Option<String>,
}

impl Entry<'_> {
    /// Rules not saved yet come last, so the saved one is kept.
    fn order(&self) -> i64 {
        if self.rule.id == 0 { i64::MAX } else { self.rule.id }
    }

    fn involved(&self) -> Involved {
        Involved {
            rule_type: self.rule.rule_type,
            id: Some(self.rule.id),
            list: Some(self.rule.list),
            kind: Some(self.rule.kind.clone()),
            value: self.rule.value.clone(),
            scope: self.rule.scope.clone(),
        }
    }
}

/// One scope's entries, findable by domain so large lists stay quick.
#[derive(Default)]
struct ScopeIndex {
    all: Vec<usize>,
    /// Address and domain entries under every domain their anchor ends with.
    under: HashMap<String, Vec<usize>>,
    /// Address and domain entries by their anchor.
    at: HashMap<String, Vec<usize>>,
    /// Patterns and other mail entries without an anchor.
    loose: Vec<usize>,
    server: Vec<usize>,
    /// Words and expressions by their text: for words the check only looks for the same one again.
    words: HashMap<String, Vec<usize>>,
    /// Sender entries per list (allow, block), by rank.
    ranked: [Vec<(Key, usize)>; 2],
}

/// `mail.example.org`, `example.org`, `org`.
fn suffixes(domain: &str) -> impl Iterator<Item = &str> {
    std::iter::once(domain).chain(domain.match_indices('.').map(move |(at, _)| &domain[at + 1..]))
}

struct Checker<'a> {
    entries: Vec<Entry<'a>>,
    scopes: HashMap<ListScope, ScopeIndex>,
    /// Domain scopes by name, to find a person's domain.
    domains: HashMap<String, ListScope>,
}

impl<'a> Checker<'a> {
    fn new(rules: Vec<&'a Rule>, now: i64) -> Checker<'a> {
        let mut checker = Checker { entries: Vec::new(), scopes: HashMap::new(), domains: HashMap::new() };
        for rule in rules {
            if rule.expires_at.is_some_and(|at| at <= now) {
                continue;
            }
            if let RuleScope::Domain { name, .. } = &rule.scope {
                checker.domains.insert(name.clone(), rule.scope.scope());
            }
            let shape = Shape::of(rule);
            let key = match (rule.rule_type, sender_kind(&rule.kind)) {
                (RuleType::Sender, Some(kind)) => (specificity_of(kind, &rule.value), rule.list == RuleList::Block),
                _ => (0, false),
            };
            let anchor = match rule.kind.as_str() {
                "address" => rule.value.rsplit_once('@').map(|(_, domain)| domain.to_owned()),
                "domain" => Some(rule.value.clone()),
                _ => None,
            };
            let index = checker.entries.len();
            let scope = rule.scope.scope();
            let slot = checker.scopes.entry(scope).or_default();
            slot.all.push(index);
            match (&shape, &anchor) {
                (Shape::Mail(_), Some(anchor)) => {
                    slot.at.entry(anchor.clone()).or_default().push(index);
                    for suffix in suffixes(anchor) {
                        slot.under.entry(suffix.to_owned()).or_default().push(index);
                    }
                }
                (Shape::Mail(_), None) => slot.loose.push(index),
                (Shape::Word, _) => slot.words.entry(rule.value.clone()).or_default().push(index),
                _ => slot.server.push(index),
            }
            if shape.dimension() < 2 {
                slot.ranked[usize::from(key.1)].push((key, index));
            }
            let block = rule.list == RuleList::Block;
            checker.entries.push(Entry { rule, scope, block, key, shape, anchor });
        }
        for slot in checker.scopes.values_mut() {
            slot.ranked.iter_mut().for_each(|ranked| ranked.sort_unstable());
        }
        checker
    }

    /// The entries of `scope` that may overlap entry `index` in its own dimension (more, never fewer).
    fn near(&self, scope: ListScope, index: usize) -> Vec<usize> {
        let Some(slot) = self.scopes.get(&scope) else { return Vec::new() };
        let entry = &self.entries[index];
        let mut found = Vec::new();
        match (&entry.shape, entry.rule.kind.as_str(), &entry.anchor) {
            (Shape::Mail(_), "address", Some(domain)) => {
                for suffix in suffixes(domain) {
                    found.extend(slot.at.get(suffix).into_iter().flatten());
                }
                found.extend(&slot.loose);
            }
            (Shape::Mail(_), _, Some(domain)) => {
                found.extend(slot.under.get(domain).into_iter().flatten());
                for suffix in suffixes(domain).skip(1) {
                    found.extend(slot.at.get(suffix).into_iter().flatten());
                }
                found.extend(&slot.loose);
            }
            // shortcut: a pattern is compared with every mail entry of the scope; fine for hundreds of
            // patterns, index the patterns' literal parts if lists with thousands show up.
            (Shape::Mail(_), _, None) => {
                found.extend(slot.all.iter().filter(|other| self.entries[**other].shape.dimension() == 0))
            }
            (Shape::Word, ..) => found.extend(slot.words.get(&entry.rule.value).into_iter().flatten()),
            _ => found.extend(&slot.server),
        }
        found.retain(|other| *other != index);
        found
    }

    /// Whether `scope` has an entry on the `block` list ranking strictly between `low` and `high` that
    /// may match a message entry `index` matches.
    fn ranks_between(&self, scope: ListScope, index: usize, block: bool, low: Key, high: Option<Key>) -> bool {
        let Some(slot) = self.scopes.get(&scope) else { return false };
        let ranked = &slot.ranked[usize::from(block)];
        let first = ranked.partition_point(|(key, _)| *key <= low);
        ranked[first..]
            .iter()
            .take_while(|(key, _)| high.is_none_or(|high| *key < high))
            .any(|(_, other)| co_match(&self.entries[*other], &self.entries[index]))
    }

    /// The scopes whose blocks refuse before this scope decides: the server, and for a person their domain.
    fn above(&self, scope: ListScope, rule: &Rule) -> Vec<ListScope> {
        match (scope, &rule.scope) {
            (ListScope::Account(_), RuleScope::Account { name, .. }) => {
                // shortcut: a person's domain is the one of their login; mail to an alias on another
                // domain meets that domain's lists instead, so only the server makes a person's rule
                // superfluous, while their domain's blocks are still named as overriding their allows.
                let domain = name.rsplit_once('@').and_then(|(_, domain)| self.domains.get(domain));
                domain.copied().into_iter().chain([ListScope::Server]).collect()
            }
            (ListScope::Domain(_), _) => vec![ListScope::Server],
            _ => Vec::new(),
        }
    }

    /// Every finding about entry `index`.
    fn about(&self, index: usize, found: &mut Vec<Finding>) {
        let entry = &self.entries[index];
        let finding = |kind, other: &Entry<'_>| Finding {
            kind,
            rule_type: entry.rule.rule_type,
            id: entry.rule.id,
            other: other.involved(),
            full: None,
            wins: None,
        };
        let near = self.near(entry.scope, index);
        // The same value twice in a list. Saving refuses it, so this mostly warns about a new rule.
        if let Some(twin) = near.iter().map(|other| &self.entries[*other]).find(|other| {
            other.rule.kind == entry.rule.kind && other.rule.value == entry.rule.value && other.order() < entry.order()
        }) {
            found.push(finding(FindingKind::Duplicate, twin));
            return;
        }
        if entry.rule.rule_type == RuleType::Word {
            return;
        }
        let outlives = |other: &Entry<'_>| {
            other.rule.expires_at.is_none_or(|end| entry.rule.expires_at.is_some_and(|own| own <= end))
        };

        // Superfluous: inside a rule with the same effect in the same list, and nothing of the other
        // effect ranks between the two to decide once this one is gone.
        let same_list = near.iter().map(|other| &self.entries[*other]).find(|other| {
            other.block == entry.block
                && contains(&other.shape, &entry.shape)
                && outlives(other)
                && (!contains(&entry.shape, &other.shape) || other.order() < entry.order())
                && !self.ranks_between(entry.scope, index, !entry.block, other.key, Some(entry.key))
        });
        if let Some(wider) = same_list {
            let kind =
                if contains(&entry.shape, &wider.shape) { FindingKind::Duplicate } else { FindingKind::Redundant };
            found.push(finding(kind, wider));
            return;
        }
        let above = self.above(entry.scope, entry.rule);
        // A block inside a server or domain block, which refuses first, unless an allow up there ranks higher.
        // A person's mail can come in at an alias on another domain, past their login domain's lists:
        // only the server's blocks refuse all of it.
        let refuses_all =
            |scope: &&ListScope| !matches!(entry.scope, ListScope::Account(_)) || **scope == ListScope::Server;
        if entry.block {
            for scope in above.iter().filter(refuses_all) {
                let wider = self.near(*scope, index).into_iter().map(|other| &self.entries[other]).find(|other| {
                    other.block
                        && contains(&other.shape, &entry.shape)
                        && outlives(other)
                        && !self.ranks_between(*scope, index, false, other.key, None)
                });
                if let Some(wider) = wider {
                    found.push(finding(FindingKind::Redundant, wider));
                    return;
                }
            }
        }

        // An allow a block above overrides.
        if !entry.block {
            let mut partly = Vec::new();
            for scope in &above {
                for other in self.near(*scope, index).into_iter().map(|other| &self.entries[other]) {
                    if !other.block
                        || other.shape.dimension() != entry.shape.dimension()
                        || !may_overlap(&other.shape, &entry.shape)
                    {
                        continue;
                    }
                    let full = contains(&other.shape, &entry.shape)
                        && !self.ranks_between(*scope, index, false, other.key, None);
                    if full {
                        found.push(Finding { full: Some(true), ..finding(FindingKind::Ineffective, other) });
                        return;
                    }
                    partly.push(other);
                }
            }
            for other in partly.into_iter().take(MAX_PARTLY) {
                found.push(Finding { full: Some(false), ..finding(FindingKind::Ineffective, other) });
            }
        }

        // An allow and a block that overlap: in one list the narrower decides; a person's or domain's block
        // wins over an allow above. A narrower exception inside a wider rule is what lists are for, and
        // an allow overridden from above is reported as such.
        let mut conflicts = 0;
        let mut overlaps = |others: Vec<usize>, same: bool, found: &mut Vec<Finding>| {
            for other in others.into_iter().map(|other| &self.entries[other]) {
                if conflicts >= MAX_CONFLICTS {
                    return;
                }
                if other.block == entry.block
                    || other.shape.dimension() != entry.shape.dimension()
                    || !may_overlap(&other.shape, &entry.shape)
                {
                    continue;
                }
                let (inner, outer) = (contains(&other.shape, &entry.shape), contains(&entry.shape, &other.shape));
                let exception = (inner && entry.key > other.key) || (outer && other.key > entry.key);
                if (same && exception) || (!same && (inner || outer)) {
                    continue;
                }
                let wins = if same { entry.key > other.key } else { true };
                found.push(Finding { wins: Some(wins), ..finding(FindingKind::Conflict, other) });
                conflicts += 1;
            }
        };
        overlaps(near, true, found);
        if entry.block {
            for scope in above {
                overlaps(self.near(scope, index), false, found);
            }
        }
    }
}

fn sender_kind(kind: &str) -> Option<SenderKind> {
    Some(match kind {
        "ip" => SenderKind::Ip,
        "host" => SenderKind::Host,
        "address" => SenderKind::Address,
        "domain" => SenderKind::Domain,
        "pattern" => SenderKind::Pattern,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use uwumail_store::{SenderList, SenderListEntry};

    use super::*;
    use crate::sender_lists::{Decision, Lists, Sender};

    const LENI: i64 = 7;
    const ORG: i64 = 1;

    fn scope(which: char) -> RuleScope {
        match which {
            'p' => RuleScope::Account { id: LENI, name: "leni@example.org".into() },
            'd' => RuleScope::Domain { id: ORG, name: "example.org".into() },
            _ => RuleScope::Server,
        }
    }

    /// `"p block pattern *nl-*"`: scope (person, domain, server), list, kind, value.
    fn rule(id: i64, text: &str) -> Rule {
        let mut parts = text.split(' ');
        let (which, list, kind, value) =
            (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap());
        let list = if list == "allow" { RuleList::Allow } else { RuleList::Block };
        let rule_type = if matches!(kind, "word" | "regex") { RuleType::Word } else { RuleType::Sender };
        let mut rule =
            candidate(rule_type, list, sender_kind(kind), value, scope(which.chars().next().unwrap()), None).unwrap();
        rule.id = id;
        rule
    }

    fn rules(texts: &[&str]) -> Vec<Rule> {
        texts.iter().enumerate().map(|(index, text)| rule(index as i64 + 1, text)).collect()
    }

    /// The findings as `"<id> <kind> <other value>"`.
    fn found_in(texts: &[&str]) -> Vec<String> {
        findings(&rules(texts), 0)
            .iter()
            .map(|finding| format!("{} {:?} {}", finding.id, finding.kind, finding.other.value))
            .collect()
    }

    #[test]
    fn a_rule_inside_a_wider_one_with_the_same_effect_is_superfluous() {
        let found = found_in(&[
            "p block pattern *nl-*",
            "p block pattern *nl-konsumexperte*",
            "p block pattern *konsumexperte*",
        ]);
        assert_eq!(found, vec!["2 Redundant *nl-*"], "'*konsumexperte*' also matches without 'nl-'");

        let kinds = found_in(&[
            "p block domain example.com",
            "p block address leni@mail.example.com",
            "p block pattern *@example.com",
            "s block ip 192.0.2.0/24",
            "s block ip 192.0.2.7",
            "s block host *.example.net",
            "s block host mx.mail.example.net",
            "s block ip 2001:db8::1",
        ]);
        assert_eq!(
            kinds,
            vec![
                "2 Redundant example.com",
                "3 Redundant example.com",
                "5 Redundant 192.0.2.0/24",
                "7 Redundant *.example.net"
            ]
        );
    }

    #[test]
    fn an_opposite_rule_in_between_keeps_the_narrower_one() {
        let found = found_in(&[
            "p block domain example.com",
            "p allow domain shop.example.com",
            "p block address leni@shop.example.com",
        ]);
        assert!(found.iter().all(|line| !line.contains("Redundant")), "{found:?}");
        // Any allowed server outranks a domain: a blocked address is what still turns it away.
        let found =
            found_in(&["p block domain example.com", "p block address a@example.com", "p allow ip 192.0.2.0/24"]);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn admin_blocks_make_a_persons_block_superfluous_and_their_allow_ineffective() {
        let found = found_in(&[
            "s block domain spam.example.com",
            "p block address x@spam.example.com",
            "d block domain example.net",
            "p allow address boss@example.net",
            "s block pattern *news*",
            "p allow pattern *@example.org",
        ]);
        assert_eq!(
            found,
            vec![
                "2 Redundant spam.example.com",
                "4 Ineffective example.net",
                "6 Ineffective *news*",
                "5 Conflict *@example.org"
            ]
            .into_iter()
            .filter(|line| !line.starts_with('5'))
            .collect::<Vec<_>>()
        );
        let all = findings(
            &rules(&[
                "d block domain example.net",
                "p allow address boss@example.net",
                "s block pattern *news*",
                "p allow pattern *@example.org",
            ]),
            0,
        );
        assert_eq!(all[0].full, Some(true));
        assert_eq!(all[1].full, Some(false), "only news addresses are refused");

        let allowed_above = found_in(&[
            "s block domain spam.example.com",
            "s allow ip 192.0.2.0/24",
            "p block address x@spam.example.com",
        ]);
        assert!(allowed_above.is_empty(), "a server allowed above the domain still lets it through: {allowed_above:?}");
    }

    #[test]
    fn a_person_never_sees_admin_allows_their_block_overlaps() {
        let set =
            rules(&["s allow pattern *@partner.example", "d allow domain partner.example", "p block pattern *news*"]);
        let admin = findings_for(&set, ListOwner::Admin, 0);
        assert!(admin.iter().any(|finding| finding.kind == FindingKind::Conflict), "{admin:?}");
        assert!(findings_for(&set, ListOwner::Account(LENI), 0).is_empty());
        let probe = rule(9, "p block pattern *@*partner*");
        assert!(check_for(&set, ListOwner::Account(LENI), &probe, None, 0).is_empty());
    }

    #[test]
    fn overlapping_allow_and_block_name_the_winner_but_not_exceptions() {
        let all = findings(&rules(&["p allow pattern *@strato.example", "p block pattern *-nl*"]), 0);
        let summary: Vec<_> = all.iter().map(|finding| (finding.id, finding.kind, finding.wins)).collect();
        assert_eq!(summary, vec![(1, FindingKind::Conflict, Some(true)), (2, FindingKind::Conflict, Some(false))]);

        let exception = found_in(&["p block domain example.test", "p allow address boss@example.test"]);
        assert!(exception.is_empty(), "{exception:?}");
        let overruled = found_in(&["p allow pattern *@example.test", "p block domain example.test"]);
        assert_eq!(overruled, vec!["1 Conflict example.test", "2 Conflict *@example.test"], "the domain always wins");
        let person_over_server = findings(&rules(&["s allow pattern *@example.test", "p block pattern *news*"]), 0);
        assert_eq!(person_over_server.len(), 1);
        assert_eq!((person_over_server[0].id, person_over_server[0].wins), (2, Some(true)));
    }

    #[test]
    fn duplicates_and_new_rules_are_checked() {
        let existing = rules(&["p block pattern *nl-*", "p block word casino", "s block domain example.com"]);
        let check_one = |text: &str| -> Vec<String> {
            let mut new = rule(0, text);
            new.id = 0;
            check(&existing, &new, 0)
                .iter()
                .map(|finding| format!("{:?} {}", finding.kind, finding.other.value))
                .collect()
        };
        assert_eq!(check_one("p block pattern *NL-*"), vec!["Duplicate *nl-*"]);
        assert_eq!(check_one("p block word Casino"), vec!["Duplicate casino"]);
        assert!(check_one("d block word casino").is_empty(), "another list");
        assert_eq!(check_one("p block pattern *nl-news*"), vec!["Redundant *nl-*"]);
        assert_eq!(check_one("p allow address a@example.com"), vec!["Ineffective example.com"]);
        assert!(check_one("p block pattern *spam*").is_empty());
    }

    #[test]
    fn a_wider_rule_that_runs_out_keeps_the_narrower_one() {
        let mut rules = rules(&["p block domain example.com", "p block address a@example.com"]);
        rules[0].expires_at = Some(100);
        assert!(findings(&rules, 0).is_empty());
        rules[1].expires_at = Some(50);
        assert_eq!(findings(&rules, 0).len(), 1, "the narrower one ends first");
        assert!(findings(&rules, 100).is_empty(), "both ran out");
    }

    #[test]
    fn equal_rules_are_reported_once() {
        let mut rules = rules(&["p block pattern *@*.example.com", "p block pattern *@*.example.com"]);
        rules[1].kind = "pattern".into();
        let found = findings(&rules, 0);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].id, found[0].kind), (2, FindingKind::Duplicate));
    }

    #[test]
    fn globs_are_compared_soundly() {
        const GLOBS: &[&str] = &[
            "*a*", "a*", "*a", "a*b", "*ab*", "*a*b*", "*@b", "*@*.b", "*b@*", "a@b", "*a@*b", "*.b", "*@a*", "ab*ba",
            "a*a",
        ];
        let mut texts = vec![String::new()];
        let mut all = Vec::new();
        for _ in 0..6 {
            texts = texts.iter().flat_map(|text| "ab@.".chars().map(move |c| format!("{text}{c}"))).collect();
            all.extend(texts.iter().cloned());
        }
        for wide in GLOBS {
            for narrow in GLOBS {
                let (wide_shape, narrow_shape) =
                    (Shape::Mail(vec![wide.to_string()]), Shape::Mail(vec![narrow.to_string()]));
                if contains(&wide_shape, &narrow_shape) {
                    for text in &all {
                        assert!(
                            !pattern_matches(narrow, text) || pattern_matches(wide, text),
                            "{narrow} ⊆ {wide}: {text}"
                        );
                    }
                }
                let witness = all.iter().any(|text| {
                    text.matches('@').count() == 1 && pattern_matches(wide, text) && pattern_matches(narrow, text)
                });
                assert_eq!(globs_meet(wide, narrow), witness, "{wide} and {narrow}");
            }
        }
        assert!(contains(&Shape::Mail(vec!["*nl-*".into()]), &Shape::Mail(vec!["*nl-konsumexperte*".into()])));
        assert!(!globs_meet("*@a.example", "*@b.example*"), "an address has one '@'");
        assert!(!globs_meet("*nl@*", "*news@*") && globs_meet("*nl*", "*news@*") && !globs_meet("a@*@*", "*@*"));
    }

    /// Random lists in all three scopes: deleting what the check calls superfluous, one by one or all at
    /// once, never changes what the lists decide for any of a set of senders.
    #[test]
    fn deleting_what_is_superfluous_never_changes_a_decision() {
        const VALUES: &[(&str, &str)] = &[
            ("address", "a@x.test"),
            ("address", "b@m.x.test"),
            ("address", "nl-a@y.test"),
            ("address", "a-nl@x.test"),
            ("domain", "x.test"),
            ("domain", "m.x.test"),
            ("domain", "y.test"),
            ("pattern", "*nl-*"),
            ("pattern", "*-nl*"),
            ("pattern", "*@x.test"),
            ("pattern", "a-nl@*"),
            ("pattern", "*a@x*"),
            ("pattern", "*@m.x.test"),
            ("ip", "192.0.2.0/24"),
            ("ip", "192.0.2.7"),
            ("ip", "192.0.2.0/28"),
            ("ip", "198.51.100.0/24"),
            ("host", "mx.x.test"),
            ("host", "*.x.test"),
        ];
        let froms = ["a@x.test", "b@m.x.test", "nl-a@y.test", "a-nl@x.test", "c@x.test", "nl-b@m.x.test", "a@y.test"];
        let ips = ["192.0.2.7", "192.0.2.200", "198.51.100.1", "203.0.113.1"];
        let hosts: [&[&str]; 3] = [&[], &["mx.x.test"], &["a.m.x.test"]];
        let mut senders = Vec::new();
        for from in froms {
            for ip in ips {
                for (index, hosts) in hosts.iter().enumerate() {
                    let sender = Sender {
                        ip: Some(ip.parse().unwrap()),
                        envelope: Some(if index == 2 { "nl-z@y.test".into() } else { from.into() }),
                        from: Some(from.into()),
                        from_verified: index != 1,
                    };
                    senders.push((sender, hosts.iter().map(|host| host.to_string()).collect::<Vec<_>>()));
                }
            }
        }
        let entry = |rule: &Rule| SenderListEntry {
            id: rule.id,
            list: if rule.list == RuleList::Block { SenderList::Block } else { SenderList::Allow },
            kind: sender_kind(&rule.kind).unwrap(),
            value: rule.value.clone(),
            note: String::new(),
            domain: matches!(rule.scope, RuleScope::Domain { .. }).then(|| "example.org".into()),
            scope: rule.scope.scope(),
            created_at: 0,
            created_by: String::new(),
            expires_at: None,
            hits: 0,
            last_hit_at: None,
        };
        // Mail to Leni's login domain, or to an alias on another domain that her domain's lists miss.
        let decisions = |rules: &[Rule], domain: &str| -> Vec<u8> {
            let entries: Vec<_> = rules.iter().map(entry).collect();
            senders
                .iter()
                .map(|(sender, hosts)| match Lists::of(entries.clone(), hosts.clone()).decide(sender, LENI, domain) {
                    Decision::None => 0,
                    Decision::Allow(_) => 1,
                    Decision::Junk(_) => 2,
                    Decision::Reject(_) => 3,
                })
                .collect()
        };
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let mut checked = 0;
        for _ in 0..1500 {
            let mut rules: Vec<Rule> = Vec::new();
            for _ in 0..3 + random(7) {
                let (kind, value) = VALUES[random(VALUES.len())];
                let which = ['p', 'd', 's'][random(3)];
                let list = if random(2) == 0 { "allow" } else { "block" };
                let rule = rule(rules.len() as i64 + 1, &format!("{which} {list} {kind} {value}"));
                if !rules
                    .iter()
                    .any(|other| other.scope == rule.scope && other.value == rule.value && other.kind == rule.kind)
                {
                    rules.push(rule);
                }
            }
            let (before, alias_before) = (decisions(&rules, "example.org"), decisions(&rules, "example.net"));
            let found = findings(&rules, 0);
            let own = ListScope::Account(LENI);
            let hers: Vec<Finding> = found
                .iter()
                .filter(|finding| {
                    finding.shown_to(own) && rules.iter().any(|rule| rule.id == finding.id && rule.scope.scope() == own)
                })
                .map(|finding| finding.clone().redacted(own))
                .collect();
            assert_eq!(findings_for(&rules, ListOwner::Account(LENI), 0), hers, "a person's view {rules:#?}");
            for finding in &found {
                let only = finding.removable() || finding.full == Some(true);
                if !only {
                    continue;
                }
                checked += 1;
                let without: Vec<Rule> = rules.iter().filter(|rule| rule.id != finding.id).cloned().collect();
                assert_eq!(decisions(&without, "example.org"), before, "{finding:?} in {rules:#?}");
                if finding.removable() {
                    assert_eq!(decisions(&without, "example.net"), alias_before, "alias: {finding:?} in {rules:#?}");
                }
            }
            let cleaned: Vec<Rule> = rules
                .iter()
                .filter(|rule| !found.iter().any(|finding| finding.removable() && finding.id == rule.id))
                .cloned()
                .collect();
            assert_eq!(decisions(&cleaned, "example.org"), before, "cleaning up {rules:#?}");
            assert_eq!(decisions(&cleaned, "example.net"), alias_before, "cleaning up for an alias {rules:#?}");
        }
        assert!(checked > 100, "the random lists found too little to say much: {checked}");
    }
}
