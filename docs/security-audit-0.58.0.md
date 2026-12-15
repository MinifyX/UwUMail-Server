# Security audit — contact photo crop, tracker blocker, rule check, spam admin over JMAP, 0.58.0

A security pass over what 0.58.0 adds since 0.57.1. Scope when it was taken:

- `git diff v0.57.1..63f36d8b -- . ':!Cargo.lock' ':!web/pnpm-lock.yaml'`:
  - Apple `X-ABCROP-RECTANGLE` contact photo cropping: `contact_photos.rs` `crop_of`/`contact_photo`
    (`crates/uwumail-store`), `profile_pictures::crop_contact_photo`/`cropped`
    (`crates/uwumail-smtp`), `pictures::resolve` step a (`crates/uwumail-jmap`);
  - tracking-pixel blocker: `crates/uwumail-smtp/src/trackers.rs`, `egress.trackers*` in `egress.rs`
    and the portal settings (`settings.rs` `check_value`), the proxy's refusal in `remote.rs`
    `image`/`sizes`, `trackers` in the session and its state, `blockTrackers` user setting;
  - rule check: `crates/uwumail-smtp/src/rule_check.rs`, the portal routes
    `/api/{admin,account}/spam/rules/{findings,check}` and `hint` on the list (`routes/rules.rs`),
    `Store::add_rule` and `RuleQuery::only` (`crates/uwumail-store/src/rules.rs`);
  - `urn:uwumail:jmap:spamadmin` (`methods/spam_admin.rs`, `SpamSettingsAccess`,
    `routes/settings.rs` `JmapSpamSettings`), including the full-login requirement (PR #142);
  - `SenderList/findings` and `SenderList/check` (`methods/senders.rs`);
  - the portal's rule panel and findings (`web/src/features/spam/rules/`) and the tracker fields on the
    VPN page — only for XSS and data leaving the browser.

For context `auth.rs` (credential forms, bearer and session logins), `dispatch` in `methods/mod.rs`
(masked-only, DAV and sharing gates), `sender_lists.rs` `specificity_of`, `egress.rs` connection
setup (resolution and address checks), `avatars.rs` `linked_photo` and `docs/oauth.md` were read.

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review, plus the
fixes' unit tests and the full CI commands.

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| High | 0 | 0 | 0 |
| Medium | 0 | 0 | 0 |
| Low | 2 (RC-1, RC-2) | 2 (before 0.58.0) | 0 |
| Informational | 5 (RC-3 – RC-7) | 1 (RC-3, before 0.58.0) | 4 (RC-4 – RC-7, by design or later) |

Checked and fine:

- **Who reaches `spamadmin`.** `dispatch` maps `SpamRule/*` and `SpamSettings/*` to `SPAMADMIN`, needs
  it in `using`, and `check_admin` then refuses anyone who is not `Role::Admin`, any call in a shared
  account (`ctx.shared`) and app passwords (`app:`); since RC-3 also AI assistants (`mcp:`). Masked-only
  OAuth apps never get past the masked-only gate at the top of `dispatch`. The session shows the
  capability under the same conditions; the check runs on every call, not only in the session.
- **People's lists stay out of `SpamRule`.** `get` and `admin_rule` (update, destroy) drop any rule
  with an account scope (`notFound`); `query` only reads `ServerAndDomains`, one domain or the server;
  `parse_scope` takes `server` or `domain:<an existing domain>` only, so neither a create, an update
  nor a check can move a rule onto a person's list. `SpamRule/findings` shows people's rules to admins,
  as the portal's admin view already does.
- **What a person learns from the rule check.** `rules_for` gives a person their own list, the
  server's and their login domain's — never another person's. `findings_for`/`check_for` keep only
  findings about their own rules (or the candidate), drop conflicts with server/domain allows
  (`shown_to`) and strip id, list and kind of a server/domain rule (`redacted`). `except` only leaves a
  rule out of the comparison.
- **SpamSettings.** Only the twelve keys in `SPAM_SETTING_KEYS` are accepted; values go through the
  portal's own `merge_changes`/`check_value`, `backend.apply`, `save_overlay` and change log
  (`audit_as`, with the JMAP client's address). File-locked keys stay locked.
- **Rule check panics.** No byte-index slicing on user text: `suffixes` slices after an ASCII `.` found
  by `match_indices`, globs are split with `split`/`split_once`. `masked` clamps the prefix to the
  address width and handles 0, so a stored `/999` or `/0` neither overflows a shift nor panics;
  `specificity_of` caps pattern lengths. `ranks_between` slices at a `partition_point`.
- **`RuleQuery::only`.** Ids are `i64`s formatted into the SQL text, never strings from the client; an
  empty list gives `IN ()`, which SQLite answers with nothing (tested).
- **Crop arithmetic.** The four `X-ABCROP-RECTANGLE` numbers are parsed as `i32` and widened to `i64`,
  so `h - y - height` and `x + width` cannot overflow; the rectangle is clamped to the photo and an
  empty one gives the uncropped photo; `crop_imm` gets only values inside the picture. A malformed
  parameter (missing parts, text, width or height ≤ 0) means no crop.
- **Huge photos.** Cropping decodes through the same `decode` as uploads: 8000 × 8000 at most and a
  `max_alloc` limit, on the blocking pool, one at a time (`DECODING`); a linked photo is fetched with
  `MAX_LINKED_PHOTO_BYTES`. The cropped result is at most 512 px.
- **Tracker patterns.** `parse_pattern` caps a pattern at 100 bytes, allows lower-case DNS names (with a
  dot) or `*` with a path of 3 or more, and no `?`, `#` or `*` in the path; the portal caps the list at
  100 entries. `matches` parses the URL, accepts only http(s), compares the lower-cased host without a
  trailing dot by label suffix and the raw path by prefix; no slicing, no regex. The session carries
  only the admin's policy, which every reader can know anyway.
- **SSRF/egress and DNS.** The tracker check only ever refuses; it adds no fetch. Picture fetches still go
  through `Egress`, which resolves names itself, checks every resolved address (public only) on each
  connection and redirect, and only then connects or hands the address to the proxy — so DNS answers
  that change between check and connection do not reach the network inside.
- **Reverse proxy (Caddy).** No new paths outside `/jmap` and `/api`, no new trusted headers; the audit
  address of JMAP changes comes from the same `ClientInfo` the portal uses, which only believes
  forwarded headers from the configured proxies.
- **Portal UI.** Rule values, findings and tracker patterns are rendered as React text; no raw HTML and
  no new requests leave the browser.

## Threat model

1. **A logged-in person** making the server work for them through the rule check or picture requests,
   or trying to learn the server's, a domain's or other people's rules.
2. **A leaked device credential** of an admin (app password, assistant connection, third-party OAuth
   app) used to change the spam filter.
3. **A sender** who wants a tracking pixel fetched although the admin enforces blocking.

## Findings

### RC-1 — A person's rule check runs over the whole server's and domain's lists *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | RC-1 |
| Severity | Low |
| Component | `crates/uwumail-smtp/src/rule_check.rs` `findings_for` (`63f36d8b`); callers `routes/rules.rs` `list`/`all_findings`, `senders.rs` `findings` |
| Attacker & preconditions | Any logged-in person, on a server whose admin keeps long server or domain lists (up to `SENDER_LIST_ADMIN_LIMIT` = 10,000 each). |
| Cause | `findings_for(.., Account)` computed every finding over all loaded rules — including every server and domain rule against each other — and only then kept those about the person's own rules. A pattern entry is compared with every mail entry of its scope (`near`, marked `shortcut:`), so the work grows with the square of the admin's lists, on the async runtime, on every page of the person's rule list and every `SenderList/findings`. |
| Impact | Scripted list requests by one person tie up runtime threads for everyone, in proportion to the admin's lists, not their own. |
| Recommended fix | Run `about` only for the entries in the person's own scope; the others are still compared with. |
| Status | **fixed before 0.58.0** (`findings_in` with a scope filter). Test: `rule_check::tests` random lists now also assert that a person's view equals the old full check filtered to her rules. |

### RC-2 — Cropping contact photos can starve the server's single picture decoder *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | RC-2 |
| Severity | Low |
| Component | `crates/uwumail-smtp/src/profile_pictures.rs` `crop_contact_photo` (`DECODING.acquire()`), called from `pictures::resolve` for every picture request of a contact with an Apple crop |
| Attacker & preconditions | A logged-in person with contacts whose cards carry large photos (up to 8000 × 8000) and `X-ABCROP-RECTANGLE`. |
| Cause | The crop is not cached: each picture request decodes, crops and re-encodes the photo, and waits without limit for the one server-wide `DECODING` permit that profile picture uploads use too. Requests with distinct addresses bypass the browser cache. |
| Impact | One person can keep the decoder busy and make everyone's profile picture uploads and contact photos wait indefinitely; requests pile up waiting. No data exposure. |
| Recommended fix | Wait at most a short time for the permit and show the uncropped photo otherwise (the existing fallback when a crop fails). Later, if needed, crop once per card and keep the result. |
| Status | **fixed before 0.58.0**: `crop_contact_photo` waits at most 2 s (`CROP_WAIT`), then answers with the whole photo. Test: `profile_pictures::tests::cropping_does_not_queue_behind_busy_decoding`. |

### RC-3 — An AI assistant's connection counted as a full login *(Informational, fixed)*

| Field | Content |
| --- | --- |
| ID | RC-3 |
| Severity | Informational |
| Component | `crates/uwumail-jmap/src/auth.rs` `is_full_login` (`!credential.starts_with("app:")`) |
| Cause | MCP logins carry `mcp:<connection>` and were therefore "full". Today the MCP tools only send fixed method calls, so an assistant cannot reach `SpamRule/*`; any future generic JMAP tool would have given an admin's assistant the spam filter. |
| Recommended fix | Treat `mcp:` like `app:`. |
| Status | **fixed before 0.58.0**. Test: `auth::tests::app_passwords_and_assistants_are_no_full_login`. |

### RC-4 — Third-party OAuth apps of an admin count as a full login *(Informational, open by design)*

| Field | Content |
| --- | --- |
| ID | RC-4 |
| Severity | Informational |
| Component | `auth.rs` `is_full_login` (`oauth:<grant>` is full); `docs/oauth.md` (open registration, RFC 7591) |
| Cause | The full-login rule keeps device credentials away from the spam filter, but an OAuth grant is also a token kept on a device, and any app may register itself. An admin who signs a third-party mail app in through OAuth hands it `SpamRule/set` and `SpamSettings/set`. |
| Impact | Needs the admin's own consent in the browser; the change log names the admin. Documented as intended in `docs/jmap-spam-admin.md` (the UwUMail apps sign in with OAuth). |
| Recommended fix | If wanted later: a separate OAuth scope (e.g. `spamadmin`) that only the UwUMail apps ask for, or a short re-login window for admin methods. |
| Status | open, by design. |

### RC-5 — The admin's rule check runs over every list on the async runtime per page *(Informational, open)*

| Field | Content |
| --- | --- |
| ID | RC-5 |
| Severity | Informational |
| Component | `routes/rules.rs` `list` (findings on every page load, also without `hint`), `spam_admin.rs` `query` (`hasFinding`) and `findings` |
| Cause | For admins `rules_for` loads all rules, every person's included, and `findings` checks all of them synchronously in the request task. |
| Impact | Only admins can trigger it; on servers with many people with long lists a page load takes long and holds a runtime thread. |
| Recommended fix | Run the check in `spawn_blocking`, and compute it only when the page shows hints or keep it for a few seconds per state. |
| Status | open (admin-only). |

### RC-6 — Enforced tracker blocking only looks at the first address *(Informational, open by design)*

| Field | Content |
| --- | --- |
| ID | RC-6 |
| Severity | Informational |
| Component | `remote.rs` `refused_tracker`; `trackers.rs` `matches` |
| Cause | The proxy checks the URL it is asked for, not where a redirect leads, and compares the path as the URL parser writes it (percent-encoding kept). A sender can always choose an address no list knows. |
| Impact | Blocking is a privacy aid against the big sending services, not a boundary; what is fetched still goes through the proxy, so the reader's address never leaks. |
| Recommended fix | None needed; if wanted, run `matches` on each redirect target in the picture fetch too. |
| Status | open, by design (`docs/jmap-remote.md`, "Trackers"). |

### RC-7 — People learn the server's and the domain's blocks that override them *(Informational, by design)*

| Field | Content |
| --- | --- |
| ID | RC-7 |
| Severity | Informational |
| Component | `rule_check.rs` `Finding::shown_to`/`redacted`, `SenderList/check` |
| Cause | A redundant or ineffective finding names the value and scope of the server or domain rule behind it, so a person can test candidates (a wide allow names up to `MAX_PARTLY` = 3 overlapping blocks per call) and read out the blocks that apply to them. Allows up there stay hidden. |
| Impact | The block lists act on that person's mail anyway; nothing of other people's lists is shown. |
| Recommended fix | None needed; if admins want block lists private, show "a server rule" without the value. |
| Status | open, by design (`docs/jmap-senders.md`). |

## Fixes

RC-1 to RC-3 were fixed on `release/0.58.0` before the release. RC-4 to RC-7 do not block the release.
