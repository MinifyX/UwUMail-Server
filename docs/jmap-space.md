# JMAP Space: notes, journal and tasks

Space is a private area of an account: quick notes that land in an inbox first, normal notes, one
journal entry per day and tasks. The plan with all decisions is
[`docs/plans/space.md`](plans/space.md); this page is the contract for client authors (phase 1:
storage, JMAP and capture, no AI yet).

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
later fails; phase 2 sorts captured notes with the AI and sets `sourceNoteId` on what it makes.

## SpaceNote (id prefix `sn`)

| Property | Type | |
|---|---|---|
| `state` | `"inbox"` \| `"note"` (default `"note"`) | client |
| `text` | `String` (≤ `maxTextChars`) | client |
| `tags` | `String[]` (≤ 50, each 1–64 chars; trimmed, duplicates removed) | client |
| `pinned` | `Boolean` | client |
| `sourceNoteId` | `Id\|null`: the note an AI result came from | server |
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
