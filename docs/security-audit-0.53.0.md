# Security audit — newsletter backlog, 0.53.0

A security pass over what 0.53.0 adds since 0.52.0. Scope when it was taken (`main` at `411a86ca`):

- Server PR #130 "News: marking a sender as newsletter takes the mail already there",
  `git diff v0.52.0..411a86ca -- crates docs web/src ':!Cargo.lock'`: `sort_backlog` and
  `create_mail_source` (`crates/uwumail-jmap/src/methods/news.rs`), `Store::newsletter_backlog`,
  `Store::add_newsletter_backlog` and `insert_mail_item` (`crates/uwumail-store/src/news.rs`),
  `from_authentic` / `head_authentication` (`crates/uwumail-assist/src/rescan.rs`), the
  integration test and `docs/news.md` "Newsletter bridge";
- PR #129: `web/package.json` raises `@uwusuite/design` 2.3.0 → 2.4.1 (password field eye), no code
  of this repo changed.

For context `sharing.rs` (`SHARED_METHODS`, `enter`), `methods/mod.rs` (`dispatch`,
`check_set_size`), `mutate.rs` (`update_one`, `apply_updates`), `news.rs` (`NewsMailRule::checked`,
`matches`, `mail_keys`, `newsletter_for`, `forget_binned_mail`, `create_news_mail_source`,
`destroy_news_source`), `features.rs` (`authentication`, `delivered_headers`, `trusted_headers`),
`spam.rs` `authentic`, `checks.rs` `related_domains`, `blobs.rs` `get_prefix`, the delivery path in
`inbound.rs` and `uwumail-mcp/src/tools/news.rs` `add_source` were read.

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review, with
the fixes for NB-1 to NB-5 built and tested before 0.53.0 (`news::` integration tests, clippy).

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| High | 0 | 0 | 0 |
| Medium | 1 (NB-1) | 1 (before 0.53.0) | 0 |
| Low | 3 (NB-2, NB-3, NB-4) | 3 (before 0.53.0) | 0 |
| Informational | 3 (NB-5, NB-6, NB-7) | 1 (NB-5) | 2 |

Checked and fine:

- **Cross-account access.** Every new query carries `account_id`: the source lookup in
  `newsletter_backlog` (`id AND account_id AND kind = 'mail'`), the email selection
  (`e.account_id = ?1`), `Store::email(account_id, id)`, `insert_mail_item` (joins source and email
  on the same `account_id`), `update_emails_by_server` (`update_one` checks the email and, for added
  mailboxes, `mailbox_belongs`). The sub-selects on `news_item` / `email_mailboxes` go by the email
  id, which is already the account's. The source id comes from the create just made.
- **Shared accounts.** `NewsSource/*` is not in `SHARED_METHODS`, so a call for an account shared
  with the caller ends in `accountNotSupportedByMethod` before `create_mail_source` runs; whatever
  their rights (read-only or write), a grantee cannot make the owner's mail move. `sort_backlog`
  always runs as the logged-in account's owner. `uwumail-mcp` `add_source` always sends a `url`,
  which `create_mail_source` refuses, so the assistant cannot create a mail source.
- **Forged senders.** Only mail stored by this server's SMTP counts (`delivered_headers`:
  `smtp_delivered`); imported, appended and fetched mail has no verdict. Within it only the
  `Authentication-Results` above this server's own topmost `Received` with its own authserv-id is
  read (`trusted_headers`, `authentication`). The header block must end within the 64 KiB prefix,
  otherwise `head_authentication` gives `None` and the mail stays (fails closed). The rule is matched
  (`mail_keys`) on the same header block whose verdict is read, and two From headers are refused at
  SMTP (`checks.rs`, T-2), so the From the rule sees and the From the verdict is about are the same.
  The bar (`spam::authentic`) is the same as or stricter than the delivery's (`dmarc_passed ||
  dkim_aligned || spf_aligned`).
- **Panics.** `head[..end + 2]` stays within the prefix for both `\n\n` and `\r\n\r\n`; `mail_keys`
  slices only around found `<`/`>`; a panic inside `spawn_blocking` turns into an empty list
  (`unwrap_or_default`), no mail moves.
- **LIKE in the domain sieve.** The rule value may contain `%` or `_` (`checked` refuses only `@`
  and whitespace), so the sieve can be wider than meant, but every candidate is then matched exactly
  by `NewsMailRule::matches` (equal domain or a subdomain at a dot), so no wrong mail moves; the
  effect is cost (NB-1) and fewer real matches within the limit (NB-5).
- **News off.** The method is blocked by `dispatch` (`news_on`), and `add_newsletter_backlog`
  checks `news_allowed` again. Items are inserted with `ON CONFLICT DO NOTHING`, so a race with a
  delivery of the same mail gives one item.
- **PR #129.** Only the design tarball URL changes (pinned release of the own design repo).

## Threat model

1. **A logged-in user** who makes the server do work far beyond one person's use (disk reads,
   memory, the SQLite writer) through `NewsSource/set`.
2. **An outside sender** who wants mail of theirs (or mail forged as someone else) moved out of the
   person's inbox or shown in News.
3. **Someone a mailbox is shared with** who wants to move the owner's mail.
4. **The person themselves**, through a too-wide rule or a misunderstanding, losing their own
   filing.

## Findings

### NB-1 — One NewsSource/set can read and move tens of millions of mails *(Medium, fixed)*

| Field | Content |
| --- | --- |
| ID | NB-1 |
| Severity | Medium |
| Component | `crates/uwumail-jmap/src/methods/news.rs` `source_set`, `create_mail_source`, `sort_backlog`; `crates/uwumail-store/src/news.rs` `newsletter_backlog`, `add_newsletter_backlog` |
| Attacker & preconditions | Any logged-in user with News on; no other right needed. Own account only, but the cost lands on the whole server. |
| Cause | Every mail-source create runs the backlog synchronously: up to 2000 single `email()` reads, 2000 blob reads of 64 KiB each kept in memory (up to ~128 MB per create, the heads are collected before the authentication filter), 2000 `mail_keys` parses on the async runtime (only `from_authentic` runs in `spawn_blocking`), then one write transaction updating up to 2000 mails while holding the SQLite writer. Nothing limits it per call: unlike URL creates (`MAX_DISCOVER_PER_SET`) a set may hold 500 mail creates, a request 64 calls, a login 8 concurrent requests; `check_room` stops at 500 sources but a destroy in the next call frees them again. Mail the rule does not take (a List-Id rule that matches nothing, a domain value with `%`) is never marked and is read again on every create. |
| Impact | One request can cause millions of blob reads and parses, gigabytes of memory across concurrent requests, and long write locks that stall deliveries and every other writer on the server. |
| Recommended fix | Run at most one backlog per account at a time (a per-account single-flight or semaphore, like the discovery budget) and at most one per `NewsSource/set` call, ideally as a background task after the create answers. Read emails in batches (`emails_by_ids`), run `mail_keys` and `from_authentic` together in `spawn_blocking` and keep only the ids, not the 64 KiB heads. Write the moves in chunks (e.g. 100 per transaction). |
| Status | fixed before 0.53.0: one run per account at a time (a source made meanwhile takes only new mail), only Inbox mail, records read in one batch (`emails_by_ids`), 16 KiB header blocks, rule match and authentication together in `spawn_blocking`, moves written in chunks of 100. Left: sequential creates still run one backlog each. |

### NB-2 — The backlog takes mail out of every folder it is in *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | NB-2 |
| Severity | Low |
| Component | `crates/uwumail-store/src/news.rs` `add_newsletter_backlog` (`MailboxesChange::Replace(vec![mailbox])`), `newsletter_backlog` (excludes only Junk, Trash, Drafts, Sent) |
| Attacker & preconditions | The person themselves; or an outside sender whose authenticated mail the person had filed. |
| Cause | Delivery only ever sorted new mail into the Newsletter mailbox. The backlog moves old mail from any mailbox except four roles: Archive and hand-made folders included, and a mail in several mailboxes (JMAP) loses all of them. Destroying the source leaves the mails in Newsletter and nothing records where they came from. |
| Impact | The person's filing is undone for up to 2000 mails in one step, without a way back; mail in a folder the owner shared with others disappears from the grantees' view (Newsletter is not shared). IMAP clients see them expunged from the old folders. No message is deleted. |
| Recommended fix | Take only mail that is in the Inbox (and nowhere else, or patch: remove the Inbox, add Newsletter, keep the other mailboxes); leave Archive and the person's own folders alone. Say so in `docs/news.md`. |
| Status | fixed before 0.53.0: only Inbox mail is taken; the patch removes the Inbox and adds Newsletter, other mailboxes stay. Documented in docs/news.md. |

### NB-3 — Mail marked as spam, or binned during the run, can become news *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | NB-3 |
| Severity | Low |
| Component | `crates/uwumail-store/src/news.rs` `newsletter_backlog` (mailbox-role filter only), `add_newsletter_backlog` (two write transactions), `insert_mail_item`, `forget_binned_mail` |
| Attacker & preconditions | An outside sender with an authenticated domain whose mail the person (or their IMAP client) marked `$junk` without moving it to Junk; or a person moving mail while the backlog runs. |
| Cause | The selection skips Junk and Trash by mailbox but not the `$junk` keyword, which `forget_binned_mail` treats as binned. The move and the item insert are separate transactions; `forget_binned_mail` runs during the move, before the item exists, and `insert_mail_item` does not check again, so a mail binned in between also becomes an item. |
| Impact | "Spam is never news" (docs/news.md) does not hold for these mails: spam shows in News and is moved out of where the person put it. |
| Recommended fix | Add `NOT EXISTS (… email_keywords … keyword = '$junk')` to the selection, and do the move and the item insert in one transaction (or let `insert_mail_item` refuse mail in Junk/Trash or with `$junk`, as `forget_binned_mail` decides). |
| Status | fixed before 0.53.0: `$junk` mail is left out, and each item is only written while the mail is still in the Newsletter mailbox and not `$junk`. |

### NB-4 — A domain rule may be a bare top-level domain *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | NB-4 |
| Severity | Low |
| Component | `crates/uwumail-store/src/news.rs` `NewsMailRule::checked` (Domain), `newsletter_backlog` (`LIKE '%' \|\| ?3`) |
| Attacker & preconditions | The person themselves through the API, or a client bug; the web UI offers domains from a mail (`news_mail_rules_for`). |
| Cause | `checked` accepts any domain value without `@` or whitespace: `com`, `co.uk`, or values with `%`/`_`. `matches` then takes every sender below it, and since 0.53.0 the backlog moves all such authenticated mail at once. |
| Impact | With NB-2, one create can file up to 2000 of the person's mails from unrelated senders into Newsletter, with no way back. |
| Recommended fix | Require letters, digits, `-` and dots only and at least a registrable domain (`registrable_domain(value).is_some()`); compare the suffix in SQL without LIKE (`substr(email, -length(?3) - 1)` against `'.' \|\| ?3` / `'@' \|\| ?3`) or escape `%`, `_` with `ESCAPE`. |
| Status | fixed before 0.53.0: a domain rule needs a registrable domain (`registrable_domain`); the From sieve uses `instr` instead of LIKE. |

### NB-5 — The 2000 are the newest sieved mails, not the newest matching ones *(Informational, fixed)*

| Field | Content |
| --- | --- |
| ID | NB-5 |
| Severity | Informational |
| Component | `crates/uwumail-store/src/news.rs` `newsletter_backlog` (`LIMIT ?4` before `rule.matches`); `docs/news.md` "Mail already there" |
| Cause | The limit applies to the SQL sieve, which lets every mail through for a List-Id rule and too many for a domain rule. docs/news.md says "the newest 2000 mails the rule matches". |
| Impact | List-Id sources only look at the account's newest 2000 mails; every such create costs the maximum (NB-1). No wrong mail moves. |
| Recommended fix | Fix the wording, or narrow the sieve (e.g. store the List-Id at ingest) so the limit counts matches. |
| Status | fixed before 0.53.0: docs/news.md says what the 2000 are. |

### NB-6 — A List-Id rule trusts any authenticated From *(Informational, open)*

| Field | Content |
| --- | --- |
| ID | NB-6 |
| Severity | Informational |
| Component | `crates/uwumail-jmap/src/methods/news.rs` `sort_backlog`; `uwumail_assist::from_authentic` |
| Cause | By design and as at delivery (docs/news.md): the From must authenticate, but nothing ties the List-Id to the From's domain. Any sender with a domain of their own can name the person's newsletter's List-Id. |
| Impact | Such a sender's old mail moves to Newsletter and shows as an item of that source (under its title). Low value to an attacker; the same is already possible for new mail. |
| Recommended fix | If it matters: for List-Id rules, require the List-Id to be the From's registrable domain or below it, at delivery and in the backlog alike. |
| Status | open (documented behaviour). |

### NB-7 — Fail-closed paths have no test *(Informational, open)*

| Field | Content |
| --- | --- |
| ID | NB-7 |
| Severity | Informational |
| Component | `crates/uwumail-jmap/tests/integration/news.rs` `a_new_newsletter_source_takes_the_mail_already_there` |
| Cause | The test covers a failed verdict, Junk, another sender and an unsigned delivery, but not mail stored without `smtp_delivered` (imported/appended) carrying a copied own `Authentication-Results: dmarc=pass`, nor a header block longer than 64 KiB. Both hold by reading (`delivered_headers`, `head_authentication`), but nothing guards them against a later change. |
| Recommended fix | Add both cases to the existing test (one `ingest_marked(…, false)` mail with passing results, one with a long header), asserting they stay in the Inbox. |
| Status | open. |

## Fixes

None yet. NB-1 should be fixed before the release (a logged-in user can stall the server); NB-2 and
NB-3 change what the feature promises and are cheap to fix with it. NB-4 to NB-7 do not block the
release.
