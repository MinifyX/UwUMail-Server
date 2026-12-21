# JMAP Space: notes, journal and tasks

Space is a private area of an account: quick notes that land in an inbox first, normal notes, one
journal entry per day and tasks. The plan with all decisions is
[`docs/plans/space.md`](plans/space.md); this page is the contract for client authors (phase 2:
storage, JMAP, capture, AI sorting and reminders).

## Capability

`urn:uwumail:jmap:space` is in the session's `capabilities`, in `primaryAccounts` and in the
account's `accountCapabilities` when CalDAV is allowed for the account and the login has the `dav`
use (tasks live in a calendar):

```json
"urn:uwumail:jmap:space": {
  "maxTextChars": 100000,
  "maxTitleChars": 1000,
  "maxTags": 50,
  "maxTagChars": 64,
  "maxNotes": 50000,
  "buckets": ["inbox", "today", "soon", "planned", "someday"]
}
```

Only the account itself gets it, never shared accounts. Without it in `using`, the methods below
are `unknownMethod`; with CalDAV off they are `accountNotSupportedByMethod`.

Every type has `/get`, `/changes`, `/query` and `/set` (`/queryChanges` answers
`cannotCalculateChanges`). `/get` with `ids: null` answers `requestTooLarge` when there are more
than `maxObjectsInGet` objects; ask for ids from `/query` (`limit` at most 5,000). Patches replace whole properties (`tags/0` is refused).
Server-set properties (`id`, `createdAt`, `updatedAt`, ...) may be echoed unchanged; any other
value or an unknown property gives `invalidProperties`. All three are push types.

## Space/capture

`{"accountId", "text"}` (1 to `maxTextChars` characters, not only spaces) stores the raw text as a
`SpaceNote` with `state: "inbox"` and returns `{"accountId", "id"}`. Nothing is lost if anything
later fails. When the person lets it (`space.ai`), the AI then sorts the note in the background
([AI sorting](#ai-sorting)); the result arrives as a `SpaceNote` change.

## AI sorting

The server asks the person's assistant provider (the one their AI settings give summaries,
[jmap-assist.md](jmap-assist.md#assistsettings); Claude or any other the person or admin set up)
and counts the request as feature `space` in `Assist/usage`, under the provider's daily limits.
Without a provider, or with the user setting `space.ai` off (on by default, `false` in the preset
`quiet`, [jmap-settings.md](jmap-settings.md#presets)), notes stay in the inbox. With a provider
outside the server (Claude, ChatGPT, …) captured notes go there; the person turns that off with
`space.ai`, the admin by the providers allowed to summarize.

Local times (today, "at 9", due times and alerts written without a zone) are read in the time
zone of the account's default calendar, Europe/Berlin while it has none.

The model gets the note's text (its first 10,000 characters) between `<note>` markers as data,
today's date, the local time and the account's time zone, and nothing else: no journal entry, no
other note, no contacts. It gets no tools and answers JSON of a fixed shape; the server checks
every item (a known kind, a title, real dates no more than ten years off, `HH:MM` times, at most
ten items, five tags) and drops what does not fit. It can only make these things in this account:

| Kind | What the server makes |
|---|---|
| task | a `SpaceTask` (title, notes, bucket or due date/time), with the `person` it names kept in the result |
| reminder | a `SpaceTask` due at a date and time (09:00 without one) with `alert` at that time; a time already past gets no `alert` |
| event | a `CalendarEvent` in the account's default calendar, without participants; an event with other people, or without a default calendar that takes events, is never stored nor sent, only an `EventSuggestion` in the results |
| note | a new `SpaceNote` with up to five tags |
| journal | the text at the end of that day's journal entry (today without a date), a new entry if there is none |

Each made object carries its source: `sourceNoteId` on notes and tasks (`X-UWUMAIL-SPACE-SOURCE`
in the VTODO), `X-UWUMAIL-SPACE-SOURCE` in the VEVENT. The note itself gets `state: "processed"`
and its `results`:

```json
"results": [
  { "type": "SpaceTask", "id": "st4", "person": null, "etag": "\"3f…\"" },
  { "type": "CalendarEvent", "id": "v9", "etag": "\"9a…\"" },
  { "type": "EventSuggestion", "title": "Kino", "notes": "", "start": "2026-12-23T20:00:00", "end": null, "people": ["Nyu"] },
  { "type": "SpaceNote", "id": "sn12", "updatedAt": "2026-12-21T14:05:00Z" },
  { "type": "Journal", "id": "sj3", "text": "Heute war gut", "created": false }
]
```

A client creates a suggested event itself (`CalendarEvent/set`) once the person agrees. A note that
left the inbox before the answer came (moved, deleted, sorted by hand) is left as it is.

When nothing could be made of a note, or sorting failed, the note stays in the inbox with
`sortError`: `nothingFound` (no usable item), `overQuota` (a daily limit), `unavailable` (no
provider) or `failed` (the provider gave no usable answer). It goes back to `null` once a sort
succeeds. A client shows "sorting" from capture or process until the note changes.

### SpaceNote/process

`{"accountId", "ids"}` (strings, at most `maxObjectsInSet`): sorts these inbox notes in the
background, also when `space.ai` is off, one after the other in a single job; duplicates and notes
already being sorted are sorted once. Answers `{"accountId", "processing": [ids], "notProcessing": {id: SetError}}` (`notFound`, or
`invalidProperties` for a note not in the inbox). `assistUnavailable` when no provider may be used.

### SpaceNote/undo

`{"accountId", "id"}` of a `processed` note: destroys the tasks, notes and events made from it
(those deleted or changed since, by their ETag or `updatedAt` in `results`, are skipped), takes
the added text out of the journal entry (and the entry, if it was made for it and is empty then),
and puts the note back into the inbox with `results: []`. Answers `{"accountId", "id"}`;
`invalidArguments` for a note that is not processed.

## Reminders

A Space task that is not done rings at the time of each of its VALARMs (an absolute `TRIGGER`, or
a duration from `DTSTART`, or from `DUE` with `RELATED=END`; acknowledged alarms are skipped), and
at its due time when it has a due time and no VALARM. Apple Reminders' and Thunderbird's alarms
are standard VALARMs and ring the same way. The server's calendar alert worker
([jmap-calendars.md](jmap-calendars.md#alerts)) fires it as:

```json
{ "@type": "SpaceReminder", "accountId": "a1", "spaceTaskId": "st4", "uid": "…@uwumail", "alertId": "due", "title": "Zahnarzt anrufen" }
```

to the EventSource (event `spaceReminder`), the WebSocket, and Web Push subscriptions whose
`types` are `null` or name `SpaceReminder` (the `title` only when the push is encrypted). An app
snoozes with `SpaceTask/set` `alert` (a later time) and finishes with `done: true`. A repeating
task rings for its first time only. Tasks already in a Space list at the update are planned once
by migration 0120. A subscription that asks for `CalendarAlert` alone never gets `SpaceReminder`;
one with `types: null` gets it and should ignore an `@type` it does not know (RFC 8620, 7.2).

## SpaceNote (id prefix `sn`)

| Property | Type | |
|---|---|---|
| `state` | `"inbox"` \| `"note"` (default `"note"`) \| `"processed"` (set by the server only) | client |
| `text` | `String` (≤ `maxTextChars`) | client |
| `tags` | `String[]` (≤ 50, each 1–64 chars; trimmed, duplicates removed) | client |
| `pinned` | `Boolean` | client |
| `sourceNoteId` | `Id\|null`: the note an AI result came from | server |
| `results` | what the AI made of the note, see [AI sorting](#ai-sorting) | server |
| `sortError` | `String\|null`: why the last sort made nothing, see [AI sorting](#ai-sorting) | server |
| `createdAt`, `updatedAt` | `UTCDate` | server |

Filter: `state`, `pinned`, `tag` (one tag), `text` (case-insensitive substring). Sort:
`createdAt` (default, newest first), `updatedAt`. At most 50,000 notes per account, and notes and
journal together hold at most 64 MiB of sealed text (`overQuota`).

## Journal (id prefix `sj`)

| Property | Type | |
|---|---|---|
| `date` | `YYYY-MM-DD`, required, one entry per day | client |
| `text` | `String` (≤ `maxTextChars`) | client |
| `private` | `Boolean`: the AI never reads private entries | client |
| `createdAt`, `updatedAt` | `UTCDate` | server |

A second entry for a day (create or moving `date`) gives `alreadyExists` with `existingId`.
Filter: `after` (date ≥), `before` (date <), `private`, `text`. Sort: `date` (default, newest
first), `createdAt`, `updatedAt`. Mood, photos and prompts come in phase 3 as new properties.

## SpaceTask (id prefix `st`)

Tasks are VTODOs in a normal CalDAV calendar named "Space" (slug `space`, components `VTODO`),
made the first time a task is written. Apple Reminders, Thunderbird and others sync it both ways:
a VTODO they write there is a `SpaceTask`, and a task written over JMAP is a plain VTODO for them.
Deleting the calendar deletes its tasks; the next task makes a new one. A write changes only the
VTODO properties of the task properties that changed and keeps everything else.

| Property | VTODO | |
|---|---|---|
| `title` | `SUMMARY` (≤ `maxTitleChars`) | client |
| `notes` | `DESCRIPTION` (≤ `maxTextChars`) | client |
| `due` | `DUE`: `YYYY-MM-DD` (`VALUE=DATE`) or local `YYYY-MM-DDTHH:MM:SS` in the account's time zone (stored in UTC; a client's `TZID` is converted) \| `null`. A new `due` drops `DTSTART` | client |
| `bucket` | see below | client |
| `alert` | `VALARM`: local `YYYY-MM-DDTHH:MM:SS` of the earliest alarm \| `null`. Writing replaces all VALARMs with one `ACTION:DISPLAY` alarm at that time (`TRIGGER;VALUE=DATE-TIME`), or removes them; a time skipped by the clock change counts an hour later | client |
| `sourceNoteId` | `X-UWUMAIL-SPACE-SOURCE`: the note an AI result came from | server |
| `done` | `STATUS:COMPLETED` (+ `COMPLETED`, `PERCENT-COMPLETE:100`); `false` writes `NEEDS-ACTION`. Refused (`invalidProperties`) on a repeating task (`RRULE`) | client |
| `order` | `X-APPLE-SORT-ORDER` (integer) \| `null` | client |
| `parentId` | `RELATED-TO;RELTYPE=PARENT` with the parent's UID \| `null` (no cycles) | client |
| `updatedAt` | `UTCDate` of the last write | server |

`bucket` is read as: due today or earlier → `today`; else a kept `X-UWUMAIL-SPACE-BUCKET`
(`today`, `soon`, `someday`); else a due date → `planned`; else `inbox`. Writing `today`, `soon`
or `someday` keeps it in that property; `inbox` and `planned` remove it, and the bucket asked for
must be what the task then reads as (`planned` needs `due`, a task due by today is `today`),
otherwise `invalidProperties`. `parentId` may be a `#creationId` of the same request.

Filter: `bucket`, `done`, `parentId` (id or `null`), `text` (title or notes). Sort: `order`
(default, ascending, `null` last), `due`, `title`, `updatedAt`.

## Storage and the server key

Notes and journal entries are rows of their own; their text and tags are sealed with AES-256-GCM
under the server key that already seals the passwords of fetched mailboxes (setting
`fetch.secret_key`), bound to the table and account. The key is made on the first write. Only state, pinned, the day, the private flag and times stay readable. The
server can read everything, so search, the AI and reminders work without the person logged in.

The key sits in the settings table of the same database, so a database backup or restore carries
it along and nothing extra needs backing up. It keeps the text out of an extract, a log line or a
look at the table; it is no defence against someone holding the whole database. Tasks are calendar
data and stored like every other VTODO, unsealed, so CalDAV clients can sync them.
