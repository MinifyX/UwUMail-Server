# JMAP PRM: people, not just addresses

UwUMail Server keeps private notes about the people in your address books: favorites, tags,
how you met, food notes, "stay in touch" intervals, and lists of notes, activities, reminders,
relationships, pets, life events, tasks, gifts and debts. The webmail and the UwUMail apps use
it. All of it belongs to the account that wrote it: two people who share an address book each
have their own values, and none of it is ever in the vCard or in CardDAV.

The full contract (with every property, kind and example) is
[`docs/plans/prm.md`](plans/prm.md). This page is the summary for client authors.

## Capability

`urn:uwumail:jmap:prm` is in the session's `capabilities` (an empty object), in
`primaryAccounts` and in the account's `accountCapabilities`:

```json
"urn:uwumail:jmap:prm": {
  "maxEntries": 50000,
  "maxEntriesPerCard": 2000,
  "maxContactsPerActivity": 20,
  "calendars": true
}
```

- It is given when [JMAP Contacts](jmap-contacts.md) is: CardDAV allowed for the account and a
  login with the `dav` use. Only the account itself gets it, never shared accounts.
- `calendars` is `true` when CalDAV is allowed too. Without it, entries are stored but no
  calendar events are written.
- Everything below needs `urn:uwumail:jmap:prm` in `using`. Without it, the `uwu*` card
  properties are unknown properties, `ContactEntry/*` is `unknownMethod` and the `uwuContact`
  Email filter is `unsupportedFilter`.

## Private card properties

New `ContactCard` properties, per calling account:

| Property | Type | Set by |
|---|---|---|
| `uwuFavorite`, `uwuArchived` | `Boolean` (default `false`) | client |
| `uwuTags` | `String[]` (≤ 50, each ≤ 64 chars; trimmed, duplicates removed) | client |
| `uwuStayInTouchDays` | `UnsignedInt\|null` (1–730) | client |
| `uwuHowMet` | `{date, context, introducedBy, introducedByName}\|null` | client |
| `uwuFood` | `String\|null` (≤ 2,000) | client |
| `uwuLastContact` | `{date, source: "mail"\|"event"\|"activity"\|"channel", channelId?}\|null` | server |
| `uwuStayInTouchDue` | `YYYY-MM-DD\|null` | server |
| `uwuVcardBlobId` | `String` (`V` + card id) | server |

- Each property is replaced as a whole; patch paths into them (`uwuTags/0`) are refused.
- An update that only touches `uwu*` properties does not rewrite the vCard (no ETag or
  sync-token change) and is allowed for a sharee with read-only access.
- Server-set properties may be echoed with their current value; any other value gives
  `invalidProperties`.
- `uwuLastContact` is the latest of: mail stored for the account from or to one of the card's
  addresses (sent mail counts its recipients; junk, trash and drafts count nothing), a started
  calendar event with the address as organizer or attendee, the card's activities, and its
  channel signals (chats, calls, check-ins; [jmap-prm-channels.md](jmap-prm-channels.md)), then
  with `source: "channel"` and the `channelId`.
- Download the vCard with `uwuVcardBlobId` through the session's `downloadUrl`
  (`text/vcard`). Anyone who can see the card's address book may download it; others get 404.

## ContactEntry

One type for every list on a contact, id prefix `y`: `ContactEntry/get`, `/changes`, `/query`,
`/set` (`/queryChanges` is not supported).

- Common properties: `id`, `kind`, `contactIds`, `title`, `text`, `date`, `createdAt`,
  `updatedAt`, plus the properties of the kind.
- Kinds: `note`, `relationship`, `pet`, `lifeEvent`, `activity`, `reminder`, `task`, `gift`,
  `debt`. `kind` is immutable; a property of another kind gives `invalidProperties`.
- `contactIds` has exactly one card, except `activity` (1–20). Every card must be visible to
  the account.
- A relationship to another card (`relatedContactId`) creates a mirror entry on that card with
  the inverse relation (`parent` / `child`, ...). Both carry `pairId`, are updated together and
  destroyed together.
- `/query` filters: `contactId`, `kind` (string or list), `after` / `before` on `date`, combined
  with `AND`/`OR`/`NOT`. Sorts: `date`, `createdAt`, `updatedAt`. `limit` is at most 5,000.
- `/get` with `ids: null` returns at most `maxObjectsInGet` entries; use `/query` per contact.
- Errors: `invalidProperties` (the `properties` name the field), `overQuota` (50,000 per
  account, 2,000 per card), `forbidden` (changing `kind` or a relationship's contacts).
- When a card is deleted, its entries go with it; an activity with other people only loses the
  link, and relationships pointing to it become free text with the card's name.

## Calendar events

Activities and reminders become events, and so does a due "stay in touch". They are written by
the server only:

- Activities go to the activities calendar, reminders and stay-in-touch events to the
  reminders calendar. Both are created when first needed ("Aktivitäten",
  "Erinnerungen an Personen", in the account's language).
- Every PRM event is `CLASS:PRIVATE`, so sharees of the calendar see only busy time.
- `CalendarEvent/get` adds a read-only
  `"uwuPrm": {"kind": "activity"|"reminder"|"stayInTouch", "entryId": "y12"|null, "contactIds": ["k42"]}`
  on the account's own PRM events.
- They are read-only for everyone: `CalendarEvent/set` update or destroy gives `forbidden`,
  CalDAV PUT and DELETE give 403, and a new event with a `prm-` UID is refused. Change the entry
  instead.

Two [settings](jmap-settings.md) choose the calendars: `prm.activitiesCalendar` and
`prm.remindersCalendar`, each `"auto"` (default), `"off"` or one of the account's own calendar
ids. Changing a value moves the events; `"off"` removes them. Deleting the chosen calendar
falls back to `"auto"`, deleting the auto calendar sets `"off"`.

## Mail history

`Email/query` has a new filter condition `uwuContact: Id` (a card id). It matches mail with any
of the card's addresses in `from`, `to`, `cc` or `bcc` (exact, case-insensitive). A card the
account cannot see matches nothing. Combine it with `inMailboxOtherThan` for junk and trash.

## Push

`ContactEntry` is a push type ([push](jmap-push.md)) for accounts with the capability. Changes
to private card properties and last-contact dates arrive as `ContactCard` changes for that
account only.
