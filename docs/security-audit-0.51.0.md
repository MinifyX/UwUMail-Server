# Security audit — sender logos per mail, DS-1 fix, Nyu cameos, 0.51.0

A security pass over what 0.51.0 adds since 0.50.0. Scope when it was taken:

- Server PR #122 "Absender-Logos nur für Mails, die sich ausweisen" (`34c1a209`),
  `git diff v0.50.0..34c1a209 -- crates docs web/src` (without lockfiles):
  `uwumail_assist::logo_gate`/`logo_gate_of` (`crates/uwumail-assist/src/rescan.rs`),
  `message=` on `pictureUrl` and `pictures::message_gate` (`crates/uwumail-jmap/src/remote.rs`,
  `crates/uwumail-jmap/src/pictures.rs`), BIMI only under an enforced DMARC policy, SVG cleaning
  of fetched logos and icons, redirects off the domain, one-day negative cache
  (`crates/uwumail-smtp/src/pictures.rs`), `docs/sender-logos.md`;
- Server PR #124, the DS-1 fix (`origin/fix/ds1-system-notice`, `3fc1d465`),
  `git diff 34c1a209..origin/fix/ds1-system-notice -- crates`: `dsn.rs` `notify` and
  `single_line`, `scheduling.rs` `send_reminder(.., own)`, `calendar_alerts.rs` `fire_alert`;
- Webmail 0.45.0 → 0.46.0 (`git diff v0.45.0..v0.46.0 -- src`): `message=` on the picture request
  (#61, `client.ts`, `convert.ts` `pictureMessages`, `queries.ts`, `Avatar.tsx`, `MessageView.tsx`,
  `ThreadRow.tsx`) and cameos with painted poses and seasonal hats (#63, `components/nyu/`) — only
  for XSS, data leaving the browser, tracking through the logo request and IDOR via `message=`.

For context `features.rs` `authentication`/`trusted_headers`/`delivered_headers`,
`checks.rs` (`from_fault`), `itip.rs` (`organizer`, `role`, `address`), `scheduling.rs`
`incoming`/`apply`, `calendar_subscriptions.rs` and the webmail's `brand.ts` `brandAddress` were
read.

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review only;
nothing was built or run.

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| High | 0 | 0 | 0 |
| Medium | 1 (SL-1) | 1 (after 0.51.0) | 0 |
| Low | 2 (SL-2, SL-3) | 2 (after 0.51.0) | 0 |
| Informational | 2 (SL-4, SL-5) | 2 (SL-4 in the clients, SL-5 after 0.51.0) | 0 |

DS-1 from [security-audit-0.50.0.md](security-audit-0.50.0.md): **fixed in 0.51.0 (PR #124)**
for the paths it named (SRS bounces, invitations of outside organisers, length of the quoted
reply). A remaining path through subscribed and shared calendars is SL-2.

Checked and fine:

- **IDOR via `message=`.** `message_gate` looks the mail up with `Store::email(account_id, id)`,
  i.e. `emails_by_ids` with `WHERE account_id = ?`, and `account_id` is the authenticated owner
  (`picture` already refuses an `{account}` in the path that is not the caller's). A foreign or
  unknown id, a malformed id (`x`, no `e` prefix, overflow) or a failed blob read gives
  `LogoGate::default()`, i.e. no company logo and no outside request. The only thing the response
  tells is whether a mail of one's own account authenticated. Mail in a shared mailbox lives in the
  sharing account and therefore also gets no company logo (fail-closed, see SL-4).
- **Which verdict is read.** `logo_gate` takes only this server's own `Authentication-Results`:
  `delivered_headers` (only `smtp_delivered` records, so no IMAP `APPEND`/JMAP import),
  `trusted_headers` (the block above this server's own topmost `Received`) and the authserv-id check,
  plus the earlier rules against smuggled results (worse result of a method wins, malformed
  comments discard everything). SMTP refuses mail with From addresses in more than one domain
  (`from_fault`), so the DMARC domain and `record.from.first()` are the same domain. A DMARC
  `temperror`/`permerror` gives neither logo; two DKIM results with one failing make `dkim` a
  failure.
- **Header cut.** The 64 KiB prefix and the `\n\n`/`\r\n\r\n` search stay within the slice; a
  header block that does not end within it allows nothing. Parsing runs in `spawn_blocking`; a
  panic there becomes the default gate.
- **No lookup for a mail that allows nothing.** The gate is checked before `pictures.get`, so a
  forged mail does not make the server contact the domain. The server-wide cache is keyed by
  domain and the gate filters after it, so a BIMI logo cached for an authenticated mail does not
  show for a forged one.
- **Fetched SVG.** BIMI logos (≤ 64 KiB) and SVG website icons go through `bimi::tiny_ps`; what it
  refuses is no picture. The tests cover `<script>`, event attributes, `foreignObject`, external
  `xlink:href` on `<image>`/`<use>` and CSS `url()`. Responses still carry `nosniff`, the sandboxing
  CSP and `Content-Disposition: attachment`; `X-Picture-Source` is a static value.
- **SSRF/egress.** Web requests still go through `Egress` (public addresses only, proxy when set).
  The new DMARC lookup is one TXT query for `_dmarc.<registrable domain>` over the existing
  resolver with a timeout; only a single `v=DMARC1` record counts. `on_domain` compares the
  lower-cased host with the registrable domain or a dot-separated suffix, so
  `example.org.evil.example` and `notexample.org` do not match.
- **Caching/privacy.** Logo answers stay `private`; the browser caches them per URL, and the URL now
  carries the mail id, so an answer for one mail is never reused for another. The webmail
  URL-encodes the id. What the domain sees is unchanged: at most one request per week from the
  server, one per day after "nothing" — never per reader or per mail.
- **Webmail cameos (#63).** Pose names come from the fixed `POSES`/`HATS` maps and `Hat` is a
  closed union, rendered through `@uwusuite/design` `Nyu`; no raw HTML, no network request with
  user data.
- **DS-1 fix.** `forwarded = unwrapped.is_some()` is true exactly when `srs::reverse` gave back
  the outside sender's address; without the SRS secret the SRS address is not local and the bounce
  goes out over the queue. `single_line` cuts at a character boundary (`char_indices().nth(300)`),
  tested with multi-byte input, and is used for both the text part and `Diagnostic-Code`.
  `itip::address` lower-cases the organiser and the comparison with own addresses ignores ASCII
  case; a failing `own_addresses` counts as not own. An invitation from outside can only reach a
  calendar as `REQUEST` with `Role::Attendee`, which needs a parsable organiser that is not one of
  the account's addresses and not any local address (`incoming`), so it always takes the
  `own = false` path.

## Threat model

1. **An outside sender** who forges the From of a company (or uses a cheap account at a sending
   service) so that its mail shows that company's logo, as a seal of trust for phishing.
2. **A logged-in user** probing mail ids or making the server do work through `pictureUrl`.
3. **Anyone who controls text in a server notice** (remote server reply, invitation, calendar feed)
   and wants it under the UwUMail icon (DS-1).

## Findings

### SL-1 — Reply-To brand logo granted on the sending service's signature alone, BIMI included *(Medium, fixed)*

| Field | Content |
| --- | --- |
| ID | SL-1 |
| Severity | Medium |
| Component | `crates/uwumail-jmap/src/pictures.rs` `message_gate`, lines 152–160 (`34c1a209`) |
| Attacker & preconditions | Anyone with an account at a service on the webmail's/app's sending-service list (e.g. an own shop at a shop platform), whose display name contains the target brand's label and whose Reply-To is an address at the brand's domain. |
| Cause | When the requested address is not at the From domain (`brand`), the gate only checks that the address is in Reply-To and that a DKIM signature aligned with the **From** domain held, then returns `LogoGate { bimi: gate.website, website: gate.website }`. Nothing authenticates the brand's domain. The "From is a sending service" and "display name carries the brand" rules exist only in the clients (`brand.ts` `brandAddress`); the server applies the brand path to any From, including a freemail From (`picture_domain` is `None`, which also makes `brand` true). And a BIMI logo is handed out although the mail never passed DMARC for the brand's domain, contrary to `docs/sender-logos.md` ("BIMI: the mail must have DMARC pass"). |
| Impact | A mail the attacker sends through their own account at a sending service shows the brand's real logo — its BIMI mark, the strongest-looking one — in list and reading view. This is the forgery PR #122 is meant to stop, now with the server's stamp on it. Other clients or future ones that pick `pictureAddress` less strictly get it for any DKIM-signed mail. |
| Recommended fix | In `message_gate` line 160 return `LogoGate { bimi: false, website: … }` for the brand path. Grant `website` only when the brand's own domain signed too: `auth.dkim_pass_domains` contains a domain whose `registrable_domain` equals `picture_domain(email)` (shops with a configured sending domain have this second signature); otherwise nothing. If the looser rule is kept on purpose, at least move the client rule to the server (sending-service list + name check as in `brandAddress`, `From` picture domain must be `Some`) so the server, not the client, decides. Test: a mail from a listed service with a Reply-To of another brand and only the service's DKIM gets no BIMI logo. |
| Status | fixed in part in 0.51.0: the Reply-To brand path never grants BIMI (`pictures.rs` `message_gate`). The website icon on the sending service's signature alone stays for now (shop mail through Shopify and the like is rarely signed by the shop itself); moving the service list and the name match to the server is open. **Rest fixed after 0.51.0 (branch `fix/sender-logo-audit`):** the server picks the Reply-To brand by the clients' rule itself (`pictures.rs` `brand_address`: From at a listed sending service, `crates/uwumail-jmap/src/sending-services.txt`; the sender's name carries the brand's domain name; no mail provider, no other service); any other address that is not the From domain gets no company logo. The website icon on the service's own aligned signature stays, as decided. Test: `pictures::brand_tests`. |

### SL-2 — Reminders of subscribed or shared calendar events still count as the server's own notice *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | SL-2 |
| Severity | Low |
| Component | `crates/uwumail-jmap/src/calendar_alerts.rs` `fire_alert`, line 508 (`None => true`, branch `fix/ds1-system-notice`) |
| Attacker & preconditions | The publisher of a calendar feed a user subscribed to with "keep alarms" (`keep_alarms`) and an `ACTION:EMAIL` alarm in the feed, or with e-mail default alerts set on that calendar; or another local account that shares a calendar. |
| Cause | `own` is `true` whenever the event has no `ORGANIZER`. Feed events normally have none, and neither do events in a calendar another account shares (`record.owner_id != due.account_id`). Their title and location are then put under the UwUMail icon via `ingest_system_notice`. |
| Impact | Same as DS-1: chosen text under the server's icon, appearance only; links stay plain text. Needs a subscription with kept alarms or e-mail alerts, which is why it is Low. |
| Recommended fix | `own = organizer is own` or (`organizer.is_none()` and `record.owner_id == due.account_id` and the calendar is not a subscription, e.g. no row in `calendar_subscriptions` for `record.calendar_id`). Test: an `ACTION:EMAIL` alarm in a subscribed feed arrives without `uwuSystemNotice`. |
| Status | fixed after 0.51.0 (branch `fix/sender-logo-audit`): a reminder counts as the server's notice only for an event without organizer in a calendar of the account's own that no feed, address book or built-in calendar fills (`Store::calendar_is_subscribed`, `calendar_alerts.rs` `fire_alert`). Test: `calendar_features::the_server_fires_alerts_as_pushes_and_mails` (a mail alert on a calendar shared by someone else arrives without `uwuSystemNotice`). |

### SL-3 — Every picture request with `message=` reads the whole mail *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | SL-3 |
| Severity | Low |
| Component | `crates/uwumail-jmap/src/pictures.rs` `message_gate`, line 156 (`inner.store.blob(&record.blob)`); webmail `src/lib/queries.ts` `senderPictureKey` (one query per address **and** mail) |
| Attacker & preconditions | A logged-in user (or simply a mailbox with large mails). |
| Cause | Only the first 64 KiB are parsed, but the full blob is loaded (and decrypted, where blobs are sealed) first. The webmail now requests a picture per thread row and per opened mail, instead of once per address, and the gate is not cached. |
| Impact | A list of threads with large attachments loads many MB per page view; scripted requests over all own mail ids make the server read the whole mailbox repeatedly. Own data only, no cross-account effect. |
| Recommended fix | Add a store read of the first 64 KiB of a blob (or keep the gate per `(account, email id)` in a small in-memory cache, it never changes after delivery) and use it in `message_gate`. Skip the blob read entirely when `record.smtp_delivered` is false, since `logo_gate` then allows nothing anyway. |
| Status | fixed after 0.51.0 (branch `fix/sender-logo-audit`): `message_gate` reads only the first 64 KiB (`Store::blob_prefix`, `uwumail_assist::LOGO_GATE_BYTES`) and none at all for mail this server did not deliver. Test: `blobs::tests::a_prefix_is_read_without_the_rest`. |

### SL-4 — Gating depends on the client sending `message=` *(Informational, fixed in the clients)*

| Field | Content |
| --- | --- |
| ID | SL-4 |
| Severity | Informational |
| Component | `crates/uwumail-jmap/src/remote.rs` `picture` (`gate = None` without `message`) |
| Cause | By design, a request without `message=` answers as before (composer, contacts). Clients that do not yet send it — the UwUMail app until it adopts this — still show a company logo for a forged From. Mail in a shared mailbox and fetched mail (not `smtp_delivered`) gets no company logo at all (fail-closed). |
| Recommended fix | Send `message=` from the app wherever a mail's sender is shown; then consider answering company logos without `message=` only for addresses in the reader's own contacts or sent mail. |
| Status | fixed in the clients: the webmail sends `message=` from list and reading view since 0.51.0 (Webmail #61); the app does from UwUMail-Client `feat/sender-logos` (#88, after v0.13.0-beta.9): through the server the mail is on, by its id there, and `message=none` for a mail no UwUMail server can check (IMAP, other providers), which gets no company logo from the server. Open: answering company logos without `message=` only for known addresses, and the app's own lookups for accounts without any UwUMail server, which can't check a mail at all. |

### SL-5 — Person pictures are not gated by the mail's authentication *(Informational, fixed)*

| Field | Content |
| --- | --- |
| ID | SL-5 |
| Severity | Informational |
| Component | `crates/uwumail-jmap/src/pictures.rs` `resolve`, step d (Libravatar) |
| Cause | Pre-existing and documented ("people's pictures are not gated"): a forged From of a person with a Libravatar picture shows that person's picture. Contact photos and people of this server are the reader's own data; Faces already need DMARC-aligned mail. |
| Recommended fix | With `message=`, take the Libravatar step only when the mail's `from_verified`-equivalent holds (DMARC pass or aligned DKIM, as for the website icon). |
| Status | **fixed after 0.51.0.** With `message=`, step d (Libravatar) runs only when the mail passed DMARC or carries a From-aligned DKIM signature (the logo gate's `bimi` or `website`), never for a shop's Reply-To address; `message=none` gets none. Without `message` it answers as before. Contact photos, people here and Faces stay ungated (the reader's own data, resp. already DKIM-bound). Test: `pictures::a_company_logo_needs_the_mail_to_authenticate` (forged From and failed DMARC: 404; DMARC pass: photo). |

## Fixes

SL-1 was fixed in part before the release (no BIMI on the Reply-To path). The rest of SL-1 should be fixed before company logos are presented as a sign of
authenticity; SL-2 to SL-5 do not block the release.
