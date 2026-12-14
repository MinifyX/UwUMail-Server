# JMAP extension: receipts („Belege“)

Payments, invoices and refunds read from the mail people get anyway (PayPal, Stripe, Klarna, shops'
invoices): amount, payee, how it was paid, numbers. A receipt joins the order's
[shipment](jmap-shipments.md) when they belong together (order + invoice + payment + parcel = one
entry). Receipts can be marked as business, exported per month or year (CSV, ZIP with PDFs) and
business receipts are protected against loss: deleting one keeps it 30 days, and its mail stays
readable for the receipt even when the mail itself is deleted.

Everything happens on the server and without AI, with the rules in
[labels.md](labels.md#receipts), only for mail whose sender is authenticated (the same rule as
shipments and codes: DKIM pass aligned with the From domain, DMARC where the domain publishes it,
only the server's own Authentication-Results). Links are never opened.

## Capability

`urn:uwumail:jmap:receipts` in `capabilities` (empty object) and in the `accountCapabilities` of
the person's own account:

```json
"urn:uwumail:jmap:receipts": { "graceDays": 30, "retentionYears": 10, "exportFormats": ["csv", "zip"] }
```

Switched on with shipments (`shipments.enabled` for the server, the account's shipment setting):
receipts are part of the same „Pakete & Belege“ setting. Switched off, the capability and the
`Receipt` methods are gone (`accountNotSupportedByMethod`) like shipments', but unlike shipments the
receipts are kept, not deleted: business receipts must not vanish by a setting. They are back when
it is switched on again.

## Receipt

```json
{
  "id": "r12",
  "kind": "payment",
  "amount": 2600,
  "currency": "EUR",
  "payee": "Beispielhandel-Nord",
  "payeeAddress": "paypal@shop.example",
  "provider": "paypal",
  "method": "Mastercard ••1234 + PayPal-Guthaben",
  "transactionId": "1AB23456CD7890123E",
  "orderRef": "GEWE0000/GEWA10000000001",
  "invoiceRef": null,
  "date": "2026-12-12",
  "business": false,
  "merchantRemembered": false,
  "shipmentId": "s7",
  "emailIds": ["e42"],
  "documents": [{ "emailId": "e42", "blobId": "B…", "name": "Rechnung_RE-1.pdf", "type": "application/pdf", "size": 48211 }],
  "trashedAt": null,
  "purgeAfter": null,
  "created": "2026-12-12T12:01:00Z",
  "updated": "2026-12-12T12:01:00Z"
}
```

| Property | |
| --- | --- |
| `kind` | `payment`, `invoice` or `refund` |
| `amount` | minor units (cents), negative for a refund |
| `currency` | ISO 4217 (`EUR`, `USD`, `GBP`, `CHF`) |
| `payee`, `payeeAddress` | who was paid, as the mail names them; the payee's address when a payment service names it |
| `provider` | `paypal`, `stripe`, `klarna` or `null` |
| `method` | how it was paid, as shown text, or `null` |
| `transactionId`, `orderRef`, `invoiceRef` | as read, upper case, or `null` |
| `date` | `YYYY-MM-DD`: the day the mail names, else the day it arrived (person's time zone) |
| `business` | marked as business (by hand, or because `merchantRemembered`) |
| `merchantRemembered` | new receipts of this payee are marked business by themselves |
| `shipmentId` | the shipment it belongs to, or `null` |
| `emailIds` | its mails that are still there, oldest first (a payment and the shop's invoice for the same order are one receipt) |
| `documents` | the PDF attachments of its mails (by content, `%PDF-`; at most 20 per mail). A business receipt keeps them when the mail is deleted (`emailId` becomes `null`), any other receipt loses them with the mail. `blobId` is the mail's part (`p<hash>_<part>`, downloadable as usual, also after the mail is gone) |
| `trashedAt`, `purgeAfter` | set while a deleted business receipt waits in the trash (UTC dates) |

### How mails become receipts

- Only mail the spam filter did not doubt, with an authenticated sender, at delivery; and the look
  back of [`Shipment/rescan`](jmap-shipments.md#shipmentrescan), which reads receipts too (its count
  is of parcels only). After the update that brought receipts, the last 30 days of every account
  with shipments on are read once.
- One mail is one receipt at most; reading it again (rescan) only fills in what is missing. The same
  message in two folders (two emails, the same content) is one receipt with both mails.
- Two receipts are one when their transaction ids match, or when one is a payment and the other an
  invoice and their order numbers match (compared upper case, letters and digits only; a number
  with `/` matches each of its parts of four characters or more). Two payments with the same order
  number stay two (a split payment). Receipts in the trash join nothing. A shop's invoice
  and the PayPal payment for the same order are thus one receipt with two mails; the payment's
  amount and method win, the invoice's number and PDF are added. A refund stays its own receipt and
  links the same shipment.
- **Joining a shipment**: by order number first; else the payee is the shipment's shop (the same
  shop-name rule as shipments) or the payee address's domain is the domain of a mail of the
  shipment, and the receipt's date is at most 3 days from the shipment's first mail. With two
  candidates it stays on its own. A shipment that arrives later finds its receipt the same way
  (receipts of the last 90 days without one). A receipt whose `shipmentId` the person set (or set to
  `null`) is left alone by these rules. When the shipment is deleted, `shipmentId` becomes `null`.
- A **business** receipt (also one in the trash) keeps its mails' message blobs and PDF
  attachments: deleting a mail (also emptying the trash, IMAP expunge) removes the mail as usual,
  but the receipt still exports it, and the message keeps counting against the account's quota
  (`used_bytes`) as long as it is kept. These blobs, and their size in the quota, are released when
  the receipt itself goes, or when it is no longer business.
- Any **other** receipt lets go of a mail when the mail is deleted: the mail and its PDFs are gone
  (the blob counts against nobody's quota any more), the receipt stays with its own fields (amount,
  payee, numbers, date) but without that mail, its PDFs and its subject. Marking a receipt business
  later keeps only the mails that are still there.
- The mails of a deleted receipt make no receipt again for 90 days (so a look back does not bring
  it back). An account keeps at most 20000 receipts; mail beyond makes none.

## Shipment

Shipments gain `receipts` (since this feature; apps that do not know it lose nothing):

```json
"receipts": [{ "id": "r12", "kind": "payment", "amount": 2600, "currency": "EUR", "method": "PayPal", "invoice": true }]
```

`invoice` is `true` when the receipt has a PDF document; `method` is the payment service
(`PayPal`, `Stripe`, `Klarna`), else the receipt's method. Receipts in the trash are left out.

## Methods

| Method | |
| --- | --- |
| `Receipt/get`, `Receipt/changes` | as in RFC 8620 |
| `Receipt/query` | filter and sort, below |
| `Receipt/queryChanges` | always `cannotCalculateChanges` |
| `Receipt/set` | update, destroy, below (no create) |
| `Receipt/export` | CSV or ZIP as a blob to download |

Changes come as the data type `Receipt` like `Shipment`. Shared accounts: as for shipments (seen when
all its mails that are still there are readable, one without any by the Inbox), `Receipt/export`
only on the person's own account. Whoever sees a receipt downloads its documents and kept mails,
also those of deleted mail; `Shipment.receipts` lists only the receipts the caller sees.

### Receipt/query

`filter` conditions: `after`, `before` (`YYYY-MM-DD`, inclusive / exclusive, on `date`), `business`
(bool), `kind`, `text` (in payee, payee address, numbers, method), `emailId` (the receipt of one mail,
for the card above a mail), `shipmentId`, `trashed` (bool; default `false`: trashed receipts only when
asked). `sort` by `date` (default, newest first) or `amount`. Unknown conditions are
`unsupportedFilter`, a day that is not `YYYY-MM-DD` too.

### Receipt/set

- **create** is `forbidden`: receipts come from mail.
- **update**: `business` (bool), `merchantRemembered` (bool: remember or forget the payee; payees
  are remembered by their name in lower case, words only, together with the registrable domain of
  the payee address or, without one, of the receipt's first sender, so another sender of the same
  name is another payee; without a name by the payee address; remembering
  also marks this receipt business unless the same patch sets `business`; a receipt without payee is
  `invalidProperties`), `shipmentId` (a shipment the caller sees, or `null` to unlink),
  `restore: true` (back from the trash).
- **destroy**: a receipt that is not business is deleted at once, its blobs released. A business
  receipt goes to the trash: `trashedAt` now, `purgeAfter` now + `graceDays`; it is deleted for good
  by the server after `purgeAfter`. Destroying a receipt that is already in the trash is `forbidden`
  until `purgeAfter` (the description names the date). Apps confirm twice and say that business
  receipts must be kept up to 10 years (GoBD); the server does not lock them for that long.

### Receipt/export

`{ "accountId", "after": "2026-01-01", "before": "2027-01-01", "business": true, "format": "zip" }`
answers `{ "accountId", "blobId", "type", "size", "name" }` for download (`belege-2026.zip`).
`business` omitted exports all; receipts in the trash are never exported. `after`, `before`,
`business` are optional, `format` is required. Names: `belege-2026` for a calendar year,
`belege-2026-12` for a month, else `belege-<first day>_<last day>` (or `belege-ab-…`, `belege-bis-…`,
`belege`). At most 2000 receipts and 100 MB per export (`requestTooLarge` beyond, checked by the
stored message sizes before anything is read). The server writes one ZIP at a time, in memory
(an upload is stored from one piece); another waits up to 10 seconds, then gets
`serverUnavailable` („try again in a minute“). The blob is an upload of the person's own account
(kept 24 hours, counted against the upload budget: `overQuota` when it does not fit). On someone
else's (shared) account `forbidden`.

- **CSV** (`text/csv`, UTF-8 with BOM, `;`, German header as the portal's CSV exports): Datum, Art,
  Empfänger, Betrag (`26,00`, `-12,00`), Währung, Zahlungsart, Transaktions-ID, Bestellnummer,
  Rechnungsnummer, Geschäftlich, Dateien, Betreff. Datum as `12.12.2026`, Art as `Zahlung`,
  `Rechnung` or `Erstattung`, Geschäftlich `ja`/`nein`, Dateien the receipt's file names in the ZIP
  (`, ` between), Betreff that of its first mail (both empty when a receipt has no mail left). Text cells that begin with `=`, `+`, `-`, `@`, a tab
  or a carriage return get a leading `'`, so no spreadsheet reads them as a formula. Oldest first.
- **ZIP** (stored, no compression): `belege.csv` and per receipt its PDF documents as
  `YYYY-MM-DD_Empfänger_26,00EUR.pdf` (`_2`, `_3` … for more), a receipt without a PDF as its mail
  `….eml`, one without either only in `belege.csv`. Names are cut to 100 characters (extension included) and stripped of path characters
(`/ \ : * ? " < > |`), control characters and leading dots; names are unique without regard to case. (Rendering a mail as PDF
  on the server is left for later.)

## Backups and moves

Receipts live in the database and hold their blobs with a reference (`blobs.refs`), so every server
backup carries them, with the mails and PDFs business receipts kept of deleted mail, and a full
restore brings them back.
Restoring one mailbox from a snapshot brings back mail only; the receipts it already had stay as
they are. A move from another server ([moving.md](moving.md)) brings mail, not receipts: the look back
(`Shipment/rescan`, up to 90 days) reads the moved mail for receipts. Older receipts of moved mail
are not read by themselves (known gap).
