# Security audit — receipts („Belege“), 0.52.0

A security pass over what 0.52.0 adds since 0.51.0. Scope when it was taken:

- Server PR #117 "Belege" (branch `feat/belege`, rebased on `origin/main` at `96c76391`),
  `git diff v0.51.0..96c76391 -- crates docs web/src ':!Cargo.lock'`: the receipt parser
  (`crates/uwumail-labels/src/receipt.rs`), storage, triggers and purge
  (`crates/uwumail-store/src/receipts.rs`, `migrations/0113_receipts.sql`, the receipt hooks in
  `shipments.rs`, `extras.rs` `blob_in_account`), delivery (`crates/uwumail-smtp/src/labels.rs`
  `receipt`, `inbound.rs`), the look back (`crates/uwumail-assist/src/shipments.rs`), JMAP
  (`crates/uwumail-jmap/src/methods/receipt.rs`, `blob.rs` download, `sharing.rs`,
  `methods/shipment.rs` `allowed`, `session.rs`, `push.rs`), `uwumail-mcp` (`Box::pin` around the
  JMAP call) and `docs/jmap-receipts.md`;
- the other unreleased points on `main` since 0.51.0 (SL-1 to SL-4 of
  [security-audit-0.51.0.md](security-audit-0.51.0.md): `pictures.rs` `brand_address`,
  `sending-services.txt`, `Store::blob_prefix`, `calendar_alerts.rs` `fire_alert`,
  `Store::calendar_is_subscribed`), re-read briefly; SL-5 (#128, Libravatar pictures only for
  authenticated mail) landed after this pass and is covered in security-audit-0.51.0.md;
- Webmail 0.46.0 → 0.47.0 (`git diff v0.46.0..v0.47.0 -- src`, receipts: `backend/jmap/receipts.ts`,
  `features/receipts/`, `lib/receipts.ts`) — only for XSS, data leaving the browser and download
  handling.

For context `shipment.rs` (`window`, `merchant_of`, `amazon_order`, `parse_date`), `text.rs`
(`find_any`, `boundary`), `mutate.rs` `destroy_one`, `directory.rs` `delete_account`, `blobs.rs`
`collect_garbage`, `blob.rs` `blob_response` and the webmail's `downloadPath`/`offerDownload` were
read.

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review, with
the fixes built and tested (`cargo test --workspace`).

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| High | 0 | 0 | 0 |
| Medium | 2 (RC-1, RC-2) | 2 (before 0.52.0) | 0 |
| Low | 3 (RC-3, RC-4, RC-5) | 2 (RC-4, RC-5) | 1 (RC-3) |
| Informational | 2 (RC-6, RC-7) | 0 | 2 |

SL-1 to SL-4 of 0.51.0 hold as fixed; the website icon of a shop on a listed sending service whose
name carries a brand's domain name stays, as decided there.

Checked and fine:

- **Parser slicing.** Every slice in `receipt.rs` is at an offset found in the same string
  (`match_indices`, `find`, `find_any`) or after an ASCII needle; `window` cuts by characters;
  `phrase` lower-cases ASCII only, so offsets in the lowered subject are offsets in the original;
  `last_four` walks bytes but only slices at ASCII digits; names are cut with `chars().take`. The
  folded text the labels search is the one the offsets come from. Multi-byte input (umlauts, `€`,
  `•`) is covered by the tests.
- **Parser cost.** Each label looks at its first five matches only (`take(5)`), each candidate reads a
  window of 40–200 characters, `reference` takes at most `MAX_REF_CHARS + 1` characters, `method` loops
  over two fixed tables; the whole is a few linear scans of the folded text per label. Digit runs that
  overflow `i64` give no amount. Parsing runs in `spawn_blocking` under the delivery's time budget
  (`labels::receipt`, `TIMEOUT`), and the delivery never waits on a failure.
- **Who makes a receipt.** Only mail whose sender the delivery vouches for (`SenderTrust::vouches_for`,
  the same rule as shipments and codes), none the spam check doubted unless the sender is allowed;
  the look back takes `spam::authentic` and skips Junk. `Provider::of_host` matches the service's
  domain or a subdomain of it, so `paypal.evil.example` and `paypal-service.com` are not PayPal.
  Shop receipts need a payment or invoice word in the subject (or an invoice PDF) and an amount
  right after a total label.
- **IDOR.** Every store query of receipts, their mails, documents and merchants carries
  `account_id`; `update_receipt`/`destroy_receipt` look the receipt up with it first; a hand-linked
  shipment must be the account's and, in a shared account, one the caller sees. `Receipt/query`
  `emailId` only narrows within the account. Receipt and email ids are parsed by prefix; anything
  else is `notFound`.
- **Blob references.** `receipt_mails` adds and removes a reference by trigger; foreign-key cascades
  (account → receipts → receipt mails) fire those triggers (checked against SQLite), so deleting an
  account or a receipt, purging and un-marking business all give back what they held. A receipt
  mail can only be inserted for an email that still exists (foreign key), so a race with deletion
  fails instead of leaking a reference. Documents only point into blobs a receipt mail keeps.
- **Downloads.** The owner downloads a kept blob through `blob_in_account` (now with receipt mails);
  someone else only with `receipt_blob_visible`, the same rule as `Receipt/get` in a shared
  account. Responses keep `Content-Disposition: attachment`, `nosniff`, the sandboxing CSP and
  `Cross-Origin-Resource-Policy: same-origin`.
- **Export.** Owner only (`forbidden` in a shared account, not in `SHARED_METHODS`); at most 2000
  receipts and 100 MB, checked by stored blob sizes before anything is read and again while writing;
  one ZIP at a time (semaphore, 10 s wait); the result is an upload of the caller's own account under
  the upload budget. CSV text cells starting with `=`, `+`, `-`, `@`, tab or CR get a `'`; the
  cells not passed through `csv` are generated (day, amount, `ja`/`nein`). ZIP entry names drop
  `/ \ : * ? " < > |`, control characters and leading dots, so no entry leaves the archive's root.
- **Shared accounts.** `Receipt/*` follow the shipment rule (all remaining mails readable, else the
  Inbox), `Receipt/changes` and push filter by it, `Shipment.receipts` lists only visible ones,
  writing needs `w` on those mailboxes.
- **Webmail 0.47.0.** Receipts render through `@uwusuite/design` components and i18n text nodes, no
  raw HTML; PDFs and exports download through the server's own `downloadUrl` with URL-encoded
  blob id and name (`downloadPath`) and `offerDownload`; no new requests leave for other origins.
- **`uwumail-mcp`.** `Box::pin` only moves the JMAP future to the heap; no change in behaviour.

## Threat model

1. **An outside sender** with an authenticated domain of their own (cheap) who sends mail that reads
   as a receipt, to get fake receipts into someone's bookkeeping or to be counted as a known payee.
2. **A logged-in user** who uses receipts to store more than the quota allows, or makes the server
   do work through exports.
3. **Someone a mailbox is shared with** who wants receipts, documents or kept mail beyond what the
   share allows.

## Findings

### RC-1 — Business receipts keep messages outside the quota *(Medium, fixed)*

| Field | Content |
| --- | --- |
| ID | RC-1 |
| Severity | Medium |
| Component | `crates/uwumail-store/src/migrations/0113_receipts.sql` `receipt_mails_release`; `crates/uwumail-store/src/mutate.rs` `destroy_one` (`used_bytes - size`) |
| Attacker & preconditions | A logged-in user who can get receipt mail into their account (e.g. from a domain of their own) and marks the receipts business (or remembers the payee, so every new one is). |
| Cause | Deleting a mail always subtracts its size from `accounts.used_bytes`, but a business receipt keeps the whole message blob (not only its PDFs) with a reference. The kept blob then counts against no quota. |
| Impact | Up to 20 000 receipts per account, each keeping a message up to the maximum message size, outside the quota: disk space the admin did not grant, filling the server's disk. |
| Recommended fix | Keep counting a kept message: when a business receipt keeps the message of a deleted mail, add the mail's size back and note it on the receipt mail; give it back when the receipt lets the message go (deleted, purged, no longer business). |
| Status | fixed before 0.52.0: `receipt_mails.kept_size`; `receipt_mails_release` adds `OLD.size` back for a business receipt's mail, `receipts_release` and `receipts.rs` `delete` (destroy, purge) subtract the kept sizes. Tests: `receipts::a_business_receipt_no_longer_business_lets_its_deleted_mail_go`, `receipts::a_purged_business_receipt_gives_its_kept_mail_back_to_the_quota`. |

### RC-2 — A remembered payee is matched by its display name alone *(Medium, fixed)*

| Field | Content |
| --- | --- |
| ID | RC-2 |
| Severity | Medium |
| Component | `crates/uwumail-store/src/receipts.rs` `merchant_key`, `record_mail` (`business` from `remembered`) |
| Attacker & preconditions | Any outside sender with an authenticated domain whose mail passes the spam check, who guesses a shop the person remembered as business (common names: Amazon, a hosting company). |
| Cause | „Für Händler merken“ keyed payees by the words of the payee name, and for shop mail the payee is the sender's display name (`merchant_of`). Any authenticated sender that calls itself the same is the same payee. |
| Impact | The forged mail's receipt is marked business by itself: it lands in the business export for the tax adviser with the attacker's amount and invoice, and its message is kept after the mail is deleted. |
| Recommended fix | Key payees by name plus the domain that vouches for it: the registrable domain of the payee address (named by the payment service) or, without one, of the receipt's sender. |
| Status | fixed before 0.52.0: `receipts.sender_domain` (registrable domain of the first mail's From), `merchant_key(payee, address, sender_domain)` gives `"<name> @<domain>"`; `docs/jmap-receipts.md` updated. Tests: `receipts::tests::payees_are_remembered_by_their_words`, `receipts::a_remembered_payee_is_one_of_its_own_sender`. |

### RC-3 — Receipts join across senders by order number or transaction id *(Low, open)*

| Field | Content |
| --- | --- |
| ID | RC-3 |
| Severity | Low |
| Component | `crates/uwumail-store/src/receipts.rs` `same_receipt`, `record_mail` (update branch) |
| Attacker & preconditions | An outside sender with an authenticated domain who knows (or guesses) an order number or transaction id of the person's (e.g. from a leaked order confirmation). |
| Cause | A new mail joins an existing receipt when its transaction id or one of its order keys matches, whoever sent it. A "payment" joining an invoice replaces amount, currency and method. |
| Impact | The person's receipt shows the attacker's amount and carries the attacker's mail (kept, if the receipt is business). Needs a known number; the receipt still lists both mails. |
| Recommended fix | Join only when the senders agree: same `sender_domain`, or one side is a payment service whose `payee_address` domain is the other side's sender domain; otherwise a receipt of its own. |
| Status | open. |

### RC-4 — Export file names are numbered in quadratic time *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | RC-4 |
| Severity | Low |
| Component | `crates/uwumail-jmap/src/methods/receipt.rs` `Names::take` |
| Attacker & preconditions | A logged-in user (or a sender filling the account) with many receipts of the same day, payee and amount, each with up to 20 PDFs. |
| Cause | Every name tried `_2`, `_3` … from the start, on the async runtime: n files of one name cost n² tries (up to 40 000 files in one export). |
| Impact | One export ties up a runtime worker for a long time; own account only. |
| Recommended fix | Remember the next number per name. |
| Status | fixed before 0.52.0: `Names.next`. Test: `receipt::tests::amounts_cells_and_names`. |

### RC-5 — Direction marks pass into export file names *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | RC-5 |
| Severity | Low |
| Component | `crates/uwumail-jmap/src/methods/receipt.rs` `clean_name` |
| Cause | `is_control` covers Unicode `Cc` only; bidirectional marks (`U+202A`–`U+202E`, `U+2066`–`U+2069`, `U+200E`/`U+200F`) in a payee name from mail stayed in the ZIP entry name, so a file browser could show it with a misleading extension. |
| Recommended fix | Replace those marks like path characters. |
| Status | fixed before 0.52.0. Test: `receipt::tests::amounts_cells_and_names`. |

### RC-6 — Test stand-ins for payment services in production code *(Informational, open)*

| Field | Content |
| --- | --- |
| ID | RC-6 |
| Severity | Informational |
| Component | `crates/uwumail-labels/src/receipt.rs` `Provider::of_host` (`<name>.example`) |
| Cause | `paypal.example`, `stripe.example`, `klarna.example` count as the services in every build. `.example` is reserved and has no DNS, so outside mail can't authenticate as it; only a server that hosts such a domain itself could. |
| Recommended fix | Behind `cfg(test)` or a test feature, with the tests passing the domain in. |
| Status | open. |

### RC-7 — What a share shows of receipts whose mails are gone *(Informational, open)*

| Field | Content |
| --- | --- |
| ID | RC-7 |
| Severity | Informational |
| Component | `crates/uwumail-jmap/src/methods/receipt.rs` `allowed`; `Store::receipt_blob_visible`; `update_receipt` `merchantRemembered` |
| Cause | By design (docs/jmap-receipts.md): a receipt with no mail left is seen by whoever may read the Inbox, with the kept messages and PDFs, also of mail that lay in a folder not shared. A writer may remember a payee, which makes the owner's later receipts of it business, also those the writer can't see. |
| Recommended fix | If shares of single folders matter: keep the mailbox a kept message lay in and decide by it; let only the owner remember payees. |
| Status | open (documented behaviour). |

## Fixes

RC-1, RC-2, RC-4 and RC-5 were fixed before the release (migration 0113 is not released yet, so its
tables changed in place). RC-3, RC-6 and RC-7 do not block the release.
