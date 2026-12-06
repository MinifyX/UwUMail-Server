# PRM: people, not just addresses (design + API contract)

Status: contract, 06.12.2026. Nothing built yet. Branch `feat/prm` in Server, Webmail and
Client. All three ship in one release, together with the SpamNet removal (separate branch, owns
migration 0103).

This file is the contract the three implementation agents build against in parallel. If an
implementation has to deviate, change this file in the same commit and say so in the PR.

## Status (Server)

- 06.12.2026: calcard roundtrip checked (section 2).
- 06.12.2026: store done (migrations 0104–0106, `prm_cards`, `prm_entries`, last contact, sweep +
  backfill worker, calendar events, `uwuContact` filter, `prm.*` settings, hooks in DAV, mail
  ingest and settings). JMAP layer next.
- 06.12.2026: JMAP layer done (capability, ContactCard `uwu*`, `ContactEntry/*`, `uwuPrm` on
  events, `prm.*` settings, `uwuContact` filter, vCard download, push type), integration tests
  in `crates/uwumail-jmap/tests/integration/prm.rs`, docs in `docs/jmap-prm.md`.

### Deviations (Server)

Where the build differs from or fills a gap in the contract below:

- **Last contact, mail:** only new mail (ingest) and the backfill count. Moving mail between
  mailboxes does not recount; neither does deleting it (the date stays, as "contact happened").
- **Last contact, events:** a whole calendar deleted or a calendar's audience changed (share,
  unshare) does not refresh the cards; the next event write or activity on the card does. A moved
  event refreshes the cards for the target calendar's audience only.
- **Event day:** an all-day event's day is taken from its `starts_at` in the account's time zone.
  Only the VEVENT is compared when deciding whether an event changed.
- **Language:** the account's language (setting) wins over the server language for PRM event
  titles; a stay-in-touch event's title is written once in the language of that moment
  (shortcut, rewritten on the next due change).
- **Stay event:** written as soon as `uwuStayInTouchDue` exists (not only when due); the daily
  sweep writes missing ones that are due.
- **Index:** extra index `contact_emails (email)` for the mail and event lookups.
- **ContactEntry/query:** filters and sorts run in memory over the account's entries (≤ 50 000).
- **Settings:** a deleted PRM calendar resets its `prm.*` setting, which bumps the settings state.
- **Patches:** ContactEntry/set update rejects JMAP patch paths with `/` (whole values only), as
  for `uwuTags`.
- **Server-set keys:** sending a server-set property with exactly its current value is allowed
  (JMAP clients echo objects); a different value gives `invalidProperties`.
- **Texts:** `\r\n` in multi-line texts is stored as `\n`.
- **Relationships:** `relatedContactId` cannot change on an existing relationship and `name` cannot
  be set on a linked one; destroy and create instead.
- **Sweep:** logs per account but runs as one transaction for all accounts.
- **vCard download:** `V` blob ids are handled in `blob.rs` before `ids::parse_blob`, without a
  new `BlobRef` variant.
- **Card patches:** patch paths into `uwu*` properties (`uwuTags/0`, `uwuHowMet/date`) are
  rejected; send whole values.
- **`uwuPrm`:** derived from the resource name (`prm-activity-y12.ics` etc.), not from
  `X-UWUMAIL-PRM`, and only on the account's own events.
- **`prm-` UIDs:** refused in every `put_calendar_event` path (JMAP, CalDAV, alerts, iMIP
  invites), not only in `CalendarEvent/set` create.
- **ContactEntry/get `ids: null`:** returns the first `maxObjectsInGet` entries (shortcut; use
  `/query` per contact).
- **`uwuContact` without the capability:** `unsupportedFilter`.
- **Tests:** JMAP integration tests cover the capability gate, private properties and sharee
  rules, entries/query/pairing/card deletion, events and write protection, settings moves, mail
  last contact + `uwuContact` and the vCard download. Limits (`overQuota`) and the
  `introducedBy` rewrite are covered by store unit tests only.

## 1. Scope

A Monica-style personal relationship manager on top of the existing UwUMail contacts. A contact
page gets an overview, a history and a planning tab. Everything personal is private to the
account that wrote it, even on a card in a shared address book.

**In scope:**

- Relationships (love, family and other in one list), each to another contact or to a free-text
  name.
- Pets, how you met, work info, food preferences, tags, notes, life events and activities.
- Reminders (one-off or repeating) and tasks.
- Gifts and debts.
- vCard export per card, favorites and archive.
- An automatic last contact date, mail history on the contact page, and "stay in touch".

**Out of scope:** documents, conversations, phone calls, photos (the profile picture already
exists), change history, journal and Monica import. Also out: a global "all reminders" dashboard
and server-side ContactCard/query filters for the new properties (clients load all cards anyway).

## 2. Where data lives

Two homes for the data:

| Data | Home | Who sees it |
|---|---|---|
| Nickname, pronouns, social profiles, websites, department, name, emails, phones, addresses, birthday, org/title, picture | the vCard (JSContact standard properties) | everyone who sees the address book, phones over CardDAV |
| Favorite, archived, tags, stay in touch, how met, food, last contact | `prm_cards`, one row per (account, card) | only that account |
| Notes, relationships, pets, life events, activities, reminders, tasks, gifts, debts | `prm_entries`, owned by one account | only that account |

**vCard fields** (no new server storage; calcard maps them, RFC 9555):

| UI | JSContact | vCard |
|---|---|---|
| Spitzname | `nicknames: {"n1": {"name": "Leni"}}` | `NICKNAME` |
| Pronomen | `speakToAs: {"pronouns": {"p1": {"pronouns": "sie/ihr"}}}` | `PRONOUNS` (v4) / `X-PRONOUNS` |
| Social profiles | `onlineServices: {"s1": {"service": "Mastodon", "user": "@lena@social.example", "uri": "https://social.example/@lena"}}` | `SOCIALPROFILE` / `X-SOCIALPROFILE` |
| Website | `links: {"l1": {"uri": "https://lena.example"}}` | `URL` |
| Abteilung | `organizations: {"o1": {"name": "Example GmbH", "units": [{"name": "Einkauf"}]}}` | `ORG:Example GmbH;Einkauf` |

**Tags are private** (decision 06.12.2026, overrides the earlier CATEGORIES idea): they are the
per-account property `uwuTags` (§4), stored in `prm_cards`, never in the vCard. Existing
`keywords` / `CATEGORIES` in cards (written by phones) stay untouched as plain card data; the new
UI does not show or edit them and the server never copies them into `uwuTags`.

Checked 06.12.2026 (`jscontact.rs` test `prm_fields_go_back_as_they_came`): calcard writes and
reads back `NICKNAME`, `PRONOUNS`, `SOCIALPROFILE`, `URL` and `ORG` with units unchanged. No fix
needed.

### relatedTo / RELATED: not mirrored

PRM relationships are never written into the vCard's `relatedTo` / `RELATED`. The reasons:

1. **Privacy.** A relationship ("Ex-Partnerin", "Chef") is personal. Written into a card in a
   shared address book, it would be shown to every sharee and synced to their phones.
2. **No clean mapping.** A relationship to another card has to become a `urn:uuid:` UID or a
   free-text value. Cards in different address books (or another person's shared book) have no
   stable cross-book reference, and an inverse relationship would mean writing two shared cards
   for one private fact.
3. **Simpler.** A PRM entry is the single source.

Existing `relatedTo` values (written by phones) stay in the card untouched, as they are today.
The new UI does not show or edit them.

## 3. Capability

`urn:uwumail:jmap:prm`. The session `capabilities` entry is an empty object. The account entry
is:

```json
"urn:uwumail:jmap:prm": {
  "maxEntries": 50000,
  "maxEntriesPerCard": 2000,
  "maxContactsPerActivity": 20,
  "calendars": true
}
```

- It is given under the same condition as `urn:ietf:params:jmap:contacts`: CardDAV is allowed for
  the account and the login has the `dav` use. Only the account's own account id gets it, not
  shared accounts. It is also in `primaryAccounts`.
- `calendars` is `true` when CalDAV is allowed too. When it is `false`, entries are stored as
  usual but no calendar events are written, and `calendarEventId` stays `null`.
- Everything below that is new (the ContactCard `uwu*` properties, `ContactEntry`, the
  `uwuContact` Email filter, the `prm.*` settings and `uwuPrm` on events) is only there when the
  capability is in the session. A request that names `uwuFavorite` etc. without
  `urn:uwumail:jmap:prm` in `using` is treated like any other unknown property.
- The rule for `using`: ContactCard methods with the new properties need both
  `urn:ietf:params:jmap:contacts` and `urn:uwumail:jmap:prm`. `ContactEntry/*` needs
  `urn:uwumail:jmap:prm` (plus core).

## 4. ContactCard: private properties

These are new properties on `ContactCard`. They are not JSContact: they are never in the vCard
and never in CardDAV. They belong to the calling account, so two people who share an address
book each have their own values.

| Property | Type | Set by | Notes |
|---|---|---|---|
| `uwuFavorite` | `Boolean` | client | default `false` |
| `uwuArchived` | `Boolean` | client | default `false` |
| `uwuTags` | `String[]` | client | default `[]`. ≤ 50 tags, each ≤ 64 chars, trimmed, no control chars, non-empty; duplicates removed (exact match, order kept). Replaced as a whole (no per-tag patch paths) |
| `uwuStayInTouchDays` | `UnsignedInt\|null` | client | 1–730; `null` = off. The UI offers weeks/months and sends days (week = 7, month = 30) |
| `uwuHowMet` | `HowMet\|null` | client | see below |
| `uwuFood` | `String\|null` | client | free text, ≤ 2,000 chars, e.g. "vegetarisch, keine Nüsse" |
| `uwuLastContact` | `LastContact\|null` | server | read-only |
| `uwuStayInTouchDue` | `String\|null` | server | `YYYY-MM-DD`, read-only; `null` when stay in touch is off |
| `uwuVcardBlobId` | `String` | server | read-only; download the card as `text/vcard` via `downloadUrl` |

**HowMet** (all fields optional, at least one non-empty, else send `null`):

```json
{
  "date": "2019-05-01",
  "context": "Ersti-Woche an der Uni, Mensa",
  "introducedBy": "k17",
  "introducedByName": null
}
```

- `date` is `YYYY-MM-DD`, or `YYYY-MM` / `YYYY` when only that much is known.
- `context` is at most 500 chars.
- `introducedBy` is a card id the account can see, and not this card.
- `introducedByName` is free text (≤ 200) for someone who is not a contact.
- `introducedBy` and `introducedByName` are mutually exclusive. When the introducing card is
  deleted, the server sets `introducedBy: null` and `introducedByName: <its full name>`.

**LastContact:**

```json
{ "date": "2026-11-28", "source": "mail" }
```

`source` is one of `"mail" | "event" | "activity"`; it names the source of the latest date (on a
tie, the first in this order).

Example card (relevant part):

```json
{
  "id": "k42",
  "addressBookIds": { "a1": true },
  "name": { "components": [ { "kind": "given", "value": "Lena" }, { "kind": "surname", "value": "Example" } ] },
  "nicknames": { "n1": { "name": "Leni" } },
  "speakToAs": { "pronouns": { "p1": { "pronouns": "sie/ihr" } } },
  "uwuFavorite": true,
  "uwuTags": ["Uni", "Familie"],
  "uwuArchived": false,
  "uwuStayInTouchDays": 30,
  "uwuHowMet": { "date": "2019-05", "context": "Ersti-Woche", "introducedBy": null, "introducedByName": "Tom" },
  "uwuFood": "vegetarisch",
  "uwuLastContact": { "date": "2026-11-28", "source": "mail" },
  "uwuStayInTouchDue": "2026-12-28",
  "uwuVcardBlobId": "Vk42"
}
```

### Rules

- **`ContactCard/get`** returns the client and server properties above for every card, with
  their defaults when no row exists. `uwuVcardBlobId` is always returned. All of them are left
  out when the capability is not in `using`, or when `properties` does not name them (normal
  property selection).
- **`ContactCard/set` create:** the `uwu*` client properties may be included. They are stored in
  `prm_cards` for the caller in the same transaction, and the vCard never contains them.
- **`ContactCard/set` update:**
  - A patch that only touches `uwu*` properties does not rewrite the vCard: no ETag change, no
    CardDAV sync-token change, no birthday re-index. It is allowed even when the caller may only
    read the address book (a sharee with read access can still star a card or keep notes).
  - A patch that mixes `uwu*` and vCard properties is checked against the address book rights as
    today, and both parts are stored in one transaction.
- **Server-set properties** (`uwuLastContact`, `uwuStayInTouchDue`, `uwuVcardBlobId`) in a create
  or update give `invalidProperties`.
- **Change log:** a private-property change is recorded with `ChangeLog::record` for the calling
  account only (the calendar per-user-property precedent). Other accounts that see the card hear
  nothing.
- **Server-computed changes:**
  - A changed `uwuLastContact` or `uwuStayInTouchDue` also records a `ContactCard` update for that
    one account.
  - Last contact has day precision, so a card changes at most once a day for mail. Ten mails from
    Lena today give one change.
- **Stay in touch:**
  - Setting `uwuStayInTouchDays` from `null` to a number stores `stay_since = today`.
  - `uwuStayInTouchDue = max(lastContact.date, stay_since) + days`.
  - Changing the number keeps `stay_since`. Setting `null` clears it.
- **Archive:** archiving does not touch entries. It removes the stay-in-touch calendar event while
  `uwuArchived` is `true`; un-archiving writes it again.
- **vCard download:**
  - `uwuVcardBlobId` is `V` + the card id (`Vk42`).
  - The download handler (`blob.rs`, a new `BlobRef` variant in `ids::parse_blob`) serves the
    stored vCard as `text/vcard; charset=utf-8`.
  - The caller must see the card's address book, else 404.
  - The vCard is served as stored. Private data is never in it, so there is nothing to strip.
  - The file name comes from the download URL `{name}`. Clients pass `<full name>.vcf`.
- **Query:** `ContactCard/query` gets no new filters or sorts. Clients filter and sort favorites,
  archived, tags and "lange nicht gemeldet" locally.

## 5. ContactEntry

One generic type for everything that is a list on a contact. JMAP id prefix `y`
(`y` + `prm_entries.id`). The push and change type name is `ContactEntry`. Methods:
`ContactEntry/get`, `/changes`, `/query`, `/set`. `/queryChanges` is not supported
(`cannotCalculateChanges`).

### Common properties

| Property | Type | Notes |
|---|---|---|
| `id` | `Id` | server-set, immutable |
| `kind` | `String` | `note \| relationship \| pet \| lifeEvent \| activity \| reminder \| task \| gift \| debt`; immutable |
| `contactIds` | `Id[]` | card ids (`k…`) the account can see. Exactly 1 for every kind except `activity` (1–20). Immutable for `relationship` |
| `title` | `String\|null` | ≤ 200 chars, trimmed, no control chars |
| `text` | `String\|null` | `note`: ≤ 10,000; all other kinds ≤ 2,000. Line breaks allowed |
| `date` | `String\|null` | `YYYY-MM-DD` |
| `createdAt` | `UTCDate` | server-set |
| `updatedAt` | `UTCDate` | server-set |

Every kind-specific property listed below is always present in `/get` output for its kind (with
`null`/default). Properties of other kinds are never present. Sending a property that does not
belong to the kind gives `invalidProperties`.

### Kinds

| kind | required | optional | specific properties |
|---|---|---|---|
| `note` | `text` | `title` | `pinned: Boolean` (default `false`) |
| `relationship` | `relation`, one of `relatedContactId` / `name` | `text`, `label` | `relation: String` (list below), `relatedContactId: Id\|null`, `name: String\|null` (≤ 200), `label: String\|null` (≤ 100, used for `other`), `pairId: Id\|null` (server-set) |
| `pet` | `name` | `species`, `date` (birthday), `text` | `name: String` (≤ 200), `species: String` (`dog\|cat\|bird\|fish\|rabbit\|rodent\|reptile\|horse\|other`, default `other`) |
| `lifeEvent` | `title`, `date` | `text` | `category: String` (`work\|education\|family\|relationship\|home\|health\|travel\|achievement\|loss\|other`, default `other`) |
| `activity` | `title`, `date` | `text`, `time`, `durationMinutes` | `time: String\|null` (`HH:MM`, local), `durationMinutes: UnsignedInt\|null` (1–1440; `null` with a time = 60), `calendarEventId: Id\|null` (server-set) |
| `reminder` | `title`, `date` | `text`, `time`, `repeat`, `emailAlert` | `time: String\|null` (`HH:MM`; `null` = all-day, alert at 09:00), `repeat: Repeat\|null`, `emailAlert: Boolean` (default `false`), `calendarEventId: Id\|null` (server-set) |
| `task` | `title` | `date` (due), `text` | `done: Boolean` (default `false`), `doneAt: UTCDate\|null` (server-set when `done` turns `true`, cleared when `false`) |
| `gift` | `title`, `direction` | `text`, `url`, `price`, `occasion`, `date` | `direction: String` (`idea\|given\|received`), `url: String\|null` (`http`/`https`, ≤ 2,000), `price: Money\|null`, `occasion: String\|null` (≤ 200) |
| `debt` | `direction`, `amount` | `title` (reason), `date`, `text` | `direction: String` (`iOwe\|owesMe`), `amount: Money`, `settled: Boolean` (default `false`), `settledAt: UTCDate\|null` (server-set like `doneAt`) |

- **Repeat:** `{ "frequency": "week" | "month" | "year", "interval": 1..99 }`. The first
  occurrence is `date`.
- **Money:** `{ "amount": "12.50", "currency": "EUR" }`.
  - `amount` matches `^\d{1,12}(\.\d{1,4})?$` (positive; the direction says who owes whom).
  - `currency` is three upper-case letters (ISO 4217 form; not checked against a list).

**Relations and their inverses** (gender-neutral; the UI words them):

| relation | inverse |
|---|---|
| `partner` | `partner` |
| `spouse` | `spouse` |
| `exPartner` | `exPartner` |
| `parent` | `child` |
| `child` | `parent` |
| `sibling` | `sibling` |
| `grandparent` | `grandchild` |
| `grandchild` | `grandparent` |
| `auntUncle` | `nieceNephew` |
| `nieceNephew` | `auntUncle` |
| `cousin` | `cousin` |
| `inLaw` | `inLaw` |
| `godparent` | `godchild` |
| `godchild` | `godparent` |
| `friend` | `friend` |
| `bestFriend` | `bestFriend` |
| `colleague` | `colleague` |
| `boss` | `report` |
| `report` | `boss` |
| `mentor` | `mentee` |
| `mentee` | `mentor` |
| `neighbor` | `neighbor` |
| `acquaintance` | `acquaintance` |
| `other` | `other` (same `label`) |

Meaning: on card A, an entry `{relation: "parent", relatedContactId: B}` reads "B is A's
parent". Its mirror on B is `{relation: "child", relatedContactId: A}` ("A is B's child").

### Examples

```json
{ "id": "y7", "kind": "note", "contactIds": ["k42"], "title": null,
  "text": "Hat im März die neue Stelle angefangen.", "date": null, "pinned": false,
  "createdAt": "2026-12-01T18:02:11Z", "updatedAt": "2026-12-01T18:02:11Z" }

{ "id": "y8", "kind": "relationship", "contactIds": ["k42"], "title": null, "text": null, "date": null,
  "relation": "sibling", "relatedContactId": "k17", "name": null, "label": null, "pairId": "y9",
  "createdAt": "…", "updatedAt": "…" }

{ "id": "y10", "kind": "relationship", "contactIds": ["k42"], "title": null, "text": null, "date": null,
  "relation": "partner", "relatedContactId": null, "name": "Sam", "label": null, "pairId": null,
  "createdAt": "…", "updatedAt": "…" }

{ "id": "y11", "kind": "pet", "contactIds": ["k42"], "title": null, "text": "frisst Socken",
  "date": "2021-04-02", "name": "Mochi", "species": "cat", "createdAt": "…", "updatedAt": "…" }

{ "id": "y12", "kind": "activity", "contactIds": ["k42", "k17"], "title": "Kaffee im Park",
  "text": null, "date": "2026-11-28", "time": "15:00", "durationMinutes": 90,
  "calendarEventId": "<CalendarEvent id>", "createdAt": "…", "updatedAt": "…" }

{ "id": "y13", "kind": "reminder", "contactIds": ["k42"], "title": "Zur Prüfung gratulieren",
  "text": null, "date": "2027-02-14", "time": null, "repeat": null, "emailAlert": true,
  "calendarEventId": "<CalendarEvent id>", "createdAt": "…", "updatedAt": "…" }

{ "id": "y14", "kind": "gift", "contactIds": ["k42"], "title": "Kletterkurs", "text": null,
  "date": null, "direction": "idea", "url": "https://shop.example/kurs",
  "price": { "amount": "49.00", "currency": "EUR" }, "occasion": "Geburtstag",
  "createdAt": "…", "updatedAt": "…" }

{ "id": "y15", "kind": "debt", "contactIds": ["k42"], "title": "Konzertkarte", "text": null,
  "date": "2026-11-02", "direction": "owesMe", "amount": { "amount": "35.00", "currency": "EUR" },
  "settled": false, "settledAt": null, "createdAt": "…", "updatedAt": "…" }
```

### ContactEntry/get

Standard. `ids: null` returns all entries of the account, capped by `maxObjectsInGet` like other
types. Clients use `/query` per contact instead.

### ContactEntry/query

- **Filter** (one FilterCondition, or `AND`/`OR`/`NOT` operators):
  - `contactId: Id`: entries whose `contactIds` contain it.
  - `kind: String | String[]`.
  - `after: "YYYY-MM-DD"`, `before: "YYYY-MM-DD"`: on `date`, inclusive and exclusive; entries
    without a date do not match.
- **Sort:** `date`, `createdAt` and `updatedAt`, with `isAscending`. Entries without a date sort
  last in both directions. Ties are broken by id.
- **Paging:** `position`, `limit` (at most 5,000) and `calculateTotal` as in RFC 8620.
- The typical call is `{filter: {contactId: "k42"}}` with a back-reference into `/get`, which
  gives at most 2,000 entries.

### ContactEntry/changes

Standard. The state is the account change number (shared with every type), like ContactCard.

### ContactEntry/set

Standard with `ifInState`. Errors:

- `invalidProperties`: wrong type, unknown or forbidden property for the kind, a length or range
  violation, a missing required property, or a card in `contactIds`, `relatedContactId` or
  `introducedBy` the account cannot see (`properties` names the field).
- `overQuota`: more than 50,000 entries in the account, or more than 2,000 on one card.
- `forbidden`: changing `kind`, or `contactIds` of a relationship.

**Relationship pairing** (server-side, same transaction):

- **Create** with `relatedContactId: B` on card A:
  - B must be visible and `B != A`, else `invalidProperties`.
  - The server also creates the mirror entry
    `{kind: relationship, contactIds: [B], relatedContactId: A, relation: inverse, label, text}`.
  - Both entries get each other's id as `pairId`. The response's `created` object includes
    `pairId`. The mirror reaches the client through `/changes` like any other new object.
- **Update** of `relation`, `label` or `text` on either side updates the other side too
  (`relation` inverted). `relatedContactId` and `name` cannot be changed on a paired entry
  (`forbidden`); the client deletes and recreates it. On an unpaired entry (free-text `name`),
  `name` may change.
- **Destroy** of either side destroys both. Both ids appear in `destroyed`; the mirror only via
  `/changes`.
- A free-text relationship (`name`, no `relatedContactId`) has no mirror.

**Calendar events** are written in the same transaction for `activity` and `reminder` (see §7).
`calendarEventId` comes back in `created` / `updated`.

### Card deletion

The card's id is stable when the card is moved between address books, so a move changes nothing.
When a card disappears (deleted over JMAP or CardDAV, or its address book is deleted), the
server runs `prm::cards_gone(conn, resource_ids)` in the same transaction, before the rows go:

1. For each entry linked to the card:
   - An activity with other contacts loses this link.
   - Every other entry is destroyed, and its calendar event is deleted.
2. A relationship on another card that points to it (its mirror) becomes free text:
   `relatedContactId: null`, `name: <full name of the gone card>`, `pairId: null`.
3. Every `uwuHowMet.introducedBy` pointing to it becomes `introducedByName`.
4. The stay-in-touch event of the card is deleted for every account that has one.
5. Every change is recorded with `ChangeLog::record_for` the entry's owner account.

When a card is no longer shared with an account, nothing is deleted. The entries stay, and the
client does not show them, because it does not load the card. Sharing it again brings them back.
Entries are never visible to anyone but their owner, so there is nothing to hide.

`FOREIGN KEY ... ON DELETE CASCADE` on `prm_cards` and `prm_entry_contacts` is a safety net for
paths that skip the hook (account deletion). Account deletion needs no change log.

## 6. Last contact

`uwuLastContact.date` is the latest of these dates:

| Source | Counts |
|---|---|
| `mail` | a message stored in a mailbox of the account. Mailbox role `sent`: every `to`/`cc`/`bcc` address. Role `junk`, `trash` or `drafts`: nothing. Any other mailbox: the `from` address. The date is the message's `receivedAt` |
| `event` | an event in a calendar the account can see (own or shared with it), with the address as organizer or attendee, that has already started (`starts_at <= now`). Not counted: birthdays, holidays/builtin and subscribed calendars, the account's own `prm-*` events, and events with `CLASS:PRIVATE` / `CONFIDENTIAL` in calendars the account does not own. A recurring series counts by its first start only (shortcut, see below) |
| `activity` | the account's `activity` entries linked to the card with `date <= today` |

- Addresses are matched exactly and in lower case, through the existing `contact_emails` table:
  a card's addresses are all its `emails` rows.
- Dates are calendar days in the account's time zone (the default calendar's time zone, else
  UTC, the same source the birthdays calendar uses).
- No `uwuLastContact` (`null`) when none of the sources has a date.

**Storage: materialized, recomputed on triggers.**

- `prm_mail_seen(account_id, email, last_at)`: the newest mail time per address and account.
  Upserted with `max()` in `Store::ingest_marked` (`crates/uwumail-store/src/mail.rs`). Every path
  that stores a message must reach it; check that IMAP APPEND and JMAP `Email/import` /
  submission's Sent copy go through `ingest_marked`, and add the call where they do not.
- `prm_event_people(resource_id, collection_id, email, starts_at)`: kept on every calendar event
  write and delete (the same place calendar resources are indexed), one row per organizer and
  attendee address.
- `prm_cards.last_contact` / `last_contact_source` / `stay_due`: the result.

**Function:**
`prm::refresh(conn, account_id, resource_ids, today) -> Vec<resource_id whose value changed>`.
It recomputes the result for those cards, upserts `prm_cards` (rows are created on demand), and
for each changed card records a ContactCard change for that account and rewrites or removes the
stay-in-touch event (§7).

**Triggers** (all in the transaction of the write that causes them):

| Write | Refresh |
|---|---|
| Mail ingest for account A with addresses X | the cards visible to A whose `contact_emails` contain X, but only when the `prm_mail_seen` day for an address actually moved |
| Card written (emails may have changed) | that card, for every account in the address book's audience |
| Calendar event written/deleted | cards with the event's addresses, for every account in the calendar's audience |
| Activity created/updated/destroyed | its cards, for its owner |
| `uwuStayInTouchDays` changed | that card, for the caller |
| Sweep (below) | cards of events that started since the last sweep |

**Sweep:**

- A background task every 15 minutes (with the other store workers) reads
  `prm_event_people WHERE starts_at > last_sweep AND starts_at <= now` and refreshes those
  cards.
- `last_sweep` is stored in `settings` as `prm.sweep_at`.
- The same sweep also refreshes, once per day after midnight UTC, cards whose `stay_due` is today
  or earlier and whose stay-in-touch event is not yet written (cheap: indexed on `stay_due`).
- The sweep function takes `now` as an argument, so tests call it directly.

**Backfill:**

- Migration 0105 sets `settings('prm.backfill') = 'pending'`.
- At start, a job (like `contact_emails.backfill`) runs per account:
  1. fill `prm_mail_seen` from `emails` (same role rules; the address JSON columns are read with
     `json_each`);
  2. fill `prm_event_people` from the existing calendar resources;
  3. call `refresh` for all cards the account sees, in batches of 500 per transaction.
- It then sets the key to `done`. A restart in the middle simply runs it again, since every
  step is idempotent.

`shortcut: a recurring event counts by its DTSTART only, so a weekly meeting from 2024 shows
2024; upgrade to expanding the last past occurrence if people complain.`

### Mail history (Email/query filter)

There is a new `Email/query` FilterCondition, `uwuContact: Id` (a card id). It matches mail where
any address in `from`, `to`, `cc` or `bcc` equals one of the card's addresses (lower case,
exact).

- The card must be visible to the account. If not, it matches nothing (like an unknown
  `inMailbox`).
- Implementation in `crates/uwumail-store/src/query.rs`: pre-filter with the existing `LIKE` on
  the four address columns, then check exactness with `json_each`.
- Combine it with `inMailboxOtherThan: [junk, trash]` on the client.

The Verlauf tab request:

```json
["Email/query", { "accountId": "…", "filter": { "operator": "AND", "conditions": [
  { "uwuContact": "k42" }, { "inMailboxOtherThan": ["m3", "m7"] } ] },
  "sort": [ { "property": "receivedAt", "isAscending": false } ], "limit": 50, "collapseThreads": false }, "0"]
```

## 7. Calendar integration

The PRM item is the source of truth. Events are derived, written by the server only, and
read-only for everyone (one direction: PRM to calendar). This is the birthdays pattern.

### What becomes an event

Every event is in the account's time zone.

| Source | Calendar | Event |
|---|---|---|
| `activity` | activities calendar | `SUMMARY` = title, `DESCRIPTION` = text. With `time`: timed, `DTSTART` local + `DURATION`, `TRANSP:OPAQUE`. Without: all-day, `TRANSP:TRANSPARENT`. No alarm |
| `reminder` | reminders calendar | `SUMMARY` = title, `DESCRIPTION` = text. With `time`: timed (15 min), alarm at start. Without: all-day, alarm at 09:00 that day (`TRIGGER;RELATED=START:PT9H`). `repeat` becomes `RRULE:FREQ=WEEKLY\|MONTHLY\|YEARLY;INTERVAL=n`. `VALARM ACTION:DISPLAY`, plus `ACTION:EMAIL` when `emailAlert`. `TRANSP:TRANSPARENT` |
| stay in touch (card with `uwuStayInTouchDays`, not archived) | reminders calendar | all-day on `uwuStayInTouchDue`, `SUMMARY` = localized "Bei {name} melden" (table in §10; `{name}` = the card's full name), display alarm at 09:00. Rewritten when the due date or the name changes (compare the rendered body, like `birthdays::sync_card`). Removed when off, archived or the card is gone |

Every PRM event has:

- `CLASS:PRIVATE`. Sharees of the calendar see only the busy time and cannot open it. This is
  existing behavior of `"privacy": "private"`.
- `X-UWUMAIL-PRM:<kind>;<entry id or card id>`, e.g. `X-UWUMAIL-PRM:activity;y12`,
  `X-UWUMAIL-PRM:stayInTouch;k42`.
- A resource name of `prm-activity-y12.ics`, `prm-reminder-y13.ics` or
  `prm-touch-k42-<account id>.ics`, and a UID of `<resource name without .ics>@uwumail`.

The alert worker delivers the alarms unchanged. Its limits (100 per day, 1 per event per
4 minutes, more than 1 hour late = dropped) apply.

On JMAP `CalendarEvent/get`, a PRM event carries a read-only
`"uwuPrm": { "kind": "activity" | "reminder" | "stayInTouch", "entryId": "y12" | null, "contactIds": ["k42"] }`.
Clients show "Zum Kontakt" and no edit or delete actions.

### Write protection

- `dav.rs` `put_entry` / `delete_entry` refuse a resource whose name starts with `prm-`:
  JMAP `CalendarEvent/set` gives `forbidden` (description "Written from the contact; change it
  there."), and CalDAV PUT/DELETE gives 403. This happens before `check_entries_writable`.
- `CalendarEvent/set` create with such a UID is also refused.
- The server writes with `put_entry_unchecked` / `delete_entry_unchecked`.
- Moving or copying a PRM event to another calendar is refused the same way.

### Which calendar (settings)

There are two new UserSettings keys (`urn:uwumail:jmap:settings`). The server applies both in the
same write, like `holidays`.

| Key | Values | Default (unset) |
|---|---|---|
| `prm.activitiesCalendar` | `"auto"` \| `"off"` \| a Calendar id (`"c12"`) | `"auto"` |
| `prm.remindersCalendar` | same | `"auto"` |

- **`"auto"`** means the auto calendar of that kind (table `prm_calendars`).
  - It is created lazily on the first event to write, with `insert_collection` and
    `is_default = 0`, taking its time zone from the default calendar.
  - Activities color is `#4A90E2FF`, reminders color is `#E0569BFF`.
  - The name is localized (§10). On a language change, the name follows only if it still equals
    the old default name.
  - It is a normal calendar: it can be renamed, recolored, shared and deleted.
- **A Calendar id** must be one of the account's own calendars: not shared-in, not birthdays,
  builtin or subscribed, and not `filled()`. Otherwise the result is `invalidProperties`.
- **`"off"`** means no events for that kind. Existing ones are deleted.
- **Changing the value** moves all events of that kind in the same transaction: delete from the
  old calendar, write into the new one. It is bounded by the 50,000 entries.
- **Deleting a calendar:**
  - If the deleted calendar is the chosen one, the setting falls back to `"auto"`.
  - If the deleted calendar is the auto one, the setting becomes `"off"` (the person clearly does
    not want it). Then the events are rewritten where the setting now points.
  - Reminders set to `"off"` means no alerts. Clients show that hint next to the setting.
- **Quota:** QuotaExceeded (50,000 entries in the calendar) on writing an event leaves the event
  out. The entry is still saved and `calendarEventId` stays `null`. A `StoreError::Rule` at the
  100-collection limit skips creating the auto calendar. Both follow the birthdays precedent.
- **Without CalDAV** (`calendars: false`) nothing is written, and the settings keys are accepted
  but have no effect.

## 8. Push

| Change | Push type |
|---|---|
| `ContactEntry` | a new type in the push type list (`crates/uwumail-jmap/src/push.rs`, next to `Shipment`), EventSource and WebSocket, only for accounts with the capability |
| private card properties, last contact, due dates | `ContactCard` (account-only change) |
| PRM calendar events | `CalendarEvent` as today (the whole calendar audience; the events are private) |

## 9. Validation limits (summary)

| What | Limit |
|---|---|
| Entries per account | 50,000 (`overQuota`) |
| Entries per card | 2,000 (`overQuota`) |
| `contactIds` | 1; `activity` 1–20; no duplicates |
| `title`, `occasion` | ≤ 200 chars |
| `name` (relationship, pet), `introducedByName` | ≤ 200 |
| `label` | ≤ 100 |
| `text` | note ≤ 10,000, others ≤ 2,000 |
| `uwuFood` | ≤ 2,000 |
| `uwuHowMet.context` | ≤ 500 |
| `url` | ≤ 2,000, `http`/`https` only |
| `uwuStayInTouchDays` | 1–730 |
| `durationMinutes` | 1–1440 |
| `repeat.interval` | 1–99 |
| `date` | `YYYY-MM-DD`, years 1–9999. `uwuHowMet.date` also accepts `YYYY-MM` and `YYYY` |
| `time` | `HH:MM`, 00:00–23:59 |
| Money | `^\d{1,12}(\.\d{1,4})?$`, currency `^[A-Z]{3}$` |
| `Email/query` `uwuContact` | one id per condition |
| Strings | no control chars except `\n` in `text` and `uwuFood`; trimmed. An empty string after trimming counts as `null` (and is an error when required) |
| `uwuTags` | ≤ 50 per card, ≤ 64 chars each, non-empty after trimming, no control chars |

Lengths are counted in Unicode scalar values (`chars().count()`).

## 10. Localized server strings

The server's `language` setting (`de/en/fr/nl/ja/zh`) picks these; anything else uses English.

| key | de | en | fr | nl | ja | zh |
|---|---|---|---|---|---|---|
| activities calendar | Aktivitäten | Activities | Activités | Activiteiten | アクティビティ | 活动 |
| reminders calendar | Erinnerungen an Personen | People reminders | Rappels de contacts | Herinneringen aan personen | 人のリマインダー | 联系人提醒 |
| stay in touch title | Bei {name} melden | Get in touch with {name} | Prendre des nouvelles de {name} | Contact opnemen met {name} | {name}さんに連絡する | 联系{name} |

## 11. Contact page layout (Webmail and Client)

Both apps have the same structure. Shared UI parts come from `@uwusuite/design` (do not rebuild
tabs, chips or the star; take what the package has).

**Header:**

- Picture, display name, then nickname and pronouns in one muted line ("Leni · sie/ihr").
- Tag chips.
- A star toggle (`uwuFavorite`).
- The last contact line, e.g. "Letzter Kontakt: vor 8 Tagen · Mail" (relative time; the source
  as an icon and label). Without one: "Noch kein Kontakt erfasst".
- A stay-in-touch control: a select with Aus, every 1/2 weeks, 1/3/6 months, 1 year, or custom
  days. The due date is shown, in red when it is due ("Fällig seit 3 Tagen").
- Menu: Bearbeiten, Als vCard exportieren, Archivieren / Aus dem Archiv holen, Löschen.

**Tabs:**

1. **Übersicht:**
   - Beziehungen (list, tap to open the related contact; add with a picker of contact or name,
     plus a relation select).
   - Haustiere.
   - Wie kennengelernt (date, context, introduced by).
   - Arbeit (org, department, title).
   - Essen (`uwuFood`).
   - Kontaktinfo (emails, phones, social, websites).
   - Adressen.
   - Notizen (list, newest first, pinned on top, each with its date).
2. **Verlauf:** one timeline, newest first.
   - Mails: from `Email/query uwuContact`, 50 per page, "Mehr laden". Opening a mail opens it in
     the mail view.
   - Activities and life events, merged by date (mails by `receivedAt`).
   - Group headers by month. A "+ Aktivität" and a "+ Lebensereignis" button.
3. **Planen:**
   - Erinnerungen (upcoming first, next occurrence computed client-side from `date` + `repeat`).
   - Aufgaben (open first, done collapsed).
   - Geschenke (grouped Ideen / Geschenkt / Bekommen).
   - Schulden: open ones on top, with a sum per currency and direction ("Du schuldest 20,00 € ·
     Dir wird 35,00 € geschuldet"), and settled ones collapsed.

**Mobile:**

- The tabs are a segmented control under the header, and they scroll horizontally if needed.
- Sections are stacked. Edit dialogs are sheets.
- Nothing is wider than the screen, and touch targets are at least 44 px.

**List:**

- A tag filter (chips, multi-select AND).
- "Favoriten zuerst" (on by default) and a "Nur Favoriten" filter.
- Archived cards are hidden. An "Archiv" toggle shows only archived ones.
- A view "Lange nicht gemeldet": cards with `uwuStayInTouchDue <= today`, not archived, most
  overdue first, each with "seit X Tagen fällig" and a quick "Aktivität erfassen".

**Editor (vCard part):** new fields for nickname, pronouns, social profiles
(service + user/URL, repeatable), websites (repeatable), department and tags (chip input with
suggestions from the `uwuTags` of all loaded cards; tags are private, sent as `uwuTags`, not in
the vCard).

**Calendar views:** events with `uwuPrm` are read-only. The detail shows "Zum Kontakt" (first
contactId), and editing, deleting and drag-and-drop are disabled.

**Settings (Calendar or Contacts section):** "Kalender für Aktivitäten" and "Kalender für
Erinnerungen", each a select of Automatisch (eigener Kalender) / Aus / one of the account's own
writable calendars. Shown only when the capability says `calendars: true`.

## 12. Migrations

Number from 0104 (0103 is the SpamNet drop). There are three files in
`crates/uwumail-store/src/migrations/`.

**`0104_prm.sql`:**

```sql
-- Per-account private data about a card (docs/plans/prm.md section 4). Never in the vCard.
CREATE TABLE prm_cards (
    account_id          INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    resource_id         INTEGER NOT NULL REFERENCES dav_resources (id) ON DELETE CASCADE,
    favorite            INTEGER NOT NULL DEFAULT 0,
    archived            INTEGER NOT NULL DEFAULT 0,
    tags                TEXT,      -- JSON array of strings (uwuTags) or NULL = []
    stay_days           INTEGER,
    stay_since          TEXT,
    how_met             TEXT,      -- JSON HowMet or NULL
    food                TEXT,
    last_contact        TEXT,      -- YYYY-MM-DD, materialised (section 6)
    last_contact_source TEXT,
    stay_due            TEXT,      -- YYYY-MM-DD or NULL
    PRIMARY KEY (account_id, resource_id)
) WITHOUT ROWID;
CREATE INDEX prm_cards_resource ON prm_cards (resource_id);
CREATE INDEX prm_cards_due ON prm_cards (stay_due) WHERE stay_due IS NOT NULL;

-- ContactEntry (section 5). Kind-specific fields live in `data` (JSON).
CREATE TABLE prm_entries (
    id                   INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id           INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind                 TEXT NOT NULL,
    date                 TEXT,
    data                 TEXT NOT NULL,
    pair_id              INTEGER,
    calendar_resource_id INTEGER REFERENCES dav_resources (id) ON DELETE SET NULL,
    created_at           INTEGER NOT NULL,
    updated_at           INTEGER NOT NULL
);
CREATE INDEX prm_entries_account ON prm_entries (account_id, kind);

CREATE TABLE prm_entry_contacts (
    entry_id    INTEGER NOT NULL REFERENCES prm_entries (id) ON DELETE CASCADE,
    resource_id INTEGER NOT NULL REFERENCES dav_resources (id) ON DELETE CASCADE,
    account_id  INTEGER NOT NULL,
    PRIMARY KEY (entry_id, resource_id)
) WITHOUT ROWID;
CREATE INDEX prm_entry_contacts_card ON prm_entry_contacts (account_id, resource_id);
```

**`0105_prm_last_contact.sql`:**

```sql
CREATE TABLE prm_mail_seen (
    account_id INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    email      TEXT NOT NULL,     -- lower case
    last_at    INTEGER NOT NULL,  -- unix seconds
    PRIMARY KEY (account_id, email)
) WITHOUT ROWID;

CREATE TABLE prm_event_people (
    resource_id   INTEGER NOT NULL REFERENCES dav_resources (id) ON DELETE CASCADE,
    collection_id INTEGER NOT NULL,
    email         TEXT NOT NULL,
    starts_at     INTEGER NOT NULL,
    private       INTEGER NOT NULL DEFAULT 0,  -- CLASS PRIVATE/CONFIDENTIAL
    PRIMARY KEY (resource_id, email)
) WITHOUT ROWID;
CREATE INDEX prm_event_people_email ON prm_event_people (email, starts_at);
CREATE INDEX prm_event_people_start ON prm_event_people (starts_at);

INSERT INTO settings (key, value) VALUES ('prm.backfill', 'pending')
    ON CONFLICT (key) DO UPDATE SET value = excluded.value;
```

**`0106_prm_calendars.sql`:**

```sql
-- The auto-created "Aktivitäten" / "Erinnerungen an Personen" calendars (section 7).
CREATE TABLE prm_calendars (
    account_id    INTEGER NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    kind          TEXT NOT NULL,  -- 'activities' | 'reminders'
    collection_id INTEGER NOT NULL UNIQUE REFERENCES dav_collections (id) ON DELETE CASCADE,
    language      TEXT NOT NULL,
    PRIMARY KEY (account_id, kind)
) WITHOUT ROWID;
```

If the SpamNet branch ends up needing more than 0103, the PRM numbers move up. Whichever branch
merges second renumbers.

## 13. Tasks: Server (`UwUMail-Server`, `wt/prm`)

1. **Store module.** New `crates/uwumail-store/src/prm.rs`:
   - Types `PrmCard`, `HowMet`, `Entry`, `EntryKind`, `Relation` (with `inverse()`), `Money`
     and `Repeat`.
   - Validation per §9 (one `validate_entry(kind, json) -> Result<_, Vec<&str>>`).
   - CRUD: `cards(account, ids)`, `set_card(...)`, `entries(...)`, `query(...)` and
     `set_entries(...)` with pairing.
   - `cards_gone`, `refresh`, `sweep(now)` and the backfill job.
   - Call `ChangeLog` for every change.
2. **Migrations** 0104–0106 as in §12.
3. **Hooks:**
   - card write/delete paths (where `birthdays::index_card` and `contact_emails` are kept): call
     `prm::cards_gone` before deletes and `prm::refresh` for the audience after writes;
   - address book delete: `cards_gone` for all its cards;
   - `ingest_marked`: upsert `prm_mail_seen` and refresh (check the other store paths per §6);
   - calendar event write/delete: keep `prm_event_people` and refresh;
   - calendar delete: the settings fallback from §7.
4. **Calendar writer.** New `prm_calendar.rs` (or a section in `prm.rs`):
   - ICS rendering per §7, the auto calendars, the setting resolution and moves;
   - the stay-in-touch event, and `follow_language`;
   - the `prm-` write protection in `dav.rs` `put_entry`/`delete_entry`, and in the JMAP
     CalendarEvent create/move paths;
   - `uwuPrm` on `CalendarEvent/get` (parse `X-UWUMAIL-PRM`).
5. **JMAP:**
   - The capability constant `PRM` in `session.rs`, given per §3.
   - Method dispatch and capability mapping in `methods/mod.rs`.
   - New `methods/contact_entry.rs` (get/changes/query/set; follow `shipment.rs`).
   - `contact_card.rs`: the private properties per §4 (get/set routing, read-only bypass,
     server-set rejection).
   - Push type `ContactEntry` in `push.rs`.
   - `email.rs`: the `uwuContact` filter, plus `query.rs` `EmailFilter::Contact`.
   - `blob.rs` / `ids`: the `V<card id>` vCard download.
   - `settings.rs`: the two `prm.*` keys with validation and application.
6. **Workers:** schedule `prm::sweep` every 15 minutes and the backfill at start (next to the
   existing store workers). No new config option.
7. **Docs:**
   - New `docs/jmap-prm.md`, a user-facing version of §§3–9 (this plan stays the design record).
   - Short cross-links in `docs/jmap-contacts.md` (private properties, vCard download),
     `docs/jmap-calendars.md` (`uwuPrm`, `prm-` read-only), `docs/jmap-settings.md` (keys) and
     `docs/jmap-push.md` (type).
   - `CHANGELOG.md` entry under the release version (the main agent sets the number).
8. **Webmail pin:** after the Webmail tag, bump `webmail.pin` (main agent, at release).

**Test plan (Server):** fast, isolated, no sleeps, no new test binaries.

- **Unit tests in `prm.rs`** (`#[cfg(test)]`, in-memory store like the other store modules):
  - the relation inverse table is total and involutive;
  - validation accept/reject per kind (table-driven, one test);
  - the money and date parsers;
  - stay-due computation;
  - ICS rendering of activity, reminder (all-day, timed, repeating, email alert) and stay in
    touch, compared against expected text;
  - `refresh` picks the max of the three sources with the tie order;
  - private events of foreign calendars are ignored;
  - `sweep(now)` with a fixed `now`.
- **Integration tests:** a new file `crates/uwumail-jmap/tests/integration/prm.rs`, registered as
  `mod prm;` in `tests/integration/main.rs`. Use the existing `common` helpers (fresh DB and
  server per test):
  1. the capability appears/disappears with CardDAV;
  2. sharee isolation: A shares a book with B, both star and annotate `k1`, and each sees only
     their own values; a read-only sharee can set `uwuFavorite`; a private-only update does not
     move the CardDAV ETag;
  3. ContactEntry CRUD for all kinds, `/changes`, `/query` by contactId/kind/date and sort;
  4. relationship pairing (create, update, inverse) and destroy-both;
  5. deleting card B turns A's mirror into free text; `introducedBy` becomes a name; deleting
     card A removes its entries and events;
  6. limits: `overQuota` per card (lower the cap through a test hook or insert rows directly;
     do not create 2,000 via JMAP), `invalidProperties` cases;
  7. calendar:
     - an activity and a reminder create events in the auto calendars, with the right content;
     - `CalendarEvent/set` and CalDAV PUT/DELETE on `prm-` are refused;
     - changing the setting to `c<id>` moves the events, and `"off"` removes them;
     - deleting the chosen calendar falls back to auto, and deleting the auto calendar sets
       `"off"`;
     - `uwuPrm` on get;
  8. last contact:
     - deliver a mail from the contact's address, and `uwuLastContact` is `{date, "mail"}`;
     - a sent mail counts `to`; junk does not;
     - an event with an attendee counts after `sweep(now)`;
     - an activity counts;
     - one ContactCard change per day only;
  9. `Email/query uwuContact`: an exact match, and `nyu@example.com` does not match
     `anyu@example.com`;
  10. vCard download: 200 with `text/vcard` for a visible card, 404 otherwise;
  11. the stay-in-touch event appears/moves/disappears with the days, archive and a new last
      contact.
- **While working:** `cargo test -p uwumail-store prm` and
  `cargo test -p uwumail-jmap --test integration prm`.
- **Before the commit:** `cargo fmt --all --check`,
  `cargo clippy --workspace --all-targets --locked -- -D warnings`, and
  `cargo test --workspace --locked`. Do not run `pnpm build` in `web/` at the same time as
  `cargo test`.

## 14. Tasks: Webmail (`UwUMail-Webmail`, `wt/prm`)

1. **Types** (`src/backend/types.ts`):
   - Extend `ContactRecord` / `ContactInput` with `nicknames: string[]`, `pronouns: string|null`,
     `socialProfiles: {service, user, uri}[]`, `websites: string[]` and `department: string|null`.
   - Add `tags: string[]` (private, `uwuTags`, not the vCard's `keywords`), `favorite`, `archived`, `stayInTouchDays`, `howMet`, `food`, `lastContact`,
     `stayInTouchDue` and `vcardBlobId`. The last three are read-only; `null`/defaults when the
     server lacks the capability.
   - New `ContactEntry` union type per §5 (discriminated on `kind`).
   - `PrmSettings { activitiesCalendar, remindersCalendar }`.
2. **JMAP backend:**
   - `src/backend/jmap/contacts.ts`: map the new vCard fields to and from JSContact (§2 table).
     Route private props as top-level `uwu*` in create and patch. A private-only change sends
     only `uwu*` keys.
   - New `src/backend/jmap/prm.ts`: `contactEntries(contactId)` (query + back-ref get),
     `createEntry`, `updateEntry`, `destroyEntry`, `contactMails(contactId, position)`
     (`Email/query uwuContact` + `inMailboxOtherThan` junk/trash) and `vcardUrl(card)`.
   - Read the capability (`prmAvailable`, `prmCalendars`). Push: invalidate on `ContactEntry`
     and `ContactCard`.
   - `userSettings.ts`: the two `prm.*` keys.
3. **Backend interface** (`src/backend/backend.ts`): add the methods above, and implement them in
   the demo backend (`src/backend/demo.ts`, new `demo-prm.ts` with realistic German demo data:
   two related contacts, a pet, activities, a repeating reminder, a gift idea, an open debt and
   one overdue stay-in-touch). Use only `example.com`/`.org`/`.net` addresses.
4. **UI** (`src/features/contacts/`):
   - `ContactDetail` with the header and three tabs per §11; split into `PrmHeader`,
     `OverviewTab`, `HistoryTab` and `PlanTab`, plus small entry editors (one generic
     `EntrySheet` switching on kind).
   - `ContactEditor`: the new vCard fields.
   - `ContactList` / `ContactsSidebar`: the tag filter, favorites first/only, the archive toggle
     and the "Lange nicht gemeldet" view.
   - react-query keys `queryKeys.contactEntries(contactId)` and
     `queryKeys.contactMails(contactId)`.
   - The calendar feature: read-only handling of `uwuPrm` events and the "Zum Kontakt" link.
   - Settings: the two calendar selects.
5. **Before HTML/CSS/JS changes:** load the `modern-web-guidance` skill per the workspace rules.
   Use the UwUSuite-Design components and tokens.
6. **i18n:** all keys in `src/i18n/locales/{de,en,fr,ja,nl,zh}`. Write German and English
   yourself, and translate fr/nl/ja/zh properly (no copies of English).

**Test plan (Webmail):**

- **Vitest unit tests:**
  - `prm.ts` request building and response mapping (including the unknown-kind skip and bounds);
  - contacts mapping of the new vCard fields (round trip);
  - next-occurrence computation for repeating reminders;
  - debt sums per currency;
  - stay-due "seit X Tagen" formatting.
- **Flow tests:** extend `ContactsFlows.test.tsx` against the demo backend:
  - star and filter;
  - archive hides;
  - "Lange nicht gemeldet" lists the overdue card;
  - add a note, an activity and a relationship (the mirror is shown on the other card);
  - the history tab shows mails;
  - a PRM event is read-only in the calendar.
- **i18n:** the existing locale parity test covers the new keys.
- **Commands:** `pnpm lint`, `pnpm typecheck`, `pnpm test`, `pnpm build`. While working:
  `pnpm test -- contacts prm`.

## 15. Tasks: Client (`UwUMail-Client`, `wt/prm`)

The desktop app (`apps/desktop`, also Android/iOS) has its own React UI (not shared with
Webmail) and talks to UwUMail servers through `crates/uwumail-core`. PRM exists only for UwUMail
JMAP accounts whose session has `urn:uwumail:jmap:prm`. CardDAV and Google accounts show today's
contact page plus the vCard fields that their sync can carry.

1. **Core:**
   - `crates/uwumail-core/src/jmap.rs`: read the capability into the session (`prm: bool`,
     `prm_calendars: bool`).
   - New `crates/uwumail-core/src/jmap_prm.rs`, modelled on `jmap_shipments.rs`: `entries`,
     `create_entry`, `update_entry`, `destroy_entry`, `contact_mails` and `vcard_download`.
   - Bounded parsing: the server is trusted, but its data is not. Unknown kinds are skipped, and
     strings are truncated to the §9 limits.
   - `contacts/jmap_contacts.rs`: keep the `uwu*` properties when mapping cards (today the raw
     card passes through to TS as `JmapCard`; make sure nothing strips them), and send
     private-only patches.
   - Settings keys via `jmap_settings.rs`. Push: `ContactEntry` in `jmap_push.rs`.
2. **Tauri commands** in `apps/desktop/src-tauri/src/account.rs` (next to the shipment commands)
   and registered in `lib.rs`: `contact_entries`, `create_contact_entry`,
   `update_contact_entry`, `destroy_contact_entry`, `contact_mails`, `export_contact_vcard` (save
   dialog) and `prm_settings` / `set_prm_settings`.
3. **TS backend:**
   - `apps/desktop/src/backend/types.ts` and `contacts.ts`: the same type additions as Webmail
     §14.1 (keep the names identical, so a later move to shared code is easy).
   - `tauri.ts`: the commands; `contacts:changed` also fires on `ContactEntry` push.
   - Demo backend: `demo-prm.ts` with the same data as Webmail.
4. **UI** (`apps/desktop/src/features/contacts/`): the same as Webmail §14.4, with the mobile
   layout (the features/mobile patterns) in mind: segmented tabs, sheets and safe areas. Also the
   calendar feature (`features/calendar`): `uwuPrm` events read-only with the contact link.
   Settings: the calendar selects.
5. **Rules:** UI parts come from `@uwusuite/design`, and the `modern-web-guidance` skill before
   UI changes.
6. **i18n:** `apps/desktop/src/i18n/locales/{de,en}/{neutral,playful}.json`. All four files get
   every key; playful may be warmer but says the same.
7. **Release notes:** `release-notes/<version>.json` (de/en) entry (the main agent sets the
   version).

**Client deviations (06.12.2026):**

- The Vitest flows live in `features/contacts/PrmFlows.test.tsx` (contacts) and
  `features/calendar/Birthdays.test.tsx` (read-only people events), not in
  `ContactsFlows.test.tsx`.
- In a read-only shared address book the client hides Bearbeiten/Löschen but keeps the private
  PRM actions (star, archive, tags, stay in touch, entries), since those are the user's own (§2).
- The calendar selects sit in Settings → the mailbox → Contacts.

**Test plan (Client):**

- **Rust:** unit tests in `jmap_prm.rs` (parsing with bounds, unknown kind skipped, request
  shape). Run with `cargo test -p uwumail-core jmap_prm`. The Tauri crate is checked only via
  Docker (the workspace rule), so only `cargo check` it there if the commands changed.
- **Vitest:** extend `features/contacts/ContactsFlows.test.tsx` like Webmail (against the demo
  backend), add mapping tests in `backend/contacts.test.ts`, and add a `demo-prm.test.ts`
  sanity test. `i18n/locales.test.ts` covers key parity.
- **Commands:** `pnpm --filter @uwumail/desktop test`, `pnpm lint`, `pnpm typecheck`,
  `pnpm format:check`, and `cargo test -p uwumail-core` before the commit.

## 16. i18n: locales per repo

| Repo | Locales | Where |
|---|---|---|
| Server | de, en, fr, nl, ja, zh (the `language` setting, for calendar names and the stay-in-touch title only; fallback en) | strings in `prm.rs`, table §10 |
| Webmail | de, en, fr, ja, nl, zh | `src/i18n/locales/<lang>/` |
| Client | de, en, each in `neutral` and `playful` | `apps/desktop/src/i18n/locales/<lang>/{neutral,playful}.json` |

UI terms (de / en), to keep both apps consistent:

| de | en |
|---|---|
| Übersicht | Overview |
| Verlauf | History |
| Planen | Plan |
| Beziehungen | Relationships |
| Haustiere | Pets |
| Wie kennengelernt | How we met |
| Arbeit | Work |
| Essen | Food |
| Notizen | Notes |
| Aktivitäten | Activities |
| Lebensereignisse | Life events |
| Erinnerungen | Reminders |
| Aufgaben | Tasks |
| Geschenke | Gifts |
| Schulden | Debts |
| Favorit | Favorite |
| Archiv | Archive |
| Lange nicht gemeldet | Haven't been in touch |
| In Kontakt bleiben | Stay in touch |
| Letzter Kontakt | Last contact |

## 17. Order of work

1. Server, Webmail and Client start in parallel from this contract. The apps build against
   their demo backends first.
2. Once the server branch passes its tests, the apps test against a local server (Docker). Then
   come the joint fixes, here first if the contract changes.
3. Release: Server (with the SpamNet removal) → Webmail tag + pin → Client.
