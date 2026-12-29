//! Sending mail for one of our own accounts, shared by SMTP submission and JMAP EmailSubmission.

use mail_builder::headers::date::Date;
use mail_parser::MessageParser;
use uwumail_store::verification;
use uwumail_store::{
    Account, IngestRequest, MailboxRole, MailboxTarget, MaskedState, NewQueueRecipient, StoreError, StrikeKind,
};

use crate::dsn::{self, FailedRecipient};
use crate::{Smtp, abuse, clamav, dkim, footer, forward, headers, profile_pictures, random_id, spam, vacation};

/// The score from which mail our own people send elsewhere is refused, when the admin set no
/// reject score for incoming mail. Higher than the junk score on purpose: a sender cannot fish a
/// refused message out of Junk, so only mail that is spam beyond doubt is stopped
/// (docs/outbound-abuse.md).
const OUTBOUND_REJECT_SCORE: f32 = 10.0;

pub struct Submission {
    pub account: Account,
    /// Envelope sender.
    pub mail_from: String,
    pub recipients: Vec<SubmissionRecipient>,
    pub raw: Vec<u8>,
    pub env_id: Option<String>,
    /// Extra trace header (with CRLF) to put above the message, e.g. from the SMTP session.
    pub trace: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SubmissionRecipient {
    pub address: String,
    pub notify_flags: u64,
    pub orcpt: Option<String>,
}

impl SubmissionRecipient {
    pub fn new(address: impl Into<String>) -> SubmissionRecipient {
        SubmissionRecipient { address: address.into(), notify_flags: 0, orcpt: None }
    }
}

#[derive(Debug, Clone)]
pub struct Submitted {
    pub id: String,
    pub queue_message_id: Option<i64>,
    pub local_deliveries: usize,
    pub remote_recipients: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum SubmitError {
    #[error("the message has no From header")]
    NoFrom,
    #[error("you are not allowed to send as <{0}>")]
    ForbiddenFrom(String),
    #[error("a message may have only one Sender")]
    AmbiguousSender,
    #[error("there are no recipients")]
    NoRecipients,
    #[error("<{0}> is not a valid address")]
    InvalidRecipient(String),
    #[error("no recipient could take the message")]
    NobodyAccepted,
    #[error("sending through this server is switched off for this account")]
    SendingOff,
    #[error("this account may only send to addresses on this server")]
    InternalOnly,
    #[error("this account is disabled or in the trash")]
    AccountLocked,
    #[error("too many recipients")]
    TooManyRecipients,
    /// The account sent to as many people as it may within this window ("hour" or "day"); later
    /// it may again.
    #[error("this account sent to too many recipients in the last {0}, please try again later")]
    RateLimited(&'static str),
    /// One message has more recipients than the limit for a whole window ("hour" or "day"), so
    /// trying again later cannot help.
    #[error("this message has more recipients than this account may send to in one {0}")]
    OverLimit(&'static str),
    #[error("the message is larger than this server accepts")]
    TooLarge,
    #[error("the message has a malformed header block")]
    MalformedHeaders,
    #[error("the message contains {0}")]
    Virus(String),
    /// The spam filter is sure enough about a message for other servers that it is not sent.
    #[error("the message looks like spam and was not sent")]
    Spam,
    /// Sending to other servers is suspended for this many more minutes (docs/outbound-abuse.md).
    /// Mail to people on this server still goes.
    #[error("sending to other servers is suspended for this account for {0} more minutes")]
    Suspended(i64),
    #[error("the message could not be queued: {0}")]
    Queue(StoreError),
}

/// The author (`From`), submitter (`Sender`) and resender (`Resent-From`/`Resent-Sender`) addresses
/// a message claims, which all have to belong to the sending account. RFC 5322 §3.6 allows exactly
/// one `From` and at most one `Sender`; a hidden second `From`, a forged `Sender`, or a `Resent-*`
/// header naming another person (which some mail clients display) must never let a login send mail
/// that shows as someone else. So more than one `From` or `Sender` is refused, and every address of
/// each identity header — all occurrences, whatever the order — is returned for the ownership check.
fn claimed_addresses(raw: &[u8]) -> Result<(Vec<String>, Vec<String>), SubmitError> {
    if headers::count(raw, "From") > 1 {
        return Err(SubmitError::NoFrom);
    }
    // A header block cut short by a line that is no field: what follows it (a `Bcc`, say) is a
    // header to mail programs but not to `strip_bcc`, so it would go out to every recipient.
    // Refused like inbound mail (security review 0.22 SIG-6).
    if headers::header_block_fault(raw).is_some() {
        return Err(SubmitError::MalformedHeaders);
    }
    if headers::count(raw, "Sender") > 1 {
        return Err(SubmitError::AmbiguousSender);
    }
    let parsed = MessageParser::new().parse_headers(raw);
    let mut from = Vec::new();
    let mut claimed = Vec::new();
    if let Some(message) = parsed.as_ref() {
        for header in message.headers() {
            let name = header.name();
            let bucket = if name.eq_ignore_ascii_case("From") {
                &mut from
            } else if ["Sender", "Resent-From", "Resent-Sender"].iter().any(|h| name.eq_ignore_ascii_case(h)) {
                &mut claimed
            } else {
                continue;
            };
            if let Some(address) = header.value().as_address() {
                bucket.extend(address.iter().filter_map(|a| a.address.as_deref().map(str::to_owned)));
            }
        }
    }
    if from.is_empty() {
        return Err(SubmitError::NoFrom);
    }
    Ok((from, claimed))
}

fn stored_error(err: StoreError) -> String {
    match err {
        StoreError::QuotaExceeded => "552 5.2.2 Mailbox is full".into(),
        other => format!("451 4.3.0 {other}"),
    }
}

/// Removes Bcc and Resent-Bcc headers: blind copies must not show up for anyone.
fn strip_bcc(raw: &[u8]) -> Vec<u8> {
    let (fields, _) = headers::split(raw);
    let mut out = Vec::with_capacity(raw.len());
    let mut pos = 0;
    for field in fields.iter().filter(|h| ["Bcc", "Resent-Bcc"].iter().any(|name| h.name.eq_ignore_ascii_case(name))) {
        let start = field.raw.as_ptr() as usize - raw.as_ptr() as usize;
        out.extend_from_slice(&raw[pos..start]);
        pos = start + field.raw.len();
    }
    out.extend_from_slice(&raw[pos..]);
    out
}

/// More recipients in one message than a whole hour or day allows (0 = no limit). Answered as
/// permanent: a temporary refusal would have the client retry it forever.
fn over_limit(recipients: usize, per_hour: usize, per_day: usize) -> Result<(), SubmitError> {
    if per_hour > 0 && recipients > per_hour {
        return Err(SubmitError::OverLimit("hour"));
    }
    if per_day > 0 && recipients > per_day {
        return Err(SubmitError::OverLimit("day"));
    }
    Ok(())
}

/// Whether a submitted message may leave this server, once known (see [`Smtp::may_leave`]).
struct MayLeave(Option<bool>);

impl Smtp {
    /// Checks the sender, completes and signs the message, delivers to local recipients and
    /// queues the rest. Failed local deliveries are bounced to the sender.
    pub async fn submit(&self, submission: Submission) -> Result<Submitted, SubmitError> {
        self.submit_noting(submission, true).await
    }

    /// [`Smtp::submit`]; `note_written_to` false leaves the recipients out of the addresses the
    /// person wrote to, as for scheduling mail an AI assistant caused.
    pub(crate) async fn submit_noting(
        &self,
        submission: Submission,
        note_written_to: bool,
    ) -> Result<Submitted, SubmitError> {
        let (internal_only, outside) = self.checked_account(&submission).await?;
        let Submission { account, mail_from, recipients, raw, env_id, trace } = submission;
        // The checks have to see the lines that go out: a lone CR becomes CRLF there (SMTP-9), and
        // turned into one only afterwards it would add headers nobody checked.
        let raw = headers::crlf_only(&raw);
        let (from, _) = claimed_addresses(&raw)?;
        // Our own people send viruses too, mostly without knowing. Turning one away here keeps it
        // out of other people's mailboxes and our name off their scanner's report.
        if let clamav::Checked::Found(name) = clamav::check(&self.inner.live().spam.antivirus, &raw).await {
            tracing::info!(login = %account.login, virus = %name, "refused to send, the virus scanner found something");
            return Err(SubmitError::Virus(name));
        }
        // Spam our own people send elsewhere puts the server's address on blocklists, so it is
        // refused before it leaves. Mail that stays here is judged like any other on arrival.
        if outside && !internal_only && self.looks_like_spam(&account, &raw).await {
            abuse::strike(&self.inner, account.id, StrikeKind::Spam).await;
            return Err(SubmitError::Spam);
        }
        if let Err(err) = self.take_send_budget(&account, recipients.len()) {
            abuse::strike(&self.inner, account.id, StrikeKind::RateLimit).await;
            return Err(err);
        }
        // Checked already when it was for elsewhere; mail for people here may still leave through
        // their forwarding, and is checked when it does.
        let may_leave = MayLeave(if outside || internal_only { Some(true) } else { None });
        let (account_id, written_to) = (account.id, recipients.iter().map(|r| r.address.clone()).collect::<Vec<_>>());
        let message_id = headers::message_id(&raw);
        let submitted = self
            .submit_checked(account, internal_only, may_leave, mail_from, recipients, raw, env_id, trace, from)
            .await?;
        // The person wrote to these addresses: half of what makes one known to AI assistants
        // (docs/mcp.md, "Every mail says how far to trust it"). Mail an assistant wrote doesn't count.
        if note_written_to
            && let Err(err) = self.inner.store.note_written_to_unless_ai(account_id, message_id, written_to).await
        {
            tracing::warn!(%err, "noting the addresses written to failed");
        }
        Ok(submitted)
    }

    /// Whether the outbound spam scan refuses this message (docs/outbound-abuse.md).
    async fn looks_like_spam(&self, account: &Account, raw: &[u8]) -> bool {
        let live = self.inner.live();
        if !live.spam.enabled {
            return false;
        }
        let source = spam::Source { outbound: true, ..spam::Source::default() };
        let reject = live.spam.reject_score.unwrap_or(OUTBOUND_REJECT_SCORE);
        let score = spam::score(&self.inner, &live.spam, source, raw).await;
        tracing::debug!(login = %account.login, points = ?score.as_ref().map(|score| score.points), "outbound spam scan");
        match score {
            Some(score) if score.points >= reject => {
                let rules: Vec<&str> = score.hits.iter().map(|hit| hit.rule).collect();
                tracing::warn!(login = %account.login, points = score.points, ?rules, "refused to send spam");
                true
            }
            _ => false,
        }
    }

    /// Whether mail submitted for someone here may go on to their forwarding targets elsewhere:
    /// not while the sender is suspended, and not when it is spam. Otherwise writing to one's own
    /// forwarding mailbox would get around both (security review 0.28.0 OA-03). Asked once per
    /// message, and only when a forward elsewhere comes up.
    async fn may_leave(&self, account: &Account, may_leave: &mut MayLeave, raw: &[u8]) -> Result<bool, StoreError> {
        if let Some(known) = may_leave.0 {
            return Ok(known);
        }
        let suspended = self.inner.store.send_suspension(account.id, crate::now()).await?.is_some();
        let known = !suspended && !self.looks_like_spam(account, raw).await;
        if !known {
            tracing::warn!(login = %account.login, "not forwarding submitted mail to other servers");
        }
        may_leave.0 = Some(known);
        Ok(known)
    }

    /// The checks [`Smtp::submit`] makes before it touches the message: may this account send at
    /// all, as this sender, to this many recipients, this much? For sending that is held back
    /// (JMAP's undo window and send later), so a message that could never go is refused at once and
    /// not only when its time comes. `submit` checks everything again.
    pub async fn check_submission(&self, submission: &Submission) -> Result<(), SubmitError> {
        self.checked_account(submission).await?;
        // A message over a whole window's limit could never go: refused now, not when it is due.
        let smtp = &self.inner.live().smtp;
        over_limit(submission.recipients.len(), smtp.max_recipients_per_hour, smtp.max_recipients_per_day)
    }

    /// [`Smtp::check_submission`], returning whether this message may only go to addresses on this
    /// server, and whether it is for anyone elsewhere.
    async fn checked_account(&self, submission: &Submission) -> Result<(bool, bool), SubmitError> {
        let ctx = &self.inner;
        let Submission { account, mail_from, recipients, raw, .. } = submission;
        if recipients.is_empty() {
            return Err(SubmitError::NoRecipients);
        }
        // The account as it is now, not as it was when the session or the held message began: a
        // disabled or trashed account sends nothing more, from any door, and neither does mail it
        // held back for later (security audit 0.16.0 PROTOCOLS-10).
        let current = ctx.store.account_by_id(account.id).await.map_err(SubmitError::Queue)?;
        let Some(current) = current.filter(|current| current.can_log_in()) else {
            return Err(SubmitError::AccountLocked);
        };
        // The SMTP switch governs sending through this server from every door, not only ports
        // 587/465: the JMAP path (webmail and any client) calls submit directly, so it is checked
        // here (security-audit-0.5.2 S-11).
        if !current.may_use("smtp") {
            return Err(SubmitError::SendingOff);
        }
        // The same limits the SMTP port enforces at RCPT and DATA, so a policy an admin sets holds
        // on both doors, not only on 587/465 (security-audit-0.5.2 S-30).
        let live = ctx.live();
        if recipients.len() > live.smtp.max_recipients {
            return Err(SubmitError::TooManyRecipients);
        }
        if raw.len() > live.smtp.max_message_size {
            return Err(SubmitError::TooLarge);
        }
        if mail_from.is_empty()
            || !ctx.store.account_owns_address(account.id, mail_from).await.map_err(SubmitError::Queue)?
        {
            return Err(SubmitError::ForbiddenFrom(mail_from.clone()));
        }
        let raw = headers::crlf_only(raw);
        let (from, sender) = claimed_addresses(&raw)?;
        // Every address the message shows as its author or submitter must belong to this account,
        // so a login cannot send mail that displays as someone else.
        for address in from.iter().chain(&sender) {
            if !ctx.store.account_owns_address(account.id, address).await.map_err(SubmitError::Queue)? {
                return Err(SubmitError::ForbiddenFrom(address.clone()));
            }
        }
        // The switch on the account that sends, or on the account whose address it sends as (a
        // shared mailbox or a service account its members write from).
        let internal_only = current.internal_only || {
            let sending = std::iter::once(mail_from).chain(&from).chain(&sender).cloned().collect();
            ctx.store.addresses_internal_only(sending).await.map_err(SubmitError::Queue)?
        };
        let (mut any_internal, mut any_outside) = (false, false);
        for recipient in recipients {
            let Ok((_, domain)) = uwumail_store::normalize_address(&recipient.address) else {
                return Err(SubmitError::InvalidRecipient(recipient.address.clone()));
            };
            if !(any_internal && any_outside) {
                match ctx.store.is_local_domain(&domain).await.map_err(SubmitError::Queue)? {
                    true => any_internal = true,
                    false => any_outside = true,
                }
            }
        }
        // An internal-only account with nobody on this server to write to: refused as a whole,
        // like a message nobody accepts (docs/jmap-sending.md). With some recipients here, the
        // others fail one by one in `submit_checked` and come back in a bounce.
        if internal_only && !any_internal {
            return Err(SubmitError::InternalOnly);
        }
        // A suspended account still writes to people here; only mail for elsewhere waits. Refused
        // as a whole, so the person sees it at once rather than in a bounce.
        if any_outside && !internal_only {
            let now = crate::now();
            if let Some(suspension) = ctx.store.send_suspension(account.id, now).await.map_err(SubmitError::Queue)? {
                return Err(SubmitError::Suspended((suspension.until - now + 59) / 60));
            }
        }
        // The size limit holds for the message as it goes out, with the company footer in it
        // (security review 0.22 SIG-4), so a held message is refused now and not when it is due.
        let with_footer = self.with_company_footer(account, &from, raw, None).await;
        if with_footer.len() > live.smtp.max_message_size {
            return Err(SubmitError::TooLarge);
        }
        Ok((internal_only, any_outside))
    }

    /// Counts `recipients` against the account's hourly and daily limit, or refuses for now. Only
    /// [`Smtp::submit`] counts: a message held for later is checked when it actually goes, since
    /// the limit is about the hour it is sent in (security audit 2026-11 M-02).
    fn take_send_budget(&self, account: &Account, recipients: usize) -> Result<(), SubmitError> {
        let live = self.inner.live();
        let (per_hour, per_day) = (live.smtp.max_recipients_per_hour, live.smtp.max_recipients_per_day);
        over_limit(recipients, per_hour, per_day)?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.inner.send_limits.take(account.id, recipients, per_hour, per_day, now).map_err(|window| {
            tracing::warn!(
                login = %account.login,
                recipients,
                window = window.name(),
                per_hour,
                per_day,
                "refused to send for now, the account reached its sending limit"
            );
            SubmitError::RateLimited(window.name())
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn submit_checked(
        &self,
        account: Account,
        internal_only: bool,
        mut may_leave: MayLeave,
        mail_from: String,
        recipients: Vec<SubmissionRecipient>,
        raw: Vec<u8>,
        env_id: Option<String>,
        trace: Option<String>,
        from: Vec<String>,
    ) -> Result<Submitted, SubmitError> {
        let ctx = &self.inner;
        let from_domain = from[0].rsplit_once('@').map(|(_, d)| d.to_ascii_lowercase()).unwrap_or_default();
        let id = random_id();
        // Labels are this server's to write too (security review 0.22 submission low), and so is
        // `Verification-Info`, which the DKIM signature would vouch for (security-audit-0.26.0 VC-01).
        let raw = headers::strip_verification_info(&headers::strip_label_headers(&headers::strip_faces(&raw)));
        // Verdicts are this server's to write. A local sender's own `Authentication-Results` in our
        // name or `X-Spam-Status` would reach local recipients as if we had checked the mail
        // (client review C-1, checked on the server).
        let raw = headers::strip_spam_verdicts(&headers::strip_forged_auth_results(&raw, &ctx.hostname));
        // The company footer goes in before anything is signed (docs/signatures.md).
        let raw = self.with_company_footer(&account, &from, raw, Some(&id)).await;
        if raw.len() > ctx.live().smtp.max_message_size {
            return Err(SubmitError::TooLarge);
        }

        let mut added = String::new().into_bytes();
        // The person's picture, when they asked for it and send from their own address; signed
        // with the rest (docs/profile-pictures.md).
        match ctx.store.sender_face(account.id, &from[0]).await {
            Ok(Some(face)) => added.extend_from_slice(profile_pictures::face_header(&face).as_bytes()),
            Ok(None) => {}
            Err(err) => tracing::warn!(%id, %err, "reading the sender's Face failed"),
        }
        if headers::first_value(&raw, "Date").is_none() {
            added.extend_from_slice(format!("Date: {}\r\n", Date::now().to_rfc822()).as_bytes());
        }
        if headers::first_value(&raw, "Message-ID").is_none() {
            added.extend_from_slice(format!("Message-ID: <{}@{from_domain}>\r\n", random_id()).as_bytes());
        }
        let mut message = added.clone();
        // Signed as it will be sent: a lone CR or LF becomes CRLF on the way out (SMTP-9), and the
        // signature has to hold for that.
        message.extend_from_slice(&headers::crlf_only(&strip_bcc(&raw)));

        let signatures = match dkim::ensure_domain_keys(&ctx.store, &from_domain).await {
            Ok(keys) => dkim::sign(&message, &keys).unwrap_or_else(|err| {
                tracing::error!(%err, domain = %from_domain, "DKIM signing failed");
                String::new()
            }),
            Err(err) => {
                tracing::error!(%err, domain = %from_domain, "no DKIM keys");
                String::new()
            }
        };
        let mut signed = signatures.into_bytes();
        if let Some(trace) = &trace {
            signed.extend_from_slice(trace.as_bytes());
        }
        signed.extend_from_slice(&message);

        // A code an app here sends to someone here (docs/verification-codes.md), looked for once at
        // the first delivery here: mail that only leaves is not parsed for it (R30-08).
        let verification = tokio::sync::OnceCell::new();
        let find_verification = || self.find_verification(&id, &account, &from_domain, &signed);

        let mut failed = Vec::new();
        let mut local_deliveries = 0;
        let mut remote = Vec::new();
        // People here get a message once, however many of their addresses and groups it names.
        let mut reached: Vec<i64> = Vec::new();
        let delivered_to = headers::values(&signed, "Delivered-To");
        // Addresses people switched off come last, as in `inbound::receive`: whoever is also named
        // by another of their addresses gets the message the usual way, not into the Trash.
        let (mut ordered, mut switched_off) = (Vec::with_capacity(recipients.len()), Vec::new());
        for recipient in &recipients {
            let Ok((local, domain)) = uwumail_store::normalize_address(&recipient.address) else {
                return Err(SubmitError::InvalidRecipient(recipient.address.clone()));
            };
            let address = format!("{local}@{domain}");
            let masked = ctx.store.masked_delivery(&address).await.map_err(SubmitError::Queue)?;
            match masked.as_ref().is_some_and(|masked| masked.state == MaskedState::Disabled) {
                true => switched_off.push((recipient, address, domain, masked)),
                false => ordered.push((recipient, address, domain, masked)),
            }
        }
        ordered.append(&mut switched_off);
        for (recipient, address, domain, masked) in ordered {
            // Some copies may be stored already, so a lookup that fails here fails this recipient
            // for now, in a bounce, and not the whole message.
            macro_rules! looked_up {
                ($lookup:expr) => {
                    match $lookup.await {
                        Ok(found) => found,
                        Err(err) => {
                            tracing::warn!(%id, %err, "looking up a recipient failed");
                            failed.push(FailedRecipient {
                                address: address.clone(),
                                error: format!("451 4.3.0 <{address}>: Temporary lookup failure"),
                            });
                            continue;
                        }
                    }
                };
            }
            // Nothing leaves this server for an internal-only account (docs/jmap-sending.md).
            if internal_only && !looked_up!(ctx.store.is_local_domain(&domain)) {
                failed.push(FailedRecipient {
                    address: address.clone(),
                    error: format!("550 5.7.1 <{address}>: This account may only send to addresses on this server"),
                });
                continue;
            }
            // A group: the sender has to be allowed to write to it, and then every member gets it.
            if let Some(group) = looked_up!(ctx.store.group_delivery(&address)) {
                if !looked_up!(ctx.store.group_accepts(&group, &mail_from, Some(account.id))) {
                    failed.push(FailedRecipient {
                        address: address.clone(),
                        error: format!("550 5.7.1 <{address}>: You may not write to this group"),
                    });
                    continue;
                }
                if delivered_to.iter().any(|seen| seen.eq_ignore_ascii_case(&group.address)) {
                    tracing::warn!(%id, group = %group.address, "not delivering a message to a group it went through before");
                    local_deliveries += 1;
                    continue;
                }
                let mut got_it = false;
                let mut failure = None;
                for member in &group.members {
                    let target = match ctx.store.delivery_target(*member).await {
                        Ok(Some(target)) => target,
                        Ok(None) => continue,
                        Err(err) => {
                            tracing::warn!(%id, %err, group = %group.address, account = member, "looking up a group member failed");
                            failure = Some(stored_error(err));
                            continue;
                        }
                    };
                    if reached.contains(&target) {
                        got_it = true;
                        continue;
                    }
                    match self
                        .deliver_locally(
                            target,
                            &address,
                            &mail_from,
                            &signed,
                            &from[0],
                            false,
                            (&account, &mut may_leave),
                            internal_only,
                            verification.get_or_init(find_verification).await.as_ref(),
                        )
                        .await
                    {
                        Ok(()) => {
                            reached.push(target);
                            got_it = true;
                        }
                        Err(error) => {
                            tracing::info!(%id, group = %group.address, account = target, %error, "a group member could not get the message");
                            failure = Some(error);
                        }
                    }
                }
                if got_it {
                    local_deliveries += 1;
                } else {
                    let error = failure.unwrap_or_else(|| "550 5.1.1 This address does not take mail".into());
                    failed.push(FailedRecipient { address, error });
                }
                continue;
            }
            // The recipient is looked up again here, so the mailbox-less service has to be
            // asked about again too: mail for it belongs to the address it hands its mail to.
            let resolved = match looked_up!(ctx.store.resolve_recipient(&address)) {
                Some(account_id) => match looked_up!(ctx.store.delivery_target(account_id)) {
                    Some(target) => Some(target),
                    None => {
                        failed.push(FailedRecipient {
                            address: address.clone(),
                            error: "550 5.1.1 This address does not take mail".into(),
                        });
                        continue;
                    }
                },
                None => None,
            };
            match resolved {
                Some(account_id) => {
                    if reached.contains(&account_id) {
                        local_deliveries += 1;
                        continue;
                    }
                    // A disabled masked address takes the message into the Trash, as from anyone.
                    if let Some(masked) = &masked
                        && let Err(err) = ctx.store.note_masked_message(masked.id).await
                    {
                        tracing::warn!(%id, %err, "noting mail for a masked address failed");
                    }
                    let to_trash = masked.is_some_and(|masked| masked.state == MaskedState::Disabled);
                    match self
                        .deliver_locally(
                            account_id,
                            &address,
                            &mail_from,
                            &signed,
                            &from[0],
                            to_trash,
                            (&account, &mut may_leave),
                            internal_only,
                            verification.get_or_init(find_verification).await.as_ref(),
                        )
                        .await
                    {
                        Ok(()) => {
                            reached.push(account_id);
                            local_deliveries += 1;
                        }
                        Err(error) => failed.push(FailedRecipient { address, error }),
                    }
                }
                // In the honeypot's fake store nothing is refused, so it can log what was tried.
                None if !ctx.store.is_honeypot_fake() && looked_up!(ctx.store.is_local_domain(&domain)) => {
                    match looked_up!(ctx.store.forward_address_targets(&address)) {
                        Some(mut targets) => {
                            // An internal-only sender's mail does not leave through a forwarding
                            // address either: its people here get it, the targets elsewhere are
                            // refused like any outside recipient (docs/jmap-sending.md).
                            if internal_only && targets.iter().any(|(_, local)| local.is_none()) {
                                targets.retain(|(_, local)| local.is_some());
                                failed.push(FailedRecipient {
                                    address: address.clone(),
                                    error: format!(
                                        "550 5.7.1 <{address}>: This account may only send to addresses on this \
                                         server, so it did not go on to addresses elsewhere"
                                    ),
                                });
                                if targets.is_empty() {
                                    continue;
                                }
                            }
                            if targets.iter().any(|(_, local)| local.is_none())
                                && !looked_up!(self.may_leave(&account, &mut may_leave, &signed))
                            {
                                targets.retain(|(_, local)| local.is_some());
                            }
                            let forwarder = forward::Forwarder {
                                name: &address,
                                account_id: Some(account.id),
                                proof: forward::Proof::PROVEN,
                                smtp_delivered: false,
                                verification: verification.get_or_init(find_verification).await.as_ref(),
                            };
                            // Storing or queueing failed: the sender hears about it instead of the
                            // mail vanishing. A forward that may never go anywhere counts as before.
                            if forward::send(ctx, forwarder, &address, &mail_from, &signed, &targets).await
                                != forward::Sent::Failed
                            {
                                local_deliveries += 1;
                            } else {
                                failed.push(FailedRecipient {
                                    address: address.clone(),
                                    error: format!("451 4.3.0 <{address}>: Could not pass the message on"),
                                });
                            }
                        }
                        None => failed.push(FailedRecipient {
                            address: address.clone(),
                            error: format!("550 5.1.1 <{address}>: No such mailbox here"),
                        }),
                    }
                }
                None => remote.push(NewQueueRecipient {
                    address,
                    notify_flags: recipient.notify_flags,
                    orcpt: recipient.orcpt.clone(),
                }),
            }
        }

        let remote_recipients = remote.len();
        let remote_domains: Vec<String> =
            remote.iter().filter_map(|r| r.address.rsplit_once('@').map(|(_, domain)| domain.to_owned())).collect();
        let mut queue_message_id = None;
        if !remote.is_empty() {
            let lifetime = ctx.live().delivery.max_lifetime_hours as i64 * 3600;
            let addresses: Vec<String> = remote.iter().map(|r| r.address.clone()).collect();
            let queued = match ctx.store.enqueue(&mail_from, remote, &signed, Some(account.id), env_id, lifetime).await
            {
                Ok(queued) => Some(queued),
                // Copies here are stored already: a retry by the mail app would deliver them again,
                // so the remote part fails with a DSN instead.
                Err(err) if local_deliveries > 0 => {
                    tracing::warn!(%id, %err, "queueing the remote part of a submission failed");
                    failed.extend(addresses.into_iter().map(|address| FailedRecipient {
                        error: format!("451 4.3.0 <{address}>: Could not queue the message for this recipient"),
                        address,
                    }));
                    None
                }
                Err(err) => return Err(SubmitError::Queue(err)),
            };
            queue_message_id = queued;
            // So a complaint about it can be traced back to this account (docs/outbound-abuse.md).
            if queue_message_id.is_some()
                && let Some(message_id) = headers::first_value(&message, "Message-ID")
                && let Err(err) =
                    ctx.store.record_sent_message_id(account.id, &message_id, remote_domains, crate::now()).await
            {
                tracing::warn!(%id, %err, "noting the Message-ID of sent mail failed");
            }
        }
        if local_deliveries == 0 && remote_recipients == 0 && failed.len() == recipients.len() {
            return Err(SubmitError::NobodyAccepted);
        }
        if !failed.is_empty() {
            dsn::bounce(ctx, &mail_from, &signed, crate::now(), &failed).await;
        }
        // Sent as a shared mailbox: its own Sent folder keeps a copy too, so everyone who uses it
        // sees what was answered. The sender's own copy is up to their mail app, as always.
        if let Some(shared) = ctx.store.shared_mailbox_sending_as(account.id, &from[0]).await.ok().flatten() {
            let mut copy = added;
            copy.extend_from_slice(&raw);
            let request = IngestRequest {
                account_id: shared,
                raw: copy,
                mailboxes: vec![MailboxTarget::Role(MailboxRole::Sent)],
                keywords: vec!["$seen".into()],
                received_at: None,
            };
            if let Err(err) = ctx.store.ingest(request).await {
                tracing::warn!(%id, %err, shared, "keeping a copy in the shared mailbox's Sent folder failed");
            }
        }
        tracing::info!(%id, login = %account.login, local = local_deliveries, remote = remote_recipients, "submitted message");
        ctx.store.stats().count(uwumail_store::Stat::Submitted);
        Ok(Submitted { id, queue_message_id, local_deliveries, remote_recipients })
    }

    /// The message with the mandatory footer of the sender's domain, when its admin set one.
    /// Placeholders are filled for the sender: the name in `From`, else the account's. Without an
    /// `id` (only checking the size) nothing is logged.
    /// With several `From` addresses, the first one whose domain has a footer counts, so a first
    /// address on a domain without one does not leave it out (security review 0.22 R2-INFO-1).
    async fn with_company_footer(
        &self,
        account: &Account,
        from_all: &[String],
        raw: Vec<u8>,
        id: Option<&str>,
    ) -> Vec<u8> {
        let mut found = None;
        for address in from_all {
            let domain = address.rsplit_once('@').map(|(_, domain)| domain).unwrap_or_default();
            match self.inner.store.company_footer(domain).await {
                Ok(Some(footer)) => {
                    found = Some((footer, address.as_str(), domain));
                    break;
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(id = id.unwrap_or_default(), %err, "reading the company footer failed");
                    return raw;
                }
            }
        }
        let Some((footer, from, domain)) = found else { return raw };
        let name = MessageParser::new()
            .parse_headers(&raw)
            .and_then(|message| {
                message
                    .from()
                    .and_then(|from| from.first())
                    .and_then(|address| address.name.as_deref().map(str::to_owned))
            })
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| account.display_name.clone());
        match footer::append(&raw, &footer.filled(&name, &from.to_ascii_lowercase())) {
            footer::Footer::Added(with_footer) => with_footer,
            footer::Footer::AlreadyThere => raw,
            footer::Footer::Skipped(reason) => {
                if let Some(id) = id {
                    tracing::info!(%id, %domain, reason, "sent without the company footer");
                }
                raw
            }
        }
    }

    /// The code in a mail `account` submits from `from_domain`. The sender signed in and every From
    /// address was checked to be its own, which says what DMARC would; submission strips
    /// `Verification-Info`, so this is always the guess. It is filled in only when `account` is the
    /// only one that may send under the registrable domain; otherwise it could plant a code for a
    /// neighbour's login there, so it is only shown, like a guess on SPF alone (R30-01).
    async fn find_verification(
        &self,
        id: &str,
        account: &Account,
        from_domain: &str,
        signed: &[u8],
    ) -> Option<(verification::Detected, String)> {
        if signed.len() > verification::MAX_MESSAGE {
            return None;
        }
        let author = verification::registrable_domain(from_domain)?;
        let own = self.inner.store.sole_sender_on(account.id, &author).await.unwrap_or_else(|err| {
            tracing::warn!(%id, %err, "checking who sends under the domain failed");
            false
        });
        let auth = verification::Authenticity {
            dmarc_passed: own,
            dkim_aligned: own,
            spf_aligned: !own,
            from_domain: Some(from_domain.to_owned()),
            ..Default::default()
        };
        let original = signed.to_vec();
        let found = tokio::task::spawn_blocking(move || verification::detect(&original, &auth, crate::now()))
            .await
            .unwrap_or_else(|err| {
                tracing::warn!(%id, %err, "looking for a verification code failed");
                None
            });
        found.map(|found| (found, author))
    }

    /// Delivers a submitted message to someone here: their forwarding, then their Inbox (or the
    /// Trash, for a disabled masked address), a vacation reply and calendar invitations. The error
    /// is the answer for a bounce. An internal-only sender's mail goes no further than this server,
    /// whatever the recipient's forwarding says (docs/jmap-sending.md).
    #[allow(clippy::too_many_arguments)]
    async fn deliver_locally(
        &self,
        account_id: i64,
        address: &str,
        mail_from: &str,
        signed: &[u8],
        author: &str,
        to_trash: bool,
        (sender, may_leave): (&Account, &mut MayLeave),
        internal_only: bool,
        verification: Option<&(verification::Detected, String)>,
    ) -> Result<(), String> {
        let ctx = &self.inner;
        if to_trash {
            let request = IngestRequest {
                account_id,
                raw: signed.to_vec(),
                mailboxes: vec![MailboxTarget::Role(MailboxRole::Trash)],
                keywords: vec!["$seen".into()],
                received_at: None,
            };
            return ctx.store.ingest(request).await.map(|_| ()).map_err(stored_error);
        }
        let mut plan = forward::plan(ctx, account_id).await;
        if internal_only {
            plan = plan.only_here();
        } else if plan.targets.iter().any(|(_, local)| local.is_none())
            && !self.may_leave(sender, may_leave, signed).await.map_err(stored_error)?
        {
            plan.targets.retain(|(_, local)| local.is_some());
            plan.keep_copy = true;
        }
        if !plan.targets.is_empty()
            && let Some(target) = ctx.store.account_by_id(account_id).await.map_err(stored_error)?
        {
            let forwarder = forward::Forwarder {
                name: &target.login,
                account_id: Some(target.id),
                proof: forward::Proof::PROVEN,
                smtp_delivered: false,
                verification,
            };
            // A forward that failed to store or queue keeps the copy here instead of losing the mail.
            if forward::send(ctx, forwarder, address, mail_from, signed, &plan.targets).await == forward::Sent::Failed {
                plan.keep_copy = true;
            }
        }
        if !plan.keep_copy {
            return Ok(());
        }
        let request = IngestRequest {
            account_id,
            raw: signed.to_vec(),
            mailboxes: vec![MailboxTarget::Role(MailboxRole::Inbox)],
            keywords: vec![],
            received_at: None,
        };
        let email = ctx.store.ingest(request).await.map_err(stored_error)?;
        if let Some((found, author)) = verification
            && let Err(err) = ctx.store.record_verification(account_id, vec![email.id], found, author).await
        {
            tracing::warn!(account = account_id, %err, "keeping a verification code failed");
        }
        // The sender is an authenticated local account and every From address was checked to be its
        // own -- a fetched one only once it has proven it (security audit 2026-11 M-01) -- so it is
        // verified.
        vacation::maybe_reply(ctx, account_id, mail_from, true, signed).await;
        // Calendar apps that send invitations themselves reach people here too; the From address
        // was checked to be the sender's own.
        if let Some(itip) = crate::scheduling::find(signed).await {
            let sender = crate::scheduling::Sender { verified_from: Some(author), local: true };
            crate::scheduling::incoming(ctx, account_id, &itip, sender).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_bcc_headers() {
        let raw = b"From: a@x\r\nBcc: secret@x,\r\n other@x\r\nResent-Bcc: too@x\r\nSubject: hi\r\n\r\nBcc: stays in the body\r\n";
        assert_eq!(strip_bcc(raw), b"From: a@x\r\nSubject: hi\r\n\r\nBcc: stays in the body\r\n");
    }

    fn err(raw: &[u8]) -> Option<SubmitError> {
        claimed_addresses(raw).err()
    }

    #[test]
    fn every_from_and_sender_address_is_returned_for_checking() {
        let (from, sender) =
            claimed_addresses(b"From: Mini <mini@a.test>\r\nTo: x@y\r\nSubject: hi\r\n\r\nhi\r\n").unwrap();
        assert_eq!(from, ["mini@a.test"]);
        assert!(sender.is_empty());

        // A Sender header naming someone else is returned, so the caller refuses it.
        let (from, sender) =
            claimed_addresses(b"From: mini@a.test\r\nSender: ami@a.test\r\nSubject: hi\r\n\r\nhi\r\n").unwrap();
        assert_eq!(from, ["mini@a.test"]);
        assert_eq!(sender, ["ami@a.test"]);

        // Resent-From and Resent-Sender count as claimed identities too, whatever their order.
        let (from, claimed) = claimed_addresses(
            b"Resent-Sender: rs@a.test\r\nFrom: mini@a.test\r\nResent-From: rf@a.test\r\nSubject: hi\r\n\r\nhi\r\n",
        )
        .unwrap();
        assert_eq!(from, ["mini@a.test"]);
        assert!(claimed.contains(&"rf@a.test".to_string()) && claimed.contains(&"rs@a.test".to_string()));
    }

    #[test]
    fn a_header_block_cut_short_is_refused() {
        // What follows the malformed line would escape strip_bcc (security review 0.22 SIG-6).
        let raw = b"From: mini@a.test\r\nbroken line\r\nBcc: secret@a.test\r\n\r\nhi\r\n";
        assert!(matches!(err(raw), Some(SubmitError::MalformedHeaders)));
        assert!(err(b"From: mini@a.test\r\nSubject: hi,\r\n folded\r\n\r\nhi\r\n").is_none());
        assert!(err(b"From: mini@a.test\r\nSubject: only headers\r\n").is_none());
    }

    #[test]
    fn a_second_sender_is_refused() {
        assert!(matches!(
            err(b"From: mini@a.test\r\nSender: mini@a.test\r\nSender: ami@a.test\r\nSubject: hi\r\n\r\nhi\r\n"),
            Some(SubmitError::AmbiguousSender)
        ));
    }

    #[test]
    fn a_hidden_second_from_header_is_refused() {
        // Only the last From is parsed, but the first is delivered and shown: refuse the message.
        assert!(matches!(
            err(b"From: ami@a.test\r\nFrom: mini@a.test\r\nSubject: hi\r\n\r\nhi\r\n"),
            Some(SubmitError::NoFrom)
        ));
        assert!(matches!(
            err(b"From: mini@a.test\r\nFrom: ami@a.test\r\nSubject: hi\r\n\r\nhi\r\n"),
            Some(SubmitError::NoFrom)
        ));
        assert!(matches!(err(b"Subject: no from\r\n\r\nhi\r\n"), Some(SubmitError::NoFrom)));
    }
}
