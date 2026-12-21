# JMAP Space: notes, journal and tasks

Space is a private area of an account: quick notes that land in an inbox first, normal notes, one
journal entry per day and tasks. The plan with all decisions is
[`docs/plans/space.md`](plans/space.md); this page is the contract for client authors (phase 3:
storage, JMAP, capture, AI sorting, reminders, journal extras, links and the evening review;
phase 5: the year review).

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
  "maxPhotos": 20,
  "maxPhotoBytes": 15728640,
  "maxLinks": 50,
  "linkTypes": ["contact", "email", "event", "document"],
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
  { "type": "SpaceTask", "id": "st4", "person": "Nyu", "etag": "\"3f…\"", "suggestedLinks": [{ "type": "contact", "id": "k12" }] },
  { "type": "CalendarEvent", "id": "v9", "etag": "\"9a…\"" },
  { "type": "EventSuggestion", "title": "Kino", "notes": "", "start": "2026-12-23T20:00:00", "end": null, "people": ["Nyu"], "suggestedLinks": [] },
  { "type": "SpaceNote", "id": "sn12", "updatedAt": "2026-12-21T14:05:00Z" },
  { "type": "Journal", "id": "sj3", "text": "Heute war gut", "created": false, "updatedAt": "2026-12-21T14:05:00Z" }
]
```

A client creates a suggested event itself (`CalendarEvent/set`) once the person agrees.
`suggestedLinks` of a task or a suggested event are the contacts whose name or nickname matches
the `person`/`people` the AI named (at most three per name, matched on the server, never sent to
the model). They are only offered: the client adds one with a click, as `links` in a `/set`. A note that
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
the added text out of the journal entry, only in the form it was added (and the entry, if it was
made for it, is empty then and has not changed since: no edit, photo, mood or link),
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
| `links` | `Link[]`, see [Links](#links) | client |
| `sourceNoteId` | `Id\|null`: the note an AI result came from | server |
| `results` | what the AI made of the note, see [AI sorting](#ai-sorting) | server |
| `sortError` | `String\|null`: why the last sort made nothing, see [AI sorting](#ai-sorting) | server |
| `createdAt`, `updatedAt` | `UTCDate` | server |

Filter: `state`, `pinned`, `tag` (one tag), `text` (case-insensitive substring). Sort:
`createdAt` (default, newest first), `updatedAt`. At most 50,000 notes per account, and notes and
journal together hold at most 64 MiB of sealed text, or the account's quota when that is smaller
(`overQuota`).

## Journal (id prefix `sj`)

| Property | Type | |
|---|---|---|
| `date` | `YYYY-MM-DD`, required, one entry per day | client |
| `text` | `String` (≤ `maxTextChars`) | client |
| `private` | `Boolean`: the AI never reads private entries | client |
| `mood` | `1`…`5` \| `null` (1 bad, 5 great) | client |
| `moodLabel` | `String\|null` (≤ 32 chars, trimmed): an emoji or a word for the mood | client |
| `prompt` | `String\|null` (≤ 500 chars): the writing prompt the entry answers | client |
| `photos` | `Id[]` (≤ `maxPhotos`): blob ids of the entry's photos | client |
| `links` | `Link[]`, see [Links](#links) | client |
| `review` | `Object\|null`: a year review's result, see [Year review](#year-review); `null` for every other entry | server |
| `createdAt`, `updatedAt` | `UTCDate` | server |

A second entry for a day (create or moving `date`) gives `alreadyExists` with `existingId`.
A year review is an entry of its own and may share its day with the day's entry. Filter: `after`
(date ≥), `before` (date <), `private`, `review` (`true`: only reviews, `false`: none), `text`. Sort: `date` (default, newest
first), `createdAt`, `updatedAt`. Text the AI adds to an entry keeps its mood, photos and links.

Photos: upload the picture (`POST /jmap/upload/{accountId}`, at most `maxPhotoBytes`) and put its
`blobId` into `photos`. The server checks it is a JPEG, PNG, GIF, WebP, HEIC or AVIF by its first
bytes, seals it with the server key like the text and answers the entry with the photo's own blob
id (`J5`); download it like any blob (`/jmap/download/{accountId}/J5/{name}`, own account only).
A photo taken out of `photos` or whose entry is destroyed is deleted, and so is one a day old that
no entry took (a write that failed after its upload). At most 512 MiB of photos per account
(or the account's quota when that is smaller; `overQuota`), on top of the mail quota: photos are
not counted in it. An unknown or foreign photo id gives `invalidProperties`, an upload that is
not there `blobNotFound`, one too large `tooLarge`. The upload itself stays in the account's
uploads, unsealed, until uploads expire. Photos from Immich are not offered yet: the photo
libraries PRM uses ([jmap-prm-channels.md](jmap-prm-channels.md)) deliberately keep no pictures
and no asset ids.

### Writing prompts

`Space/prompt` `{"accountId", "date"?, "language"?}` (`date` `YYYY-MM-DD`, today in the account's
time zone by default; `language` a tag, German for `de…`, else English, the person's language by
default) answers
`{"accountId", "date", "prompt", "source"}`:

- `space.journal.prompts` `"list"` (default): the prompt of the day from a built-in list of 30
  (German and English), the same for everyone on a date; `source: "list"`.
- `"ai"`: when the AI may sort (`space.ai` on, a provider set up), the person's provider writes one
  (feature `space` in `Assist/usage`), at most one request per person, day and language, and only
  for a `date` at most a day from today (others get the list's); `source: "ai"`.
  The model gets the date, the language and the text of the three latest entries before that date
  that are not private (1,500 characters each) between `<entry>` markers as data. Any failure
  answers the list's prompt.
- `"off"`: `prompt` and `source` are `null`.

A client puts the prompt it showed into the entry's `prompt`.

## Evening review

With `space.journal.review` on (off by default, on in the preset `all`), the server pushes once a
day, at `space.journal.reviewTime` (`"20:00"` by default) in the account's time zone, or at the
next tick after it:

```json
{ "@type": "SpaceReview", "accountId": "a1", "date": "2026-12-21", "done": ["Steuer", "Abwasch"], "doneCount": 2, "left": 2 }
```

`done` are the titles of the Space tasks ticked off that day (at most 20, and only as many as fit
1,500 bytes so the push stays under its 4 KiB limit), `doneCount` how many were ticked off in all,
`left` the count of open tasks still in `today`. A day with nothing done and nothing left sends
nothing. It goes to the EventSource (event `spaceReview`), the WebSocket and Web Push
subscriptions whose `types` name `SpaceReview` (`null` is not enough, so older apps see nothing
they can't show; `done` only when the push is encrypted), like reminders only with CalDAV allowed. The app shows "Was hast du heute geschafft?"
with the list and offers to move the rest:

### SpaceTask/moveToTomorrow

`{"accountId", "ids"?}` (task ids, at most `maxObjectsInSet`; `null` for every open task in
`today`) moves each task to tomorrow: a `due` on or before today becomes tomorrow (at its time, if
it has one), a later one stays; an `alert` on or before today rings at the same time tomorrow,
unless the task has alarms relative to its dates or more than one (written by other apps): those
are kept and follow `due`. `bucket` is `planned` until tomorrow reads it as `today`. Answers
`{"accountId", "moved": {id: SpaceTask}, "notMoved": {id: SetError}}`; a done or repeating task is
`invalidProperties`, an unknown one `notFound`.

## Year review

`Space/review` `{"accountId", "years", "language"?}` (`years` 1 to 5 years, e.g. `[2025, 2026]`,
from 1970 to this year in the account's time zone; duplicates count once; `language` as for
[writing prompts](#writing-prompts)) starts the review in the background and answers
`{"accountId", "jobId"}`. `jobId` is the id of a new `Journal` entry the review is written into:
the client sees it arrive as a `Journal` change (and over push) and shows it while
`review.pending` is `true`. It is dated 31 December of the year for a single past year, else the
day asked. The person's provider writes it like the AI sorting (feature `space` in
`Assist/usage`, the provider's daily limits; also with `space.ai` off, since the person asked).
`assistUnavailable` without a provider, `nothingFound` (and no entry) when those years hold nothing
to look back on; while a review of the person is still running, another one
gets `providerFailed` with `retryAfter`.

```json
"review": {
  "years": [2025, 2026],
  "pending": false,
  "error": null,
  "counts": [{ "year": 2025, "done": 120, "notes": 40, "entries": 210 }, { "year": 2026, "done": 98, "notes": 55, "entries": 230 }],
  "summary": "Du hast dieses Jahr …",
  "themes": ["Umzug", "Backen"],
  "people": ["Nyu Example"],
  "highlights": ["Im März Kaffee mit Nyu."],
  "comparison": "Mehr gebacken als 2025."
}
```

`counts` are the server's own counts (done tasks by `completedAt`, notes by `createdAt`, journal
entries that are not private, by `date`). The entry's `text` puts it together for reading
("Rückblick 2025, 2026", the summary, done per year, themes, people, highlights, the comparison),
in German for a `de…` language, else in English. `error` works like `sortError`: `nothingFound`
(an answer with nothing usable), `overQuota`,
`unavailable` or `failed` (also a review cut off by a restart: still pending after an hour). A
failed review stays as an empty entry the client may delete. The person may edit or delete a
review like any entry; `review` itself is set by the server only.

The model gets, between `<year value="2026">` markers as data, per year: counts per month (done,
notes, entries, average mood), the names of contacts linked from those items with how often, the
done tasks (date and title, 120 characters), the journal entries that are not private (date, mood,
mood label, 600 characters) and the notes not yet sorted (date, tags, 300 characters; a sorted
note lives on as its tasks and entries), one line each without
line breaks. All years together get at most 60,000 characters, a quarter for tasks and notes each
and half for the journal; when a list is longer, lines are taken evenly over the year. It never
gets a private journal entry, what a private entry links to, or another review. It has no tools
and answers JSON of a fixed shape; the server keeps at most 6 themes, 8 people (only names that
are in the data), 6 highlights (200 characters each), a summary of 2,000 characters and a
comparison only for several years.

With `space.review.december` on (on by default, off in the preset `quiet`), an account that uses
Space gets one push a year, at the first tick from 1 December, 18:00 in its time zone (the setting
is read at that tick: turned on later, the offer waits for next December):

```json
{ "@type": "SpaceYearReview", "accountId": "a1", "year": 2026 }
```

to the EventSource (event `spaceYearReview`), the WebSocket and Web Push subscriptions whose
`types` name `SpaceYearReview` (`null` is not enough), only with CalDAV allowed and an AI provider
the person may use for Space. Nothing goes to
the AI until the person asks: the app shows "Dein Jahr im Rückblick?" and calls `Space/review`.

## Links

A note, journal entry or task can be linked to things outside Space, only when the person does it
(the AI only suggests, see [AI sorting](#ai-sorting)). `links` is a list of `{"type", "id"}`:

| `type` | `id` |
|---|---|
| `contact` | a `ContactCard` id (`k12`); PRM people are contact cards |
| `email` | an `Email` id |
| `event` | a `CalendarEvent` id |
| `document` | a UwUDocs document as the client knows it, e.g. `source/docId` |

At most `maxLinks`, ids of 1 to 256 characters without control characters; duplicates are
dropped, the order is kept. The server does not look the targets up: a link to a mail or contact
deleted since stays until the person removes it. Writing `links` replaces them all.

### Space/linksFor

`{"accountId"}` with exactly one of `contactId`, `emailId`, `eventId`, `documentId` answers
`{"accountId", "type", "id", "items": [{"type": "SpaceNote" | "Journal" | "SpaceTask", "id"}]}`:
what is linked to it, for a person's, a mail's or an event's view. Links are kept unsealed (only
ids), so this needs no unsealing; they go with their item however it is deleted (also over
CalDAV). A task moved to another calendar over CalDAV keeps its links, and a linked mail or contact
that is deleted leaves them: `items` can then name ids `/get` answers as `notFound`, which a
client skips.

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
| `completedAt` | `COMPLETED` as `UTCDate` \| `null` | server |
| `repeats` | `Boolean`: the VTODO has an `RRULE` | server |
| `links` | `Link[]`, see [Links](#links); kept in UwUMail only, not in the VTODO (writing them touches only `DTSTAMP`) | client |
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

Notes and journal entries are rows of their own; their text, tags, mood, prompt and photos are sealed with AES-256-GCM
under the server key that already seals the passwords of fetched mailboxes (setting
`fetch.secret_key`), bound to the table and account. The key is made on the first write. Only state, pinned, the day, the private flag and times stay readable. The
server can read everything, so search, the AI and reminders work without the person logged in.

The key sits in the settings table of the same database, so a database backup or restore carries
it along and nothing extra needs backing up. It keeps the text out of an extract, a log line or a
look at the table; it is no defence against someone holding the whole database. Tasks are calendar
data and stored like every other VTODO, unsealed, so CalDAV clients can sync them.
