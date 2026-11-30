# Security audit — 0.40.0, shipments rework, merging, "no parcel" memory (migration 0102)

Scope: the change since 0.39.x on `release/0.40.0` (`git diff main...release/0.40.0` plus the uncommitted working tree). That is the rules and check digits in `crates/uwumail-labels/src/shipment.rs` and `detect.rs`, `from_model` and the prompt in `crates/uwumail-assist/src/shipments.rs` and `prompts.rs`, `record_mail`, merging, `destroy_shipment`, the ignore list and pruning in `crates/uwumail-store/src/shipments.rs`, migration 0102, `crates/uwumail-jmap/src/methods/shipment.rs` with its registration in `mod.rs` and `sharing.rs`, and the contract in `docs/jmap-shipments.md`.

Done with Claude, not an independent firm; it reads the code and does not replace a penetration test. Nothing was run for the review (no build, no tests, no `cargo audit`).

## Summary

| Severity | New | Fixed | Accepted / open |
|---|---|---|---|
| High | 0 | 0 | 0 |
| Medium | 1 | 1 | 0 |
| Low | 3 | 2 | 1 |
| Info | 3 | 0 | 3 |

The threat model is the one in `docs/security-audit-0.38.0.md`: a stranger controls everything in an unauthenticated mail. "Authenticated" (`from_trusted`) only says the From domain is aligned; a stranger can have that for a domain of their own.

## Findings

### S-1 — A stranger's authenticated mail can take over a waiting order card (medium, fixed)

- **Where:** `waiting_order` in `crates/uwumail-store/src/shipments.rs:703-715` (used at :763), fed by `merchant_of` in `crates/uwumail-labels/src/shipment.rs:1056` and by the model's merchant in `from_model` (`crates/uwumail-assist/src/shipments.rs`).
- **Cause:** the rule is meant for a carrier's mail that names the shop but no order. It only checks `authenticated`, which any sender passes for its own domain. The merchant comes from the From display name (or the mail text on the model path), and `same_merchant` (:312) matches on a word subset. So a mail from any domain that names a shop the person has an open order with, carries a number with a valid check digit and no order reference, attaches to that order card: it sets number, carrier, status (also "delivered"), pickup and, as the newest mail, the shop tracking link (:861). The real shop's later shipping mail then makes a card of its own, and the person follows the stranger's number and link.
- **Fix:** use `waiting_order` only when the sender is the carrier itself: pass `carrier_sends` (shipment.rs:319) through `ShipmentFacts`, or check `Carrier::of_host` of the sender's domain in the store, and never for answers from the model. Do not overwrite `shop_tracking_url` from such a match. Add a test with a non-carrier sender naming the shop.

### S-2 — Migration 0102 loses cards older than its 30-day read-back (low, fixed)

- **Where:** `crates/uwumail-store/src/migrations/0102_shipments_rework.sql`, the delete and the final `INSERT INTO shipment_rescans` (:45).
- **Cause:** it deletes mail-made cards of any age (open ones live up to 60 days, done ones 30 days past their last status), but queues a rescan of only the last 30 days. Open parcels whose mails are 30 to 60 days old disappear on upgrade, and cards whose order mail is older than 30 days come back without order and shop. 0100 read back from the oldest deleted card instead.
- **Fix:** start the rescan per account at the oldest `first_at` of the cards it deleted (as 0100 does), capped at 90 days, or delete only cards whose mails all fall within the read-back window.

### S-3 — "Never from this sender" also catches the carrier and every other sender on the card (low, partly fixed: carrier addresses are skipped; unauthenticated senders are still remembered)

- **Where:** `destroy_shipment` with `ignore_senders` in `crates/uwumail-store/src/shipments.rs:1266-1271`; contract in `docs/jmap-shipments.md:223`.
- **Cause:** every From address of every mail on the card, merged parts included, is remembered without end and without regard to authentication. A carrier's notification address ends up on the list and then silently drops that carrier's parcels from every shop; a forged From is remembered as written. The person only meant the shop.
- **Fix:** skip senders whose domain is a carrier (`Carrier::of_host`) and remember only authenticated senders, or let the client send the senders it showed and the person ticked.

### S-4 — An order tombstone blocks that order reference for every shop (low, open)

- **Where:** `ignore(tx, account_id, "order", …)` in `destroy_shipment` (:1259) and its check in `record_mail` (:647).
- **Cause:** order references are short and shop-local. Deleting one shop's card suppresses another shop's order with the same reference for 90 days.
- **Fix:** key the tombstone on merchant and reference (or require `same_merchant` on the check).

### S-5 — A delegate sees merged parts of mails they cannot read (info, open)

- **Where:** `to_json`, `merged` in `crates/uwumail-jmap/src/methods/shipment.rs:178`; `allowed()` at :52.
- **Cause:** `allowed()` admits a card when one of its mails is readable and drops unreadable events, but the merged parts' numbers, shop, order and links, and the parent fields filled from them, are shown in full. Same policy as before for a card's own fields, now over more mails.
- **Fix (optional):** drop parts none of whose mails the delegate can read.

### S-6 — `without_progress_bar` recurses once per bar (info, open)

- **Where:** `crates/uwumail-labels/src/shipment.rs:469`.
- **Cause:** each progress bar found costs one recursion level and a full copy of the rest of the text, so many bars in one mail mean deep recursion and quadratic copying. The text cap bounds it; not measured.
- **Fix:** make it a loop that builds one `String`.

### S-7 — The committed UPS check-digit test asserts the wrong thing (info, open)

- **Where:** `crates/uwumail-smtp/src/spam/parcels.rs:184` in the committed branch.
- **Cause:** the assertion contradicts the line above it and would fail; the uncommitted working tree has the right number. Not a security issue, but CI on the branch is red until it is committed.
- **Fix:** commit the working-tree change.

## Checked and fine

- `Shipment/ignored` is not in `SHARED_METHODS` (`sharing.rs:42-47`), so delegates are refused; its list and `remove` (at most 500 ids) are scoped by account and kind `sender`.
- In shared accounts every merge target goes through `may_change` (read and write on its mails' mailboxes), and `onDestroyIgnoreSenders` is ignored.
- The store checks `account_id` and `merged_into IS NULL` on merge; unmerge only reaches the card's own children. Depth stays 1 (children are flattened, a merged card cannot be a target), its own id is refused, at most 50 per update, and a bad id rolls the whole update back.
- `merged_into … ON DELETE CASCADE` works (foreign keys are on); prune and the per-account room respect parents; changes of a child are reported on its parent, and modseqs are consistent in merge, unmerge and the migration.
- All new SQL uses parameters; the only `format!` takes constant column names.
- `check_digit_holds` (UPS 1Z, S10) checks length and ASCII before indexing; `shop_in_subject` slices at `find` results; no panics on non-ASCII input.
- Tombstones grow only by the person's own deletes; all but `sender` expire after 90 days; the new lookups are indexed (`shipment_ignored` unique on account, kind, value).
- Model answers: numbers and order must appear literally in the mail and pass the check digit, the merchant must appear in the mail, an order-only answer needs a status, and a status the rules read wins. A prompt injection can at most set fields from the same mail, except through S-1.
- `forget_junk_mail` now matches source `ai` (it matched nothing before).
- The rescan queued for every account mirrors 0096 and uses the rules only, so it costs no model calls.
- Cards made by hand (`client` event), titled and hidden cards survive the migration.

## Dependencies

No dependency changes in this release; `cargo audit` was not run for this review.
