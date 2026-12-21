# JMAP extension: user settings

UwUMail Server keeps one settings document per account, so the webmail and the
UwUMail apps on every device show the same choices: theme, tone, trusted
senders, signatures, favorite folders, snoozed mail and so on. Theme, tone, language and five of the
webmail's mail choices are the same values the portal stores as preferences;
a change in the portal shows up here, and a change here shows up in the
portal.

## Capability

`urn:uwumail:jmap:settings` in the session's `capabilities` (an empty object)
and in the account's `accountCapabilities`:

```json
"urn:uwumail:jmap:settings": { "maxKeys": 5000, "maxSize": 1048576, "maxValueSize": 262144 }
```

| Limit | |
| --- | --- |
| `maxKeys` | how many keys `values` may hold, and how many one update may name |
| `maxSize` | how many bytes `values` may take, as a JSON object |
| `maxValueSize` | how many bytes one value may take, as JSON |

A client adds the capability to `using` to call the methods below. The
webmail, which signs in with the portal's session, gets the same session
document.

## UserSettings

A singleton like RFC 8621's `VacationResponse`.

| Property | Type | |
| --- | --- | --- |
| `id` | `Id` | always `singleton` |
| `values` | `String[*]` | a flat map of keys to JSON values, see [Keys](#keys) |
| `presets` | `Object` | server-set, only when asked for in `properties`: which preset the values match, see [Presets](#presets) |
| `presetTable` | `Object` | server-set, only when asked for in `properties`: every preset and its keys |

### UserSettings/get

Standard `/get` (RFC 8620, section 5.1). `ids` is `null` or `["singleton"]`;
any other id is in `notFound`. `properties` may pick `id` and `values`. The
`state` changes with every write, from here or from the portal, and not with
mail.

```json
["UserSettings/get", { "accountId": "a1", "ids": null }, "0"]
```

```json
["UserSettings/get", {
  "accountId": "a1",
  "state": "42",
  "list": [{ "id": "singleton", "values": {
    "theme": "dark",
    "conversations": true,
    "trustedSenders:@shop.example": true
  } }],
  "notFound": []
}, "0"]
```

### UserSettings/set

Standard `/set` (RFC 8620, section 5.3) with `ifInState`. Only `update` of
`singleton` does anything; `create` and `destroy` end up in `notCreated` and
`notDestroyed` with the type `singleton`, and any other id in `update` is
`notFound`.

The update is a PatchObject. Each key is `values/<key>` with the setting's key
as a JSON pointer token (`~1` for `/`, `~0` for `~`) and the new value, or
`null` to remove the key. A value is always set whole: a path that points
inside one (`values/signature:work/html`) is `invalidPatch`. Instead of single
keys the patch may give `values` as a whole object, which replaces all
settings, the portal's included; the two forms cannot be mixed
(`invalidPatch`). `updated` is `{ "singleton": null }`.

```json
["UserSettings/set", {
  "accountId": "a1",
  "ifInState": "42",
  "update": { "singleton": {
    "values/theme": "light",
    "values/trustedSenders:news@shop.example": true,
    "values/linkDomains:example.net": null
  } }
}, "0"]
```

The update is checked as a whole before anything is written: one bad key and
none of it is kept. Writes that reach the server later win, key by key.

Errors in `notUpdated`:

| `type` | When |
| --- | --- |
| `invalidProperties` | a key is not on the list below, or its value is not allowed; `properties` lists the offending keys as plain keys (`colour`, not `values/colour`), and any property other than `values` or `id` by its name |
| `invalidPatch` | a path points inside a value, has a bad `~` escape, or `values` and `values/…` are mixed |
| `tooLarge` | one value is larger than `maxValueSize` |
| `overQuota` | afterwards there would be more than `maxKeys` keys or more than `maxSize` bytes, or the update names more than `maxKeys` keys (removals and `null`s count too) |

A stale `ifInState` fails the whole call with `stateMismatch`, also when
another write slipped in between the check and the write.

### Presets

Settings of an area (`contacts`, `space`) can be set at once with a preset `off`,
`balanced` or `on`; global presets `quiet`, `balanced` and `all` set every area. Presets are not
stored: `presets` says which one the current values match, `custom` when none does. A key that
is not set counts as its `balanced` value.

```json
"presets": { "all": "balanced", "areas": { "contacts": "balanced", "space": "balanced" } }
```

| Key | off | balanced | on |
|---|---|---|---|
| `prm.afterMeeting` | `false` | `true` | `true` |
| `prm.chatImport` | `false` | `true` | `true` |
| `prm.callLog` | `false` | `false` | `true` |
| `prm.photos` | `false` | `false` | `true` |
| `prm.ai.notes` | `"off"` | `"claude"` | `"claude"` |
| `prm.ai.chats` | `"off"` | `"local"` | `"claude"` |
| `prm.ai.mail` | `"off"` | `"local"` | `"local"` |
| `prm.payments` | `false` | `true` | `true` |
| `prm.rhythm` | `"off"` | `"weekly"` | `"weekly"` |
| `prm.cheatSheet` | `false` | `true` | `true` |
| `space.ai` | `false` | `true` | `true` |
| `space.journal.mood` | `false` | `true` | `true` |
| `space.journal.photos` | `false` | `true` | `true` |
| `space.journal.prompts` | `"off"` | `"list"` | `"ai"` |
| `space.journal.review` | `false` | `false` | `true` |
| `space.review.december` | `false` | `true` | `true` |

`prm.enabled`, bridges and `space.journal.reviewTime` are never part of a preset. An area whose
`on` and `balanced` values are the same reads as `balanced` after either.

`UserSettings/applyPreset` writes every key of a preset in one write:

```json
["UserSettings/applyPreset", { "accountId": "a1", "area": "contacts", "preset": "off" }, "0"]
["UserSettings/applyPreset", { "accountId": "a1", "area": null, "preset": "quiet" }, "0"]
```

The answer has `oldState`, `newState` and the new `presets`. An unknown area or preset is
`invalidArguments`.

### Push

Every write moves the state and sends a `StateChange` for the type
`UserSettings` over the EventSource (`/jmap/eventsource`), with the new
`UserSettings` state:

```
event: state
data: {"@type":"StateChange","changed":{"a1":{"UserSettings":"43"}}}
```

A change of a synced preference in the portal is pushed the same way. A client
that sees a state it does not have calls `UserSettings/get`.

## Keys

Only these keys are accepted. Values are untrusted: whatever one device writes
is handed to the others.

| Key | Value |
| --- | --- |
| `theme` | `"system"`, `"light"` or `"dark"` |
| `tone` | `"playful"` or `"neutral"` |
| `language` | `"system"`, `"de"`, `"en"`, `"fr"`, `"nl"`, `"ja"` or `"zh"` (Simplified Chinese) |
| `conversations` | `true` or `false` |
| `remoteImages` | `"ask"` or `"always"` |
| `blockTrackers` | `"server"`, `"on"` or `"off"`: leave tracking pixels unfetched; `"server"` follows the server's default ([jmap-remote.md](jmap-remote.md#trackers)), ignored while the server enforces it |
| `mailAppearance` | `"auto"`, `"light"` or `"dark"` |
| `senderPictures` | `true` or `false` |
| `undoSendSeconds` | `0`, `5`, `10`, `20` or `30`: how long a submission waits before it goes; the server applies it ([jmap-sending.md](jmap-sending.md)), 10 when not set |
| `linkConfirm` | `true` or `false`: ask before opening links from mails |
| `darkImages` | `true` or `false`: recolor light images when a mail is darkened |
| `mail.detectEvents` | `true` or `false`: find dates in mails on the device, without AI (the date bar) |
| `prm.enabled` | `true` or `false`: Kontakte as PRM ([jmap-prm-channels.md](jmap-prm-channels.md#prm-switch)). Not set: off |
| `prm.start` | `"today"` or `"all"`: the start page of Kontakte with PRM on. Not set: `"today"` |
| `prm.afterMeeting`, `prm.chatImport`, `prm.callLog`, `prm.photos`, `prm.payments`, `prm.cheatSheet` | `true` or `false`, see [Presets](#presets) for the defaults |
| `prm.ai.notes`, `prm.ai.chats`, `prm.ai.mail` | `"off"`, `"local"` (only a provider on the server's own network: Ollama, or a loopback/private address or a name like `llm.lan`; never falls back to a cloud provider) or `"claude"` (Claude, else the first other provider); only providers that may summarize serve PRM. See [Presets](#presets) and [jmap-prm-channels.md](jmap-prm-channels.md#ai) |
| `prm.rhythm` | `"off"` or `"weekly"`: rhythm suggestions in the weekly digest |
| `prm.activitiesCalendar`, `prm.remindersCalendar` | `"auto"`, `"off"` or one of the account's own calendar ids: where PRM activities and reminders go ([jmap-prm.md](jmap-prm.md#calendar-events)); the server applies them |
| `space.ai` | `true` or `false`: the AI sorts captured Space notes by itself ([jmap-space.md](jmap-space.md#ai-sorting)). Not set: on |
| `space.journal.mood`, `space.journal.photos` | `true` or `false`: the apps offer a mood or photos in the journal ([jmap-space.md](jmap-space.md#journal)). Not set: on |
| `space.journal.prompts` | `"off"`, `"list"` (the built-in prompt of the day) or `"ai"` (made by the AI when `space.ai` is on, else the list's): what `Space/prompt` answers ([jmap-space.md](jmap-space.md#writing-prompts)). Not set: `"list"` |
| `space.journal.review` | `true` or `false`: the evening review push ([jmap-space.md](jmap-space.md#evening-review)). Not set: off |
| `space.journal.reviewTime` | `"HH:MM"`: when the evening review goes out, in the account's time zone. Not set: `"20:00"` |
| `space.review.december` | `true` or `false`: one push in December that offers a year review, without asking the AI ([jmap-space.md](jmap-space.md#year-review)). Not set: on |
| `assist.refineEvents` | `true` or `false`: ask the AI assistant for a mail's events by itself when it opens ([jmap-assist.md](jmap-assist.md)) |
| `nyu.animations` | `"on"`, `"reduced"` or `"off"`: Nyu's little animations in the webmail and the app. Not set: on, or reduced when the system asks for less motion |
| `assist.currency` | `"EUR"` or `"USD"`: the currency of AI costs for someone reading in English; other languages have their own (Japanese yen, Chinese yuan, euros for the rest) and ignore it. Not set: euros |
| `trustedSenders:<entry>` | `true`; `<entry>` is a lower-case address `a@b.c` or `@domain`, at most 254 characters |
| `senderAppearance:<address>` | `"light"` or `"dark"`; `<address>` is a lower-case address, at most 254 characters |
| `linkDomains:<domain>` | `true`; `<domain>` is a lower-case ASCII host name (IDNs in punycode), at most 253 characters |
| `signature:<id>` | `{ "email", "name", "html", "forNew", "forReplies" }`, see below; `<id>` is 1 to 64 of `A-Z a-z 0-9 _ -` |
| `verificationHeuristics` | `true` or `false`: also recognise codes in mail without a signed `Verification-Info` header; the server applies it ([verification-codes.md](verification-codes.md)). Not set: on |
| `verificationCleanup` | `"off"`, `"immediately"`, `"24h"` or `"7d"`: how long after its code expired a mail moves from the Inbox to the Trash; the server applies it. Not set: `"24h"` |
| `holidays` | `{ "country", "region" }` or `null`: the built-in holiday calendar, made and deleted by the server in the same write ([holidays.md](holidays.md)) |
| `weekNumbers` | `true` or `false`: the built-in week-number calendar ([holidays.md](holidays.md)) |
| `compose.attachmentReminder` | `true` or `false`: warn before sending when the text mentions an attachment and there is none. Not set: on |
| `accounts.order` | the person's accounts in the order they sorted them: a list of at most 200 different lower-case addresses. Not set: the default order |
| `unified.hidden:<address>` | `true`: this account's mail stays out of the unified views (inbox, unread, flagged, drafts, sent) and their badges; `<address>` as for `senderAppearance` |
| `notify.muted:<address>` | `true`: no notifications for this account |
| `notify.quietHours` | `{ "enabled", "from", "to", "days" }`, see below. Not set: no quiet hours |
| `unified.folders:<id>` | a folder reference, see below: this folder is also shown in the unified inbox |
| `folders.favorite:<id>` | a folder reference: pinned to the favorites at the top of the sidebar |
| `folders.hidden:<id>` | a folder reference: hidden in the sidebar |
| `snooze:<id>` | `{ "account", "messageId", "folder", "until" }`, see below |
| `template:<id>` | `{ "name", "subject", "html" }`, see below |

A signature has exactly these properties: `email` a mail address or `""` for
none, `name` at most 100 characters, `html` a string, `forNew` and
`forReplies` booleans. The server stores `html` as it is; every client cleans
it before use, like mail HTML, and images are only `data:` URIs. Its size is
bounded by `maxValueSize` for the whole value.

A folder reference is `{ "account", "folder" }`: `account` the account's
lower-case address (an app's account without one uses its login, lower-cased),
`folder` the folder's path with `/` between the levels, 1 to 1024 characters
without control characters. Its `<id>` is derived from both, so every device
writes the same key for the same folder: the first 16 hex digits of the
SHA-256 of `account + "\n" + folder`. The ids of snoozes and templates are
random, 16 characters. Every `<id>` is 1 to 64 of `A-Z a-z 0-9 _ -`.

Quiet hours have exactly these properties: `enabled` a boolean, `from` and
`to` times `"HH:MM"` (`00:00` to `23:59`; `from` after `to` runs over
midnight), `days` a list of different weekdays from `0` (Sunday) to `6`. The
devices hold notifications back themselves; the server does not.

A snooze is a message put away until later. It has exactly these properties:
`account` a lower-case address, `messageId` the message's Message-ID without
`<>` (1 to 998 characters, no spaces), `folder` the path of the folder it came
from, as in a folder reference, and `until` a UTC time like
`2026-10-21T07:00:00Z` (fractions of a second are allowed). The message itself
waits in the account's folder `Snoozed`. Whichever device or webmail sees
`until` pass first moves it back, marks it unread and removes the key.

A template is a text snippet for the composer with exactly these properties:
`name` 1 to 100 characters, `subject` at most 998 characters (both without
control characters), `html` a string, stored and cleaned like a signature's.

Lists are one key per entry, so two devices adding to a list at the same time
never overwrite each other; removing an entry is setting its key to `null`.

### Shared with the portal

These keys are not stored twice. They are the account's portal preferences,
where the two booleans are spelled `"on"`/`"off"`:

| Key | Portal preference |
| --- | --- |
| `theme` | `theme` |
| `tone` | `tone` |
| `language` | `language` |
| `conversations` | `mailConversations` |
| `remoteImages` | `mailRemoteImages` |
| `mailAppearance` | `mailAppearance` |
| `senderPictures` | `mailSenderPictures` |
| `undoSendSeconds` | `mailUndoSend`, the number as a string (`"10"`) |

Portal preferences that only concern one device (`motion`, `mailDensity`,
`mailSwipeLeft`, `mailSwipeRight`, `mode`) are not part of the settings and
not touched by a replacing update.
