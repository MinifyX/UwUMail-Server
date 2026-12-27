# Security audit — the slimmed-down server, 0.63.0

A security pass over the server after PRM, Space and receipts were taken out, and over the parts
that stay: mail parsing, SMTP, IMAP, JMAP, calendar import, logins, MCP, filing in document archives
and the honeypot's new mail view. It is named after the release that ships it;
`security-audit-0.60.0.md` is the PRM 2 pass.
Scope when it was taken:

- `git diff origin/main...feat/entschlacken -- . ':!Cargo.lock'` in the server (main at 0.62.0),
  including migrations `0123` to `0126`;
- on top of the diff, existing code that reads what strangers send: `crates/uwumail-labels`
  (`mail.rs`), `crates/uwumail-smtp` (inbound, submission, outbound, `client.rs`, `spam/`),
  `crates/uwumail-imap` (IMAP and ManageSieve), `crates/uwumail-jmap` (`safe_html.rs`, `jscal.rs`),
  `crates/uwumail-store/src/dav_import.rs`, `crates/uwumail-dav/src/client`;
- logins from outside (`crates/uwumail-web/src/external*`), `crates/uwumail-mcp`,
  `crates/uwudocs-link`;
- what the honeypot keeps of mail an attacker tries to send
  (`crates/uwumail-store/src/honeypot`, `crates/uwumail-server/src/honeypot.rs`,
  `crates/uwumail-web/src/routes/honeypot.rs`).

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review, plus the
fixes' tests and the full CI commands. Findings that are only about reliability (backups, parcels,
updates, the portal) are in the changelog, not here.

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| Critical | 1 (P-1) | 1 (before 0.63.0) | 0 |
| High | 2 (P-2, P-3) | 2 (before 0.63.0) | 0 |
| Medium | 12 (P-4 – P-8, S-1 – S-5, D-1, H-1) | 12 (before 0.63.0) | 0 |
| Low | 17 (A-1 – A-6, S-6 – S-10, P-9, P-10, H-2 – H-5) | 17 (before 0.63.0) | 0 |
| Informational | 4 (H-6 – H-9) | 3 | 1 (H-9, a comment) |

**P-1 is in released versions too.** Update servers that take mail from the internet soon.

Not covered: not every portal, JMAP and MCP handler was read to the end, nothing was tried against a
production server, and no fuzzing was run.

Known and accepted: `sieve-rs` is on a version its author withdrew, with no other release to move to
(reason in `Cargo.toml`); the `zip` exception is explained in `.cargo/audit.toml`. The switch for
filing to addresses in the local network (`filing.allow_private`, off by default) covers Paperless-ngx
and Papra; a UwUDocs link reaches the local network without it, as before.

## Findings: parsers

### P-1 (critical, fixed) — A cut message was parsed without nesting limits

- **Where:** `crates/uwumail-labels/src/mail.rs` `Mail::parse`, called on the first 4 MB of a message
  by the label rules and the assistant.
- **Cause:** the MIME limits were checked on the whole message only. The cut start can have another
  structure than the whole, so its nesting was never bounded, and the parser recurses. The stack runs
  out and the whole server process ends.
- **Fix:** `mime_limits::label_mail` checks the limits on exactly the bytes that are parsed; a cut start
  beyond them reads as an empty mail.

### P-2 (high, fixed) — Quadratic time on a very long link

- **Where:** `crates/uwumail-labels/src/mail.rs` `decode_entities`, called by `links_in`.
- **Cause:** for every `&` the next `;` was searched through the rest of the link before its distance
  was checked.
- **Fix:** the search looks only as far as an entity can be long.

### P-3 (high, fixed) — Time zones multiplied the size of an imported calendar

- **Where:** `crates/uwumail-store/src/dav_import.rs` `split_ics`.
- **Cause:** each entry gets a copy of every time zone it names; single entries and their number were
  limited, the total was not, so memory could grow to many gigabytes.
- **Fix:** the size of one time zone and the total of all copies are limited.

### P-4 (medium, fixed) — Quadratic steps while splitting a calendar

- **Where:** `dav_import.rs` `Block::tzids` and the grouping by UID in `split_ics`.
- **Cause:** the rest of a line was converted again for every parameter, and every changed instance
  was compared with all earlier ones.
- **Fix:** both read their input once.

### P-5 (medium, fixed) — Calendars were split on the async runtime

- **Where:** the callers of `split_ics` in `crates/uwumail-dav` and `crates/uwumail-web`.
- **Cause:** up to 16 MB of text was worked on directly in async functions and held up other
  connections.
- **Fix:** it runs on the blocking pool.

### P-6 (medium, fixed) — Changed instances copied the whole series

- **Where:** `crates/uwumail-jmap/src/jscal.rs` `materialize_overrides`.
- **Cause:** up to 1,000 changed instances each became a full copy, description included, without a
  limit on the total.
- **Fix:** the total of the copies is limited.

### P-7 (medium, fixed) — Looking for remote content took quadratic time

- **Where:** `crates/uwumail-jmap/src/safe_html.rs` `has_remote_content`.
- **Cause:** the end of every inline `url(` value was searched through the rest of the text.
- **Fix:** the first characters of a value decide; its end is not searched.

### P-8 (medium, fixed) — HTML was cleaned without a limit on its cost

- **Where:** `safe_html.rs` `sanitize`.
- **Cause:** the work grows faster than the input for deeply nested elements.
- **Fix:** cleaning has a limit on time and on the number of tags; beyond it the reader shows the plain
  text.

### P-9 (low, fixed) — The invoice check read whole mails on the runtime

- **Where:** `crates/uwumail-store/src/shipments.rs` `reads_as_invoice`.
- **Cause:** it parsed the full message directly in an async function.
- **Fix:** it reads the start only, on the blocking pool.

### P-10 (low, fixed) — A duration in a calendar could overflow

- **Where:** `dav_import.rs` `duration_secs`.
- **Cause:** numbers from the file were multiplied without a check.
- **Fix:** checked arithmetic; a value that doesn't fit is ignored.

## Findings: SMTP, IMAP and filters

### S-1 (medium, fixed) — Outgoing sessions had no overall deadline

- **Where:** `crates/uwumail-smtp/src/client.rs` `read_reply_with`.
- **Cause:** the time limit started again with every read, so a slow server could hold a delivery
  slot for as long as it liked.
- **Fix:** a reply has one deadline.

### S-2 (medium, fixed) — IMAP and ManageSieve wrote without a time limit

- **Where:** `crates/uwumail-imap/src/session.rs` and `managesieve.rs`.
- **Cause:** only reading had a limit. A client that doesn't take its answers kept its slot, even
  without a login.
- **Fix:** writing has a limit too.

### S-3 (medium, fixed) — Unlimited patterns in one LIST command

- **Where:** `crates/uwumail-imap/src/parser.rs` and `session.rs` `list`.
- **Cause:** only the size of the command bounded how many patterns were compared with every folder.
- **Fix:** the number of patterns is limited.

### S-4 (medium, fixed) — The spam check read only the plain text

- **Where:** `crates/uwumail-smtp/src/spam/content.rs` `visible_text`.
- **Cause:** with a harmless plain-text version, the HTML version people actually see went unread by
  the phishing and content rules.
- **Fix:** both versions are read. The trained word filter still learns from the text version, because
  a change would shift what it has already learned.

### S-5 (medium, fixed) — A disabled masked address could divert a mail

- **Where:** `crates/uwumail-smtp/src/inbound.rs`, delivery per account.
- **Cause:** recipients were merged per person in the order given; if the disabled address came
  first, the mail for the real address went to the Trash with it.
- **Fix:** an address that is live wins.

### S-6 (low, fixed) — `Resent-Bcc` stayed in sent mail

- **Where:** `crates/uwumail-smtp/src/submission.rs` `strip_bcc`.
- **Cause:** only `Bcc` was removed.
- **Fix:** both are.

### S-7 (low, fixed) — A read error replaced the SRS secret

- **Where:** `crates/uwumail-smtp/src/srs.rs` `secret`.
- **Cause:** an error was treated like a missing secret, so bounces to addresses made before failed.
- **Fix:** an error is an error; only a missing secret is created.

### S-8 (low, fixed) — Database errors became permanent refusals

- **Where:** `submission.rs`, `forward.rs`, `inbound.rs`, `outbound.rs` `sender_route`.
- **Cause:** errors were turned into “no” or “not found”.
- **Fix:** they are temporary failures, and the sender tries again.

### S-9 (low, fixed) — SMTP answers were written without a time limit

- **Where:** `inbound.rs` `Session::reply`.
- **Cause:** as in S-2.
- **Fix:** writing has a limit.

### S-10 (low, fixed) — Unusual spellings of a link escaped the link rules

- **Where:** `crates/uwumail-smtp/src/spam/links.rs` `target`.
- **Cause:** the text had to start with a plain scheme before it was parsed, while browsers accept
  more.
- **Fix:** the address is parsed the way browsers do it, then checked.

## Findings: filing

### D-1 (medium, fixed) — The UwUDocs link went around the outgoing proxy

- **Where:** `crates/uwudocs-link/src/lib.rs` `send`, `crates/uwumail-smtp/src/uwudocs.rs`.
- **Cause:** it had its own connection to an address a person enters, so neither the proxy setting nor
  its rules applied.
- **Fix:** it is sent through the same egress client as the other services. Addresses in the local
  network stay allowed on purpose, because UwUDocs usually runs there.

## Findings: accounts, logins and MCP

### A-1 (low, fixed) — A UwUDocs link outlived its person

- **Where:** `crates/uwumail-store/src/admin.rs` `stop_personal_mail_setup`.
- **Cause:** when an account became a service or shared mailbox, the link and its token stayed.
- **Fix:** they are removed with the rest.

### A-2 (low, fixed) — Rights on keywords depended on their spelling

- **Where:** `crates/uwumail-jmap/src/methods/email.rs` `check_shared_update`, `check_shared_create`.
- **Cause:** the check compared the client's spelling, the store lowercases it, so someone with fewer
  rights in a shared mailbox could set a protected keyword.
- **Fix:** the check compares the spelling that is stored.

### A-3 (low, fixed) — One login path skipped the honeypot block

- **Where:** `crates/uwumail-web/src/routes/external_login.rs` `finish_oidc`.
- **Cause:** without a second factor the session was started directly.
- **Fix:** the block is checked there too.

### A-4 (low, fixed) — A failed directory read counted as a match

- **Where:** `crates/uwumail-web/src/external/ldap.rs` `authenticate`, `has_address`.
- **Cause:** an unreadable entry gave an empty address list, and an empty list matched any address.
  The password was still checked.
- **Fix:** a failed read fails the login.

### A-5 (low, fixed) — Quoting a stranger's mail did not lock an MCP session

- **Where:** `crates/uwumail-mcp/src/tools/mail.rs` `create_draft`.
- **Cause:** the quoted text sat in an own draft, and reading that counted as the person's own words.
- **Fix:** quoting locks the session like reading the mail does.

### A-6 (low, fixed) — Showing a hidden folder needed no confirmation

- **Where:** `crates/uwumail-web/src/routes/mcp.rs` `widens`.
- **Cause:** only new scopes and mailboxes counted as more rights.
- **Fix:** taking a folder off the hidden list does too.

## Findings: the honeypot's mail view

The mail an attacker tries to send is kept and shown to admins as text. Nothing in it is rendered,
loaded or made clickable, and it is never sent.

### H-1 (medium, fixed) — One network could crowd out everyone else's mail

- **Where:** `crates/uwumail-store/src/honeypot/mod.rs`, limits of the log.
- **Cause:** kept mail and log entries for sends were counted for the whole server or together with
  other events, so one busy attacker could push out the rest.
- **Fix:** 50 mails kept per network and separate hourly limits for sends.

### H-2 (low, fixed) — SMTP told unknown addresses apart inside the decoy

- **Where:** `crates/uwumail-smtp/src/submission.rs`.
- **Cause:** a recipient that doesn't exist on the decoy's own domain was refused, so the attempt was
  not kept and the decoy behaved differently from JMAP.
- **Fix:** the decoy accepts it like any other.

### H-3 (low, fixed) — Closing the connection could skip the log

- **Where:** `crates/uwumail-server/src/honeypot.rs`.
- **Cause:** the entry was written in the request's own task, which ends with the connection.
- **Fix:** a request that sends runs in a task of its own.

### H-4 (low, fixed) — One unreadable mail stopped the rest

- **Where:** `honeypot/mod.rs` `honeypot_log_queued`.
- **Cause:** the first error ended the loop.
- **Fix:** it is logged and the next one is read.

### H-5 (low, fixed) — Mail to be sent later stayed waiting for good

- **Where:** `honeypot/mod.rs`.
- **Cause:** nothing is ever delivered from the decoy, so a held mail never looked sent and gave it
  away.
- **Fix:** it looks sent once it is due.

### H-6 (informational, fixed) — Invisible characters in shown text

- **Where:** `honeypot/mod.rs` `harmless`.
- **Cause:** characters that change the reading direction or show nothing were kept.
- **Fix:** they are dropped.

### H-7 (informational, documented) — Backups keep the mail longer

- **Where:** `docs/honeypot.md`.
- **Cause:** the log is cleaned after 90 days, a backup keeps what it holds until it expires itself.
- **Fix:** the document says so.

### H-8 (informational, fixed) — Opening a mail left no trace

- **Where:** `crates/uwumail-web/src/routes/honeypot.rs`.
- **Cause:** reading was not in the audit log.
- **Fix:** it is, as `honeypot.readMail`.

### H-9 (informational, open) — An old migration's comment is out of date

- **Where:** migration `0107`.
- **Cause:** it says nothing from the decoy is stored, which the mail view changed.
- **Fix:** none; released migrations are not edited, `docs/honeypot.md` says what is kept.
