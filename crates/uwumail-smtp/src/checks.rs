//! SPF, DKIM and DMARC verification of mail from other servers.

use std::net::IpAddr;

use mail_auth::common::headers::HeaderWriter;
use mail_auth::dmarc::Policy;
use mail_auth::dmarc::verify::DmarcParameters;
use mail_auth::spf::verify::SpfParameters;
use mail_auth::{AuthenticatedMessage, AuthenticationResults, DkimOutput, DkimResult, DmarcResult, SpfResult};

use crate::Context;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Accept,
    /// Deliver, but into Junk.
    Quarantine,
    /// Refuse with this reason.
    Reject(String),
}

#[derive(Debug, Clone)]
pub struct Verdict {
    /// Complete `Authentication-Results:` header including CRLF.
    pub header: String,
    pub action: Action,
    /// SPF or DKIM passed, so bouncing to the sender does not create backscatter.
    pub sender_verified: bool,
    /// SPF or DKIM passed aligned with the From domain.
    pub dmarc_passed: bool,
    /// A DKIM signature holds whose `d=` has the registrable domain of From (relaxed alignment): with
    /// a DMARC record, DMARC passed on DKIM; without one, the signature alone. What a guessed code
    /// needs to be offered for autofill: a DMARC pass on SPF alone is not enough.
    pub dkim_aligned: bool,
    /// SPF passed for a MAIL FROM with the registrable domain of From, without a DMARC record. Only a
    /// guessed code to show, not one to fill in (`docs/verification-codes.md`).
    pub spf_aligned: bool,
    /// SPF says this server may not send for the envelope sender.
    pub spf_failed: bool,
    /// A DKIM signature was there and did not hold.
    pub dkim_failed: bool,
    /// The From domain publishes DMARC and neither SPF nor DKIM passed aligned with it.
    pub dmarc_failed: bool,
    /// The domain in the From header, lowercase.
    pub from_domain: Option<String>,
    /// The address in the From header, normalized like the addresses on sender lists.
    pub from_address: Option<String>,
    /// SPF or DKIM passed for the From domain or a domain related to it, with or without a published
    /// DMARC policy. Only then does the From address say who really sent the message.
    pub from_verified: bool,
    /// A DKIM signature of the From domain (or one related to it) holds and covers the `Face`
    /// header, and From names one address: only then does a Face speak for that address. DMARC
    /// alone does not say so, as it passes on SPF or on a signature that leaves `Face` out.
    pub face_signed: bool,
    /// The same for the `Verification-Info` header (OMXP verification, `docs/verification-codes.md`):
    /// a DKIM signature of the From domain (or one related to it) holds and covers it, with one From
    /// address. Only then may a code in that header be offered for autofill; anyone else could write
    /// the header into a message that is otherwise signed.
    pub verification_signed: bool,
}

/// A verdict that refuses the message outright, before any SPF/DKIM/DMARC result. Used for a header
/// block that cannot be judged safely (more than one From, or a block a malformed line cut short).
/// How many different domains the From addresses are in, compared as DMARC compares them.
fn from_domains(addresses: &[String]) -> usize {
    let mut domains: Vec<String> = addresses
        .iter()
        .filter_map(|address| address.rsplit_once('@'))
        .map(|(_, domain)| domain.to_ascii_lowercase())
        .collect();
    domains.sort_unstable();
    domains.dedup();
    domains.len()
}

/// One From may name several mailboxes. DMARC exempts a From whose addresses lie in more than one
/// domain (RFC 7489 section 6.6.1), so a policy domain written next to one's own would never be
/// judged; such a message is refused like one with two From headers (security-audit-0.8.0 T-2).
fn from_fault(message: &AuthenticatedMessage<'_>) -> Option<&'static str> {
    (from_domains(&message.from) > 1).then_some("a message may have From addresses in only one domain")
}

/// The checks on the header block every incoming message goes through, whatever else can or cannot
/// be checked about it: one From, in one domain, in a header block that ends where it should. Gives
/// the refusing verdict for a message that fails them (security-audit-0.16.0 SMTP-10).
pub fn check_headers(hostname: &str, raw: &[u8]) -> Option<Verdict> {
    if let Some(reason) = crate::headers::header_block_fault(raw) {
        return Some(rejecting(hostname, reason));
    }
    let message = AuthenticatedMessage::parse(raw)?;
    from_fault(&message).map(|reason| rejecting(hostname, reason))
}

fn rejecting(hostname: &str, reason: &str) -> Verdict {
    Verdict {
        header: format!("Authentication-Results: {hostname}; none\r\n"),
        action: Action::Reject(reason.to_string()),
        sender_verified: false,
        dmarc_passed: false,
        dkim_aligned: false,
        spf_aligned: false,
        spf_failed: false,
        dkim_failed: false,
        dmarc_failed: true,
        from_domain: None,
        from_address: None,
        from_verified: false,
        face_signed: false,
        verification_signed: false,
    }
}

pub async fn verify(ctx: &Context, ip: IpAddr, helo: &str, mail_from: &str, raw: &[u8]) -> Verdict {
    let hostname = ctx.hostname.as_str();
    // The From the recipient sees must be the one the checks below run against. A header block with
    // more than one From, or one a malformed line cut short so the real From hides below it, is
    // refused before it can be judged (security-audit-0.5.2 S-3/S-4).
    if let Some(reason) = crate::headers::header_block_fault(raw) {
        return rejecting(hostname, reason);
    }
    let Some(message) = AuthenticatedMessage::parse(raw) else {
        return Verdict {
            header: format!("Authentication-Results: {hostname}; none\r\n"),
            action: Action::Accept,
            sender_verified: false,
            dmarc_passed: false,
            dkim_aligned: false,
            spf_aligned: false,
            spf_failed: false,
            dkim_failed: false,
            dmarc_failed: false,
            from_domain: None,
            from_address: None,
            from_verified: false,
            face_signed: false,
            verification_signed: false,
        };
    };

    if let Some(reason) = from_fault(&message) {
        return rejecting(hostname, reason);
    }

    let auth = &ctx.authenticator;
    let dkim = auth.verify_dkim(ctx.dns.params(&message)).await;
    let spf = auth.verify_spf(ctx.dns.params(SpfParameters::verify(ip, helo, hostname, mail_from))).await;
    let mail_from_domain = mail_from.rsplit_once('@').map(|(_, domain)| domain).unwrap_or(helo);
    let dmarc = auth.verify_dmarc(ctx.dns.params(DmarcParameters::new(&message, &dkim, mail_from_domain, &spf))).await;

    let header_from = message.from.first().map(String::as_str).unwrap_or_default();
    let header = AuthenticationResults::new(hostname)
        .with_dkim_results(&dkim, header_from)
        .with_spf_mailfrom_result(&spf, ip, mail_from, helo)
        .with_dmarc_result(&dmarc)
        .to_header();

    // A policy is published and neither SPF nor DKIM passed aligned with it. The single results
    // only say Fail when a check passed for another domain; a forgery whose SPF fails and that
    // carries no valid signature has None for both, and only the overall result calls that a fail.
    let dmarc_failed = matches!(dmarc.result(), DmarcResult::Fail(_));
    let action = match (dmarc_failed, dmarc.policy()) {
        (true, Policy::Reject) if ctx.live().smtp.enforce_dmarc_reject => {
            Action::Reject(format!("the DMARC policy of {} rejects this message", dmarc.domain()))
        }
        (true, Policy::Reject | Policy::Quarantine) => Action::Quarantine,
        _ => Action::Accept,
    };

    // Verified enough that a bounce to the envelope sender is not backscatter: SPF passed for the
    // MAIL FROM domain (SPF is checked against exactly that), or a DKIM signature aligned with it
    // passed. A DKIM pass from an unrelated domain the attacker signs with does not count
    // (security-audit-0.5.2 S-15).
    let sender_verified = spf.result() == SpfResult::Pass
        || dkim.iter().any(|output| {
            output.result() == &DkimResult::Pass
                && output.signature().is_some_and(|signature| related_to_from(Some(mail_from), &signature.d))
        });

    let dmarc_passed =
        matches!(dmarc.dkim_result(), DmarcResult::Pass) || matches!(dmarc.spf_result(), DmarcResult::Pass);

    let spf_failed = spf.result() == SpfResult::Fail;
    let dkim_failed = dkim.iter().any(|output| matches!(output.result(), DkimResult::Fail(_)));
    let from_domain = header_from.rsplit_once('@').map(|(_, domain)| domain.trim().to_ascii_lowercase());
    let from_address = normalized_address(header_from);

    // DMARC only judges domains that publish a policy. Without one, a signature or SPF pass for the
    // From domain, a parent or a subdomain of it still shows who sent the message.
    let related = |domain: &str| related_to_from(from_address.as_deref(), domain);
    let from_verified = dmarc_passed
        || dkim.iter().any(|output| {
            output.result() == &DkimResult::Pass && output.signature().is_some_and(|signature| related(&signature.d))
        })
        || (spf.result() == SpfResult::Pass && related(mail_from_domain));
    let face_signed = face_signed(&message, &dkim, from_address.as_deref());
    let verification_signed = verification_signed(&message, &dkim, from_address.as_deref());
    // With a DMARC record its verdict decides; alignment alone only speaks for domains without one
    // (security-audit-0.30.0 R30-02: a record that asks for strict alignment is not bypassed).
    // A lookup that failed is not a domain without a record: then neither alignment counts
    // (security-audit-0.48.0 AF-3).
    let no_dmarc_record = dmarc.dmarc_record().is_none()
        && !matches!(dmarc.dkim_result(), DmarcResult::TempError(_) | DmarcResult::PermError(_));
    let dkim_aligned = if no_dmarc_record {
        dkim_aligned(&dkim, from_domain.as_deref())
    } else {
        // And aligned by the Public Suffix List, which binds the code's origin (security-audit-0.48.0 AF-2).
        matches!(dmarc.dkim_result(), DmarcResult::Pass) && dkim_aligned(&dkim, from_domain.as_deref())
    };
    let spf_aligned = no_dmarc_record
        && spf.result() == SpfResult::Pass
        && from_domain.as_deref().is_some_and(|from| crate::forward::aligned(mail_from_domain, from));

    Verdict {
        header,
        action,
        sender_verified,
        dmarc_passed,
        dkim_aligned,
        spf_aligned,
        spf_failed,
        dkim_failed,
        dmarc_failed,
        from_domain,
        from_address,
        from_verified,
        face_signed,
        verification_signed,
    }
}

/// Whether a DKIM signature holds for the registrable domain of `from_domain`.
fn dkim_aligned(dkim: &[DkimOutput<'_>], from_domain: Option<&str>) -> bool {
    let Some(from) = from_domain else { return false };
    // A signature over only part of the body (`l=`) vouches for nothing after it (security-audit-0.49.0 ML-3).
    dkim.iter().any(|output| {
        output.result() == &DkimResult::Pass
            && output
                .signature()
                .is_some_and(|signature| signature.l == 0 && crate::forward::aligned(&signature.d, from))
    })
}

/// Whether a signature that holds for the From domain covers the `Face` header, with one From
/// address to keep it for. See [`Verdict::face_signed`].
fn face_signed(message: &AuthenticatedMessage<'_>, dkim: &[DkimOutput<'_>], from_address: Option<&str>) -> bool {
    signed_for_from(message, dkim, from_address, "Face")
}

/// Whether a signature that holds for the From domain covers `Verification-Info`, with one From
/// address. See [`Verdict::verification_signed`].
fn verification_signed(
    message: &AuthenticatedMessage<'_>,
    dkim: &[DkimOutput<'_>],
    from_address: Option<&str>,
) -> bool {
    signed_for_from(message, dkim, from_address, "Verification-Info")
}

/// Whether one From names a single address and a DKIM signature that holds for its domain (or one
/// related to it) lists `header` in `h=`: the header then speaks for the sender, not for whoever
/// relayed or forwarded the message on the way.
fn signed_for_from(
    message: &AuthenticatedMessage<'_>,
    dkim: &[DkimOutput<'_>],
    from_address: Option<&str>,
    header: &str,
) -> bool {
    message.from.len() == 1
        && dkim.iter().any(|output| {
            output.result() == &DkimResult::Pass
                && output.signature().is_some_and(|signature| {
                    related_to_from(from_address, &signature.d)
                        && signature.h.iter().any(|name| name.eq_ignore_ascii_case(header))
                })
        })
}

/// Whether a domain is the From domain, a parent of it or below it.
fn related_to_from(from_address: Option<&str>, domain: &str) -> bool {
    let from = from_address.and_then(|address| address.rsplit_once('@')).map(|(_, domain)| domain);
    from.is_some_and(|from| related_domains(from, domain))
}

/// Whether `domain` (a DKIM signer, an SPF-checked envelope domain) is the From domain, a parent of
/// it or below it: what makes a pass vouch for the From when no DMARC policy judges it. The SMTP
/// checks and the assistant's reading of `Authentication-Results` share it (security review 0.22
/// R2-M1).
pub fn related_domains(from_domain: &str, domain: &str) -> bool {
    let from = from_domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    !from.is_empty()
        && domain.contains('.')
        && (from == domain || from.ends_with(&format!(".{domain}")) || domain.ends_with(&format!(".{from}")))
}

/// What a message can still be asked when there is no sending server to ask: its signatures.
///
/// This is for mail fetched out of a mailbox somewhere else. A DKIM signature travels with the
/// message and still says who signed it, but SPF went with the connection that delivered it the
/// first time, and so did the envelope. So nothing here is ever called a failure that merely
/// travelling could have caused: no SPF result, no DMARC failure, no quarantine. What the provider
/// found out instead is read in [`crate::fetched`] and counts as points, not as a verdict.
pub async fn verify_signatures(ctx: &Context, raw: &[u8]) -> Verdict {
    let hostname = ctx.hostname.as_str();
    // The From the person sees must be the one the signatures are judged against, here as well.
    if let Some(reason) = crate::headers::header_block_fault(raw) {
        return rejecting(hostname, reason);
    }
    let mut verdict = Verdict {
        header: format!("Authentication-Results: {hostname}; none\r\n"),
        action: Action::Accept,
        sender_verified: false,
        dmarc_passed: false,
        dkim_aligned: false,
        spf_aligned: false,
        spf_failed: false,
        dkim_failed: false,
        dmarc_failed: false,
        from_domain: None,
        from_address: None,
        from_verified: false,
        face_signed: false,
        verification_signed: false,
    };
    let Some(message) = AuthenticatedMessage::parse(raw) else {
        return verdict;
    };
    if let Some(reason) = from_fault(&message) {
        return rejecting(hostname, reason);
    }

    let dkim = ctx.authenticator.verify_dkim(ctx.dns.params(&message)).await;
    let header_from = message.from.first().map(String::as_str).unwrap_or_default();
    verdict.header = AuthenticationResults::new(hostname).with_dkim_results(&dkim, header_from).to_header();
    verdict.from_domain = header_from.rsplit_once('@').map(|(_, domain)| domain.trim().to_ascii_lowercase());
    verdict.from_address = normalized_address(header_from);
    verdict.sender_verified = dkim.iter().any(|output| output.result() == &DkimResult::Pass);
    verdict.dkim_failed = dkim.iter().any(|output| matches!(output.result(), DkimResult::Fail(_)));
    // A signature that holds for the From domain is as good as it was before the message travelled:
    // it says the domain really sent this, which is all DMARC alignment asks of DKIM.
    let signed_by_sender = dkim.iter().any(|output| {
        output.result() == &DkimResult::Pass
            && output
                .signature()
                .is_some_and(|signature| related_to_from(verdict.from_address.as_deref(), &signature.d))
    });
    verdict.dmarc_passed = signed_by_sender;
    verdict.dkim_aligned = dkim_aligned(&dkim, verdict.from_domain.as_deref());
    verdict.from_verified = signed_by_sender;
    verdict.face_signed = face_signed(&message, &dkim, verdict.from_address.as_deref());
    verdict.verification_signed = verification_signed(&message, &dkim, verdict.from_address.as_deref());
    verdict
}

/// The headers (`h=`) of each DKIM signature on a message that holds, checked now against the keys in
/// DNS. For a message already stored: whether a newsletter signed its `List-Unsubscribe` before the
/// server posts to it (RFC 8058, section 4).
pub async fn signed_headers(ctx: &Context, raw: &[u8]) -> Vec<Vec<String>> {
    let Some(message) = AuthenticatedMessage::parse(raw) else {
        return Vec::new();
    };
    let dkim = ctx.authenticator.verify_dkim(ctx.dns.params(&message)).await;
    dkim.iter()
        .filter(|output| output.result() == &DkimResult::Pass)
        .filter_map(|output| output.signature().map(|signature| signature.h.clone()))
        .collect()
}

/// An address as sender lists store it, or `None` if it is not one.
pub fn normalized_address(address: &str) -> Option<String> {
    uwumail_store::normalize_address(address).ok().map(|(local, domain)| format!("{local}@{domain}"))
}
