//! One IMAP connection: reading commands, answering them, and telling the client about changes
//! other connections and deliveries made.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use base64::Engine as _;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader};
use tokio::sync::broadcast;
use uwumail_store::{
    ALL_RIGHTS, Account, AppScope, DELETED_KEYWORD, FlagChange, ImapEmail, IngestRequest, LiveLogin, MailAuth,
    MailAuthDenied, MailboxTarget, Store, StoreError, normalize_rights,
};

use crate::command::*;
use crate::mailboxes::{self, Named, SEPARATOR};
use crate::parser::{self, ParseError};
use crate::response::{self, Out};
use crate::search;
use crate::{Imap, mime};

const MAX_LINE: usize = 64 * 1024;
/// Everything but APPEND: login data, mailbox names, search words.
const MAX_COMMAND: usize = 256 * 1024;
/// The largest literal before logging in: a user name or a password, which some apps send as a
/// literal. Anything bigger was only a way to make the server hold memory for a stranger.
const MAX_LITERAL_BEFORE_LOGIN: usize = 8 * 1024;
/// A whole command before logging in, its lines and literals together.
const MAX_COMMAND_BEFORE_LOGIN: usize = MAX_LINE;
const LOGIN_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a connection may stay without logging in, however busy it keeps: NOOP after NOOP, or
/// an AUTHENTICATE challenge nobody answers, held a connection slot for ever
/// (security-audit-0.16.0 PROTOCOLS-17, the IMAP side of 0.7.0 S-47).
const PRE_LOGIN_LIMIT: Duration = Duration::from_secs(3 * 60);
/// RFC 3501 asks for at least 30 minutes before logging out an idle client.
const IDLE_CLIENT_TIMEOUT: Duration = Duration::from_secs(31 * 60);
const IDLE_LIMIT: Duration = Duration::from_secs(29 * 60);
const MAX_AUTH_FAILURES: u32 = 3;
/// A LIST pattern of the 255 characters a mailbox name may have, in UTF-8.
const MAX_PATTERN_BYTES: usize = 4 * 255;

/// IMAP4rev1 comes first: some clients only look at the first word. LITERAL+ covers what
/// IMAP4rev2's LITERAL- asks for.
pub const CAPABILITIES_BEFORE_LOGIN: &str =
    "IMAP4rev1 IMAP4rev2 SASL-IR LITERAL+ ID ENABLE IDLE AUTH=PLAIN AUTH=OAUTHBEARER AUTH=XOAUTH2";

/// The text of the greeting. The UwUMail apps know a UwUMail server by it and then have their IMAP
/// accounts' pictures fetched here (docs/jmap-remote.md), so it stays as it is.
pub const GREETING: &str = "UwUMail IMAP ready";

pub fn capabilities_after_login(max_append: usize) -> String {
    format!(
        "IMAP4rev1 IMAP4rev2 LITERAL+ ID ENABLE IDLE NAMESPACE UIDPLUS MOVE UNSELECT CHILDREN SPECIAL-USE \
         LIST-EXTENDED LIST-STATUS ESEARCH SEARCHRES CONDSTORE QRESYNC QUOTA QUOTA=RES-STORAGE UTF8=ACCEPT \
         STATUS=SIZE WITHIN BINARY UNAUTHENTICATE ACL RIGHTS=kxte APPENDLIMIT={max_append}"
    )
}

/// What a selected mailbox looks like to the client: message sequence numbers are positions in
/// `messages`.
struct Selected {
    mailbox_id: i64,
    /// The account the mailbox belongs to: the logged-in one, or whoever shared it.
    owner: i64,
    /// What the logged-in account may do in it (RFC 4314 letters).
    rights: String,
    read_only: bool,
    messages: Vec<Known>,
    highest_modseq: u64,
    /// The owner's last change to the sharing that this selection saw.
    sharing_modseq: u64,
}

#[derive(Clone)]
struct Known {
    uid: u32,
    modseq: u64,
    keywords: Vec<String>,
    /// Gone from the mailbox, but the client was not told yet.
    expunged: bool,
}

impl Selected {
    fn largest_uid(&self) -> u32 {
        self.messages.last().map_or(0, |known| known.uid)
    }

    /// Positions (0-based) of the messages a set names, in order.
    fn resolve(&self, set: &SequenceSet, uid: bool) -> Vec<usize> {
        if uid {
            let set = set.sorted(self.largest_uid());
            self.messages
                .iter()
                .enumerate()
                .filter(|(_, known)| set.contains(known.uid))
                .map(|(index, _)| index)
                .collect()
        } else {
            let set = set.sorted(self.messages.len() as u32);
            (0..self.messages.len()).filter(|index| set.contains(*index as u32 + 1)).collect()
        }
    }

    fn position(&self, uid: u32) -> Option<usize> {
        self.messages.binary_search_by_key(&uid, |known| known.uid).ok()
    }

    /// Forgets the messages with these UIDs in one pass and returns where they were, last first:
    /// the order EXPUNGE responses name them in. Taking them out one by one moved the rest of the
    /// list each time, which with tens of thousands of messages took minutes
    /// (security-audit-0.16.0 PANIC-6).
    fn forget(&mut self, uids: &[u32]) -> Vec<usize> {
        let gone: HashSet<u32> = uids.iter().copied().collect();
        let mut positions: Vec<usize> =
            self.messages.iter().enumerate().filter(|(_, known)| gone.contains(&known.uid)).map(|(at, _)| at).collect();
        positions.reverse();
        self.messages.retain(|known| !gone.contains(&known.uid));
        positions
    }
}

enum Flow {
    Continue,
    Logout,
}

enum IdleEvent {
    Line(io::Result<usize>),
    Change,
    Timeout,
}

pub struct Session<R, W> {
    imap: Imap,
    store: Store,
    peer: SocketAddr,
    reader: BufReader<R>,
    writer: W,
    account: Option<Account>,
    /// What the account logged in with, checked again before every command.
    login: Option<LiveLogin>,
    auth_failures: u32,
    utf8: bool,
    /// The client uses modseqs: untagged FETCH answers carry MODSEQ.
    condstore: bool,
    qresync: bool,
    /// The client enabled IMAP4rev2 (RFC 9051): ESEARCH answers, no RECENT, UTF-8 names.
    rev2: bool,
    selected: Option<Selected>,
    /// The UIDs `SEARCH RETURN (SAVE)` kept for `$` (RFC 5182).
    saved: Vec<u32>,
    changes: Option<broadcast::Receiver<uwumail_store::StateChange>>,
    /// Since when the connection is without a login: since it opened, or since UNAUTHENTICATE.
    unauthenticated_since: tokio::time::Instant,
    /// Logged in to the honeypot: `store` is then the fake store, and this holds the session slot.
    decoy: Option<std::sync::Arc<uwumail_store::HoneypotSession>>,
    /// Commands of the decoy session logged so far; see [`DECOY_COMMANDS_LOGGED`].
    decoy_logged: u32,
    /// What the client says it is (`ID`), for the honeypot's log only.
    client_id: String,
}

/// The commands one decoy session logs at most: each log line is a write on the main store, and
/// a pipelining client must not keep it from real deliveries. The first ones show what it was after.
const DECOY_COMMANDS_LOGGED: u32 = 50;

/// A honeypot log line for a command: no message bodies, only their size.
fn describe(body: &CommandBody) -> String {
    match body {
        CommandBody::Append { mailbox, message, .. } => format!("Append {mailbox:?} ({} bytes)", message.len()),
        // Shown as the line's client already.
        CommandBody::Id(_) => "Id".into(),
        // The store shortens it further; a command line is bounded already.
        other => format!("{other:?}"),
    }
}

fn no(tag: &str, code: Option<&str>, text: &str) -> String {
    match code {
        Some(code) => format!("{tag} NO [{code}] {text}\r\n"),
        None => format!("{tag} NO {text}\r\n"),
    }
}

fn no_permission(tag: &str) -> String {
    no(tag, Some("NOPERM"), "You may not do that in this mailbox")
}

fn store_error(tag: &str, err: &StoreError) -> String {
    match err {
        StoreError::NotFound(_) => no(tag, Some("NONEXISTENT"), "No such mailbox"),
        StoreError::QuotaExceeded => no(tag, Some("OVERQUOTA"), "The mailbox is full"),
        StoreError::Rule { message, .. } => no(tag, Some("CANNOT"), message),
        other => {
            tracing::error!(%other, "imap command failed in the store");
            no(tag, Some("SERVERBUG"), "Something went wrong, please try again")
        }
    }
}

impl<R, W> Session<R, W>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    pub fn new(imap: Imap, peer: SocketAddr, reader: R, writer: W) -> Self {
        // Canonicalise an IPv4-mapped IPv6 peer to plain IPv4, like the SMTP and HTTP listeners do.
        // Otherwise the login limiter's /64 key folds every `::ffff:a.b.c.d` to `::` -- one IPv4
        // client would throttle all of them -- and a ban reported to the gateway would name an
        // address fail2ban cannot match (security-audit-0.5.2 S-27).
        let peer = SocketAddr::new(peer.ip().to_canonical(), peer.port());
        Session {
            store: imap.store.clone(),
            imap,
            peer,
            reader: BufReader::new(reader),
            writer,
            account: None,
            login: None,
            auth_failures: 0,
            utf8: false,
            condstore: false,
            qresync: false,
            rev2: false,
            selected: None,
            saved: Vec::new(),
            changes: None,
            unauthenticated_since: tokio::time::Instant::now(),
            decoy: None,
            decoy_logged: 0,
            client_id: String::new(),
        }
    }

    /// The largest APPEND a logged-in session takes; a decoy's fake mailbox holds no more anyway.
    fn max_append(&self) -> usize {
        match self.decoy {
            Some(_) => self.imap.max_append.min(uwumail_store::HONEYPOT_QUOTA_BYTES as usize),
            None => self.imap.max_append,
        }
    }

    /// How long the next command (or answer to a challenge) may take to arrive. Before logging
    /// in, also no longer than what is left of [`PRE_LOGIN_LIMIT`].
    fn read_limit(&self) -> Duration {
        if self.account.is_some() {
            return IDLE_CLIENT_TIMEOUT;
        }
        LOGIN_TIMEOUT.min(PRE_LOGIN_LIMIT.saturating_sub(self.unauthenticated_since.elapsed()))
    }

    /// Reads the answer to a SASL challenge under the same clock as a command. `None` when the
    /// time is up: the connection is told so and is to be closed.
    async fn read_answer(&mut self) -> io::Result<Option<Vec<u8>>> {
        match tokio::time::timeout(self.read_limit(), self.read_line(MAX_LINE)).await {
            Ok(line) => line.map(Some),
            Err(_) => {
                self.send(b"* BYE Autologout, you were idle for too long\r\n").await?;
                Ok(None)
            }
        }
    }

    async fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        let limit = crate::WRITE_TIMEOUT.min(self.read_limit());
        crate::write_within(&mut self.writer, bytes, limit).await
    }

    async fn flush(&mut self) -> io::Result<()> {
        let limit = crate::WRITE_TIMEOUT.min(self.read_limit());
        crate::flush_within(&mut self.writer, limit).await
    }

    pub async fn run(mut self) -> io::Result<()> {
        let greeting = format!("* OK [CAPABILITY {CAPABILITIES_BEFORE_LOGIN}] {GREETING}\r\n");
        self.send(greeting.as_bytes()).await?;
        self.flush().await?;
        loop {
            let limit = self.read_limit();
            let command = match tokio::time::timeout(limit, self.read_command()).await {
                Ok(Ok(Some(command))) => command,
                Ok(Ok(None)) => return Ok(()),
                Ok(Err(err)) if err.kind() == io::ErrorKind::InvalidData => {
                    self.send(format!("* BYE {err}\r\n").as_bytes()).await?;
                    self.flush().await?;
                    return Ok(());
                }
                Ok(Err(err)) => return Err(err),
                Err(_) => {
                    self.send(b"* BYE Autologout, you were idle for too long\r\n").await?;
                    self.flush().await?;
                    return Ok(());
                }
            };
            let flow = match parser::parse_command(&command, self.utf8) {
                Ok(command) => self.dispatch(command).await?,
                Err(ParseError { tag, message }) => {
                    let tag = tag.unwrap_or_else(|| "*".into());
                    if let Some(code) = message.strip_prefix('[').and_then(|m| m.split_once(']')) {
                        self.send(format!("{tag} NO [{}]{}\r\n", code.0, code.1).as_bytes()).await?;
                    } else {
                        self.send(format!("{tag} BAD {message}\r\n").as_bytes()).await?;
                    }
                    Flow::Continue
                }
            };
            self.flush().await?;
            if matches!(flow, Flow::Logout) {
                return Ok(());
            }
        }
    }

    async fn read_line(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        let mut line = Vec::new();
        let read = (&mut self.reader).take(limit as u64 + 1).read_until(b'\n', &mut line).await?;
        if read > limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Line too long"));
        }
        Ok(line)
    }

    /// Reads a command with its literals. `None` when the client hung up.
    async fn read_command(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut command = Vec::new();
        loop {
            let line = self.read_line(MAX_LINE).await?;
            if line.is_empty() {
                return Ok(None);
            }
            if !line.ends_with(b"\n") {
                return Ok(None);
            }
            command.extend_from_slice(&line);
            let Some((size, non_synchronizing)) = parser::literal_announcement(&line) else {
                return Ok(Some(command));
            };
            let is_append = String::from_utf8_lossy(&command[..command.len().min(64)])
                .split(' ')
                .nth(1)
                .is_some_and(|word| word.eq_ignore_ascii_case("APPEND"));
            // The generous append limit is for people who are logged in. Before that, a stranger
            // could announce a literal of the full message size and make the server set aside that
            // much -- the bytes are never sent, the memory is held until the login times out, and
            // one short line per connection is all it costs. Nothing before a login needs more than
            // a user name and a password.
            let (limit, in_all) = match self.account {
                None => (MAX_LITERAL_BEFORE_LOGIN, MAX_COMMAND_BEFORE_LOGIN),
                Some(_) if is_append => (self.max_append(), self.max_append() + MAX_COMMAND),
                Some(_) => (MAX_COMMAND, 2 * MAX_COMMAND),
            };
            if size > limit || command.len() + size > in_all {
                if non_synchronizing {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "Literal too big"));
                }
                let tag = String::from_utf8_lossy(&command).split(' ').next().unwrap_or("*").to_owned();
                let answer = if is_append {
                    no(&tag, Some("TOOBIG"), "The message is too big")
                } else {
                    format!("{tag} BAD Too much data\r\n")
                };
                self.send(answer.as_bytes()).await?;
                self.flush().await?;
                command.clear();
                continue;
            }
            if !non_synchronizing {
                self.send(b"+ Ready for literal data\r\n").await?;
                self.flush().await?;
            }
            // Grown as the bytes arrive, not set aside up front: an announced literal that never
            // comes costs nothing.
            if (&mut self.reader).take(size as u64).read_to_end(&mut command).await? < size {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }

    async fn dispatch(&mut self, command: Command) -> io::Result<Flow> {
        let tag = command.tag.clone();
        let authenticated = self.account.is_some();
        let needs_selection = matches!(
            command.body,
            CommandBody::Close
                | CommandBody::Unselect
                | CommandBody::Expunge { .. }
                | CommandBody::Search { .. }
                | CommandBody::Fetch { .. }
                | CommandBody::Store { .. }
                | CommandBody::Copy { .. }
                | CommandBody::Move { .. }
                | CommandBody::Check
        );
        match &command.body {
            CommandBody::Capability | CommandBody::Noop | CommandBody::Logout | CommandBody::Id(_) => {}
            CommandBody::Login { .. } | CommandBody::Authenticate { .. } | CommandBody::StartTls if authenticated => {
                self.send(format!("{tag} BAD Already logged in\r\n").as_bytes()).await?;
                return Ok(Flow::Continue);
            }
            CommandBody::Login { .. } | CommandBody::Authenticate { .. } | CommandBody::StartTls => {}
            CommandBody::Enable(_) if !authenticated => {
                self.send(format!("{tag} BAD Log in first\r\n").as_bytes()).await?;
                return Ok(Flow::Continue);
            }
            _ if !authenticated => {
                self.send(format!("{tag} BAD Log in first\r\n").as_bytes()).await?;
                return Ok(Flow::Continue);
            }
            _ if needs_selection && self.selected.is_none() => {
                self.send(format!("{tag} BAD Select a mailbox first\r\n").as_bytes()).await?;
                return Ok(Flow::Continue);
            }
            _ => {}
        }
        if authenticated && !matches!(command.body, CommandBody::Logout) && !self.login_holds().await {
            return self.login_ended().await;
        }
        // Someone else's mailbox is used with the rights it has now, not those it had when it was
        // selected: a share narrowed in between counts from the very next command
        // (security-audit-0.16.0 PANIC-7).
        if needs_selection {
            let closing = matches!(command.body, CommandBody::Close | CommandBody::Unselect);
            self.recheck_rights(!closing).await?;
        }

        if let CommandBody::Id(id) = &command.body
            && !id.is_empty()
        {
            self.client_id.clone_from(id);
        }
        if self.decoy.is_some()
            && self.decoy_logged < DECOY_COMMANDS_LOGGED
            && let Some(account) = &self.account
        {
            self.decoy_logged += 1;
            let detail = describe(&command.body);
            let (ip, login) = (self.peer.ip().to_string(), account.login.clone());
            if let Err(err) = self.store.honeypot_log(&ip, &login, "imap", &self.client_id, "command", &detail).await {
                tracing::warn!(%err, "honeypot log failed");
            }
        }
        let body = self.fill_saved(command.body);
        let close = matches!(body, CommandBody::Close);
        let result = match body {
            CommandBody::Capability => {
                let capabilities = match self.account {
                    Some(_) => capabilities_after_login(self.max_append()),
                    None => CAPABILITIES_BEFORE_LOGIN.to_owned(),
                };
                self.send(format!("* CAPABILITY {capabilities}\r\n").as_bytes()).await?;
                Ok(format!("{tag} OK Capability completed\r\n"))
            }
            CommandBody::Noop | CommandBody::Check => {
                self.refresh(true).await?;
                Ok(format!("{tag} OK Nothing to do, all fine\r\n"))
            }
            CommandBody::Logout => {
                self.send(b"* BYE See you soon\r\n").await?;
                self.send(format!("{tag} OK Logout completed\r\n").as_bytes()).await?;
                return Ok(Flow::Logout);
            }
            CommandBody::StartTls => Ok(format!("{tag} BAD The connection is encrypted already\r\n")),
            CommandBody::Id(_) => {
                self.send(b"* ID (\"name\" \"UwUMail\" \"vendor\" \"UwUMail\")\r\n").await?;
                Ok(format!("{tag} OK Id completed\r\n"))
            }
            CommandBody::Login { username, password } => return self.login(&tag, &username, &password).await,
            CommandBody::Authenticate { mechanism, initial } => {
                return self.authenticate(&tag, &mechanism, initial).await;
            }
            CommandBody::Enable(capabilities) => {
                let mut enabled = Vec::new();
                for capability in capabilities {
                    match capability.as_str() {
                        "CONDSTORE" => self.condstore = true,
                        "QRESYNC" => {
                            self.qresync = true;
                            self.condstore = true;
                        }
                        "UTF8=ACCEPT" => self.utf8 = true,
                        "IMAP4REV2" => {
                            // IMAP4rev2 mailbox names are UTF-8, never modified UTF-7.
                            self.rev2 = true;
                            self.utf8 = true;
                            enabled.push("IMAP4rev2".to_owned());
                            continue;
                        }
                        _ => continue,
                    }
                    enabled.push(capability);
                }
                let names: String = enabled.iter().map(|name| format!(" {name}")).collect();
                self.send(format!("* ENABLED{names}\r\n").as_bytes()).await?;
                Ok(format!("{tag} OK Enabled\r\n"))
            }
            CommandBody::Namespace => {
                let namespace = format!(
                    "* NAMESPACE ((\"\" \"{SEPARATOR}\")) ((\"{}{SEPARATOR}\" \"{SEPARATOR}\")) NIL\r\n",
                    mailboxes::SHARED_PREFIX
                );
                self.send(namespace.as_bytes()).await?;
                Ok(format!("{tag} OK Namespace completed\r\n"))
            }
            CommandBody::Unauthenticate => {
                // Back to the start: nothing of the old login stays with the connection.
                self.account = None;
                self.login = None;
                if self.decoy.take().is_some() {
                    self.store = self.imap.store.clone();
                }
                self.unauthenticated_since = tokio::time::Instant::now();
                self.selected = None;
                self.saved.clear();
                self.changes = None;
                self.condstore = false;
                self.qresync = false;
                self.rev2 = false;
                self.utf8 = false;
                Ok(format!("{tag} OK Unauthenticate completed, log in again\r\n"))
            }
            CommandBody::GetAcl { mailbox } => self.get_acl(&tag, &mailbox).await,
            CommandBody::SetAcl { mailbox, identifier, rights } => {
                self.set_acl(&tag, &mailbox, &identifier, Some(&rights)).await
            }
            CommandBody::DeleteAcl { mailbox, identifier } => self.set_acl(&tag, &mailbox, &identifier, None).await,
            CommandBody::ListRights { mailbox, identifier } => self.list_rights(&tag, &mailbox, &identifier).await,
            CommandBody::MyRights { mailbox } => self.my_rights(&tag, &mailbox).await,
            CommandBody::Select { mailbox, read_only, condstore, qresync } => {
                self.select(&tag, &mailbox, read_only, condstore, qresync).await
            }
            CommandBody::Create { mailbox } => self.create(&tag, &mailbox).await,
            CommandBody::Delete { mailbox } => self.delete(&tag, &mailbox).await,
            CommandBody::Rename { from, to } => self.rename(&tag, &from, &to).await,
            CommandBody::Subscribe { mailbox } => self.subscribe(&tag, &mailbox, true).await,
            CommandBody::Unsubscribe { mailbox } => self.subscribe(&tag, &mailbox, false).await,
            CommandBody::List(list) => self.list(&tag, list, "LIST").await,
            CommandBody::Lsub { reference, pattern } => {
                let list = ListCommand {
                    reference,
                    patterns: vec![pattern],
                    subscribed: true,
                    extended: false,
                    ..Default::default()
                };
                self.list(&tag, list, "LSUB").await
            }
            CommandBody::Status { mailbox, items } => self.status(&tag, &mailbox, &items).await,
            CommandBody::Append { mailbox, flags, date, message } => {
                self.append(&tag, &mailbox, flags, date, message).await
            }
            CommandBody::Idle => return self.idle(&tag).await,
            CommandBody::Close | CommandBody::Unselect => {
                if let Some(selected) = self.selected.take()
                    && close
                    && !selected.read_only
                    && selected.rights.contains('e')
                    && let Err(err) = self.store.imap_expunge(selected.owner, selected.mailbox_id, None).await
                {
                    tracing::warn!(%err, "expunging on CLOSE failed");
                }
                self.saved.clear();
                if self.qresync {
                    self.send(b"* OK [CLOSED] Previous mailbox closed\r\n").await?;
                }
                Ok(format!("{tag} OK Closed\r\n"))
            }
            CommandBody::Expunge { uids } => self.expunge(&tag, uids).await,
            CommandBody::Search { uid, returns, criteria } => self.search(&tag, uid, returns, criteria).await,
            CommandBody::Fetch { uid, set, items, changed_since, vanished } => {
                self.fetch(&tag, uid, set, items, changed_since, vanished).await
            }
            CommandBody::Store { uid, set, unchanged_since, action, silent, flags } => {
                self.store_flags(&tag, uid, set, unchanged_since, action, silent, flags).await
            }
            CommandBody::Copy { uid, set, mailbox } => self.copy(&tag, uid, set, &mailbox, false).await,
            CommandBody::Move { uid, set, mailbox } => self.copy(&tag, uid, set, &mailbox, true).await,
            CommandBody::GetQuota { root } => self.quota(&tag, Some(root), None).await,
            CommandBody::GetQuotaRoot { mailbox } => self.quota(&tag, None, Some(mailbox)).await,
        };
        let answer = match result {
            Ok(answer) => answer,
            Err(err) => store_error(&tag, &err),
        };
        self.send(answer.as_bytes()).await?;
        Ok(Flow::Continue)
    }

    fn account_id(&self) -> i64 {
        self.account.as_ref().map_or(0, |account| account.id)
    }

    /// Whether the login of this connection still holds, and the account as it is now if so. A
    /// connection stays open for hours; a revoked app password, a new password, IMAP switched off
    /// or the account disabled, trashed or deleted has to end it, not only the next login.
    async fn login_holds(&mut self) -> bool {
        let Some(login) = &self.login else { return true };
        // A network that logged in to the honeypot since loses its open connections too.
        if self.store.is_honeypot_blocked(&self.peer.to_string()) {
            tracing::info!(account = login.account_id, peer = %self.peer, "network blocked by the honeypot, closing");
            return false;
        }
        match self.store.live_login(login, Some("imap")).await {
            Ok(Some(account)) => {
                self.account = Some(account);
                true
            }
            Ok(None) => {
                tracing::info!(account = login.account_id, peer = %self.peer, "imap login no longer valid, closing");
                false
            }
            Err(err) => {
                tracing::error!(%err, "checking an imap login again failed");
                false
            }
        }
    }

    async fn login_ended(&mut self) -> io::Result<Flow> {
        self.send(b"* BYE Your login is no longer valid, please log in again\r\n").await?;
        Ok(Flow::Logout)
    }

    /// The account's own mailboxes, then those others share with it under `Shared/`.
    async fn named(&mut self) -> Result<Vec<Named>, StoreError> {
        let me = self.account_id();
        let mut named = mailboxes::named(self.store.imap_mailboxes(me).await?, me);
        let shared = self.store.mailboxes_shared_with(me).await?;
        if shared.is_empty() {
            return Ok(named);
        }
        let mut trees = HashMap::new();
        for entry in &shared {
            if let std::collections::hash_map::Entry::Vacant(vacant) = trees.entry(entry.owner_id) {
                vacant.insert(self.store.imap_mailboxes(entry.owner_id).await?);
            }
        }
        for entry in mailboxes::shared_named(shared, &trees) {
            // An own folder of the same name wins; the shared ones are still found below it.
            if !named.iter().any(|own| own.path == entry.path) {
                named.push(entry);
            }
        }
        Ok(named)
    }

    /// Puts the saved search result in place of `$` (RFC 5182). The result is kept as UIDs; a
    /// command with message sequence numbers gets their current numbers.
    fn fill_saved(&self, body: CommandBody) -> CommandBody {
        let Some(selected) = self.selected.as_ref() else {
            return body;
        };
        let fill = |set: SequenceSet, uid: bool| -> SequenceSet {
            if !set.uses_saved() {
                return set;
            }
            let numbers: Vec<u32> = if uid {
                self.saved.clone()
            } else {
                self.saved.iter().filter_map(|uid| selected.position(*uid)).map(|index| index as u32 + 1).collect()
            };
            SequenceSet(numbers.into_iter().map(|n| (SeqNum::Value(n), SeqNum::Value(n))).collect())
        };
        fn fill_key(key: SearchKey, fill: &dyn Fn(SequenceSet, bool) -> SequenceSet) -> SearchKey {
            match key {
                SearchKey::SequenceSet(set) => SearchKey::SequenceSet(fill(set, false)),
                SearchKey::Uid(set) => SearchKey::Uid(fill(set, true)),
                SearchKey::And(keys) => SearchKey::And(keys.into_iter().map(|key| fill_key(key, fill)).collect()),
                SearchKey::Or(left, right) => {
                    SearchKey::Or(Box::new(fill_key(*left, fill)), Box::new(fill_key(*right, fill)))
                }
                SearchKey::Not(inner) => SearchKey::Not(Box::new(fill_key(*inner, fill))),
                other => other,
            }
        }
        match body {
            CommandBody::Fetch { uid, set, items, changed_since, vanished } => {
                CommandBody::Fetch { uid, set: fill(set, uid), items, changed_since, vanished }
            }
            CommandBody::Store { uid, set, unchanged_since, action, silent, flags } => {
                CommandBody::Store { uid, set: fill(set, uid), unchanged_since, action, silent, flags }
            }
            CommandBody::Copy { uid, set, mailbox } => CommandBody::Copy { uid, set: fill(set, uid), mailbox },
            CommandBody::Move { uid, set, mailbox } => CommandBody::Move { uid, set: fill(set, uid), mailbox },
            CommandBody::Expunge { uids: Some(set) } => CommandBody::Expunge { uids: Some(fill(set, true)) },
            CommandBody::Search { uid, returns, criteria } => {
                CommandBody::Search { uid, returns, criteria: fill_key(criteria, &fill) }
            }
            other => other,
        }
    }

    // ---- logging in ----

    async fn login(&mut self, tag: &str, username: &str, password: &str) -> io::Result<Flow> {
        // The network's and the login's counts, shared with every other protocol; a check that is
        // still running counts as well, so a burst of logins cannot all get past them.
        let Some(attempt) = self.imap.limiter.begin(self.peer.ip(), username) else {
            self.send(no(tag, Some("UNAVAILABLE"), "Too many failed logins, try again later").as_bytes()).await?;
            return Ok(Flow::Continue);
        };
        let peer = self.peer.to_string();
        let checked =
            self.store.authenticate_mail_with(username, password, AppScope::Mail, "imap", &peer, &self.client_id).await;
        drop(attempt);
        self.finish_login(tag, username, checked, None).await
    }

    /// Answers a login: logged in, or refused. A refused token login first hands the app the
    /// SASL error challenge (RFC 7628 section 3.2.2) and waits for its dummy answer.
    async fn finish_login(
        &mut self,
        tag: &str,
        username: &str,
        checked: Result<MailAuth, StoreError>,
        challenge: Option<String>,
    ) -> io::Result<Flow> {
        match checked {
            Ok(MailAuth::Ok { account, app_password, credential, .. }) => {
                self.imap.limiter.record_success_of(self.peer.ip(), username, &account.login);
                tracing::info!(login = %account.login, peer = %self.peer, app_password = app_password.is_some(), oauth = challenge.is_some(), "imap login");
                self.changes = Some(self.store.subscribe_changes());
                self.login = Some(LiveLogin::new(&account, credential));
                self.account = Some(account);
                let capabilities = capabilities_after_login(self.max_append());
                self.send(format!("{tag} OK [CAPABILITY {capabilities}] Logged in, hi\r\n").as_bytes()).await?;
                Ok(Flow::Continue)
            }
            Ok(MailAuth::Decoy(decoy)) => {
                // From here on the session only sees the fake store (docs/honeypot.md). It is not
                // a success for the limiter: the honeypot logged and blocked it already.
                let uwumail_store::Decoy { store, account, session } = *decoy;
                tracing::warn!(login = %account.login, peer = %self.peer, "imap honeypot login");
                self.store = store;
                self.decoy = Some(session);
                self.changes = Some(self.store.subscribe_changes());
                self.account = Some(account);
                let capabilities = capabilities_after_login(self.max_append());
                self.send(format!("{tag} OK [CAPABILITY {capabilities}] Logged in, hi\r\n").as_bytes()).await?;
                Ok(Flow::Continue)
            }
            Ok(MailAuth::Denied(reason)) => {
                match reason {
                    // A phone still using the right account password should not lock out its network.
                    MailAuthDenied::AppPasswordRequired | MailAuthDenied::HoneypotBlocked => {}
                    MailAuthDenied::UnknownLogin => self.store.unknown_login(self.peer.ip(), username, "imap").await,
                    // A token names its login itself; the name beside it is only believed for a
                    // real account (security audit 2026-11 N-09).
                    _ if challenge.is_some() => self.store.token_refused(self.peer.ip(), username).await,
                    _ => self.imap.limiter.record_failure(self.peer.ip(), username),
                }
                self.auth_failures += 1;
                tracing::warn!(login = %username, peer = %self.peer, %reason, "failed imap login");
                tokio::time::sleep(Duration::from_secs(1)).await;
                if let Some(challenge) = challenge {
                    let encoded = base64::engine::general_purpose::STANDARD.encode(challenge);
                    self.send(format!("+ {encoded}\r\n").as_bytes()).await?;
                    self.flush().await?;
                    // Whatever comes back (RFC 7628 wants a single ^A) only ends the exchange.
                    if self.read_answer().await?.is_none() {
                        return Ok(Flow::Logout);
                    }
                }
                let text = match reason {
                    MailAuthDenied::AppPasswordRequired => "This account needs an app password for mail apps",
                    MailAuthDenied::Expired => "The token or app password has expired",
                    _ => "Wrong login or password",
                };
                self.send(no(tag, Some("AUTHENTICATIONFAILED"), text).as_bytes()).await?;
                if self.auth_failures >= MAX_AUTH_FAILURES {
                    self.send(b"* BYE Too many failed logins\r\n").await?;
                    return Ok(Flow::Logout);
                }
                Ok(Flow::Continue)
            }
            Err(err) => {
                tracing::error!(%err, "imap authentication failed internally");
                self.send(no(tag, Some("UNAVAILABLE"), "Temporary authentication failure").as_bytes()).await?;
                Ok(Flow::Continue)
            }
        }
    }

    /// PLAIN with a login and a password, or OAUTHBEARER (RFC 7628) and XOAUTH2 with an OAuth
    /// access token (docs/oauth.md). SASL-IR or the continuation, whichever the app uses.
    async fn authenticate(&mut self, tag: &str, mechanism: &str, initial: Option<String>) -> io::Result<Flow> {
        if !matches!(mechanism, "PLAIN" | "OAUTHBEARER" | "XOAUTH2") {
            self.send(no(tag, Some("CANNOT"), "Only PLAIN, OAUTHBEARER and XOAUTH2 are supported").as_bytes()).await?;
            return Ok(Flow::Continue);
        }
        let response = match initial {
            Some(initial) => initial,
            None => {
                self.send(b"+ \r\n").await?;
                self.flush().await?;
                let Some(line) = self.read_answer().await? else {
                    return Ok(Flow::Logout);
                };
                match parser::parse_continuation(&line) {
                    Some(response) => response.to_owned(),
                    None => {
                        self.send(format!("{tag} BAD Authentication cancelled\r\n").as_bytes()).await?;
                        return Ok(Flow::Continue);
                    }
                }
            }
        };
        let decoded = if response == "=" {
            Some(Vec::new())
        } else {
            base64::engine::general_purpose::STANDARD.decode(response.trim()).ok()
        };
        if mechanism != "PLAIN" {
            return self.bearer_login(tag, decoded.unwrap_or_default(), mechanism == "XOAUTH2").await;
        }
        let parts: Option<Vec<String>> = decoded.and_then(|bytes| {
            let parts: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
            (parts.len() == 3).then(|| parts.iter().map(|p| String::from_utf8_lossy(p).into_owned()).collect())
        });
        let Some(parts) = parts else {
            self.send(format!("{tag} BAD Invalid PLAIN data\r\n").as_bytes()).await?;
            return Ok(Flow::Continue);
        };
        if !parts[0].is_empty() && !parts[0].eq_ignore_ascii_case(&parts[1]) {
            self.send(no(tag, Some("AUTHORIZATIONFAILED"), "Logging in as someone else is not allowed").as_bytes())
                .await?;
            return Ok(Flow::Continue);
        }
        let (username, password) = (parts[1].clone(), parts[2].clone());
        self.login(tag, &username, &password).await
    }

    /// A login with an OAuth access token. The login the app names, if any, has to be the token's.
    async fn bearer_login(&mut self, tag: &str, message: Vec<u8>, xoauth2: bool) -> io::Result<Flow> {
        let parsed =
            if xoauth2 { uwumail_store::parse_xoauth2(&message) } else { uwumail_store::parse_oauthbearer(&message) };
        let Some(parsed) = parsed else {
            let mechanism = if xoauth2 { "XOAUTH2" } else { "OAUTHBEARER" };
            self.send(format!("{tag} BAD Invalid {mechanism} data\r\n").as_bytes()).await?;
            return Ok(Flow::Continue);
        };
        if self.imap.limiter.is_blocked(self.peer.ip()) {
            self.send(no(tag, Some("UNAVAILABLE"), "Too many failed logins, try again later").as_bytes()).await?;
            return Ok(Flow::Continue);
        }
        let peer = self.peer.to_string();
        let username = parsed.user.clone().unwrap_or_default();
        let checked = match self.store.authenticate_oauth(&parsed.token, AppScope::Mail, "imap", &peer).await {
            Ok(MailAuth::Ok { account, .. })
                if !uwumail_store::sasl_user_matches(parsed.user.as_deref(), &account.login) =>
            {
                Ok(MailAuth::Denied(MailAuthDenied::Invalid))
            }
            other => other,
        };
        let challenge = uwumail_store::sasl_bearer_error(xoauth2, "mail", self.imap.hostname.as_deref());
        self.finish_login(tag, &username, checked, Some(challenge)).await
    }

    // ---- mailboxes ----

    async fn create(&mut self, tag: &str, path: &str) -> Result<String, StoreError> {
        let path = mailboxes::normalize(path);
        if path.is_empty() || path.split(SEPARATOR).any(|level| level.trim().is_empty()) {
            return Ok(format!("{tag} BAD The mailbox name is empty\r\n"));
        }
        let named = self.named().await?;
        if mailboxes::find(&named, &path).is_some() {
            return Ok(no(tag, Some("ALREADYEXISTS"), "The mailbox exists already"));
        }
        let me = self.account_id();
        // The deepest level that exists already decides whose mailbox the new one becomes: inside
        // a shared folder it is the owner's, if they allowed creating there (`k`).
        let levels: Vec<&str> = path.split(SEPARATOR).collect();
        let mut start = 0;
        let mut parent = None;
        for depth in (1..levels.len()).rev() {
            if let Some(found) = mailboxes::find(&named, &levels[..depth].join(&SEPARATOR.to_string())) {
                parent = Some(found);
                start = depth;
                break;
            }
        }
        let (owner, mut parent_id) = match parent {
            None => (me, None),
            Some(found) if found.owner == me && !found.placeholder => (me, Some(found.mailbox.id)),
            Some(found) if found.may("k") => (found.owner, Some(found.mailbox.id)),
            Some(_) => return Ok(no_permission(tag)),
        };
        for level in &levels[start..] {
            let id = self.store.create_mailbox(owner, level, parent_id, None, 0, true).await?;
            parent_id = Some(id);
        }
        Ok(format!("{tag} OK Create completed\r\n"))
    }

    /// Whether a mailbox is an inbox, its owner's or ours.
    fn is_inbox(found: &Named) -> bool {
        found.path == "INBOX" || mailboxes::split_shared(&found.path).is_some_and(|(_, inner)| inner == "INBOX")
    }

    async fn delete(&mut self, tag: &str, path: &str) -> Result<String, StoreError> {
        let named = self.named().await?;
        let Some(found) = mailboxes::find(&named, path).filter(|found| !found.placeholder) else {
            return Ok(no(tag, Some("NONEXISTENT"), "No such mailbox"));
        };
        if !found.may("x") {
            return Ok(no_permission(tag));
        }
        if Self::is_inbox(found) {
            return Ok(no(tag, Some("CANNOT"), "The INBOX cannot be deleted"));
        }
        if found.has_children {
            return Ok(no(tag, Some("INUSE"), "Delete the mailboxes inside it first"));
        }
        let (id, owner) = (found.mailbox.id, found.owner);
        if self.selected.as_ref().is_some_and(|selected| selected.mailbox_id == id) {
            self.selected = None;
        }
        self.store.destroy_mailbox(owner, id, true).await?;
        Ok(format!("{tag} OK Delete completed\r\n"))
    }

    async fn rename(&mut self, tag: &str, from: &str, to: &str) -> Result<String, StoreError> {
        let named = self.named().await?;
        let me = self.account_id();
        let Some(source) = mailboxes::find(&named, from).filter(|found| !found.placeholder) else {
            return Ok(no(tag, Some("NONEXISTENT"), "No such mailbox"));
        };
        if Self::is_inbox(source) {
            return Ok(no(tag, Some("CANNOT"), "The INBOX cannot be renamed"));
        }
        if !source.may("x") {
            return Ok(no_permission(tag));
        }
        let target = mailboxes::normalize(to);
        if mailboxes::find(&named, &target).is_some() {
            return Ok(no(tag, Some("ALREADYEXISTS"), "A mailbox with that name exists already"));
        }
        let (parent_path, name) = match target.rsplit_once(SEPARATOR) {
            Some((parent, name)) => (Some(parent.to_owned()), name.to_owned()),
            None => (None, target.clone()),
        };
        if name.trim().is_empty() {
            return Ok(format!("{tag} BAD The mailbox name is empty\r\n"));
        }
        let (source_id, owner) = (source.mailbox.id, source.owner);
        // A mailbox stays with its owner: someone else's moves only within what they shared.
        let parent_id = match parent_path {
            Some(parent_path) => match mailboxes::find(&named, &parent_path) {
                Some(parent) if !parent.placeholder && parent.owner == owner && (owner == me || parent.may("k")) => {
                    Some(parent.mailbox.id)
                }
                Some(parent)
                    if parent.placeholder
                        && owner != me
                        && parent.owner == owner
                        && parent.path.matches(SEPARATOR).count() == 1 =>
                {
                    None
                }
                Some(_) => return Ok(no_permission(tag)),
                None if owner == me => {
                    self.create(tag, &parent_path).await?;
                    let named = self.named().await?;
                    match mailboxes::find(&named, &parent_path).filter(|parent| parent.owner == me) {
                        Some(parent) => Some(parent.mailbox.id),
                        None => return Ok(no(tag, Some("CANNOT"), "The parent mailbox could not be created")),
                    }
                }
                None => return Ok(no_permission(tag)),
            },
            None if owner == me => None,
            None => return Ok(no_permission(tag)),
        };
        let update =
            uwumail_store::MailboxUpdate { name: Some(name), parent_id: Some(parent_id), ..Default::default() };
        self.store.update_mailbox(owner, source_id, update).await?;
        Ok(format!("{tag} OK Rename completed\r\n"))
    }

    async fn subscribe(&mut self, tag: &str, path: &str, subscribed: bool) -> Result<String, StoreError> {
        let named = self.named().await?;
        let Some(found) = mailboxes::find(&named, path) else {
            return Ok(no(tag, Some("NONEXISTENT"), "No such mailbox"));
        };
        // Someone else's folders are always subscribed: their flag is the owner's to set.
        if found.owner == self.account_id() && !found.placeholder {
            let update = uwumail_store::MailboxUpdate { subscribed: Some(subscribed), ..Default::default() };
            self.store.update_mailbox(found.owner, found.mailbox.id, update).await?;
        }
        Ok(format!("{tag} OK Done\r\n"))
    }

    async fn list(&mut self, tag: &str, list: ListCommand, verb: &str) -> Result<String, StoreError> {
        let command_name = if verb == "LSUB" { "Lsub" } else { "List" };
        if list.patterns.iter().all(|pattern| pattern.is_empty()) {
            self.send(format!("* {verb} (\\Noselect) \"{SEPARATOR}\" \"\"\r\n").as_bytes()).await.ok();
            return Ok(format!("{tag} OK {command_name} completed\r\n"));
        }
        // Put together once and not per mailbox. Longer than any mailbox name can be matches nothing.
        let reference = list.reference.trim_end_matches(SEPARATOR);
        let patterns: Vec<String> = list
            .patterns
            .iter()
            .filter(|pattern| reference.len() + pattern.len() <= MAX_PATTERN_BYTES)
            .map(|pattern| match list.reference.is_empty() {
                true => pattern.clone(),
                false => format!("{reference}{SEPARATOR}{pattern}"),
            })
            .collect();
        let named = self.named().await?;
        for mailbox in &named {
            if !mailbox.placeholder && !mailbox.rights.contains('l') {
                continue;
            }
            let matched = patterns.iter().any(|pattern| mailboxes::matches(pattern, &mailbox.path));
            if !matched || (list.subscribed && !mailbox.mailbox.subscribed) {
                continue;
            }
            let special = mailboxes::special_use(mailbox.mailbox.role);
            if list.special_use && special.is_none() {
                continue;
            }
            let mut attributes = Vec::new();
            if mailbox.placeholder {
                attributes.push("\\Noselect");
            }
            attributes.push(if mailbox.has_children { "\\HasChildren" } else { "\\HasNoChildren" });
            if mailbox.mailbox.subscribed && (list.subscribed || list.return_subscribed) {
                attributes.push("\\Subscribed");
            }
            if let Some(special) = special {
                attributes.push(special);
            }
            let mut out = Out::new(self.utf8);
            out.raw(&format!("* {verb} ({}) \"{SEPARATOR}\" ", attributes.join(" ")))
                .mailbox(&mailbox.path)
                .raw("\r\n");
            if let Some(items) = &list.return_status
                && mailbox.may("r")
            {
                let status = self.store.imap_status(mailbox.owner, mailbox.mailbox.id).await?;
                out.raw("* STATUS ").mailbox(&mailbox.path).raw(&format!(" ({})\r\n", status_items(items, &status)));
            }
            self.send(&out.bytes).await.map_err(|err| StoreError::Internal(err.to_string()))?;
        }
        Ok(format!("{tag} OK {command_name} completed\r\n"))
    }

    async fn status(&mut self, tag: &str, path: &str, items: &[StatusItem]) -> Result<String, StoreError> {
        let named = self.named().await?;
        let Some(found) = mailboxes::find(&named, path).filter(|found| !found.placeholder) else {
            return Ok(no(tag, Some("NONEXISTENT"), "No such mailbox"));
        };
        if !found.may("r") {
            return Ok(no_permission(tag));
        }
        let status = self.store.imap_status(found.owner, found.mailbox.id).await?;
        let mut out = Out::new(self.utf8);
        out.raw("* STATUS ").mailbox(&found.path).raw(&format!(" ({})\r\n", status_items(items, &status)));
        self.send(&out.bytes).await.map_err(|err| StoreError::Internal(err.to_string()))?;
        Ok(format!("{tag} OK Status completed\r\n"))
    }

    async fn quota(&mut self, tag: &str, root: Option<String>, mailbox: Option<String>) -> Result<String, StoreError> {
        let Some(account) = self.store.account_by_id(self.account_id()).await? else {
            return Ok(no(tag, Some("SERVERBUG"), "The account is gone"));
        };
        if let Some(root) = root
            && !root.is_empty()
        {
            return Ok(no(tag, Some("NONEXISTENT"), "No such quota root"));
        }
        if let Some(mailbox) = mailbox {
            let named = self.named().await?;
            let Some(found) = mailboxes::find(&named, &mailbox) else {
                return Ok(no(tag, Some("NONEXISTENT"), "No such mailbox"));
            };
            let mut out = Out::new(self.utf8);
            if found.owner != account.id {
                // Shared mail counts against its owner's quota, which is theirs to see.
                out.raw("* QUOTAROOT ").mailbox(&found.path).raw("\r\n");
                self.send(&out.bytes).await.map_err(|err| StoreError::Internal(err.to_string()))?;
                return Ok(format!("{tag} OK Quota completed\r\n"));
            }
            out.raw("* QUOTAROOT ").mailbox(&found.path).raw(" \"\"\r\n");
            self.send(&out.bytes).await.map_err(|err| StoreError::Internal(err.to_string()))?;
        }
        let quota = if account.quota_bytes > 0 {
            format!("* QUOTA \"\" (STORAGE {} {})\r\n", account.used_bytes.max(0) / 1024, account.quota_bytes / 1024)
        } else {
            "* QUOTA \"\" ()\r\n".to_owned()
        };
        self.send(quota.as_bytes()).await.map_err(|err| StoreError::Internal(err.to_string()))?;
        Ok(format!("{tag} OK Quota completed\r\n"))
    }

    async fn append(
        &mut self,
        tag: &str,
        path: &str,
        flags: Vec<String>,
        date: Option<i64>,
        message: Vec<u8>,
    ) -> Result<String, StoreError> {
        let named = self.named().await?;
        let Some(found) = mailboxes::find(&named, path).filter(|found| !found.placeholder) else {
            return Ok(no(tag, Some("TRYCREATE"), "No such mailbox"));
        };
        if !found.may("i") {
            return Ok(no_permission(tag));
        }
        if message.is_empty() {
            return Ok(format!("{tag} BAD The message is empty\r\n"));
        }
        let keywords: Vec<String> = flags
            .iter()
            .filter_map(|flag| parser::keyword_of_flag(flag))
            .filter(|keyword| may_set_keyword(&found.rights, keyword))
            .collect();
        let request = IngestRequest {
            // Mail filed into a shared folder is its owner's, and counts against their quota.
            account_id: found.owner,
            raw: message,
            mailboxes: vec![MailboxTarget::Id(found.mailbox.id)],
            keywords,
            received_at: date,
        };
        let email = self.store.ingest(request).await?;
        let uid_validity = found.mailbox.uid_validity;
        self.refresh(false).await.map_err(|err| StoreError::Internal(err.to_string()))?;
        Ok(format!("{tag} OK [APPENDUID {uid_validity} {}] Append completed\r\n", email.uid))
    }

    async fn select(
        &mut self,
        tag: &str,
        path: &str,
        read_only: bool,
        condstore: bool,
        qresync: Option<QresyncParams>,
    ) -> Result<String, StoreError> {
        self.saved.clear();
        if self.selected.take().is_some() && (self.qresync || self.rev2) {
            self.send(b"* OK [CLOSED] Previous mailbox closed\r\n").await.map_err(io_error)?;
        }
        if condstore || qresync.is_some() {
            self.condstore = true;
        }
        let named = self.named().await?;
        let Some(found) = mailboxes::find(&named, path).filter(|found| !found.placeholder) else {
            return Ok(no(tag, Some("NONEXISTENT"), "No such mailbox"));
        };
        if !found.may("r") {
            return Ok(no_permission(tag));
        }
        let (owner, rights) = (found.owner, found.rights.clone());
        // Without a right to change anything, a mailbox opens read-only (RFC 4314, section 4).
        let read_only = read_only || !rights.chars().any(|right| "stwe".contains(right));
        let state = self.store.imap_messages(owner, found.mailbox.id).await?;

        let mut keywords: Vec<String> = state.messages.iter().flat_map(|m| m.keywords.iter().cloned()).collect();
        keywords.sort();
        keywords.dedup();
        let custom: Vec<String> =
            keywords.into_iter().filter(|k| !is_system_keyword(k) && uwumail_store::valid_keyword(k)).collect();
        let first_unseen = state.messages.iter().position(|m| !m.keywords.iter().any(|k| k == "$seen"));

        let mut out = Out::new(self.utf8);
        out.raw(&format!("* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft{})\r\n", space_list(&custom)));
        if read_only {
            out.raw("* OK [PERMANENTFLAGS ()] Read-only mailbox\r\n");
        } else {
            out.raw(&format!("* OK [PERMANENTFLAGS ({})] Flags permitted\r\n", permanent_flags(&rights)));
        }
        out.raw(&format!("* {} EXISTS\r\n", state.messages.len()));
        if self.rev2 {
            // IMAP4rev2 has no \Recent, and names the mailbox it opened in a LIST answer.
            out.raw(&format!("* LIST () \"{SEPARATOR}\" ")).mailbox(&found.path).raw("\r\n");
        } else {
            out.raw("* 0 RECENT\r\n");
            if let Some(first) = first_unseen {
                out.raw(&format!("* OK [UNSEEN {}] First unseen\r\n", first + 1));
            }
        }
        out.raw(&format!("* OK [UIDVALIDITY {}] UIDs valid\r\n", state.uid_validity));
        out.raw(&format!("* OK [UIDNEXT {}] Predicted next UID\r\n", state.uid_next));
        out.raw(&format!("* OK [HIGHESTMODSEQ {}] Highest\r\n", state.highest_modseq));
        if let Some(qresync) = &qresync
            && qresync.uid_validity == state.uid_validity
        {
            let mut vanished = self.store.imap_vanished(owner, found.mailbox.id, qresync.modseq).await?;
            if let Some(known) = &qresync.known_uids {
                vanished = known.sorted(u32::MAX).intersect(&vanished);
            }
            if !vanished.is_empty() {
                out.raw(&format!("* VANISHED (EARLIER) {}\r\n", response::range_set(&vanished)));
            }
            for (index, message) in state.messages.iter().enumerate() {
                if message.modseq > qresync.modseq {
                    out.raw(&format!(
                        "* {} FETCH (UID {} FLAGS {} MODSEQ ({}))\r\n",
                        index + 1,
                        message.uid,
                        response::flags(&message.keywords),
                        message.modseq
                    ));
                }
            }
        }
        self.send(&out.bytes).await.map_err(io_error)?;

        self.selected = Some(Selected {
            mailbox_id: found.mailbox.id,
            owner,
            rights,
            read_only,
            highest_modseq: state.highest_modseq,
            sharing_modseq: state.sharing_modseq,
            messages: state
                .messages
                .into_iter()
                .map(|m| Known { uid: m.uid, modseq: m.modseq, keywords: m.keywords, expunged: false })
                .collect(),
        });
        let mode = if read_only { "READ-ONLY" } else { "READ-WRITE" };
        Ok(format!("{tag} OK [{mode}] Select completed\r\n"))
    }

    // ---- access control (RFC 4314) ----

    /// A mailbox for an ACL command: one that exists and is not just a level of `Shared/`.
    async fn acl_mailbox(&mut self, path: &str) -> Result<Option<Named>, StoreError> {
        let named = self.named().await?;
        Ok(mailboxes::find(&named, path).filter(|found| !found.placeholder).cloned())
    }

    async fn login_of(&mut self, account_id: i64) -> Result<String, StoreError> {
        if let Some(account) = self.account.as_ref().filter(|account| account.id == account_id) {
            return Ok(account.login.clone());
        }
        Ok(self.store.account_by_id(account_id).await?.map(|account| account.login).unwrap_or_default())
    }

    async fn get_acl(&mut self, tag: &str, path: &str) -> Result<String, StoreError> {
        let Some(found) = self.acl_mailbox(path).await? else {
            return Ok(no(tag, Some("NONEXISTENT"), "No such mailbox"));
        };
        if !found.may("a") {
            return Ok(no_permission(tag));
        }
        let owner = self.login_of(found.owner).await?;
        let entries = self.store.mailbox_acl(found.owner, found.mailbox.id).await?;
        let mut out = Out::new(self.utf8);
        out.raw("* ACL ").mailbox(&found.path).raw(" ").string(owner.as_bytes()).raw(&format!(" {ALL_RIGHTS}"));
        for entry in entries {
            out.raw(" ").string(entry.grantee_login.as_bytes()).raw(" ").string(entry.rights.as_bytes());
        }
        out.raw("\r\n");
        self.send(&out.bytes).await.map_err(io_error)?;
        Ok(format!("{tag} OK Getacl completed\r\n"))
    }

    /// SETACL with `rights`, DELETEACL without.
    async fn set_acl(
        &mut self,
        tag: &str,
        path: &str,
        identifier: &str,
        rights: Option<&str>,
    ) -> Result<String, StoreError> {
        let Some(found) = self.acl_mailbox(path).await? else {
            return Ok(no(tag, Some("NONEXISTENT"), "No such mailbox"));
        };
        if !found.may("a") {
            return Ok(no_permission(tag));
        }
        if identifier.starts_with('-') {
            return Ok(no(tag, Some("CANNOT"), "Negative rights are not supported"));
        }
        if identifier.eq_ignore_ascii_case("anyone") || identifier.eq_ignore_ascii_case("authenticated") {
            return Ok(no(tag, Some("CANNOT"), "Mailboxes are shared with people on this server, one by one"));
        }
        let owner = self.login_of(found.owner).await?;
        if identifier.eq_ignore_ascii_case(&owner) {
            return Ok(no(tag, Some("CANNOT"), "The owner always has every right"));
        }
        let current = self
            .store
            .mailbox_acl(found.owner, found.mailbox.id)
            .await?
            .into_iter()
            .find(|entry| entry.grantee_login.eq_ignore_ascii_case(identifier))
            .map(|entry| entry.rights)
            .unwrap_or_default();
        let wanted = match rights {
            None => String::new(),
            Some(rights) => match (rights.strip_prefix('+'), rights.strip_prefix('-')) {
                (Some(added), _) => format!("{current}{added}"),
                (_, Some(removed)) => {
                    let Ok(removed) = normalize_rights(removed) else {
                        return Ok(format!("{tag} BAD Unknown rights {rights}\r\n"));
                    };
                    current.chars().filter(|right| !removed.contains(*right)).collect()
                }
                _ => rights.to_owned(),
            },
        };
        if normalize_rights(&wanted).is_err() {
            return Ok(format!("{tag} BAD Unknown rights {wanted}\r\n"));
        }
        match self.store.set_mailbox_acl(found.owner, found.mailbox.id, identifier, &wanted).await {
            Ok(_) => {}
            Err(StoreError::NotFound(_)) => return Ok(no(tag, Some("CANNOT"), "No such person on this server")),
            Err(err) => return Err(err),
        }
        let done = if rights.is_some() { "Setacl" } else { "Deleteacl" };
        Ok(format!("{tag} OK {done} completed\r\n"))
    }

    async fn list_rights(&mut self, tag: &str, path: &str, identifier: &str) -> Result<String, StoreError> {
        let Some(found) = self.acl_mailbox(path).await? else {
            return Ok(no(tag, Some("NONEXISTENT"), "No such mailbox"));
        };
        if !found.may("a") {
            return Ok(no_permission(tag));
        }
        let owner = self.login_of(found.owner).await?;
        let mut out = Out::new(self.utf8);
        out.raw("* LISTRIGHTS ").mailbox(&found.path).raw(" ").string(identifier.as_bytes());
        if identifier.eq_ignore_ascii_case(&owner) {
            out.raw(&format!(" {ALL_RIGHTS}"));
        } else {
            // Nothing is granted with anything else: every right may be given on its own.
            out.raw(" \"\"");
            for right in ALL_RIGHTS.chars() {
                out.raw(&format!(" {right}"));
            }
        }
        out.raw("\r\n");
        self.send(&out.bytes).await.map_err(io_error)?;
        Ok(format!("{tag} OK Listrights completed\r\n"))
    }

    async fn my_rights(&mut self, tag: &str, path: &str) -> Result<String, StoreError> {
        let Some(found) = self.acl_mailbox(path).await? else {
            return Ok(no(tag, Some("NONEXISTENT"), "No such mailbox"));
        };
        let mut out = Out::new(self.utf8);
        out.raw("* MYRIGHTS ").mailbox(&found.path).raw(" ").string(found.rights.as_bytes()).raw("\r\n");
        self.send(&out.bytes).await.map_err(io_error)?;
        Ok(format!("{tag} OK Myrights completed\r\n"))
    }

    /// Reads the rights on a selected mailbox someone else shares again. Once it may no longer be
    /// read, ends the session like `refresh` does, or with `end_if_gone` false (closing it)
    /// leaves it with no rights at all.
    async fn recheck_rights(&mut self, end_if_gone: bool) -> io::Result<()> {
        let me = self.account_id();
        let Some((owner, mailbox_id)) = self.selected.as_ref().map(|selected| (selected.owner, selected.mailbox_id))
        else {
            return Ok(());
        };
        if owner == me {
            return Ok(());
        }
        let shared = self.store.shared_mailbox(me, mailbox_id).await.map_err(io::Error::other)?;
        match shared.map(|shared| shared.rights).filter(|rights| rights.contains('r')) {
            Some(rights) => {
                let selected = self.selected.as_mut().expect("checked above");
                if !rights.chars().any(|right| "stwe".contains(right)) {
                    selected.read_only = true;
                }
                selected.rights = rights;
                Ok(())
            }
            None if !end_if_gone => {
                let selected = self.selected.as_mut().expect("checked above");
                selected.rights.clear();
                selected.read_only = true;
                Ok(())
            }
            None => {
                self.selected = None;
                self.send(b"* BYE The selected mailbox is no longer shared with you\r\n").await?;
                self.flush().await?;
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "mailbox no longer shared"))
            }
        }
    }

    // ---- changes ----

    /// Tells the client what changed in the selected mailbox. Expunges are only reported where
    /// the protocol allows them; until then the messages stay as placeholders.
    async fn refresh(&mut self, report_expunges: bool) -> io::Result<()> {
        let Some(selected) = self.selected.as_ref() else {
            return Ok(());
        };
        let account = selected.owner;
        let pending_expunges = selected.messages.iter().any(|known| known.expunged);
        let mailbox_id = selected.mailbox_id;
        // Only a change to this mailbox, or to the sharing, can change what the client sees.
        let modseqs = self.store.imap_mailbox_modseq(account, mailbox_id).await.map_err(io::Error::other)?;
        if modseqs == Some((selected.highest_modseq, selected.sharing_modseq)) && !(report_expunges && pending_expunges)
        {
            return Ok(());
        }
        let me = self.account_id();
        // Someone else's mailbox is read only while it is still shared: taking the share back
        // ends the selection like deleting the mailbox would.
        let rights = if account == me {
            None
        } else {
            let shared = self.store.shared_mailbox(me, mailbox_id).await.map_err(io::Error::other)?;
            Some(shared.map(|shared| shared.rights).filter(|rights| rights.contains('r')).unwrap_or_default())
        };
        let state = match self.store.imap_messages(account, mailbox_id).await {
            Ok(_) if rights.as_deref() == Some("") => {
                self.selected = None;
                self.send(b"* BYE The selected mailbox is no longer shared with you\r\n").await?;
                self.flush().await?;
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "mailbox no longer shared"));
            }
            Ok(state) => state,
            Err(StoreError::NotFound(_)) => {
                self.selected = None;
                self.send(b"* BYE The selected mailbox was deleted\r\n").await?;
                self.flush().await?;
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "mailbox deleted"));
            }
            Err(err) => return Err(io::Error::other(err)),
        };
        let (utf8, condstore, qresync, rev2) = (self.utf8, self.condstore, self.qresync, self.rev2);
        let selected = self.selected.as_mut().expect("checked above");
        if let Some(rights) = rights {
            // The owner may have changed what is allowed; it counts from now on.
            selected.rights = rights;
        }
        let current: HashMap<u32, &uwumail_store::ImapMessage> = state.messages.iter().map(|m| (m.uid, m)).collect();
        let mut out = Out::new(utf8);

        for known in selected.messages.iter_mut() {
            if !current.contains_key(&known.uid) {
                known.expunged = true;
            }
        }
        if report_expunges {
            let gone: Vec<u32> =
                selected.messages.iter().filter(|known| known.expunged).map(|known| known.uid).collect();
            if !gone.is_empty() {
                if qresync {
                    out.raw(&format!("* VANISHED {}\r\n", response::sequence_set(&gone)));
                    selected.messages.retain(|known| !known.expunged);
                } else {
                    for at in selected.forget(&gone) {
                        out.raw(&format!("* {} EXPUNGE\r\n", at + 1));
                    }
                }
            }
        }
        for (index, known) in selected.messages.iter_mut().enumerate() {
            let Some(message) = current.get(&known.uid) else { continue };
            if message.keywords != known.keywords || message.modseq != known.modseq {
                known.keywords = message.keywords.clone();
                known.modseq = message.modseq;
                out.raw(&format!("* {} FETCH (FLAGS {}", index + 1, response::flags(&known.keywords)));
                if condstore {
                    out.raw(&format!(" UID {} MODSEQ ({})", known.uid, known.modseq));
                }
                out.raw(")\r\n");
            }
        }
        let largest = selected.largest_uid();
        let new: Vec<Known> = state
            .messages
            .iter()
            .filter(|m| m.uid > largest)
            .map(|m| Known { uid: m.uid, modseq: m.modseq, keywords: m.keywords.clone(), expunged: false })
            .collect();
        if !new.is_empty() {
            selected.messages.extend(new);
            out.raw(&format!("* {} EXISTS\r\n", selected.messages.len()));
            if !rev2 {
                out.raw("* 0 RECENT\r\n");
            }
        }
        selected.highest_modseq = state.highest_modseq;
        selected.sharing_modseq = state.sharing_modseq;
        self.send(&out.bytes).await
    }

    async fn idle(&mut self, tag: &str) -> io::Result<Flow> {
        self.refresh(true).await?;
        self.send(b"+ idling\r\n").await?;
        self.flush().await?;
        let account = self.account_id();
        // A shared mailbox changes with its owner's account.
        let owner = self.selected.as_ref().map_or(account, |selected| selected.owner);
        let deadline = tokio::time::Instant::now() + IDLE_LIMIT;
        let mut changes = self.changes.take().unwrap_or_else(|| self.store.subscribe_changes());
        // Kept across wakeups: a change can interrupt a half-read line.
        let mut line = Vec::new();
        let result = loop {
            let event = tokio::select! {
                read = read_idle_line(&mut self.reader, &mut line) => IdleEvent::Line(read),
                change = changes.recv() => match change {
                    Ok(change) if change.account_id != account && change.account_id != owner => continue,
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => IdleEvent::Change,
                    Err(broadcast::error::RecvError::Closed) => IdleEvent::Timeout,
                },
                _ = tokio::time::sleep_until(deadline) => IdleEvent::Timeout,
            };
            match event {
                IdleEvent::Change => {
                    if !self.login_holds().await {
                        break self.login_ended().await;
                    }
                    self.refresh(true).await?;
                    self.flush().await?;
                }
                IdleEvent::Timeout => {
                    self.send(b"* BYE Idled for too long, please reconnect\r\n").await?;
                    break Ok(Flow::Logout);
                }
                IdleEvent::Line(Ok(0)) => break Ok(Flow::Logout),
                IdleEvent::Line(Ok(_)) if !line.ends_with(b"\n") => continue,
                IdleEvent::Line(Ok(_)) => {
                    if String::from_utf8_lossy(&line).trim().eq_ignore_ascii_case("DONE") {
                        self.send(format!("{tag} OK Idle completed\r\n").as_bytes()).await?;
                    } else {
                        self.send(format!("{tag} BAD Expected DONE\r\n").as_bytes()).await?;
                    }
                    break Ok(Flow::Continue);
                }
                IdleEvent::Line(Err(err)) => break Err(err),
            }
        };
        self.changes = Some(changes);
        result
    }

    // ---- messages ----

    fn selected(&self) -> &Selected {
        self.selected.as_ref().expect("the command needs a selected mailbox")
    }

    async fn expunge(&mut self, tag: &str, uids: Option<SequenceSet>) -> Result<String, StoreError> {
        let selected = self.selected();
        if selected.read_only {
            return Ok(no(tag, Some("CANNOT"), "The mailbox is read-only"));
        }
        if !selected.rights.contains('e') {
            return Ok(no_permission(tag));
        }
        let (mailbox_id, owner, largest) = (selected.mailbox_id, selected.owner, selected.largest_uid());
        let uid_list = uids.map(|set| {
            let set = set.sorted(largest);
            selected.messages.iter().map(|known| known.uid).filter(|uid| set.contains(*uid)).collect()
        });
        let removed = self.store.imap_expunge(owner, mailbox_id, uid_list).await?;
        self.report_removed(&removed).await.map_err(io_error)?;
        self.refresh(true).await.map_err(io_error)?;
        Ok(format!("{tag} OK Expunge completed\r\n"))
    }

    /// Reports messages this session removed, right away.
    async fn report_removed(&mut self, uids: &[u32]) -> io::Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let qresync = self.qresync;
        let selected = self.selected.as_mut().expect("selected");
        let mut out = Out::new(false);
        let positions = selected.forget(uids);
        if qresync {
            out.raw(&format!("* VANISHED {}\r\n", response::sequence_set(uids)));
        } else {
            for index in positions {
                out.raw(&format!("* {} EXPUNGE\r\n", index + 1));
            }
        }
        self.send(&out.bytes).await
    }

    async fn search(
        &mut self,
        tag: &str,
        uid: bool,
        returns: Option<Vec<SearchReturn>>,
        criteria: SearchKey,
    ) -> Result<String, StoreError> {
        let selected = self.selected();
        let (account, mailbox_id) = (selected.owner, selected.mailbox_id);
        let uids: Vec<u32> = selected.messages.iter().filter(|known| !known.expunged).map(|known| known.uid).collect();
        let positions: HashMap<u32, u32> =
            selected.messages.iter().enumerate().map(|(index, known)| (known.uid, index as u32 + 1)).collect();
        let scope = search::Scope {
            largest_msn: selected.messages.len() as u32,
            largest_uid: selected.largest_uid(),
            now: now(),
        };
        let emails = self.store.imap_emails(account, mailbox_id, uids).await?;
        let prepared = search::prepare(&self.store, account, &criteria, &emails).await?;
        // Every key against every message of the mailbox: work for a blocking thread, not for the
        // thread every other session shares (security-audit-0.16.0 PANIC-4).
        let checked = search::sort_sets(criteria.clone(), &scope);
        let (mut found, mut found_uids, highest) = tokio::task::spawn_blocking(move || {
            let mut found = Vec::new();
            let mut found_uids = Vec::new();
            let mut highest = 0;
            for email in &emails {
                let msn = positions[&email.uid];
                if search::matches(&checked, &search::Target { msn, email }, &scope, &prepared) {
                    found.push(if uid { email.uid } else { msn });
                    found_uids.push(email.uid);
                    highest = highest.max(email.modseq);
                }
            }
            (found, found_uids, highest)
        })
        .await
        .map_err(|err| StoreError::Internal(err.to_string()))?;
        found.sort_unstable();
        found_uids.sort_unstable();
        let with_modseq = search::uses_modseq(&criteria);
        if with_modseq {
            self.condstore = true;
        }
        // IMAP4rev2 always answers with ESEARCH; plain SEARCH means RETURN (ALL) there.
        let mut returns = match returns {
            None if self.rev2 => Some(vec![SearchReturn::All]),
            other => other,
        };
        if let Some(options) = returns.as_mut()
            && let Some(index) = options.iter().position(|option| *option == SearchReturn::Save)
        {
            options.remove(index);
            // With only MIN or MAX (or both) beside SAVE, only those are kept (RFC 5182, section 2.4).
            let only_ends = !options.is_empty()
                && options.iter().all(|option| matches!(option, SearchReturn::Min | SearchReturn::Max));
            self.saved = if only_ends && !found_uids.is_empty() {
                let mut ends = Vec::new();
                if options.contains(&SearchReturn::Min) {
                    ends.push(found_uids[0]);
                }
                if options.contains(&SearchReturn::Max) {
                    ends.push(found_uids[found_uids.len() - 1]);
                }
                ends.dedup();
                ends
            } else {
                found_uids.clone()
            };
            if options.is_empty() {
                // SAVE alone: nothing is sent but the tagged answer.
                self.refresh(uid).await.map_err(io_error)?;
                return Ok(format!("{tag} OK Search completed, result saved\r\n"));
            }
        }
        let mut out = Out::new(self.utf8);
        match returns {
            None => {
                out.raw("* SEARCH");
                for number in &found {
                    out.raw(&format!(" {number}"));
                }
                if with_modseq && !found.is_empty() {
                    out.raw(&format!(" (MODSEQ {highest})"));
                }
                out.raw("\r\n");
            }
            Some(options) => {
                out.raw("* ESEARCH (TAG ").string(tag.as_bytes()).raw(")");
                if uid {
                    out.raw(" UID");
                }
                if !found.is_empty() {
                    for option in &options {
                        match option {
                            SearchReturn::Min => out.raw(&format!(" MIN {}", found[0])),
                            SearchReturn::Max => out.raw(&format!(" MAX {}", found[found.len() - 1])),
                            SearchReturn::All => out.raw(&format!(" ALL {}", response::sequence_set(&found))),
                            SearchReturn::Count => out.raw(&format!(" COUNT {}", found.len())),
                            SearchReturn::Save => &mut out,
                        };
                    }
                    if with_modseq {
                        out.raw(&format!(" MODSEQ {highest}"));
                    }
                } else if options.contains(&SearchReturn::Count) {
                    out.raw(" COUNT 0");
                }
                out.raw("\r\n");
            }
        }
        self.send(&out.bytes).await.map_err(io_error)?;
        self.refresh(uid).await.map_err(io_error)?;
        Ok(format!("{tag} OK Search completed\r\n"))
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch(
        &mut self,
        tag: &str,
        uid: bool,
        set: SequenceSet,
        mut items: Vec<FetchItem>,
        changed_since: Option<u64>,
        vanished: bool,
    ) -> Result<String, StoreError> {
        let account = self.selected().owner;
        if changed_since.is_some() {
            self.condstore = true;
            if !items.contains(&FetchItem::ModSeq) {
                items.push(FetchItem::ModSeq);
            }
        }
        if items.contains(&FetchItem::ModSeq) {
            self.condstore = true;
        }
        if uid && !items.contains(&FetchItem::Uid) {
            items.insert(0, FetchItem::Uid);
        }
        let selected = self.selected();
        let mailbox_id = selected.mailbox_id;
        // Reading marks a message seen only where the seen flag may be kept.
        let read_only = selected.read_only || !selected.rights.contains('s');
        let mut out = Out::new(self.utf8);

        if vanished && let Some(since) = changed_since {
            let largest = selected.largest_uid();
            let gone = self.store.imap_vanished(account, mailbox_id, since).await?;
            // `*` stands for a vanished UID past the largest one still there, as in `set.contains(uid, largest.max(uid))`.
            let mut wanted = set.clone();
            if set.uses_largest() {
                wanted.0.push((SeqNum::Value(largest.saturating_add(1)), SeqNum::Value(u32::MAX)));
            }
            let gone = wanted.sorted(largest).intersect(&gone);
            if !gone.is_empty() {
                out.raw(&format!("* VANISHED (EARLIER) {}\r\n", response::range_set(&gone)));
            }
        }

        let selected = self.selected();
        let targets: Vec<(usize, u32)> = selected
            .resolve(&set, uid)
            .into_iter()
            .filter(|index| !selected.messages[*index].expunged)
            .map(|index| (index, selected.messages[index].uid))
            .collect();
        let needs_blob = items.iter().any(|item| {
            matches!(
                item,
                FetchItem::Envelope
                    | FetchItem::Rfc822
                    | FetchItem::Rfc822Header
                    | FetchItem::Rfc822Text
                    | FetchItem::Body
                    | FetchItem::BodyStructure
                    | FetchItem::BodySection { .. }
                    | FetchItem::Binary { .. }
                    | FetchItem::BinarySize { .. }
            )
        });
        let marks_seen = !read_only
            && items.iter().any(|item| {
                matches!(
                    item,
                    FetchItem::Rfc822
                        | FetchItem::Rfc822Text
                        | FetchItem::BodySection { peek: false, .. }
                        | FetchItem::Binary { peek: false, .. }
                )
            });

        let emails = self.store.imap_emails(account, mailbox_id, targets.iter().map(|(_, uid)| *uid).collect()).await?;
        let mut by_uid: BTreeMap<u32, ImapEmail> = emails.into_iter().map(|email| (email.uid, email)).collect();

        if marks_seen {
            let unseen: Vec<u32> =
                by_uid.values().filter(|email| !email.keywords.iter().any(|k| k == "$seen")).map(|e| e.uid).collect();
            if !unseen.is_empty() {
                self.store
                    .imap_store_flags(account, mailbox_id, unseen.clone(), FlagChange::Add(vec!["$seen".into()]), None)
                    .await?;
                for email in self.store.imap_emails(account, mailbox_id, unseen).await? {
                    by_uid.insert(email.uid, email);
                }
                if !items.contains(&FetchItem::Flags) {
                    items.push(FetchItem::Flags);
                }
            }
        }

        let condstore = self.condstore;
        let mut unknown_encoding = false;
        for (index, uid) in targets {
            let Some(email) = by_uid.get(&uid) else { continue };
            if changed_since.is_some_and(|since| email.modseq <= since) {
                continue;
            }
            let raw = if needs_blob { Some(self.store.blob(&email.blob).await?) } else { None };
            let root = raw.as_deref().map(mime::parse);
            out.raw(&format!("* {} FETCH (", index + 1));
            let mut flags_sent = false;
            let mut modseq_sent = false;
            for (position, item) in items.iter().enumerate() {
                if position > 0 {
                    out.raw(" ");
                }
                match item {
                    FetchItem::Uid => {
                        out.raw(&format!("UID {}", email.uid));
                    }
                    FetchItem::Flags => {
                        flags_sent = true;
                        out.raw(&format!("FLAGS {}", response::flags(&email.keywords)));
                    }
                    FetchItem::ModSeq => {
                        modseq_sent = true;
                        out.raw(&format!("MODSEQ ({})", email.modseq));
                    }
                    FetchItem::InternalDate => {
                        out.raw(&format!("INTERNALDATE {}", response::internal_date(email.received_at)));
                    }
                    FetchItem::Rfc822Size => {
                        out.raw(&format!("RFC822.SIZE {}", email.size));
                    }
                    FetchItem::Envelope => {
                        let (raw, root) = (raw.as_deref().unwrap_or_default(), root.as_ref().expect("parsed"));
                        out.raw("ENVELOPE ");
                        response::envelope(&mut out, raw, &root.header);
                    }
                    FetchItem::Body | FetchItem::BodyStructure => {
                        let (raw, root) = (raw.as_deref().unwrap_or_default(), root.as_ref().expect("parsed"));
                        let extended = matches!(item, FetchItem::BodyStructure);
                        out.raw(if extended { "BODYSTRUCTURE " } else { "BODY " });
                        response::body_structure(&mut out, raw, root, extended);
                    }
                    FetchItem::Rfc822 | FetchItem::Rfc822Header | FetchItem::Rfc822Text => {
                        let (raw, root) = (raw.as_deref().unwrap_or_default(), root.as_ref().expect("parsed"));
                        let (label, bytes) = match item {
                            FetchItem::Rfc822 => ("RFC822", raw),
                            FetchItem::Rfc822Header => ("RFC822.HEADER", &raw[root.header.clone()]),
                            _ => ("RFC822.TEXT", &raw[root.body.clone()]),
                        };
                        out.raw(label).raw(" ").literal(bytes);
                    }
                    FetchItem::BodySection { section, partial, .. } => {
                        let (raw, root) = (raw.as_deref().unwrap_or_default(), root.as_ref().expect("parsed"));
                        let bytes = response::section_bytes(raw, root, section).unwrap_or_default();
                        let (bytes, origin) = match partial {
                            Some((origin, count)) => {
                                let start = (*origin as usize).min(bytes.len());
                                let end = start.saturating_add(*count as usize).min(bytes.len());
                                (bytes[start..end].to_vec(), Some(*origin))
                            }
                            None => (bytes, None),
                        };
                        out.raw(&response::section_label(section, origin)).raw(" ").literal(&bytes);
                    }
                    FetchItem::Binary { part, partial, .. } => {
                        let (raw, root) = (raw.as_deref().unwrap_or_default(), root.as_ref().expect("parsed"));
                        let label = response::binary_label(part);
                        match response::binary_bytes(raw, root, part) {
                            Some(bytes) => {
                                let (bytes, label) = match partial {
                                    Some((origin, count)) => {
                                        let start = (*origin as usize).min(bytes.len());
                                        let end = start.saturating_add(*count as usize).min(bytes.len());
                                        (bytes[start..end].to_vec(), format!("{label}<{origin}>"))
                                    }
                                    None => (bytes, label),
                                };
                                out.raw(&label).raw(" ").literal8(&bytes);
                            }
                            None => {
                                unknown_encoding = true;
                                out.raw(&label).raw(" NIL");
                            }
                        }
                    }
                    FetchItem::BinarySize { part } => {
                        let (raw, root) = (raw.as_deref().unwrap_or_default(), root.as_ref().expect("parsed"));
                        let size = match response::binary_bytes(raw, root, part) {
                            Some(bytes) => bytes.len(),
                            None => {
                                unknown_encoding = true;
                                0
                            }
                        };
                        out.raw(&format!("BINARY.SIZE{} {size}", &response::binary_label(part)["BINARY".len()..]));
                    }
                }
                // Sent as it grows, also within one message: every item can be a whole message
                // (security-audit-0.16.0 PROTOCOLS-15).
                if out.bytes.len() > 256 * 1024 {
                    self.send(&out.bytes).await.map_err(io_error)?;
                    out.bytes.clear();
                }
            }
            if condstore && !modseq_sent && flags_sent {
                out.raw(&format!(" MODSEQ ({})", email.modseq));
            }
            out.raw(")\r\n");
            if let Some(selected) = self.selected.as_mut()
                && let Some(known) = selected.messages.get_mut(index)
                && known.uid == email.uid
            {
                known.keywords = email.keywords.clone();
                known.modseq = email.modseq;
            }
            if out.bytes.len() > 256 * 1024 {
                self.send(&out.bytes).await.map_err(io_error)?;
                out.bytes.clear();
            }
        }
        self.send(&out.bytes).await.map_err(io_error)?;
        self.refresh(uid).await.map_err(io_error)?;
        if unknown_encoding {
            return Ok(no(tag, Some("UNKNOWN-CTE"), "A part has a transfer encoding this server cannot undo"));
        }
        Ok(format!("{tag} OK Fetch completed\r\n"))
    }

    #[allow(clippy::too_many_arguments)]
    async fn store_flags(
        &mut self,
        tag: &str,
        uid: bool,
        set: SequenceSet,
        unchanged_since: Option<u64>,
        action: StoreAction,
        silent: bool,
        flags: Vec<String>,
    ) -> Result<String, StoreError> {
        let selected = self.selected();
        if selected.read_only {
            return Ok(no(tag, Some("CANNOT"), "The mailbox is read-only"));
        }
        let mut keywords = Vec::new();
        for flag in &flags {
            if flag.eq_ignore_ascii_case("\\Recent") {
                continue;
            }
            match parser::keyword_of_flag(flag) {
                Some(keyword) => keywords.push(keyword),
                None => return Ok(format!("{tag} BAD {flag} cannot be stored\r\n")),
            }
        }
        // Flags the rights do not cover are left alone (RFC 4314, section 4). Replacing all flags
        // needs every flag right, or it would clear the ones that may not be touched.
        let rights = selected.rights.clone();
        if action == StoreAction::Replace && !uwumail_store::has_rights(&rights, "swt") {
            return Ok(no_permission(tag));
        }
        let asked = keywords.len();
        keywords.retain(|keyword| may_set_keyword(&rights, keyword));
        if asked > 0 && keywords.is_empty() {
            return Ok(no_permission(tag));
        }
        if unchanged_since.is_some() {
            self.condstore = true;
        }
        let selected = self.selected();
        let (mailbox_id, account) = (selected.mailbox_id, selected.owner);
        let targets: Vec<(usize, u32)> = selected
            .resolve(&set, uid)
            .into_iter()
            .filter(|index| !selected.messages[*index].expunged)
            .map(|index| (index, selected.messages[index].uid))
            .collect();
        let change = match action {
            StoreAction::Add => FlagChange::Add(keywords),
            StoreAction::Remove => FlagChange::Remove(keywords),
            StoreAction::Replace => FlagChange::Replace(keywords),
        };
        let uids: Vec<u32> = targets.iter().map(|(_, uid)| *uid).collect();
        let login = self.account_id();
        let skipped =
            self.store.imap_store_flags_by(login, account, mailbox_id, uids.clone(), change, unchanged_since).await?;
        let skipped_set: HashSet<u32> = skipped.iter().copied().collect();
        let emails = self.store.imap_emails(account, mailbox_id, uids).await?;
        let by_uid: HashMap<u32, &ImapEmail> = emails.iter().map(|email| (email.uid, email)).collect();

        let condstore = self.condstore;
        let mut out = Out::new(self.utf8);
        let selected = self.selected.as_mut().expect("selected");
        for (index, message_uid) in targets {
            let Some(email) = by_uid.get(&message_uid) else { continue };
            let known = &mut selected.messages[index];
            let changed = known.keywords != email.keywords || known.modseq != email.modseq;
            known.keywords = email.keywords.clone();
            known.modseq = email.modseq;
            if skipped_set.contains(&message_uid) || (silent && !(condstore && changed)) {
                continue;
            }
            out.raw(&format!("* {} FETCH (", index + 1));
            if !silent {
                out.raw(&format!("FLAGS {}", response::flags(&email.keywords)));
            }
            if uid || condstore {
                out.raw(&format!("{}UID {}", if silent { "" } else { " " }, email.uid));
            }
            if condstore {
                out.raw(&format!(" MODSEQ ({})", email.modseq));
            }
            out.raw(")\r\n");
        }
        self.send(&out.bytes).await.map_err(io_error)?;
        self.refresh(false).await.map_err(io_error)?;
        if skipped.is_empty() {
            Ok(format!("{tag} OK Store completed\r\n"))
        } else {
            let numbers: Vec<u32> = if uid {
                skipped
            } else {
                let selected = self.selected();
                let mut positions: Vec<u32> =
                    skipped.iter().filter_map(|uid| selected.position(*uid)).map(|i| i as u32 + 1).collect();
                positions.sort_unstable();
                positions
            };
            Ok(format!("{tag} OK [MODIFIED {}] Conditional store failed\r\n", response::sequence_set(&numbers)))
        }
    }

    async fn copy(
        &mut self,
        tag: &str,
        uid: bool,
        set: SequenceSet,
        path: &str,
        remove_source: bool,
    ) -> Result<String, StoreError> {
        let selected = self.selected();
        if remove_source && selected.read_only {
            return Ok(no(tag, Some("CANNOT"), "The mailbox is read-only"));
        }
        // Moving out deletes and expunges in the source (RFC 6851).
        if remove_source && !uwumail_store::has_rights(&selected.rights, "te") {
            return Ok(no_permission(tag));
        }
        let (mailbox_id, source_owner) = (selected.mailbox_id, selected.owner);
        let uids: Vec<u32> = selected
            .resolve(&set, uid)
            .into_iter()
            .filter(|index| !selected.messages[*index].expunged)
            .map(|index| selected.messages[index].uid)
            .collect();
        let named = self.named().await?;
        let Some(target) = mailboxes::find(&named, path).filter(|found| !found.placeholder).cloned() else {
            return Ok(no(tag, Some("TRYCREATE"), "No such mailbox"));
        };
        if !target.may("i") {
            return Ok(no_permission(tag));
        }
        let pairs = if target.owner == source_owner {
            self.store.imap_copy(source_owner, mailbox_id, uids, target.mailbox.id, remove_source).await?
        } else {
            self.copy_across(source_owner, mailbox_id, uids, &target).await?
        };
        let code = if pairs.is_empty() {
            String::new()
        } else {
            let (sources, targets): (Vec<u32>, Vec<u32>) = pairs.iter().copied().unzip();
            format!("[COPYUID {} {} {}] ", target.mailbox.uid_validity, uid_list(&sources), uid_list(&targets))
        };
        if !remove_source {
            self.refresh(uid).await.map_err(io_error)?;
            return Ok(format!("{tag} OK {code}Copy completed\r\n"));
        }
        if target.mailbox.id != mailbox_id {
            let moved: Vec<u32> = pairs.iter().map(|(source, _)| *source).collect();
            if target.owner != source_owner {
                // Across accounts the copies are new emails: the originals leave the source here.
                self.store.imap_remove(source_owner, mailbox_id, moved.clone()).await?;
            }
            if !code.is_empty() {
                self.send(format!("* OK {code}Moved\r\n").as_bytes()).await.map_err(io_error)?;
            }
            self.report_removed(&moved).await.map_err(io_error)?;
        }
        self.refresh(true).await.map_err(io_error)?;
        Ok(format!("{tag} OK Move completed\r\n"))
    }

    /// Copies messages into another account's mailbox (one's own and a shared one, either way):
    /// each becomes a new email there, in that account's quota, with the flags the target allows.
    async fn copy_across(
        &mut self,
        source_owner: i64,
        source: i64,
        uids: Vec<u32>,
        target: &Named,
    ) -> Result<Vec<(u32, u32)>, StoreError> {
        let mut pairs = Vec::new();
        let copied = async {
            for email in self.store.imap_emails(source_owner, source, uids).await? {
                let raw = self.store.blob(&email.blob).await?;
                let keywords =
                    email.keywords.iter().filter(|keyword| may_set_keyword(&target.rights, keyword)).cloned().collect();
                let request = IngestRequest {
                    account_id: target.owner,
                    raw,
                    mailboxes: vec![MailboxTarget::Id(target.mailbox.id)],
                    keywords,
                    received_at: Some(email.received_at),
                };
                // A copy is what its original is (security review 0.22 R2-L2).
                let delivered = self.store.smtp_delivered(email.email_id).await?;
                let copied = self.store.ingest_marked(request, delivered).await?;
                pairs.push((email.uid, copied.uid as u32));
            }
            Ok::<_, StoreError>(())
        }
        .await;
        if let Err(err) = copied {
            // A failed COPY leaves the destination as it was (RFC 3501 6.4.7), so the client's
            // retry does not pile up copies in the other account.
            let made = pairs.iter().map(|(_, copy)| *copy).collect();
            if let Err(undo) = self.store.imap_remove(target.owner, target.mailbox.id, made).await {
                tracing::warn!(error = %undo, "could not take back a partial cross-account copy");
            }
            return Err(err);
        }
        Ok(pairs)
    }
}

/// COPYUID lists keep the order of the pairs, so ranges are only used when they are in order.
fn uid_list(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    if sorted == uids {
        response::sequence_set(uids)
    } else {
        uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
    }
}

/// Reads the client's `DONE` while idling. Cancel-safe: bytes read before a wakeup stay in `line`.
async fn read_idle_line<R: AsyncRead + Unpin>(reader: &mut BufReader<R>, line: &mut Vec<u8>) -> io::Result<usize> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(0);
        }
        let (take, complete) = match available.iter().position(|&b| b == b'\n') {
            Some(end) => (end + 1, true),
            None => (available.len(), false),
        };
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        if complete {
            return Ok(line.len());
        }
        if line.len() > MAX_LINE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Line too long"));
        }
    }
}

fn io_error(err: io::Error) -> StoreError {
    StoreError::Internal(err.to_string())
}

fn is_system_keyword(keyword: &str) -> bool {
    ["$seen", "$answered", "$flagged", "$draft", DELETED_KEYWORD].contains(&keyword)
}

/// Whether rights allow setting a keyword: `\Seen` needs `s`, `\Deleted` `t`, everything else `w`.
fn may_set_keyword(rights: &str, keyword: &str) -> bool {
    let needed = match keyword {
        "$seen" => 's',
        DELETED_KEYWORD => 't',
        _ => 'w',
    };
    rights.contains(needed)
}

/// The PERMANENTFLAGS of a writable mailbox with these rights.
fn permanent_flags(rights: &str) -> String {
    let mut flags = Vec::new();
    if rights.contains('w') {
        flags.extend(["\\Answered", "\\Flagged", "\\Draft"]);
    }
    if rights.contains('t') {
        flags.push("\\Deleted");
    }
    if rights.contains('s') {
        flags.push("\\Seen");
    }
    if rights.contains('w') {
        flags.push("\\*");
    }
    flags.join(" ")
}

fn space_list(items: &[String]) -> String {
    items.iter().map(|item| format!(" {item}")).collect()
}

fn status_items(items: &[StatusItem], status: &uwumail_store::ImapStatus) -> String {
    items
        .iter()
        .map(|item| match item {
            StatusItem::Messages => format!("MESSAGES {}", status.messages),
            StatusItem::Recent => "RECENT 0".to_owned(),
            StatusItem::UidNext => format!("UIDNEXT {}", status.uid_next),
            StatusItem::UidValidity => format!("UIDVALIDITY {}", status.uid_validity),
            StatusItem::Unseen => format!("UNSEEN {}", status.unseen),
            StatusItem::Size => format!("SIZE {}", status.size),
            StatusItem::Deleted => format!("DELETED {}", status.deleted),
            StatusItem::HighestModSeq => format!("HIGHESTMODSEQ {}", status.highest_modseq),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Half of a big mailbox expunged at once: taking the messages out one by one moved the rest
    /// of the list every time (security-audit-0.16.0 PANIC-6).
    #[test]
    fn a_big_expunge_is_forgotten_in_one_pass() {
        let known = |uid: u32| Known { uid, modseq: 1, keywords: Vec::new(), expunged: false };
        let mut selected = Selected {
            mailbox_id: 1,
            owner: 1,
            rights: String::new(),
            read_only: false,
            messages: (1..=200_000).map(known).collect(),
            highest_modseq: 1,
            sharing_modseq: 0,
        };
        let gone: Vec<u32> = (1..=200_000).filter(|uid| uid % 2 == 0).chain([300_000]).collect();
        let started = std::time::Instant::now();
        let positions = selected.forget(&gone);
        assert!(started.elapsed() < Duration::from_secs(1), "took {:?}", started.elapsed());
        assert_eq!(positions.len(), 100_000);
        assert_eq!(positions[..2], [199_999, 199_997], "last first, as EXPUNGE names them");
        assert_eq!(selected.messages.len(), 100_000);
        assert!(selected.messages.iter().all(|known| known.uid % 2 == 1));
    }
}
