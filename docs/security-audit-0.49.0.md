# Security audit — sign-in links to another domain, 0.49.0

A security pass over the "magic link" change: a guessed sign-in link may lead outside the
registrable From domain when the From domain's own DKIM signature vouches for the mail
(`auth.dkim_aligned`); such a link is `foreign` and its `origin` is the link's registrable domain.
Scope when it was taken:

- Server, branch `magic-links`, `git diff v0.48.0...HEAD -- crates docs`:
  `crates/uwumail-store/src/verification.rs` (`https_host`, `https_below`, `redirects`,
  `guess_link`, `find`, `DETECTOR_VERSION` 3), `crates/uwumail-store/src/verification_codes.rs`
  (`from_row` derives `foreign` from `author_domain`), the re-scan it triggers
  (`crates/uwumail-assist/src/rescan.rs`, unchanged) and the cleanup that acts on the rows
  (`clean_up_account`, unchanged);
- Webmail, branch `magic-links`, `git diff origin/main...HEAD -- src`: `openableUrl` in
  `features/codes/codes.ts`, `VerificationCodeBar.tsx`, `backend/jmap/verification.ts`;
- Client, uncommitted changes in `wt/magic-links`: `crates/uwumail-core/src/jmap_verification.rs`,
  `apps/desktop/src/features/verification/VerificationCodeBar.tsx`.

Also in 0.49.0, merged before it: PR #111, the fixes for PP-1 to PP-5 of
docs/security-audit-0.47.0.md; their review and status are recorded there.

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review only;
nothing was built or run. DKIM behaviour was read in `mail-auth` 0.13.2 (`src/dkim/canonicalize.rs`).

The product decision itself (show a link to another domain when the From domain's DKIM passes) is
taken as given. The findings are about where `dkim_aligned` of the From domain does not mean what
the decision assumes, and about the details of the implementation.

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| High | 1 (ML-1) | 1 (in part) | 1 (in part: shared domains off the freemail list) |
| Medium | 1 (ML-2) | 1 | 0 |
| Low | 6 (ML-3 … ML-8) | 4 (ML-3 at delivery, ML-5, ML-6, ML-7 in part) | 2 (ML-4; ML-8 accepted) |
| Informational | 1 (ML-9) | 1 | 0 |

Checked and fine:

- **Parsing differences.** `https_host` is stricter than WHATWG `URL` and `url::Url` in every case
  looked at: backslash and `@` anywhere in the authority, control characters, space, `"`, `<`, `>`
  (also after entity decoding of `href`), non-ASCII hosts (no IDN at all, so the shown host is
  always the ASCII name the browser uses), percent-encoding in the host, empty port, trailing dot,
  IPv6 literals. Port and fragment do not change the host on either side. Both clients check the
  URL again against `origin` (`safeUrl`, `link()`), and their button shows the parsed `hostname`
  (punycode for IDN). The one gap is ML-5.
- **Panics.** `https_host` slices with `get(..8)`, `split`, `rsplit_once`; `redirects` lowercases
  and splits; nothing indexes by byte offset. `MAX_URL` is checked in `https_host` before any
  per-link work beyond lower-casing. No new panic path.
- **Several From addresses.** `from_fault` refuses multi-address From before the verdict
  (security-audit-0.48.0), so `from_domain` and the domain the reader sees agree.
- **Re-scan.** `rescan.rs` runs the same `detect` with the same `Authenticity` rules as delivery
  (strict own-domain signer with a DMARC record, AF-1), only for mail of the last 24 hours that is
  not in Junk or Trash and has no row yet, outside the hourly share. `foreign` comes out of
  `detect` the same way; the read-back issue in ML-6 applies to its rows like to any other.
- **Local submission.** `submission.rs` sets `dkim_aligned` only when the account is the sole sender
  on the registrable domain, so a user on a shared domain cannot plant a foreign link for a
  neighbour.

## Threat model

1. **A person with an ordinary mailbox** at a provider that signs its users' mail with the
   provider's domain (free mail, a company or school domain, a shared domain of a sending service).
2. **A user of a platform** whose notification mails carry text or HTML that user wrote (calendar
   invitations, document and form notifications, invoices with notes, shop and booking messages).
3. **Anyone who holds one DKIM-signed mail** of a domain and re-sends it, with headers the signature
   does not cover removed or added.

## Findings

### ML-1 — The From domain's signature vouches for the mailbox owner, not the domain owner *(High, fixed (partly))*

| Field | Content |
| --- | --- |
| ID | ML-1 |
| Severity | High |
| Component | `crates/uwumail-store/src/verification.rs` `find` / `guess_link` (`foreign` gated only on `auth.dkim_aligned`) |
| Attacker & preconditions | Threat 1. An account at any mailbox provider that DKIM-signs with its own domain (all large free-mail providers do). |
| Cause | The design assumes that a DKIM pass for the From domain means the *service* behind that domain chose the link. For a domain that hands out mailboxes to the public it only means "some user of this provider wrote it". Before this change the same gate was harmless for links: the link had to lie under the From domain, which such a user cannot host. Now the link may go anywhere. |
| Impact | A plain HTML mail from a free-mail account with one "Sign in"/"Bestätigen" button and a sentence like "If you didn't request this" is recorded as a sign-in link with `autofill: true`, `foreign: true`, `origin` = the attacker's domain. Both clients show "Open link – <attacker host>" in the code bar and the reader hint, push and notifications announce it as a sign-in link from the sender's display name, and the cleanup later moves the mail to Trash (ML-8). The warning text helps, but the product presents the phishing link as a recognised sign-in link — exactly the trust signal the feature is meant to reserve for real services. |
| Recommended fix | Take a foreign link only when the From domain is not a public mailbox domain: reuse `uwumail_labels::FREEMAIL` (move the list into `uwumail-store` or pass a flag in `Authenticity`), and treat the server's own hosted domains the same unless `sole_sender_on` holds. Better still, require a second, independent tie between sender and target: a passing DKIM signature whose `d=` is the link's registrable domain, or the link's registrable domain equal to the envelope sender's, `Sender`'s or the `Message-ID`'s domain (the console mail in the test would pass with any of these if the service signs as itself). Tests: a free-mail From with a foreign button gives no link; the console mail still gives one. |
| Status | fixed in part: no foreign link from a freemail domain (`uwumail_labels::FREEMAIL`), and none with a `Reply-To`/`Sender` of another domain or an invitation (`may_send_elsewhere`). Open: a shared domain that is not on the list; an independent binding (the link's domain signed too) would refuse the motivating case, where only the mail domain signs. |

### ML-2 — Platform notifications and re-sent mail get around `is_list_mail` *(Medium, fixed)*

| Field | Content |
| --- | --- |
| ID | ML-2 |
| Severity | Medium |
| Component | `verification.rs` `is_list_mail` as the only guard against user-written content in signed mail (F1 of the 0.26.2 review) |
| Attacker & preconditions | Threat 2 or 3. A platform that puts user-written HTML links into its own signed mail without `List-Id`, `In-Reply-To`, `References` or `Precedence: list`; or a signed notification whose signature does not list (or over-sign) those headers in `h=`. |
| Cause | `is_list_mail` was enough while the link had to stay on the platform's own domain: a planted button could only point at the platform. With foreign links the platform's signature carries a link to any domain. Many notifications are not list-marked (calendar invitations with an HTML description, form, document-sharing and invoice notifications with a personal note). And the headers `is_list_mail` looks at are only meaningful when the signature covers them: an attacker who receives such a notification himself can remove `List-Id`/`References` before re-sending it to the victim, and the signature still passes if those headers were not in `h=`. |
| Impact | A user of a large platform gets a foreign sign-in link with `autofill: true` under the platform's well-known domain into another person's code bar. Needs a platform whose notifications carry linkable user HTML next to a sentence that matches `LINK_SIGNS`, which the attacker also writes. |
| Recommended fix | For foreign links only: refuse mail with a `text/calendar` part; refuse mail whose `Reply-To` (or `Sender`) has another registrable domain than From (platforms set it to the user who wrote the content); and take `is_list_mail` headers from the raw message even when duplicated or folded. The independent tie of ML-1 (link domain signed or used as envelope domain) closes most of this as well. Test: a signed notification without `List-Id` but with a foreign `Reply-To` gives no link. |
| Status | fixed: `may_send_elsewhere` refuses foreign links with a `Reply-To` or `Sender` of another registrable domain and with a `text/calendar` part. |

### ML-3 — A DKIM signature with `l=` counts as covering the whole mail *(Low, fixed (delivery))*

| Field | Content |
| --- | --- |
| ID | ML-3 |
| Severity | Low |
| Component | `crates/uwumail-smtp/src/checks.rs` `dkim_aligned`; `mail-auth` 0.13.2 honours `l=` (`canonicalize.rs`, body hashed only up to the limit) |
| Attacker & preconditions | Threat 3. A domain that signs with a body length tag, and one signed mail of it; headers that decide the MIME structure not over-signed. |
| Cause | `dkim_aligned` asks only whether a signature passes, not how much of the body it covers. Content after `l` bytes is unsigned; with a second, unsigned structural header the reader's parser can be led to a part the signer never wrote. |
| Impact | A foreign sign-in link inside unsigned content, vouched for by the domain's signature. Rare (`l=` is uncommon today), but the effect is the same as ML-1 for that domain. Codes were exposed the same way before; foreign links widen what such a mail can point at. |
| Recommended fix | In `dkim_aligned`, ignore signatures that carry `l=` (or whose `l` is shorter than the canonical body). The re-scan cannot see `l=` in `Authentication-Results`; write a property into our own results (`header.l=…` or a local `policy.dkim-partial`) or skip foreign links in the re-scan. |
| Status | fixed at delivery: `dkim_aligned` in `checks.rs` ignores signatures with `l=`. Open for the one-off re-scan, which only sees our `Authentication-Results`. |

### ML-4 — Redirects in the path and most click trackers pass `redirects` *(Low, open)*

| Field | Content |
| --- | --- |
| ID | ML-4 |
| Severity | Low |
| Component | `verification.rs` `redirects` |
| Cause | The address signs (`=http`, `=//`, `%3a%2f%2f`, `%2f%2f`) are only looked for in the query. Trackers that carry the target in the path (encoded scheme or `/https:` segments) and those with other paths (several large sending services use short opaque paths on their own tracking domain) are not caught. The path list is also matched against the whole URL (`lower.contains`), so `/click?` anywhere counts, which is harmless but not what the comment says. |
| Impact | The tracker becomes the `origin`. The button and the foreign warning then name the tracker's host, not where the reader lands, so the one thing the decision relies on — the user sees the real target — is wrong for such mail. The sender still had to sign the mail, so this is about the displayed host, not about who can plant a link. |
| Recommended fix | Run the address signs over path and query (`lower` after the scheme), add path segments that start with an encoded or plain scheme, and keep a short list of tracking hosts' registrable domains that are never an `origin`. One test per tracker shape. |
| Status | open: the button names the tracker's host, which belongs to the signing sender. |

### ML-5 — Foreign links to IP addresses and non-public names are recorded *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | ML-5 |
| Severity | Low |
| Component | `verification.rs` `is_host` / `registrable_domain` in the foreign branch of `guess_link` |
| Cause | `is_host` accepts all-digit labels, so a dotted IPv4 address or a WHATWG numeric host (a last label of digits, hex labels) passes; `psl::domain_str` falls back to its wildcard rule for unknown suffixes and returns a "registrable domain" for IP addresses and for names under `local`, `lan`, `internal`, `home.arpa` and the like. Before this change the From domain bounded the link; now nothing does. |
| Impact | Both clients drop origins with a numeric last label (`validOrigin`, `origin()`), so no button for IP literals — but the row is stored with `autofill: true`, is pushed, uses up the hourly share and drives the cleanup. Names under non-public suffixes pass the clients and lead to devices on the reader's network. |
| Recommended fix | In the foreign branch take the host only when `psl::suffix(host)` is a known suffix and the last label is not all digits (the clients' rule); keep `is_host` as is for the From-bounded case. |
| Status | fixed: `public_host` refuses IP addresses and local suffixes (`.local`, `.lan`, `.internal`, …) for foreign links. |

### ML-6 — `foreign` read back from `author_domain` misflags signed header links *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | ML-6 |
| Severity | Low |
| Component | `crates/uwumail-store/src/verification_codes.rs` `from_row` |
| Cause | `foreign` is not stored; it is derived as `kind == "link" && author_domain != origin`. `author_domain` is the registrable From domain, but a signed `Verification-Info` may name a subdomain as `origin` (`from_header` only checks `registrable_domain(origin) == from_domain`). Such header links, also existing rows from before the update, now read back as `foreign`. |
| Impact | The most trusted kind of link (signed header) shows the "target differs from the sender" warning. No link gets through that should not; it trains readers to ignore the warning. |
| Recommended fix | Compare registrable domains and only for guesses: `kind == "link" && source == "heuristic" && registrable_domain(&origin) != Some(author)`; or add a `foreign` column (default 0) and write what `detect` found. Test with a header link on `login.shop.example` from `shop.example`. |
| Status | fixed: `from_row` compares registrable domains and only for guesses. |

### ML-7 — The foreign warning is not always in sight *(Low, fixed (partly))*

| Field | Content |
| --- | --- |
| ID | ML-7 |
| Severity | Low |
| Component | Webmail `VerificationCodeBar.tsx` (`CodeChip`, `OpenLinkButton`); Client `VerificationCodeBar.tsx` (`CodeChip`); Client `crates/uwumail-core/src/notify.rs` `code_notification` |
| Cause | In the code bar chips the warning is only a `Tooltip` around the button, which touch screens never show; the chip itself looks like any DKIM-backed link. Notifications (`notify::Verification`) do not carry `foreign`: the title names the sender's display name (chosen by the sender) and the body the link's domain, with no hint that the two differ. The button text holds the full host, up to 253 characters, with nothing that keeps the registrable part visible if the row runs out of room. |
| Impact | The reader may follow a foreign link without seeing the warning the decision relies on; the notification reads like "sign-in link from <name> for <domain>". |
| Recommended fix | Mark foreign chips visibly (warning tone or icon plus text, as for unverified guesses) and keep the tooltip as extra. Pass `foreign` into `notify::Verification` and word the body as "link to <domain>, not the sender's". Show the registrable domain (`origin`) in the button, or truncate the host from the left so its end stays visible. |
| Status | fixed in part: webmail and app show a visible "Other domain" tag next to the button and keep the end of a long host. Open: the desktop notification does not name the target. |

### ML-8 — The cleanup now trashes mail whose link leads elsewhere *(Low, accepted)*

| Field | Content |
| --- | --- |
| ID | ML-8 |
| Severity | Low |
| Component | `verification_codes.rs` `clean_up_account` (moves `autofill = 1` rows to Trash after expiry plus delay) |
| Cause | Every foreign link row has `autofill = 1`, so the cleanup treats it like a signed code. The set of mails that qualify grew: any signed HTML mail with one button such as "Confirm …"/"Bestätigen …" (up to six words) to any domain and a sentence like "wasn't you" or "link expires", without list headers. Validity falls back to 15 minutes when the text names none. |
| Impact | Confirmations people keep (appointments, bookings, document or account confirmations handled on a partner domain) go to Trash after the delay (24 hours by default) and are lost when Trash is emptied. Together with ML-1 a phishing mail also tidies itself away, which makes it harder to report. No mail is deleted directly. |
| Recommended fix | Leave foreign rows out of the cleanup (needs the column from ML-6), or clean up links only for `purpose` login, signup, confirm-email and reset-password. Test: a foreign `confirm-action` link stays in the Inbox. |
| Status | accepted: putting sign-in link mails into the cleanup was asked for; they move to Trash, nothing is deleted outright. |

### ML-9 — `autofill: true` now also means "origin chosen by the text" *(Informational, fixed)*

| Field | Content |
| --- | --- |
| ID | ML-9 |
| Severity | Informational |
| Component | JMAP `verification` property (`docs/jmap-verification.md`), every consumer of `autofill` |
| Cause | Until now `autofill: true` implied that `origin` lies under the DKIM-signed From domain. For foreign links `origin` comes from the mail's text. Webmail and the desktop client were changed; other readers of the property (the iOS notification extension, the push relay payload, the browser extension or app autofill if they ever read links) were not checked in this pass. |
| Impact | A consumer that binds an autofill or open action to `origin` on the strength of `autofill` alone would act on a domain the sender never proved. |
| Recommended fix | Document in `jmap-verification.md` that `autofill` on a link with `foreign: true` does not bind the origin to the sender, and make every consumer check `foreign` before acting on its own. Consider `autofill: false` for foreign links and a separate flag for "the open button may show". |
| Status | documented in `docs/jmap-verification.md` (`foreign`). |

## Fixes

Applied in the same branch before the release; see each finding's status. Tests: foreign link from a
freemail From, with a foreign `Reply-To`, to an IP address and to `.local` (none found); a declared
link below the sender's domain reads back as not foreign; the visible tag in webmail and app.
