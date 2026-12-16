# JMAP PRM channels: chats, calls, check-ins, suggestions and photos

PRM 2 adds the places where people actually talk: chats fed by bridges or by chat exports,
calls from the phone and one-tap check-ins. Each becomes a **signal** ("contact with card C on
day D via channel K") that feeds the last contact of [JMAP PRM](jmap-prm.md). No chat service
is named anywhere: people create their own channels. The contract is
[`docs/plans/prm-channels.md`](plans/prm-channels.md); bridges talk to the
[Bridge API](bridge-api.md), not to JMAP.

Everything here is private to the account, never shown through shared address books.

## Capability

`urn:uwumail:jmap:prmchannels`, given exactly when `urn:uwumail:jmap:prm` is (CardDAV allowed,
a login with the `dav` use):

```json
"urn:uwumail:jmap:prmchannels": {
  "enabled": false,
  "maxCustomChannels": 20,
  "maxHandlesPerChannel": 5000,
  "maxMessagesPerCall": 500,
  "maxMessageChars": 20000,
  "maxCallsPerUpload": 500,
  "icons": ["message", "chat", "send", "phone", "video", "mic", "headphones", "camera", "users",
            "globe", "mail", "at", "hash", "gamepad", "music", "heart", "home", "work", "school"],
  "importFormats": ["lines-v1"],
  "photoKinds": ["immich", "photoprism", "synology"],
  "maxPhotoSources": 3,
  "suggestionKinds": ["payment", "rhythm", "fact", "lifeEvent", "task", "gift", "askAbout",
                      "cheatSheet", "howWas", "digest"],
  "maxOpenSuggestions": 500
}
```

### PRM switch

`enabled` is the setting `prm.enabled` ([jmap-settings.md](jmap-settings.md)), also on the
`urn:uwumail:jmap:prm` entry. PRM is an add-on to the address book and **off** for new
accounts; accounts that already had PRM data when PRM 2 arrived start with it on. Off means for clients: the
plain address book, no Heute page, no PRM fields. The server keeps all data, refuses bridges
(`403 prmDisabled`) and runs no PRM AI; the JMAP methods keep working so a client can show
what is there once it is switched on again. `prm.start` (`"today"` | `"all"`) picks the start
page.

## PrmChannel (`pc…`)

| Property | Type | |
|---|---|---|
| `id` | `Id` | |
| `kind` | `"custom"`, `"mail"`, `"calendar"`, `"call"`, `"manual"` | built-ins exist once per account, read only |
| `name` | `String` | 1–100 characters |
| `icon` | `String` | one of the capability's `icons` (default `chat`), the keys of `CHANNEL_ICON_KEYS` in @uwusuite/design 2.6; built-ins use `mail`, `users`, `phone`, `heart` |
| `color` | `String\|null` | `#rrggbb` |
| `linkTemplate` | `String\|null` | http(s) URL, `{handle}` is replaced by the handle; "open" in the real app |
| `storeText` | `Boolean` | default `true`; `false` keeps signals only |
| `bridge` | `{hasToken, name, seenAt, state, detail}` | server-set; `state` `ok`\|`needsLogin`\|`error` from the bridge |
| `createdAt` | `UTCDate` | |

- **get, changes, set.** `create` answers with `bridgeToken` **once**; it is stored hashed.
  `update` with `rotateToken: true` makes a new one (the old one stops at once) and answers
  `{ "bridgeToken": … }`. Built-in channels can be neither changed nor destroyed (`forbidden`).
- **destroy** deletes the channel's handles, conversations, messages and signals in one go and
  revokes the token. Handles are logged as destroyed; messages are not logged one by one, so a
  client drops the messages of a destroyed channel itself. Last contacts are worked out again.
- `mail` and `calendar` stay PRM 1 sources of the last contact and write no signal rows; `call`
  is fed by `Prm/callLog`, `manual` by `Prm/checkIn`.

## PrmHandle (`ph…`)

A person's address in one channel: id, user name or phone number.

| Property | Type | |
|---|---|---|
| `id`, `channelId` | `Id` | |
| `value` | `String` | as the bridge sent it; compared lower case, phone numbers as E.164 |
| `displayName`, `phone` | `String\|null` | from `POST /handles` |
| `contactId` | `Id\|null` | the card; `null` = unassigned |
| `firstSeen`, `lastSeen` | `UTCDate` | |
| `ignored` | `Boolean` | "Ignorieren" in the assignment list |
| `suggestedContactIds` | `Id[]` | server-set for unassigned, not ignored handles, best first: same phone, same e-mail, same name or nickname (accent-insensitive, word overlap), the card chosen for the same display name in another channel. Up to 5 |

- **get, changes, query, set.** Filter: `channelId`, `contactId`, `unassigned`, `ignored`;
  sorted by `lastSeen`, newest first. `set` only updates `contactId` and `ignored`; create and
  destroy are `forbidden` (handles come from bridges and imports, and go with their channel).
- Nothing is assigned automatically. Assigning (or unassigning) rebuilds the card's signals
  in that channel from its messages. A deleted card puts its handles back to unassigned.

## PrmMessage (`pm…`)

Read only. One message or one-to-one call in a conversation.

| Property | Type | |
|---|---|---|
| `id`, `channelId`, `conversationId` (`pv…`), `handleId` | `Id` | |
| `contactId` | `Id\|null` | the handle's card |
| `kind` | `"message"\|"call"` | |
| `direction` | `"in"\|"out"` | |
| `sentAt`, `editedAt` | `UTCDate`, `UTCDate\|null` | |
| `text` | `String\|null` | `null` for calls, deleted messages and channels with `storeText: false` |
| `attachments` | `[{kind, name, size}]` | metadata only |
| `durationSeconds` | `Number\|null` | calls |
| `deleted` | `Boolean` | |

- **get** (with `ids`), **changes**, **query**. Filter: `contactId`, `channelId`,
  `conversationId`, `before`, `after` (UTCDate) and `text` (full text, all words). Sorted by
  `sentAt`, newest first; `sort: [{ "property": "sentAt", "isAscending": true }]` for a chat
  view. At most 1000 ids per page.
- Chat messages are found only here, in a profile: never by `Email/query` or the mail search.
- Chat text never expires.

## PrmSignal

`PrmSignal/query` with `filter: { contactId, after?, before? }` (days `YYYY-MM-DD`, `before`
exclusive) and an optional `limit` (≤ 2000) answers the rows themselves, newest day first:

```json
{ "accountId": "a1", "queryState": "42", "list": [
  { "contactId": "k7", "day": "2026-12-14", "channelId": "pc5", "direction": "in", "count": 14 }
] }
```

The client groups them per channel and day for the timeline ("Chat · 14 Nachrichten").

## Prm/checkIn

`{ contactIds: [Id] (1–20), channelId?: Id, date?: "YYYY-MM-DD" }`: "Hab mich gemeldet" or
"Gerade gesprochen". Writes an outgoing signal for each card on `date` (today in the account's
time zone by default, never later) in the `manual` channel or the one given. Answers
`{ accountId, date }`.

## Prm/callLog

`{ calls: [{ number, direction: "in"|"out", startedAt: UTCDate, durationSeconds }] }` (≤ 500),
from the Android app, calls since its last upload. A call whose number is a card's phone or an
assigned handle's becomes a signal in the built-in `call` channel; others are dropped. Answers
`{ accountId, matched, unmatched }`.

## Prm/importChat

`{ blobId, channelId, format: "lines-v1", ownName? }`: a chat export (a text file, or a zip
with exactly one `.txt`, ≤ 50 MB, ≤ 200,000 lines) into a custom channel.

- `lines-v1`: lines `[date, time] name: text` or `date, time - name: text`; dates `d.m.y`,
  `m/d/y` (`d/m/y` when the first number is over 12) or `y-m-d`, times `H:M[:S]` with optional
  AM/PM, in the account's time zone. Lines without such a head continue the message before.
- Without `ownName` (or with a name not in the export) nothing is imported: the answer is
  `{ imported: false, names: [...] }` (most lines first) for the person to pick themselves.
- With it: `{ imported: true, accepted, duplicates, rejected: [...], names }`. A second import
  of the same export adds nothing. An export with more than one other person is refused with
  `groupNotAllowed`.
- Imports are history: they do not count against the bridge's messages per day.

## PrmSuggestion (`ps…`)

What the rules and the AI propose; nothing is applied until the person accepts it
(docs/plans/prm-channels.md §10). Types: get, changes, query, set (update only).

| Property | |
|---|---|
| `kind` | `payment`, `rhythm`, `fact`, `lifeEvent`, `task`, `gift`, `askAbout`, `cheatSheet`, `howWas`, `digest` |
| `contactId` | the card, or `null` (a payment nobody matched, a digest) |
| `payload` | by kind, see below |
| `source` | `rule` or `ai` |
| `state` | `open`, `accepted`, `dismissed`, `never` |
| `expiresAt` | `cheatSheet`: the meeting's end; `howWas`: three days after; `digest`: a week |
| `createdAt`, `decidedAt` | UTCDate |

Payloads:

- `payment`: `{ direction: "out"|"in", amount: {amount, currency}, counterparty: {name, email},
  note, emailId, debtIds }`. `debtIds` are open debts of the card in the direction the payment
  settles (`iOwe` for money sent, `owesMe` for money received), best first: same amount, then the
  note in the title, then the oldest.
- `rhythm`: `{ days, contacts, name }`: the usual gap between contact days, rounded to 7, 14, 21,
  30, 45, 60, 90, 180 or 365. At most once per card, only for cards without a rhythm, from four
  contact days (signals and activities of the last year).
- `fact`, `lifeEvent`, `task`, `gift`, `askAbout`: `{ entry, reason }`, `entry` a ready
  `ContactEntry` create (`fact` and `askAbout` become a `note`).
- `cheatSheet`: `{ text, title, eventStart, contactIds }`, for a notification and the profile.
- `howWas`: `{ title, date, eventStart, contactIds }`: "Wie war …?" 15 minutes after a meeting
  with the card ends (`prm.afterMeeting`). Clients turn the new object into a notification.
- `digest`: `{ week, rhythm: [contactId], drifting: [contactId] }`: the weekly digest, Sunday
  from 18:00 in the account's time zone. `drifting`: cards whose last contact is twice their
  rhythm (their own, else the usual gap) ago.

`PrmSuggestion/query` filters `contactId`, `kind`, `state` (default `open`); newest first.

`PrmSuggestion/set` update `{ state, accept? }` decides an open suggestion (`never` may follow a
`dismissed`); `create` and `destroy` are `forbidden`. With `state: "accepted"`:

| kind | `accept` | does |
|---|---|---|
| `payment` | `{ action: "settle", debtId }` | sets the debt settled |
| `payment` | `{ action: "subtract", debtId }` | partial payment: the debt's amount drops, a settled debt with the part paid is added (same title, today); a payment as large as the debt settles it |
| `payment` | `{ action: "create", contactId?, title? }` | a new debt: money sent becomes `owesMe`, money received `iOwe` |
| `rhythm` | – | sets `uwuStayInTouchDays` |
| AI kinds | – | creates `payload.entry` |
| `howWas` | `{ text? }` | creates an `activity` from the meeting |
| `cheatSheet`, `digest` | – | nothing but the state |

The answer's `updated` value tells what changed: `createdEntryIds`, `updatedEntryIds`,
`updatedContactIds`. The same proposal (kind + card + key: the mail of a payment, the AI's title,
the meeting) is never made twice, whatever its state. Open suggestions older than 30 days, and
those past `expiresAt`, are dropped (`destroyed` in `/changes`); at most 500 stay open per account.

### Payments

The mail pipeline reads payment notices next to receipts: only mail with a DKIM signature of the
From domain (aligned) from a payment service's own domain (the receipt detector's list), never
mail the spam filter doubted, only with PRM and `prm.payments` on. Money in both directions,
amount, currency, the other side's name and address, and the note. The other side's card is found
by its e-mail, then its name.

## AI

Never per message (§9.3). Each source uses its setting: `prm.ai.notes` for capture and the cheat
sheet without chats, `prm.ai.chats` for chats. Requests count against the provider's quotas as
feature `prm` and against a cap of 200,000 tokens per account and day; when it is reached, the
next round waits for the next day.

- **A conversation went quiet:** an assigned one-to-one conversation with at least 10 new
  messages with text and none for 3 hours is read in chunks (about 24,000 characters per round);
  the result are `fact`/`lifeEvent`/`task`/`gift`/`askAbout` suggestions. A chat import and a
  bridge's backfill go the same way (no separate `chatImported`).
- **Before a meeting:** for events in the account's own calendars with people of its cards that
  start within 2 hours (`prm.cheatSheet`), a `cheatSheet` suggestion.
- Rounds run every 15 minutes.

### Prm/capture

`{ text, contactIds? }` (text ≤ 10,000 characters, ≤ 20 cards) → `{ proposals: [{ entry, reason
}], providerName }`. Without `contactIds` the cards the text names (a name or nickname word of three
letters or more) are given to the model instead, up to 20. `entry` is a ready `ContactEntry` create of kind `note`, `activity` (today
when no day is said), `task`, `gift` or `lifeEvent`, with only the `contactIds` given. Nothing is
stored: the client sends the ticked ones with `ContactEntry/set`. Errors as `Assist/*`
(`assistUnavailable` when `prm.ai.notes` is off).

### Prm/summarize

`{ contactId }` → `{ summary, providerName }`: "Zusammenfassen" in the profile, from the card's
entries and newest chat lines. Nothing is stored.

## PrmPhotoSource (`pp…`) and PrmPhotoPerson (`pf…`)

Photo libraries (§8): only "photos of person X on day D" is used, as signals in the source's own
channel (`kind: "photos:<id>"`, read only, direction `both`). No pictures, no asset ids.

`PrmPhotoSource`: get, changes, set. Properties `kind` (`immich`, `photoprism`, `synology`),
`name`, `baseUrl` (http/https, no login in it), `username` (Synology only, required there),
`secret` (write-only: the API key, the app password or the password; sealed like the passwords
of fetched mailboxes), and server-set `channelId`, `status` (`new`, `ok`, `error`), `detail`,
`syncedAt`, `createdAt`. At most 3 per account. Deleting one deletes its channel, people and
signals.

`PrmPhotoSource/test` `{ sourceId }` → `{ ok, people }` or `{ ok: false, error }`: asks the
library for its people now and keeps them for mapping.

`PrmPhotoPerson`: get, changes, query (`sourceId`, `contactId`, `unassigned`, `ignored`), set
(update `contactId`, `ignored` only). `name`, `sourceId`, `suggestedContactIds` (by name).
Mapping a person reads all their days at the next sync; unmapping drops the card's photo signals.

Once a day per source (`prm.photos` on): the people, then the days of every mapped person since
two days before the last sync. Requests leave like those to AI providers people set up: through
the egress (proxy when `[egress] assist` says so), to the local network only when the admin
allows private addresses for personal providers.

| Library | Asked |
|---|---|
| Immich | `GET /api/people`, `POST /api/search/metadata` with `personIds` and `takenAfter` (`x-api-key`) |
| PhotoPrism | `GET /api/v1/subjects`, `GET /api/v1/photos?q=subject:<uid>&after=` (Bearer app password) |
| Synology Photos | `/webapi/entry.cgi`: `SYNO.API.Auth` login, `SYNO.Foto.Browse.Person`, `SYNO.Foto.Browse.Item` with `person_id` (personal space) |
