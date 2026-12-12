# Security audit — shop mails through platforms (Shopify, Sendcloud), 0.47.1

A security pass over reading shop mails that shop and shipping platforms send as shipments, on
branch `feat/paket-shop-mails` (PR #112), scope `git diff v0.47.0..HEAD`:

- `crates/uwumail-labels/src/shipment.rs`: `platform_number`, `is_platform`, `PLATFORM_DOMAINS`,
  the Reply-To shop in `merchant_of`, new `NUMBER_KEYS`, status and cart words, `confirmed_order`;
- `crates/uwumail-labels/src/detect.rs`: `own_number` (DHL SSCC `00340433…`);
- `crates/uwumail-labels/src/mail.rs`: `reply-to` among the kept headers.

Read for context, unchanged: `crates/uwumail-store/src/shipments.rs` (`record_mail`,
`same_merchant`), `crates/uwumail-smtp/src/labels.rs`, `crates/uwumail-smtp/src/parcels.rs`
(`cross_check`), `crates/uwumail-smtp/src/spam/parcels.rs` (`PARCEL_BAD_NUMBER`).

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review only;
the fixes were then tested (`cargo test -p uwumail-labels -p uwumail-smtp`).

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| Low | 2 (SP-1, SP-2) | 2 | 0 |
| Informational | 3 (SP-3 to SP-5) | 2 (SP-3, SP-4) | 1 (SP-5, documented) |

Unauthenticated mail creates no card from a platform link: platform numbers are read only from
authenticated mail, and `cross_check` never sees them. No panic or slow path on hostile input.

## Findings

### SP-1 — Platform mail without a display name: the Reply-To shop could merge different shops' orders *(Low, fixed)*

- **Ort:** `merchant_of` (`shipment.rs`); `record_mail` → `order_of`/`of_shop` (`shipments.rs`).
- **Ursache:** the shop was the label before the last dot of an unauthenticated Reply-To host:
  freemail and helpdesk domains gave many shops one name (`gmail`), a multi-part suffix gave `co`, a
  host without a dot gave no shop at all, and a mail without a shop joins every card with that order
  number (Shopify numbers are small and collide across shops).
- **Fix:** the registrable domain (`psl`) of a Reply-To with exactly one address, never freemail or
  another platform; otherwise the platform's own name, never none. Tests: `localhost`, `gmail.com`,
  two addresses.

### SP-2 — Broader DHL SSCC prefix *(Low, fixed)*

- **Ort:** `own_number` (`detect.rs`).
- **Ursache:** `0034043…` counted ten GS1 company-prefix blocks as DHL; only `00340433` and
  `00340434` are seen. Another company's SSCC became a DHL card and spent DHL lookups.
- **Fix:** only `00340433` and `00340434`. Test: `00340430…` is no DHL number. The check digit is
  still only checked by the spam rule (known limitation in docs/labels.md).

### SP-3 — Platform numbers vouched without a carrier *(Informational, fixed)*

- **Ort:** `shipment_of`, `vouched`.
- **Ursache:** any platform link vouched for bare digits beside a carrier name, even when none of
  its numbers was kept.
- **Fix:** only a platform number that was kept vouches.

### SP-4 — Generic „ist bestätigt“ *(Informational, fixed)*

- **Ort:** `STATUS_WORDS` (`shipment.rs`).
- **Ursache:** „ist/wurde bestätigt“ anywhere in the mail (an appointment, an address) made an
  *ordered* status; „bald versandbereit“ read as shipped.
- **Fix:** `confirmed_order` reads it only in the subject next to „Bestellung“/„Auftrag“; „bald“ and
  „in kürze“ are promise words.

### SP-5 — An authenticated platform domain does not identify the shop *(Informational, open)*

- **Ort:** `from_trusted` → `Facts.authenticated`; `shipment_of`, `record_mail`.
- **Ursache:** every Shopify or Sendcloud tenant sends authenticated as the platform.
- **Impact:** no more than anyone with an own authenticated domain already has.
- **Fix:** documented in docs/labels.md, „Known limitations“. Later, if needed: done statuses on
  existing cards only from the carrier or a lookup.

## Checked, nothing found

- Panics and slicing: `merchant_of`, `is_platform`, `Url::split`, `percent_decode`, `said`,
  `own_number` work on chars or whole words, indices are guarded.
- Header parsing: Reply-To is cut (1,000 characters, 20 headers, the first one only).
- Slow paths: linear over the capped links and text.
- Look-alike hosts (`aftership.com.evil.test`, `evilaftership.com`, `https://aftership.com@evil.test/`)
  are no platforms.
- Cart words only remove cards; numbers are still read for `cross_check`.
- A later *ordered*/*shipped* never moves a card back (`moves_to`).
