# Security audit — PRM 2 (channels, Bridge API, chat import, photo libraries, payments, AI moments), 0.60.0

A security pass over what PRM 2 adds on `feat/prm-channels` before its release. It is named after
the release that ships it; `security-audit-0.59.0.md` is the honeypot pass of the release before.
Scope when it was taken:

- `git diff origin/main...feat/prm-channels -- . ':!Cargo.lock'` in the server (main at 0.59.0):
  - the Bridge API: `crates/uwumail-jmap/src/bridge.rs`, its store side `bridge_channel`,
    `bridge_status`, `bridge_handles`, `parse_message`, `ingest`/`ingest_one` in
    `crates/uwumail-store/src/prm/channels.rs`;
  - the JMAP types `PrmChannel`, `PrmHandle`, `PrmMessage`, `PrmSignal`, `PrmSuggestion`,
    `PrmPhotoSource`, `PrmPhotoPerson`, `Prm/*` and `UserSettings/applyPreset`
    (`methods/prm_channels.rs`, `methods/settings.rs`, `session.rs`);
  - the chat import (`export_text`, `parse_lines_v1`, `import_messages`, `prm_import`);
  - the photo libraries (`crates/uwumail-assist/src/prm_photos.rs`, `prm/photos.rs`);
  - the payment detector (`crates/uwumail-labels/src/payment.rs`, `labels::payment` and its call in
    `inbound.rs`) and the suggestions it feeds (`prm/suggestions.rs`);
  - PRM's AI moments and prompts (`crates/uwumail-assist/src/prm.rs`, `prm/ai.rs`);
  - migrations `0117_prm_channels.sql` and `0118_prm_suggestions.sql`.
- In Webmail (`feat/prm-channels`) and the client (`feat/prm-channels`), only the parts that show what
  others wrote or the person typed: chat text, channel names, bridge status text, link templates,
  the Android share target and notification actions, the iOS share extension and intents — for XSS,
  `javascript:` links and deep links.

For context `sharing.rs` (`enter`, `SHARED_METHODS`), `dispatch` in `methods/mod.rs`, `visible_card`
and `sharing::VISIBLE`, `egress.rs` `assist_client`, `fetch::seal`, the client-address middleware in
`http.rs` and `mail::escape_tags` were read.

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review, plus the
fixes' tests and the full CI commands.

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| High | 0 | 0 | 0 |
| Medium | 1 (A-1) | 1 (before 0.60.0) | 0 |
| Low | 5 (B-1 – B-3, I-1, M-1) | 5 (before 0.60.0) | 0 |
| Informational | 6 (I-2, N-1 – N-5) | 1 (I-2) | 5 (by design or later) |

Checked and fine:

- **Bridge tokens.** `uwub_` plus 24 random bytes, stored only as a SHA-256 hash with a domain prefix
  and looked up by that hash, so neither the database nor timing gives a token away; the plain token
  is in the create or `rotateToken` answer once. Rotating overwrites the hash, deleting the channel
  deletes the row: the old token is a 401 at once (tested). A token of a disabled or deleted account,
  or with CardDAV off, is refused like a wrong one; PRM off answers 403 without touching anything.
- **One channel per token.** Every write takes the channel from the token (`BridgeChannel`), never
  from the body; handles, conversations and messages hang off that channel, signals and change-log
  entries carry its account. Built-in channels have no token (`kind = 'custom'` in the lookup).
- **Groups.** A conversation is bound to its first handle; a message of another handle in it is
  `groupNotAllowed` before any handle is made, and an export with a third name is refused whole.
- **Idempotency.** `(conversation, externalId)` is unique; a duplicate changes nothing, an edit only
  with a newer `editedAt`, a deletion blanks the text and its search entry.
- **Sizes.** 500 messages or handles per call, 20,000 characters of text, 256 for refs and handles,
  50 attachments of metadata only, `sentAt` at most a day ahead, control characters dropped,
  5,000 handles per channel, 20 channels, 3 photo sources, 500 open suggestions; JSON nesting is
  bounded by serde_json's recursion limit.
- **Account isolation in JMAP.** Every store query is scoped by the account (`account_id = ?`, or the
  channel's account for messages); card ids from clients go through `visible_card`; the PRM types are
  not in `SHARED_METHODS`, so a shared account's id is refused instead of entered.
- **Shared address books.** Assigning a handle, a photo person or a payment to a card in a book shared
  with the account writes rows of the account only (`prm_signals`, `prm_cards`, `prm_suggestions` per
  account); the vCard itself and the owner's view do not change, and the owner sees none of the
  chats, signals or suggestions. Deleting the card clears the handles and drops the suggestions.
- **Chat import parser.** No byte-index slicing on text: heads are cut with `split_once`/
  `strip_prefix`, dates and times parsed from split parts; at most 200,000 lines of a 50 MB upload. A
  zip must hold exactly one `.txt`; its declared size is checked and the read is cut at 50 MB
  (`take`), so a zip bomb stops there. Parsing runs on the blocking pool.
- **Photo libraries.** Requests leave through the egress like AI providers': public addresses only
  (HTTPS only) unless the admin allows private ones, every resolved address checked on connect, no
  redirects followed, 16 MB and 30 s per answer, 50 pages. The secret is sealed like fetch passwords,
  never in a `PrmPhotoSource` answer, and only sent to the URL the person gave; a base URL with a
  login in it is refused. `PrmPhotoSource/test` asks for the account's own source only.
- **Payment detector.** Only mail whose From is DKIM-aligned with a payment service's domain (by label
  suffix, so a look-alike domain does not count), never mail the spam check doubted, only with PRM and
  `prm.payments` on, only as a suggestion. The amount must look like money (`amount_at`: digits with
  two decimals next to a currency), so `money` cannot underflow or split a character; names are cut
  with `get`. Accepting checks that the debt is the account's own, that currencies match, and goes
  through `ContactEntry` validation (12 digits at most).
- **The PRM switch.** Off: bridges get 403, the payment detector, the AI moments, the photo sync and
  the weekly rules skip the account; the session says `enabled: false`. The JMAP methods keep working
  by contract (plan §11.1), so a client can switch PRM on again and find everything.
- **Chats and mail search.** Chat text has its own FTS table, searched only by `PrmMessage/query`;
  `Email/query` and the MCP server never read it.
- **AI daily cap.** `prm_ask` checks the account's PRM tokens of the day (200,000) before every call,
  on top of the provider's quota; capture and summary are user-triggered and go through the same check.
- **Clients.** Webmail and the client render chat text, channel and bridge names and status text as
  React text, never as HTML; nothing is linkified. The link template is checked on the server
  (http(s), no quotes, angle brackets, backslashes or spaces, no `{` in the host) and again before
  opening: Webmail only for `http(s)://`, the client through `new URL` and an http(s) protocol check;
  the handle is `encodeURIComponent`-ed. Phone links keep only digits and `+`. Android's
  "Chat importieren" target is off until PRM import is on, takes only shareable content URIs (not the
  app's own files) up to 50 MB, and its receivers are not exported; the capture action needs the
  launch token. No new URL schemes or deep links.

## Findings

### A-1 (medium, fixed) — chat text could end its part of an AI prompt

- **Where:** `crates/uwumail-assist/src/prm.rs` `chat_text`, `capture_prompt`, `chat_prompt`,
  `brief_prompt`.
- **Cause:** Chat lines (written by other people), the person's note, card names, the known entries
  and the meeting title went into `<chat>`, `<notes>` and `<known>` parts unchanged. A chat message
  containing the closing tag ended the data part early, so the text after it stood where the model
  expects instructions; the rules only tell the model that the text *inside* the tags is data. The
  card name and meeting title were also put into the system prompt as they are.
- **Fix:** Everything that is data goes through `mail::escape_tags` (as mail prompts already do):
  `</` becomes `< /`, so no data can close a part. Test `prompts_keep_chat_as_data`.

### B-1 (low, fixed) — the Bridge API read up to 16 MB before checking the token

- **Where:** `crates/uwumail-jmap/src/bridge.rs` `status`, `messages`, `handles`.
- **Cause:** The handlers took the body as `Bytes`, which axum reads in full before the handler runs,
  so any client without a token made the server buffer up to 16 MB per request.
- **Fix:** The handlers take the raw `Body` and read it (`to_bytes` with the 16 MB limit, `413
  tooLarge` beyond) only after the token was accepted. Test: a wrong token with a body that is no
  JSON object gets 401, not 400.

### B-2 (low, fixed) — wrong tokens could lock a bridge out; IPv6 counted per address

- **Where:** `bridge.rs` `channel`.
- **Cause:** After 20 refused tokens from one address, every request from it got 429 before the
  lookup, valid tokens included, so anyone behind the same address (CGNAT, a shared proxy, the same
  host) could keep a bridge out. IPv6 clients were counted per address and could step through
  their /64.
- **Fix:** Tokens are always looked up (one indexed read; 192-bit tokens cannot be guessed); only
  refused ones count, and past the limit they get 429 instead of 401. IPv6 counts by its /64. Tests
  `ipv6_counts_by_its_64` and the bridge integration test (20 refused, then 429, the valid token
  still 200).

### B-3 (low, fixed) — edits were not counted against the daily limit

- **Where:** `prm/channels.rs` `ingest`.
- **Cause:** Only new messages counted against the 50,000 per channel and day; an edit (a newer
  `editedAt`) rewrote the text and its search entry without limit, 500 per call and 120 calls a
  minute, so a broken bridge or a leaked token could keep the database's single writer busy.
- **Fix:** Edits and deletions count like new messages (`dailyLimit`); docs/bridge-api.md says so.

### I-1 (low, fixed) — a chat import held the database in one write

- **Where:** `prm/channels.rs` `Store::prm_import`.
- **Cause:** Up to 200,000 messages, their search entries and change-log rows were stored in one
  transaction, blocking every other write on the server for its whole length; an account could
  repeat it.
- **Fix:** Stored in writes of 2,000 messages. Stopped half way, the next import of the same file
  finds the stored part as duplicates (the ids come from the lines). An empty import still checks the
  channel. Test `long_imports_go_in_batches`.

### M-1 (low, fixed) — a money request read as money received

- **Where:** `crates/uwumail-labels/src/payment.rs` `line_facts`.
- **Cause:** A payment service's DKIM-signed *request* for money ("… hat dir eine Zahlungsaufforderung
  über 25,00 € gesendet") matched the "received" phrase. Anyone with an account at the service can
  send such a notice to any address, with their own name and note, and so plant a suggestion that
  money came in and a debt is settled. Nothing is applied without the person, but the suggestion
  looks trustworthy.
- **Fix:** Lines that speak of a request, a demand or an invoice (`NOT_PAID`) are never a payment.
  Test `other_mail_is_no_payment`.

### I-2 (informational, fixed) — control characters in imported chats

- **Where:** `import_messages`.
- **Cause:** The bridge drops control characters other than line breaks and tabs; the import kept
  them.
- **Fix:** The same filter. Test `line_exports_parse`.

### N-1 (informational, by design) — chats are outside the mail quota

Chat text is stored without expiry (decision for PRM 2) and is not counted in the account's mail
quota. What bounds it are the limits of plan §13: 20 channels, 50,000 new or changed messages per
channel and day, 20,000 characters each. An admin who needs a hard cap per account has none yet;
worth a quota of its own when PRM is used on servers with many people.

### N-2 (informational, by design) — `status` and `handles` writes per day

`POST /status` and `/handles` are only bounded by 120 requests a minute per channel (and 500 handles
per call, 5,000 per channel). Each writes once and notifies the account's clients. Acceptable for a
token only the account's own bridge holds; revisit if bridges are run by third parties.

### N-3 (informational) — photo test answers carry the egress error

`PrmPhotoSource/test` and the source's `detail` show the error text of the request (for example that
an address is not allowed, or a timeout), as the AI provider test does. With private addresses
allowed by the admin this tells a person whether something answers on an address of the local
network; that is the admin's choice (`mayUsePrivateAddresses`) and the same as for providers.

### N-4 (informational) — backups hold chats and sealed photo secrets

The database snapshot of the backup contains the chat text and the photo library secrets, sealed with
the same key as fetch-account passwords and kept next to them. Nothing new in kind; the backup
target's protection applies as before.

### N-5 (informational) — handles stay assigned after a share ends

A handle assigned to a card of a shared book keeps the card's id when the share ends. New messages
still count as signals of the account for that id, and `PrmMessage` shows the id, but nothing of the
card (name, fields) is read: `refresh`, the AI moments and the suggestions check `visible_card`. The
handle can be reassigned; worth clearing on unshare in a later round.
