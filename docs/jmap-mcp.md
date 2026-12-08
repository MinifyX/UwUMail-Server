# JMAP: approvals of AI assistants, "Not for AI" and AI drafts

What the webmail and the UwUMail apps need for [AI assistants over MCP](mcp.md): the approvals an
assistant waits for, the note on drafts an assistant wrote, and the *Not for AI* label.

## Capability

`urn:uwumail:jmap:mcp` is in the session's `capabilities` (an empty object), in `primaryAccounts`
and in the account's `accountCapabilities` for every account with a mailbox:

```json
"urn:uwumail:jmap:mcp": { "enabled": true, "approvalTtlSecs": 86400 }
```

- `enabled`: whether the admin allows MCP and the person switched it on. Approvals can still be
  read and declined while it is off; approving one needs it on.
- Everything below needs `urn:uwumail:jmap:mcp` in `using`.

## McpApproval

An action an assistant asked for that waits for the person's yes. Id prefix `q`.

| Property | Type | |
| --- | --- | --- |
| `id` | `Id` | |
| `connectionId` | `String` | The connection (`p12`) |
| `connectionName` | `String` | The connection's name, e.g. "Claude" (the person chose it or the client said so) |
| `kind` | `String` | `send`, `delete`, `emptyTrash`, `vacation`, `vacationOff`, `invite`, `respond`, `cancel`, `prmDelete` |
| `status` | `String` | `pending`, `approved`, `declined`, `expired`, `changed`, `failed` |
| `summary` | `String` | One sentence in the person's language: "Claude wants to send a mail to sam@example.net: Re: Invoice 1234" |
| `details` | `Object` | Exactly what will happen, see below |
| `createdAt`, `expiresAt` | `UTCDate` | An approval waits 24 hours |
| `decidedAt` | `UTCDate\|null` | |
| `outcome` | `String\|null` | Why it failed (`approval_changed`, `scope_removed`, `quota`, …) |

`details` by `kind`:

- `send`: `{ "emailId", "from": {name, email}, "sendAs": "self"|"shared"|"alias"|"masked",
  "to": [{name, email, known}], "cc": [...], "bcc": [...], "subject", "text",
  "attachments": [{name, type, size}] }` — the whole text, not a preview.
- `delete`: `{ "emails": [{id, from, subject, receivedAt}] }` (at most 100), `emptyTrash` the same
  plus `"count"`.
- `vacation`: `{ "isEnabled", "fromDate", "toDate", "subject", "textBody" }`.
- `invite`, `respond`, `cancel`: `{ "title", "start", "duration", "attendees": [{name, email,
  known}], "participation"?: "accepted"|"declined"|"tentative", "note"? }`.
  `start` is RFC 3339 with the person's UTC offset (`2026-12-10T09:00:00+01:00`), `duration` ISO 8601.
  For a change of an event (`update_event`) `title`, `start` and `duration` are the values the
  event will have, and `"changes": [{ "property", "old", "new" }]` lists every JSCalendar
  property that changes with its old and new value (the whole new description, for example).
- `prmDelete`: `{ "entries": [{id, kind, contactName, title, text}] }`.

Text written by others in `details` (subjects, bodies) is shown as plain text, never as HTML.

### Methods

- `McpApproval/get`: standard; `ids: null` gives the pending ones and those of the last 7 days.
- `McpApproval/changes`: standard.
- `McpApproval/query`: filter `{ "status": "pending" }` (or a list of states); sorted newest first.
- `McpApproval/set`: `update` only, with `{ "status": "approved" }` or `{ "status": "declined" }`
  for a `pending` approval. Anything else is `invalidProperties`; an approval that is no longer
  pending gives `invalidPatch` ("not pending"). On `approved`
  the action runs at once: the mail goes out (with the [undo window](jmap-sending.md)), the
  mails are deleted, the vacation reply is set. When what the approval is bound to changed since
  it was asked for (see below), the status becomes `changed` (outcome `approval_changed`) and
  nothing happens; when the connection no longer has the scope the kind needs (`send`:
  `mcp:mail.send`; `delete`, `emptyTrash`: `mcp:mail.delete`; `vacation`, `vacationOff`:
  `mcp:rules.vacation`; `invite`, `respond`, `cancel`: `mcp:calendar.invite`; `prmDelete`:
  `mcp:prm.write`), or the account's protocol switch for it is off, it becomes `failed` (outcome
  `scope_removed`) and nothing happens. The `updated` answer carries the new `status`.

Each approval is bound to the state it was asked in; the server keeps the bindings with the
action, they are not part of the object. A binding holds when

- `{ "account", "email", "blob" }`: the mail (a draft to send) is still there with the same
  content;
- `{ "account", "email", "inMailbox" }`: the mail is still there and still lies in that mailbox
  (database id, or JMAP id like `m5`), e.g. still in Trash for `delete` and `emptyTrash`;
- `{ "account", "event", "etag" }`: the event (database id; the series of an occurrence) is still
  there with the same ETag, for `invite`, `respond` and `cancel`.

`account` and `email` are database ids. Any other form counts as changed.

`McpApproval` is a [push](jmap-push.md) type: its changes arrive as `StateChange` like any other
type. Besides, when an assistant asks for an approval, every push subscription that has
`McpApprovalRequest` in its `types` (or no `types`) gets

```json
{ "@type": "McpApprovalRequest", "accountId": "a3", "approvalId": "q17", "kind": "send",
  "summary": "Claude wants to send a mail to sam@example.net: Re: Invoice 1234" }
```

with urgency `high`. The app shows it as a notification with *Look* and *Reject*: *Look* opens the
approval, *Reject* sets it to `declined`. The webmail opens the approval page from a notification
click.

The portal has the same approval as a page: `https://<host>/account/ai/approvals/<id>`.

## AI drafts

Drafts an assistant wrote carry the keyword `$aiDraft`. With `urn:uwumail:jmap:mcp` in `using`,
`Email/get` knows the property `uwuAiDraft`: `{ "connectionName": "Claude" }` for such a draft,
`null` otherwise. Clients show a small note *Written by Claude* on the draft. Editing the draft
in the webmail or the app makes it the person's: the new draft has no `$aiDraft`.

## Not for AI

Every person has the [base label](labels.md#base-labels) `notForAI` (*Nicht für KI* / *Not for
AI*) with the keyword `$notforai`. It can't be renamed or deleted and is never put on by itself.
A mail with it, and every mail in its thread, is hidden from every AI assistant. Clients offer it
everywhere labels are set (it comes with `AssistLabel/get` like the other base labels, with
`"base": "notForAI"`), also without the assistant switched on; a mail rule can set it with
`addflag "$notforai"`. Clients that set keywords directly use `$notforai`.
