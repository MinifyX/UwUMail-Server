//! The MCP scopes (docs/mcp.md, "Scopes"): what a connection may do, after the account's
//! protocol switches took theirs away.

use std::collections::BTreeSet;

use uwumail_store::{Account, Store};

/// Every scope there is, in the order the portal shows them.
pub const ALL: &[&str] = &[
    "mcp:mail.read",
    "mcp:mail.write",
    "mcp:mail.send",
    "mcp:mail.delete",
    "mcp:calendar.read",
    "mcp:calendar.write",
    "mcp:calendar.invite",
    "mcp:contacts.read",
    "mcp:contacts.write",
    "mcp:rules.read",
    "mcp:rules.write",
    "mcp:rules.vacation",
    "mcp:news.read",
    "mcp:news.write",
];

/// The read scope a scope needs.
fn read_of(scope: &str) -> Option<&'static str> {
    let area = scope.strip_prefix("mcp:")?.split('.').next()?;
    ALL.iter().copied().find(|s| *s == format!("mcp:{area}.read"))
}

/// Turns what was asked for into the full list: short forms expanded, read scopes added for write
/// scopes, unknown names dropped. Sorted in the order of [`ALL`].
pub fn expand<S: AsRef<str>>(asked: &[S]) -> Vec<String> {
    let mut set = BTreeSet::new();
    for scope in asked.iter().flat_map(|s| s.as_ref().split_whitespace().map(str::to_owned).collect::<Vec<_>>()) {
        match scope.as_str() {
            "mcp" => set.extend(ALL.iter().copied().filter(|s| s.ends_with(".read"))),
            "mcp:mail" | "mcp:calendar" | "mcp:contacts" | "mcp:rules" | "mcp:news" => {
                set.insert(ALL.iter().copied().find(|s| *s == format!("{scope}.read")).expect("known"));
                let write = format!("{scope}.write");
                if let Some(found) = ALL.iter().copied().find(|s| *s == write) {
                    set.insert(found);
                }
            }
            other => {
                if let Some(found) = ALL.iter().copied().find(|s| *s == other) {
                    set.insert(found);
                    if let Some(read) = read_of(found) {
                        set.insert(read);
                    }
                }
            }
        }
    }
    ALL.iter().copied().filter(|s| set.contains(s)).map(str::to_owned).collect()
}

/// What a connection's scopes are worth for this account now: mail and rules need JMAP, calendars
/// CalDAV, contacts CardDAV, News JMAP and the admin's switch (docs/news.md).
pub fn effective(store: &Store, account: &Account, scopes: &[String]) -> Scopes {
    let allowed = |scope: &str| -> bool {
        let area = scope.strip_prefix("mcp:").and_then(|s| s.split('.').next()).unwrap_or("");
        match area {
            "mail" | "rules" => account.protocols.jmap,
            "calendar" => account.protocols.jmap && account.protocols.caldav,
            "contacts" => account.protocols.jmap && account.protocols.carddav,
            "news" => account.protocols.jmap && account.has_mailbox() && store.news_allowed(),
            _ => false,
        }
    };
    Scopes(expand(scopes).into_iter().filter(|s| allowed(s)).collect())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scopes(pub Vec<String>);

impl Scopes {
    pub fn has(&self, scope: &str) -> bool {
        self.0.iter().any(|s| s == scope)
    }

    /// Any scope that changes something.
    pub fn any_write(&self) -> bool {
        self.0.iter().any(|s| !s.ends_with(".read"))
    }

    /// Calendars or contacts are open: the JMAP login needs the `dav` use.
    pub fn dav(&self) -> bool {
        self.0.iter().any(|s| s.starts_with("mcp:calendar") || s.starts_with("mcp:contacts"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_forms_and_implied_reads() {
        assert_eq!(expand(&["mcp:mail.write"]), vec!["mcp:mail.read", "mcp:mail.write"]);
        assert_eq!(expand(&["mcp:rules"]), vec!["mcp:rules.read", "mcp:rules.write"]);
        assert_eq!(
            expand(&["mcp:contacts.write mcp:mail.send"]),
            vec!["mcp:mail.read", "mcp:mail.send", "mcp:contacts.read", "mcp:contacts.write"]
        );
        assert_eq!(expand(&["mcp"]).len(), 5);
        assert_eq!(expand(&["mcp:news"]), vec!["mcp:news.read", "mcp:news.write"]);
        assert!(expand(&["mcp:admin", "openid"]).is_empty());
        // A stored connection that only had scopes this server no longer knows may do nothing.
        assert!(expand(&["mcp:prm", "mcp:prm.read", "mcp:prm.write"]).is_empty());
    }
}
