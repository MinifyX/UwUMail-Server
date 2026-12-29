//! Minimal header handling on raw messages, without re-encoding anything.

/// One header field: the name and the full raw bytes including folded lines and CRLF.
pub struct RawHeader<'x> {
    pub name: &'x str,
    pub raw: &'x [u8],
}

impl RawHeader<'_> {
    /// The value with folding removed and surrounding whitespace trimmed.
    pub fn value(&self) -> String {
        let text = String::from_utf8_lossy(self.raw);
        let value = text.split_once(':').map(|(_, v)| v).unwrap_or_default();
        // Only ASCII whitespace is trimmed at the folds, as the assistant unfolds (client review C6-3).
        value
            .split(['\r', '\n'])
            .map(|line| line.trim_matches(|c: char| c.is_ascii_whitespace()))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Splits the header block into fields. Returns the fields and the offset where the body starts.
pub fn split(raw: &[u8]) -> (Vec<RawHeader<'_>>, usize) {
    let mut headers = Vec::new();
    let mut pos = 0;
    while pos < raw.len() {
        let line_end = raw[pos..].iter().position(|&b| b == b'\n').map(|i| pos + i + 1).unwrap_or(raw.len());
        let line = &raw[pos..line_end];
        if line == b"\r\n" || line == b"\n" {
            return (headers, line_end);
        }
        if matches!(line.first(), Some(b' ' | b'\t')) {
            // A continuation line without a preceding field: malformed, treat as body.
            if headers.is_empty() {
                return (headers, pos);
            }
            let last: &mut RawHeader<'_> = headers.last_mut().expect("checked above");
            let start = last.raw.as_ptr() as usize - raw.as_ptr() as usize;
            last.raw = &raw[start..line_end];
        } else {
            let Some(colon) = line.iter().position(|&b| b == b':') else {
                return (headers, pos);
            };
            let Ok(name) = std::str::from_utf8(&line[..colon]) else {
                return (headers, pos);
            };
            if name.is_empty() || name.contains([' ', '\t']) {
                return (headers, pos);
            }
            headers.push(RawHeader { name, raw: line });
        }
        pos = line_end;
    }
    (headers, raw.len())
}

pub fn count(raw: &[u8], name: &str) -> usize {
    split(raw).0.iter().filter(|h| h.name.eq_ignore_ascii_case(name)).count()
}

/// A fault in the header block that must stop a message before it is judged, expressed as the SMTP
/// reason (without the code). `None` means the block is fine to go on with.
///
/// Two shapes let a sender show one `From` to the recipient while a different one (or none) is what
/// SPF/DKIM/DMARC ran against:
/// - more than one `From` header (a policy domain placed first or last, judged as neither);
/// - a header block cut short by a line with no colon, which the authentication parser treats as
///   the end of the headers while the display parser reads past it to the real `From` below.
///
/// Both are refused. `split` already stops at the first line it cannot read as a field, so a block
/// that did not end at a blank line was cut short by exactly such a line.
pub fn header_block_fault(raw: &[u8]) -> Option<&'static str> {
    let (headers, body_start) = split(raw);
    let ended_cleanly =
        body_start == raw.len() || raw[..body_start].ends_with(b"\r\n\r\n") || raw[..body_start].ends_with(b"\n\n");
    if !ended_cleanly {
        return Some("the message has a malformed header block");
    }
    if headers.iter().filter(|h| h.name.eq_ignore_ascii_case("From")).count() > 1 {
        return Some("a message may have only one From header");
    }
    None
}

/// Whether the header block holds a CR without its LF. Sending turns it into a line end, so the
/// next server would read other headers than the ones checked here.
pub fn has_lone_cr(raw: &[u8]) -> bool {
    let block = header_block(raw);
    memchr::memchr_iter(b'\r', block).any(|at| block.get(at + 1) != Some(&b'\n'))
}

pub fn first_value(raw: &[u8], name: &str) -> Option<String> {
    split(raw).0.iter().find(|h| h.name.eq_ignore_ascii_case(name)).map(RawHeader::value)
}

/// Every value of a header field, in order.
pub fn values(raw: &[u8], name: &str) -> Vec<String> {
    split(raw).0.iter().filter(|h| h.name.eq_ignore_ascii_case(name)).map(RawHeader::value).collect()
}

/// The header block (for text/rfc822-headers in bounces).
pub fn header_block(raw: &[u8]) -> &[u8] {
    let (_, body_start) = split(raw);
    &raw[..body_start]
}

/// `raw` without the headers `unwanted` picks.
fn without(raw: &[u8], unwanted: impl Fn(&RawHeader<'_>) -> bool) -> Vec<u8> {
    let (headers, _) = split(raw);
    let removed: Vec<&RawHeader<'_>> = headers.iter().filter(|header| unwanted(header)).collect();
    if removed.is_empty() {
        return raw.to_vec();
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut pos = 0;
    for header in removed {
        let start = header.raw.as_ptr() as usize - raw.as_ptr() as usize;
        out.extend_from_slice(&raw[pos..start]);
        pos = start + header.raw.len();
    }
    out.extend_from_slice(&raw[pos..]);
    out
}

/// Removes Authentication-Results headers that claim to come from `hostname`, so senders
/// cannot fake our own verdicts (RFC 8601, section 5).
pub fn strip_forged_auth_results(raw: &[u8], hostname: &str) -> Vec<u8> {
    without(raw, |h| h.name.eq_ignore_ascii_case("Authentication-Results") && claims_to_be(&h.value(), hostname))
}

/// Removes spam verdicts that came with the message, so a sender cannot vouch for itself with
/// `X-Spam-Status: No` and the only verdict left is the one this server adds.
pub fn strip_spam_verdicts(raw: &[u8]) -> Vec<u8> {
    without(raw, |h| h.name.eq_ignore_ascii_case("X-Spam-Score") || h.name.eq_ignore_ascii_case("X-Spam-Status"))
}

/// Removes virus verdicts that came with the message. Only done when our own scanner looked (or
/// tried to), so a sender cannot claim `X-Virus-Scanned: yes` for itself.
pub fn strip_virus_verdicts(raw: &[u8]) -> Vec<u8> {
    without(raw, |h| h.name.eq_ignore_ascii_case("X-Virus-Scanned"))
}

fn claims_to_be(value: &str, hostname: &str) -> bool {
    // The authserv-id may carry comments, quotes (RFC 8601 §2.2) or a trailing dot; a conformant
    // reader ignores those, so a forgery that hides behind them must still be recognised as ours
    // and stripped (security-audit-0.5.2 S-18). The assistant reads it with the same function, so
    // what survives the strip is never read as ours (security review 0.22 R3-L2).
    authserv_id(value).is_some_and(|authserv| authserv.eq_ignore_ascii_case(hostname))
}

/// The longest word of an `Authentication-Results` value that is kept; a longer one is skipped
/// and reading goes on behind it.
const MAX_AUTH_WORD: usize = 1024;
/// The most words of one `;` part; a part with more is left out as a whole.
const MAX_AUTH_PART_WORDS: usize = 32;

/// The authserv-id of an `Authentication-Results` value: the first word of its first part, read
/// as [`auth_results_parts`] reads it, without a trailing dot.
pub fn authserv_id(value: &str) -> Option<String> {
    let first = auth_results_parts(value).next()?;
    let id = first.into_iter().next()?;
    let id = id.trim_end_matches('.');
    (!id.is_empty()).then(|| id.to_owned())
}

/// An `Authentication-Results` value as its `;` parts, each as its words, read the way RFC 8601
/// reads it: words end only at ASCII space, tab, CR or LF, comments in parentheses (nested too)
/// are left out, and a quoted string is part of a word without its quotes, so a quoted envelope sender (`"a;dmarc=pass"@attacker.example`) can
/// neither end a part nor start a result of its own.
///
/// One pass, part by part, so a value of any length costs time in its length and memory in one
/// part, and every part is read (security review 0.22 R3-L1). What a limit cuts is never kept in
/// part: a word longer than [`MAX_AUTH_WORD`] is left out whole, and a part of more than
/// [`MAX_AUTH_PART_WORDS`] words comes out empty — a cut `header.d=victim.example` of
/// `victim.example.attacker.example` would otherwise read as the victim's (client review C4-1).
/// Callers hand in the whole value, never a cut one. The assistant reads our own results with it,
/// and the strip of forged ones its authserv-id ([`authserv_id`]).
///
/// Whether the value was well formed is known once every part was read
/// ([`AuthResultsParts::well_formed`]): a provider that echoes a sender's unescaped `(`, `)` or
/// `"` into a comment leaves it unbalanced, and what follows can not be told apart from its own
/// word (security review 0.22 R5 L-1).
pub fn auth_results_parts(value: &str) -> AuthResultsParts<'_> {
    AuthResultsParts { chars: value.chars(), done: false, malformed: false }
}

/// See [`auth_results_parts`].
pub struct AuthResultsParts<'a> {
    chars: std::str::Chars<'a>,
    done: bool,
    malformed: bool,
}

impl AuthResultsParts<'_> {
    /// Whether every comment and quoted string was closed and no `)` stood outside a comment.
    /// Final only after the last part was read; `false` before that.
    pub fn well_formed(&self) -> bool {
        self.done && !self.malformed
    }
}

impl Iterator for AuthResultsParts<'_> {
    type Item = Vec<String>;

    fn next(&mut self) -> Option<Vec<String>> {
        if self.done {
            return None;
        }
        let mut part: Vec<String> = Vec::new();
        let mut overflow = false;
        let mut word = String::new();
        let mut too_long = false;
        let mut quoted = false;
        let mut depth = 0usize;
        let end_word = |part: &mut Vec<String>, overflow: &mut bool, word: &mut String, too_long: &mut bool| {
            if !word.is_empty() && !*too_long {
                if part.len() < MAX_AUTH_PART_WORDS {
                    part.push(std::mem::take(word));
                } else {
                    *overflow = true;
                }
            }
            word.clear();
            *too_long = false;
        };
        let push = |word: &mut String, too_long: &mut bool, c: char| {
            if *too_long {
                return;
            }
            if word.len() + c.len_utf8() > MAX_AUTH_WORD {
                *too_long = true;
                word.clear();
            } else {
                word.push(c);
            }
        };
        loop {
            let Some(c) = self.chars.next() else {
                self.done = true;
                if quoted || depth > 0 {
                    self.malformed = true;
                }
                end_word(&mut part, &mut overflow, &mut word, &mut too_long);
                return Some(if overflow { Vec::new() } else { part });
            };
            if quoted {
                match c {
                    '\\' => {
                        if let Some(next) = self.chars.next() {
                            push(&mut word, &mut too_long, next);
                        }
                    }
                    '"' => quoted = false,
                    c => push(&mut word, &mut too_long, c),
                }
            } else if depth > 0 {
                match c {
                    '\\' => {
                        self.chars.next();
                    }
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
            } else {
                match c {
                    '"' => quoted = true,
                    ')' => {
                        self.malformed = true;
                        end_word(&mut part, &mut overflow, &mut word, &mut too_long);
                    }
                    '(' => {
                        end_word(&mut part, &mut overflow, &mut word, &mut too_long);
                        depth = 1;
                    }
                    ';' => {
                        end_word(&mut part, &mut overflow, &mut word, &mut too_long);
                        return Some(if overflow { Vec::new() } else { part });
                    }
                    // Only the whitespace of RFC 8601's CFWS: a DKIM `d=` may carry a no-break or
                    // other Unicode space (mail-auth leaves them in), and `victim.example<U+00A0>x`
                    // must stay one word, never read as `victim.example` (security review 0.22 R4 I-2).
                    ' ' | '\t' | '\r' | '\n' => end_word(&mut part, &mut overflow, &mut word, &mut too_long),
                    c => push(&mut word, &mut too_long, c),
                }
            }
        }
    }
}

/// A Unicode bidi control: an embedding, override or isolate (U+202A–U+202E, U+2066–U+2069) or
/// a direction mark (U+200E, U+200F, U+061C).
pub fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// `text` without bidi controls, so mail text in a detail or quote can not reorder what stands
/// around it on screen (security review 0.22 webmail WF-2).
pub fn without_bidi(text: &str) -> String {
    text.chars().filter(|c| !is_bidi_control(*c)).collect()
}

/// Turns every CR or LF on its own into CRLF, the only line ending RFC 5322 allows.
pub fn crlf_only(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 50);
    let mut bytes = raw.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\r' | b'\n' => {
                if byte == b'\r' {
                    bytes.next_if_eq(&b'\n');
                }
                out.extend_from_slice(b"\r\n");
            }
            _ => out.push(byte),
        }
    }
    out
}

/// Removes `X-UwUMail-Label:` headers, so a sender can't fake a label a Sieve script tests
/// (docs/sieve.md, "Labels").
pub fn strip_label_headers(raw: &[u8]) -> Vec<u8> {
    without(raw, |h| h.name.eq_ignore_ascii_case(crate::labels::LABEL_HEADER))
}

/// Removes `Face:` headers. The server writes the one mail from its people carries, so a masked or
/// shared address can never pass on a picture a mail app added (docs/profile-pictures.md).
pub fn strip_faces(raw: &[u8]) -> Vec<u8> {
    without(raw, |h| h.name.eq_ignore_ascii_case("Face"))
}

/// Removes `Verification-Info:` headers (security-audit-0.26.0 VC-01). The DKIM signature covers
/// that header, so a receiver would take a code in it as vouched for by the domain; whoever may
/// send from a hosted domain could then plant autofill codes for any origin under it. Nobody here
/// may add one: there is no allowlist, see docs/verification-codes.md.
pub fn strip_verification_info(raw: &[u8]) -> Vec<u8> {
    without(raw, |h| h.name.eq_ignore_ascii_case("Verification-Info"))
}

/// Converts bare LF line endings to CRLF.
pub fn normalize_line_endings(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 50);
    let mut previous = 0u8;
    for &byte in raw {
        if byte == b'\n' && previous != b'\r' {
            out.push(b'\r');
        }
        out.push(byte);
        previous = byte;
    }
    out
}

/// The `Message-ID` of a message, without the angle brackets: only the header section is read,
/// folded lines included.
pub fn message_id(raw: &[u8]) -> Option<String> {
    let end = memchr::memmem::find(raw, b"\r\n\r\n").unwrap_or(raw.len().min(256 * 1024));
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n").peekable();
    while let Some(line) = lines.next() {
        let Some((name, value)) = line.split_once(':') else { continue };
        if !name.trim().eq_ignore_ascii_case("message-id") {
            continue;
        }
        let mut value = value.to_owned();
        while let Some(next) = lines.peek().filter(|next| next.starts_with([' ', '\t'])) {
            value.push_str(next);
            lines.next();
        }
        let id = value.trim().trim_start_matches('<').trim_end_matches('>').trim().to_owned();
        return (!id.is_empty() && id.len() <= 998).then_some(id);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGE: &[u8] = b"Received: from a\r\n by b\r\nAuthentication-Results: mx.example.org; dkim=pass\r\nAuthentication-Results: other.example; spf=pass\r\nSubject: Hi\r\n\r\nbody\r\n";

    #[test]
    fn splits_folded_headers() {
        let (headers, body) = split(MESSAGE);
        assert_eq!(headers.len(), 4);
        assert_eq!(headers[0].value(), "from a by b");
        assert_eq!(&MESSAGE[body..], b"body\r\n");
        assert_eq!(count(MESSAGE, "authentication-results"), 2);
        assert_eq!(first_value(MESSAGE, "subject").as_deref(), Some("Hi"));
    }

    #[test]
    fn strips_verification_info() {
        let raw = b"Subject: Hi\r\nverification-info: kind=otp; origin=a.test;\r\n code=1234\r\nFace: x\r\n\r\nVerification-Info: body\r\n";
        let stripped = String::from_utf8(strip_verification_info(raw)).unwrap();
        assert_eq!(stripped, "Subject: Hi\r\nFace: x\r\n\r\nVerification-Info: body\r\n");
    }

    #[test]
    fn strips_spam_verdicts_the_sender_brought_along() {
        let raw = b"X-Spam-Status: No, score=-10\r\nSubject: Hi\r\nx-spam-score: -10.0\r\nX-Rspamd-Score: 1.2\r\n\r\nX-Spam-Status: body\r\n";
        let stripped = String::from_utf8(strip_spam_verdicts(raw)).unwrap();
        assert_eq!(stripped, "Subject: Hi\r\nX-Rspamd-Score: 1.2\r\n\r\nX-Spam-Status: body\r\n");
    }

    #[test]
    fn strips_virus_verdicts_the_sender_brought_along() {
        let raw = b"x-virus-scanned: yes (trust me)\r\nSubject: Hi\r\nX-Virus-Scanned: also me\r\n\r\nbody\r\n";
        let stripped = String::from_utf8(strip_virus_verdicts(raw)).unwrap();
        assert_eq!(stripped, "Subject: Hi\r\n\r\nbody\r\n");
    }

    #[test]
    fn strips_only_our_auth_results() {
        let stripped = strip_forged_auth_results(MESSAGE, "MX.example.org");
        let text = String::from_utf8(stripped).unwrap();
        assert!(!text.contains("dkim=pass"));
        assert!(text.contains("other.example; spf=pass"));
        assert!(text.starts_with("Received: from a\r\n by b\r\n"));
    }

    #[test]
    fn strips_our_results_behind_quotes_a_comment_or_a_trailing_dot() {
        // A conformant reader ignores a quoted authserv-id, a leading comment or a trailing dot, so
        // a forgery hiding behind them is still ours to strip (security-audit-0.5.2 S-18).
        for id in ["\"mx.example.org\"", "(by our filter) mx.example.org", "mx.example.org."] {
            let message =
                format!("Authentication-Results: {id}; dkim=pass header.d=evil.example\r\nSubject: Hi\r\n\r\nbody\r\n");
            let stripped = String::from_utf8(strip_forged_auth_results(message.as_bytes(), "mx.example.org")).unwrap();
            assert!(!stripped.contains("dkim=pass"), "forgery behind {id} is removed: {stripped}");
        }
    }

    /// Security review 0.22 R3-L2: what the strip keeps is never read as ours, because both read the
    /// authserv-id with one function.
    #[test]
    fn the_strip_reads_the_authserv_id_as_the_assistant_does() {
        for id in [
            "mx.example.org(x)",
            "((nested) comment) mx.example.org",
            "mx.\"example\".org",
            "\"mx.example.org\" 1",
            "(a)\tmx.example.org.",
        ] {
            let value = format!("{id}; dmarc=pass");
            assert_eq!(authserv_id(&value).as_deref().map(str::to_ascii_lowercase).as_deref(), Some("mx.example.org"));
            let message = format!("Authentication-Results: {value}\r\nSubject: Hi\r\n\r\nbody\r\n");
            let stripped = String::from_utf8(strip_forged_auth_results(message.as_bytes(), "mx.example.org")).unwrap();
            assert!(!stripped.contains("dmarc=pass"), "forgery behind {id} is removed: {stripped}");
        }
        assert_eq!(authserv_id("; dmarc=pass"), None);
        assert_eq!(authserv_id("(unterminated mx.example.org; dmarc=pass"), None);
    }

    /// Security review 0.22 R3-L1: many parts or a very long word before SPF and DMARC hide neither.
    /// Security review 0.22 R5 L-1: whether every comment and quote was closed.
    #[test]
    fn well_formed_is_known_after_the_last_part() {
        let read = |value: &str| {
            let mut parts = auth_results_parts(value);
            assert!(!parts.well_formed(), "not known before the end");
            parts.by_ref().for_each(drop);
            parts.well_formed()
        };
        assert!(read("mx.example.org; spf=pass (ok (nested) \\) \"q;\") smtp.mailfrom=\"a;b\"@a.example; dmarc=pass"));
        assert!(read(""));
        assert!(!read("mx.example.org; spf=pass (open"));
        assert!(!read("mx.example.org; spf=pass (a (b) c"));
        assert!(!read("mx.example.org; spf=pass smtp.mailfrom=\"open"));
        assert!(!read("mx.example.org; spf=pass (of \"a)b\"@x.example) x; dmarc=fail"));
    }

    /// Security review 0.22 R4 I-2: only ASCII whitespace ends a word.
    #[test]
    fn unicode_spaces_do_not_split_a_word() {
        for space in ['\u{a0}', '\u{2002}', '\u{3000}'] {
            let value = format!("mx.example.org; dkim=pass header.d=victim.example{space}x.attacker.example");
            let parts: Vec<Vec<String>> = auth_results_parts(&value).collect();
            assert_eq!(parts[1], ["dkim=pass".to_owned(), format!("header.d=victim.example{space}x.attacker.example")]);
        }
        let parts: Vec<Vec<String>> =
            auth_results_parts("mx.example.org;\tspf=pass\r\n smtp.mailfrom=a.example").collect();
        assert_eq!(parts[1], ["spf=pass", "smtp.mailfrom=a.example"]);
        assert_eq!(authserv_id("mx.example.org\u{a0}x;spf=pass").as_deref(), Some("mx.example.org\u{a0}x"));
    }

    #[test]
    fn every_part_is_read_however_long_the_value() {
        let mut value = String::from("mx.example.org");
        for _ in 0..70 {
            value.push_str(";\r\n\tdkim=permerror (bad signature) header.d=junk.example");
        }
        value.push_str(&format!("; dkim=pass header.i=\"{}@long.example\"", "x".repeat(5000)));
        value.push_str(&format!("; spf=fail smtp.mailfrom=a@b.example {}", "w ".repeat(100)));
        value.push_str("; dmarc=fail header.from=bank.example");
        let parts: Vec<Vec<String>> = auth_results_parts(&value).collect();
        assert_eq!(parts.len(), 74);
        assert_eq!(parts[71], ["dkim=pass"], "the over-long word is left out whole, the result kept");
        assert!(parts[72].is_empty(), "a part over the word limit is left out whole: {:?}", parts[72]);
        assert_eq!(parts[73][0], "dmarc=fail");
        // Client review C4-1: a word a limit would cut is never kept cut, so a signer
        // `victim.example.<padding>` never reads as `victim.example`.
        let padded = format!("mx.example.org; dkim=pass header.d=victim.example.{}.example", "a".repeat(2000));
        let parts: Vec<Vec<String>> = auth_results_parts(&padded).collect();
        assert_eq!(parts[1], ["dkim=pass"], "{parts:?}");
        assert!(!parts.iter().flatten().any(|word| word.contains("victim")));
        // Linear: a large value costs its length.
        let huge = format!("mx.example.org; {}dmarc=fail", "dkim=none; ".repeat(100_000));
        let started = std::time::Instant::now();
        assert_eq!(auth_results_parts(&huge).last().unwrap(), ["dmarc=fail"]);
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    }

    #[test]
    fn strips_our_results_even_with_a_version_number() {
        // RFC 8601 allows "authserv-id version"; a forged header must not slip through by adding one.
        let message = b"Authentication-Results: mx.example.org 1; dkim=pass header.d=evil.example\r\n\
Authentication-Results: mx.example.org; spf=pass\r\nSubject: Hi\r\n\r\nbody\r\n";
        let stripped = String::from_utf8(strip_forged_auth_results(message, "mx.example.org")).unwrap();
        assert!(!stripped.contains("dkim=pass"), "the versioned forgery is removed: {stripped}");
        assert!(!stripped.contains("spf=pass"), "the plain forgery is removed too");
        assert!(stripped.starts_with("Subject: Hi\r\n"));
        // A genuinely different authserv-id is kept.
        assert!(claims_to_be("mx.example.org 1; dkim=pass", "mx.example.org"));
        assert!(!claims_to_be("other.example; dkim=pass", "mx.example.org"));
    }

    #[test]
    fn normalizes_line_endings() {
        assert_eq!(normalize_line_endings(b"a\nb\r\nc\n"), b"a\r\nb\r\nc\r\n");
        assert_eq!(crlf_only(b"a\nb\r\nc\rd\r"), b"a\r\nb\r\nc\r\nd\r\n");
        assert!(has_lone_cr(b"X: a\rFrom: b\r\n\r\nText"));
        assert!(!has_lone_cr(b"X: a\r\nFrom: b\r\n\r\nText\rmore"), "the body does not matter");
    }
}
