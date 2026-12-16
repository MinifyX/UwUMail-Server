# Bridge API

The only door for chat bridges (docs/plans/prm-channels.md §5). Plain HTTPS + JSON under
`/api/bridge/v1` on the server's own host name, not JMAP, so a bridge in any language stays
small. Bridges live in their own repository, one container each, off by default; the server
never calls a bridge. What the account sees of it is in [jmap-prm-channels.md](jmap-prm-channels.md).

## Auth

- `Authorization: Bearer uwub_…`: the token of one custom channel, shown once when the channel
  is created (`PrmChannel/set`) and again after `rotateToken`. Stored hashed. It can write only
  into its channel and read only its config.
- `401 invalidToken`: missing, wrong, rotated, or the channel was deleted. A network (an IPv6
  client by its /64) that sends 20 refused tokens in 15 minutes gets `429` instead of `401` for
  the rest of the window; a valid token from that network still gets in.
- `403 prmDisabled`: the account has PRM switched off (`prm.enabled`).
- `429 tooManyRequests`: more than 120 requests per minute for one channel.
- Bodies are JSON objects of at most 16 MB (`413 tooLarge`, `400 invalidJson`), read only after
  the token was accepted.

Errors are `{ "code": "…", "detail": "…" }`.

## Endpoints

### `GET /api/bridge/v1/config`

```json
{ "channelId": "pc5", "name": "Chat", "storeText": true, "since": "2026-12-14T21:00:00Z" }
```

`since` is the newest `sentAt` stored in the channel (`null` when empty): backfill from there.

### `POST /api/bridge/v1/status`

`{ "bridge": "name/version", "state": "ok"|"needsLogin"|"error", "detail": "…" }` → `204`.
Shown on the channel page.

### `POST /api/bridge/v1/messages`

`{ "messages": [Message, …] }`, at most 500 → `{ "accepted", "duplicates", "rejected": [{ "externalId", "reason" }] }`.

```json
{
  "conversationRef": "opaque, stable per 1:1 chat",
  "externalId": "opaque, unique within the conversation",
  "handle": "the other side's id / user name / number",
  "direction": "in",
  "sentAt": "2026-12-14T22:10:00Z",
  "text": "Schick mir die mal …",
  "attachments": [{ "kind": "image", "name": "IMG_0042.jpg", "size": 812345 }],
  "editedAt": null,
  "deleted": false,
  "kind": "message"
}
```

- `kind`: `message` (default) or `call`. A call has `durationSeconds` and no `text`. Only
  one-to-one calls; never group calls or voice rooms.
- Idempotent on `(conversationRef, externalId)`: the same message again is a duplicate; with a
  newer `editedAt` it replaces the text; `deleted: true` blanks it and keeps the row.
- **Groups must not be sent.** A conversation whose messages come from more than one handle is
  refused message by message with `groupNotAllowed`.
- `text` ≤ 20,000 characters (`textTooLong`), control characters other than line breaks and
  tabs are dropped. With the channel's `storeText` off the text is not stored.
- `sentAt` more than a day ahead is refused (`sentAtInFuture`); old messages are fine.
- At most 50,000 new or changed messages per channel and UTC day (`dailyLimit`), 5,000 handles per channel
  (`tooManyHandles`). Other reasons name the property (`direction: must be in or out`).
- `attachments`: metadata only, at most 50; files are never uploaded.
- Unknown handles are created unassigned; the person assigns them to a card. Messages of an
  assigned handle add a signal for the card's day and move its last contact.

### `POST /api/bridge/v1/handles`

`{ "handles": [{ "value", "displayName"?, "phone"? }] }` (≤ 500) → `{ "updated", "rejected" }`.
Names and phone numbers help the assignment suggestions.

### Reserved

`GET /api/bridge/v1/outbox` and `POST /api/bridge/v1/outbox/{id}/result` are reserved for
sending later; not built. The config answer will gain `canSend` then.
