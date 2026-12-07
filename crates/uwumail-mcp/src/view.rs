//! What an assistant may see (docs/mcp.md, "What the assistant sees"): the folders chosen for the
//! connection, never a mail with *Not for AI* or one in its thread, and the shared mailboxes as
//! set per connection. Anything else does not exist for it.

use std::collections::HashSet;

use uwumail_store::{
    Account, EmailRecord, Mailbox, MailboxRole, McpConnection, NOT_FOR_AI_KEYWORD, SharedAccess, Store,
};

/// One shared account (the owner of folders shared with the person) as the connection sees it.
#[derive(Debug, Clone)]
pub struct SharedAccount {
    pub owner: i64,
    pub login: String,
    /// Only reading: the connection says so, or the person's own rights.
    pub read_only: bool,
    /// The owner's folders shared with the person.
    pub mailboxes: HashSet<i64>,
}

#[derive(Debug, Clone)]
pub struct View {
    pub own: i64,
    /// Folders of the own account the connection does not see: the ones hidden for it and every
    /// folder below one of them (docs/security-audit-0.42.0.md, MCP-11).
    pub hidden: HashSet<i64>,
    pub shared: Vec<SharedAccount>,
    /// Junk folders of every account seen, for the trust facts.
    pub junk: HashSet<i64>,
}

impl View {
    pub async fn load(store: &Store, account: &Account, connection: &McpConnection) -> View {
        let mut junk = HashSet::new();
        let mut hidden: HashSet<i64> = connection.folders.hidden.iter().copied().collect();
        if let Ok(mailboxes) = store.mailboxes(account.id).await {
            for mailbox in &mailboxes {
                if mailbox.role == Some(MailboxRole::Junk) {
                    junk.insert(mailbox.id);
                }
            }
            hidden = with_descendants(hidden, &mailboxes);
        }
        let mut shared: Vec<SharedAccount> = Vec::new();
        for entry in store.mailboxes_shared_with(account.id).await.unwrap_or_default() {
            let access = connection.shared_access(entry.owner_id);
            if access == SharedAccess::Off || !entry.rights.contains('r') {
                continue;
            }
            let writes = entry.rights.chars().any(|right| "switexk".contains(right));
            if entry.mailbox.role == Some(MailboxRole::Junk) {
                junk.insert(entry.mailbox.id);
            }
            match shared.iter_mut().find(|s| s.owner == entry.owner_id) {
                Some(found) => {
                    found.mailboxes.insert(entry.mailbox.id);
                    found.read_only &= !writes;
                }
                None => shared.push(SharedAccount {
                    owner: entry.owner_id,
                    login: entry.owner_login.clone(),
                    read_only: access == SharedAccess::Read || !writes,
                    mailboxes: HashSet::from([entry.mailbox.id]),
                }),
            }
            if access == SharedAccess::Read
                && let Some(found) = shared.iter_mut().find(|s| s.owner == entry.owner_id)
            {
                found.read_only = true;
            }
        }
        View { own: account.id, hidden, shared, junk }
    }

    /// The accounts whose mail the assistant may see: the own one first.
    pub fn accounts(&self) -> Vec<i64> {
        std::iter::once(self.own).chain(self.shared.iter().map(|s| s.owner)).collect()
    }

    pub fn shared_account(&self, owner: i64) -> Option<&SharedAccount> {
        self.shared.iter().find(|s| s.owner == owner)
    }

    /// Whether the assistant may change things in this account.
    pub fn may_write(&self, account: i64) -> bool {
        account == self.own || self.shared_account(account).is_some_and(|s| !s.read_only)
    }

    /// Whether a folder is one the assistant sees.
    pub fn mailbox_visible(&self, account: i64, mailbox: i64) -> bool {
        if account == self.own {
            return !self.hidden.contains(&mailbox);
        }
        self.shared_account(account).is_some_and(|s| s.mailboxes.contains(&mailbox))
    }

    /// The folders of an account to leave out of a search.
    pub fn hidden_in(&self, account: i64) -> Vec<i64> {
        if account == self.own { self.hidden.iter().copied().collect() } else { Vec::new() }
    }

    /// Keeps the mails the assistant may see, in their order. In the own account hidden wins: a mail
    /// that also lies in a hidden folder is hidden, whatever other folder it is in (MCP-1).
    pub async fn visible(&self, store: &Store, account: i64, records: Vec<EmailRecord>) -> Vec<EmailRecord> {
        if account != self.own && self.shared_account(account).is_none() {
            return Vec::new();
        }
        let records: Vec<EmailRecord> = records
            .into_iter()
            .filter(|r| !r.keywords.iter().any(|k| k == NOT_FOR_AI_KEYWORD))
            .filter(|r| r.mailbox_ids.iter().any(|m| self.mailbox_visible(account, *m)))
            .filter(|r| account != self.own || !r.mailbox_ids.iter().any(|m| self.hidden.contains(m)))
            .collect();
        let threads: Vec<i64> = records.iter().map(|r| r.thread_id).collect::<HashSet<_>>().into_iter().collect();
        let barred = store.threads_with_keyword(account, threads, NOT_FOR_AI_KEYWORD).await.unwrap_or_else(|_| {
            // Unknown means hidden.
            records.iter().map(|r| r.thread_id).collect()
        });
        records.into_iter().filter(|r| !barred.contains(&r.thread_id)).collect()
    }

    /// A visible mail by its database id, in whichever account it is.
    pub async fn email(&self, store: &Store, id: i64) -> Option<(i64, EmailRecord)> {
        for account in self.accounts() {
            if let Ok(record) = store.email(account, id).await {
                return self.visible(store, account, vec![record]).await.pop().map(|r| (account, r));
            }
        }
        None
    }

    /// Visible mails by their ids, each with its account; the missing and hidden left out.
    pub async fn emails(&self, store: &Store, ids: &[i64]) -> Vec<(i64, EmailRecord)> {
        let mut out = Vec::new();
        let mut left: Vec<i64> = ids.to_vec();
        for account in self.accounts() {
            if left.is_empty() {
                break;
            }
            let found = store.emails_by_ids(account, left.clone()).await.unwrap_or_default();
            let found_ids: HashSet<i64> = found.iter().map(|r| r.id).collect();
            left.retain(|id| !found_ids.contains(id));
            for record in self.visible(store, account, found).await {
                out.push((account, record));
            }
        }
        out.sort_by_key(|(_, r)| ids.iter().position(|id| *id == r.id));
        out
    }

    pub fn in_junk(&self, record: &EmailRecord) -> bool {
        record.mailbox_ids.iter().any(|m| self.junk.contains(m))
    }
}

/// The hidden folders and every folder below one of them, at any depth.
fn with_descendants(mut hidden: HashSet<i64>, mailboxes: &[Mailbox]) -> HashSet<i64> {
    loop {
        let before = hidden.len();
        for mailbox in mailboxes {
            if mailbox.parent_id.is_some_and(|parent| hidden.contains(&parent)) {
                hidden.insert(mailbox.id);
            }
        }
        if hidden.len() == before {
            return hidden;
        }
    }
}
