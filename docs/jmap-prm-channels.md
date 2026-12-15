# JMAP PRM channels: chats, calls and check-ins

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
  "icons": ["chat", "bubble", "phone", "video", "camera", "game", "mail", "calendar", "check",
            "people", "heart", "work", "star", "music", "globe", "lock"],
  "importFormats": ["lines-v1"]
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
| `icon` | `String` | one of the capability's `icons` (default `chat`) |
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
