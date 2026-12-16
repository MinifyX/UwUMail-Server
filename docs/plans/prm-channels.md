# PRM 2: channels, bridges, signals and suggestions (plan)

Status: contract, 15.12.2026. Server core (§2–§7, §11 mechanics, §13) and part 2 (§8–§10)
built on `feat/prm-channels`, see "Built so far" below. Builds on [prm.md](prm.md) (PRM 1, shipped in
0.41). Mockups: private artifact "UwUMail Kontakte als PRM – Mockups" (round 3 shows the
channel model). This file becomes the contract once the open questions in §16 are answered; if
an implementation has to deviate, change this file in the same commit.

## Built so far (server part 1, 16.12.2026)

Client docs: [jmap-prm-channels.md](../jmap-prm-channels.md), [bridge-api.md](../bridge-api.md).
Where the build differs from the text below, this list wins:

- Migration `0117_prm_channels.sql` (first written as 0116; renumbered after 0116_trap_sources). `prm_signals` keeps a `count` per card, day, channel and
  direction instead of `source_ref`; `prm_channels` has `bridge_detail` and `day`/`day_count`
  (daily limit) and no `ai_source` yet (§9 comes with the AI part).
- Built-in `mail` and `calendar` write **no** signal rows: they stay PRM 1 sources of the last
  contact. `call` gets signals from `Prm/callLog`, `manual` from `Prm/checkIn`.
- Built-in channels are read only (no rename, icon or link template).
- The Android call-log upload is the JMAP method `Prm/callLog` (§5.5/§7).
- `PrmSignal/query` answers the rows (`list`), not ids.
- Assignment suggestions (§6.1) are the server-set `suggestedContactIds` on `PrmHandle`; the
  `PrmSuggestion` objects of §10 come with the suggestions part.
- `Prm/importChat` needs `ownName`; without it the names of the export come back to pick from.
- AI per source (§9.1) is the UserSettings keys `prm.ai.notes|chats|mail` with
  `"off" | "local" | "claude"` (Claude, else the first other provider), not AssistSettings
  provider ids: presets cannot know provider ids.
- Preset keys (§11): `prm.afterMeeting`, `prm.chatImport`, `prm.callLog`, `prm.photos`,
  `prm.ai.*`, `prm.payments`, `prm.rhythm` (`off`|`weekly`), `prm.cheatSheet`; read-only
  `presets`/`presetTable` on `UserSettings`, writes through `UserSettings/applyPreset`. Global
  presets are named `quiet`, `balanced`, `all`.
- PRM off (§11.1) refuses bridges with 403; the JMAP methods keep working, clients hide PRM.
- The Bridge API is served by the JMAP crate next to `/jmap`, outside the honeypot; tokens
  `uwub_…`, 120 requests per minute and channel, bodies ≤ 16 MB.
- Deleting a channel logs its handles as destroyed, not each message.
- Security audit (docs/security-audit-0.60.0.md): edits and deletions count against the 50,000
  messages per channel and day; the Bridge API reads the body only after the token; refused
  tokens get 429 per network (IPv6 /64) while valid ones always pass; imports are stored in
  writes of 2,000 messages; money requests and invoices are no payments.

## Built so far (server part 2, 16.12.2026)

Migration `0118_prm_suggestions.sql` (photo sources and people, suggestions, `ai_seen` per
conversation). Where the build differs from §8–§11, this list wins:

- Suggestion kinds: `payment`, `rhythm`, `fact`, `lifeEvent`, `task`, `gift`, `askAbout`, plus
  `cheatSheet` (the cheat sheet is a suggestion that expires at the meeting's end, not a card
  property), `howWas` ("Wie war …?" after a meeting, a suggestion clients notify about) and
  `digest` (the weekly digest). No `assignHandle`/`assignPhotoPerson` objects: assignment
  suggestions stay `suggestedContactIds` on `PrmHandle` and `PrmPhotoPerson`. No
  `chatImported`: an import goes through "went quiet" like any conversation (chunked, one
  suggestion per finding).
- `prm_suggestions` has `key` (kind + card + key unique: a proposal is made once, whatever its
  state), `expires_at` and the state `expired` (dropped after 30 days or at `expires_at`,
  reported as destroyed). Accepting takes `accept` (`settle`/`subtract`/`create` for payments,
  `text` for `howWas`). A partial payment lowers the debt and adds a settled debt with the part.
- Payments: the receipts' payment-service domain list, DKIM-aligned From, rules only (no AI
  fallback yet; `prm.ai.mail` is not used so far). The balance per direction is summed by
  clients from the debts.
- The weekly digest and rhythm are rules, no AI. Rhythm: median gap of the contact days (signals
  and activities, last year), rounded to 7/14/21/30/45/60/90/180/365.
- AI moments: chats ("went quiet") and cheat sheets; the summary on demand is `Prm/summarize`.
  Provider choice per source as in part 1 (`local` never falls back to a cloud provider); only
  providers that may summarize serve PRM; usage feature `prm`; daily cap 200,000 tokens. Capture
  proposes ContactEntry creates only (no card property changes).
- Meetings are events in the account's own calendars with attendees of its cards; activities
  without attendees get no cheat sheet or "Wie war …?".
- Photos: adapters behind one `PhotoSource` type (match on the kind, no trait object);
  `prm_photo_people` has `account_id` and `synced_day`; photo signals use direction `both`;
  `PrmPhotoSource/test` takes a stored source (`sourceId`) and also fetches its people.
- Requests to photo libraries use the egress' client for AI providers (`Reach` like a personal
  provider), not a new egress purpose.

## Integration (16.12.2026)

Real-stack smoke (0.58.0 → this branch on the same volume, bridge by curl, DKIM-signed payment
notices, a local fake provider, Playwright on the webmail). Changes it led to:

- Channel icons are `CHANNEL_ICON_KEYS` of @uwusuite/design 2.6 (19 keys, only ever added to);
  built-in channels use `mail`, `users`, `phone`, `heart`.
- `Prm/capture` without `contactIds` hands the model the cards the text names (a name word of
  three letters or more), so "Festhalten" on Heute proposes entries that can be saved.
- Clients never apply a suggestion themselves: they send `accept` and the server does it (the
  webmail and the app first wrote the debt or entry and then failed on the missing `accept`).
- Photo sources: `name` and `username` (not `user`); `PrmPhotoSource/test` answers `error`.

## 1. Why

PRM 1 knows mail, calendar events and activities typed by hand. Friends don't talk by mail:
they write in chat apps, call and meet. So "last contact" says "overdue" for exactly the people
it should know best, and everything has to be typed in. PRM 2:

- makes **phones and chats** first-class sources without naming any chat service in this repo,
- **captures** a meeting in one tap or one voice note, the AI turns it into entries to confirm,
- **suggests** instead of asking: payments settle debts, rhythms, unknown chat handles,
- puts **presets** over every setting (all off / balanced / all on / custom).

Decisions (Lorin, 15.12.2026):

| Topic | Decision |
|---|---|
| Services | No service names, logos or service-specific code in this repo, Webmail or Client. People create their own **channels** (name, neutral icon, colour). |
| Bridges | One container per bridge next to the server, in the separate repo **UwUMail-Bridges** (off by default, clear warning). A bridge writes into exactly one channel through the Bridge API (§5). |
| Content | Bridges deliver **full text**. Stored privately for the account. |
| Direction | **Read only** for now. "Open" jumps to the real app through the channel's link template. Sending is reserved in the protocol (§5.6), not built. |
| Groups | **Ignored.** Only one-to-one conversations count and are stored. |
| AI | Never per message. Runs at chosen moments (§9). Provider per source: local / Claude / off. Default for chats: local. |
| Mobile | Mobile first for capture. iOS: Shortcuts message automation, Control Center / Action button, widget, share extension. Android: call log + share. |
| Photos | Adapters for Immich, PhotoPrism, Synology Photos behind one interface (§8). Only "photos with person X on day D" is used, never the pictures. No Google Photos, no iCloud. |
| Debts | Payment mails in **both** directions become suggestions (settle / subtract / ignore), a balance per person. |
| Rhythm | Suggested at most once per person, after ≥ 4 real contacts, only in the weekly digest, with "don't suggest again". |
| Settings | Every option on its own, plus presets per area and a few presets for all of UwUMail (§11). |
| Off by default | PRM (1 and 2) is an add-on to the normal address book and **off** until the person switches it on (§11.1). |
| Search | Contact search stays first-class with PRM on: a search field at the top of Kontakte, always. Chat messages are found **only in the profile**, never in the mail search. |
| Chat view | A **full chat view** per conversation (read only), besides the excerpts in the timeline. |
| Retention | Chat text never expires. |
| Calls in chats | A one-to-one call in a chat service is a **call** signal (bridge sends `kind: "call"`). Group voice rooms are not tracked. |

## 2. Concepts

| Concept | What it is |
|---|---|
| **Channel** | A place where the account talks to people. Built-in (`mail`, `calendar`, `call`, `manual`) or **custom** (created by the person, fed by a bridge or by the share sheet). |
| **Handle** | A person's address in one channel: an id, user name or phone number, as the channel knows it. Belongs to a contact card (or is still unassigned). One card has any number of handles in any number of channels. |
| **Conversation** | A one-to-one thread in a custom channel, identified by the bridge's `conversationRef`. Exactly one handle on the other side. |
| **Message** | One normalized chat message in a conversation (§5.3). |
| **Signal** | "Contact with card C on day D via channel K, direction in/out". Messages, calls, photos, share-sheet imports and manual check-offs all produce signals; last contact (prm.md §6) reads signals. |
| **Suggestion** | Something the server or the AI proposes and the person confirms or dismisses (§10). |

Built-in channels exist once per account and cannot be deleted: `mail` and `calendar` keep
their PRM 1 logic and only add signals; `call` is fed by the Android app (call log) and by the
iOS "just talked" action; `manual` is the "Hab mich gemeldet" tap.

## 3. Data (migrations 0117–0118, numbers checked at implementation time)

| Table | Columns (main) | Notes |
|---|---|---|
| `prm_channels` | `id, account_id, kind ('custom'\|builtin name), name, icon, color, link_template, bridge_token_hash, bridge_name, bridge_seen_at, bridge_status, store_text (bool, default 1), ai_source ('chats'), created_at` | `icon` from a fixed list of neutral icon keys; `link_template` e.g. `https://…/{handle}` (http/https only) |
| `prm_handles` | `id, account_id, channel_id, value, value_norm, display_name, resource_id NULL, first_seen, last_seen, ignored` | unique `(channel_id, value_norm)`; `resource_id` = contact card; `NULL` = unassigned |
| `prm_conversations` | `id, channel_id, conversation_ref, handle_id, last_at` | unique `(channel_id, conversation_ref)` |
| `prm_messages` | `id, conversation_id, external_id, direction ('in'\|'out'), sent_at, text, attachments_json, edited_at, deleted` | unique `(conversation_id, external_id)`; FTS5 index on `text` for search |
| `prm_signals` | `account_id, resource_id, day, channel_id, direction, source_ref` | one row per card, day, channel, direction (deduplicated); feeds last contact |
| `prm_photo_sources` | `id, account_id, kind ('immich'\|'photoprism'\|'synology'), base_url, secret_enc, status, synced_at` | secrets encrypted like other stored credentials |
| `prm_photo_people` | `source_id, person_ref, name, resource_id NULL, ignored` | mapping like handles |
| `prm_suggestions` | `id, account_id, kind, resource_id NULL, payload_json, source ('rule'\|'ai'), state ('open'\|'accepted'\|'dismissed'\|'never'), created_at, decided_at` | §10 |

- All of it is **private to the account**: never shown through shared address books (same rule as
  PRM 1 data).
- Deleting a channel deletes its handles, conversations, messages and signals in one transaction
  and revokes the bridge token.
- Deleting a card unassigns its handles and photo people (they go back to the assignment list,
  marked `ignored` if the person chose "forget").
- Backups include all tables. `secret_enc` stays encrypted in the backup.
- Last contact (prm.md §6) gets one more source: `signal`. The existing materialized
  `prm_cards.last_contact` keeps working; `prm_signals` writes trigger `prm::refresh` for the card.
  `last_contact_source` gains the value `channel` plus `channelId`.

## 4. JMAP

New capability `urn:uwumail:jmap:prmchannels`, given under the same condition as
`urn:uwumail:jmap:prm`. Types:

| Type | Methods | Notes |
|---|---|---|
| `PrmChannel` | get, changes, set | `set` create returns the bridge token **once** (`bridgeToken`), `rotateToken: true` makes a new one |
| `PrmHandle` | get, changes, query, set | `set` only changes `contactId`, `ignored`; filter `unassigned: true` |
| `PrmMessage` | get, query, changes | read only; query by `contactId`, `channelId`, `conversationId`, `before`, `text` (FTS); sorted by `sentAt`. Used by the timeline excerpts, the full chat view and the search **inside a profile**. Not part of `Email/query` or the global search |
| `PrmSignal` | query | per card, for the timeline ("WhatsApp · 14 messages" rows are grouped per channel and day by the client) |
| `PrmPhotoSource` | get, set, `PrmPhotoSource/test` | secrets write-only |
| `PrmPhotoPerson` | get, query, set | mapping like `PrmHandle` |
| `PrmSuggestion` | get, changes, query, set | `set` only changes `state` |
| `Prm/capture` | method | text (or a transcript) in, suggestions out (§9.2) |
| `Prm/checkIn` | method | the one-tap "Hab mich gemeldet": writes a `manual` signal for today |
| `Prm/importChat` | method | upload id of a chat export + channel id; parses on the server (§6.2) |

Push type names as usual. Limits are in §13.

## 5. Bridge API

The only door for bridges. Plain HTTPS + JSON under `/api/bridge/v1`, not JMAP, so a bridge
in any language is small.

### 5.1 Auth

- `Authorization: Bearer <bridge token>`. The token belongs to one channel of one account,
  stored hashed (like app passwords). It can only write to that channel and read its own config.
- Rate limit per token; a token that is rotated or whose channel is deleted is refused with 401.
- The server never calls the bridge. Bridges poll config and push data.

### 5.2 Endpoints

| Method | Path | Body / answer |
|---|---|---|
| `GET` | `/api/bridge/v1/config` | `{ channelId, name, storeText, since }` — `since` = newest `sent_at` already stored, for backfill |
| `POST` | `/api/bridge/v1/status` | `{ bridge: "name/version", state: "ok"\|"needsLogin"\|"error", detail }` → shown on the channel page |
| `POST` | `/api/bridge/v1/messages` | `{ messages: [Message, …] }` (≤ 500 per call) → `{ accepted, duplicates, rejected: [{externalId, reason}] }` |
| `POST` | `/api/bridge/v1/handles` | `{ handles: [{ value, displayName, phone? }] }` → upserts handle metadata (name, phone help the assignment suggestions) |

### 5.3 Message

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

- `kind`: `message` (default) or `call`. A call has `durationSeconds` and no `text`; it is stored
  as a message row without text and gives a signal like a call in the built-in `call` channel.
  Only one-to-one calls; group calls and voice rooms are never sent.

- Idempotent on `(conversationRef, externalId)`: a resend with a newer `editedAt` updates the
  text, `deleted: true` blanks it and keeps the row as a signal.
- `handle` is normalized per channel (`value_norm`: lower case, phone numbers to E.164 when they
  parse). Unknown handles are created unassigned.
- Group messages must not be sent. The server can't always tell, so bridges are responsible; a
  conversation whose messages come from more than one handle is rejected with `groupNotAllowed`.
- `attachments` are metadata only. No files are uploaded.
- `text` ≤ 20,000 chars; when the channel has `storeText = false` the server drops it and keeps
  the signal only (the person can switch this per channel even though the default is full text).
- `sentAt` more than 1 day in the future is rejected; older than the channel's creation is fine
  (backfill).

### 5.4 Signals from messages

Every stored message adds a `prm_signals` row for its card's day (once per card, day, channel,
direction), only when the handle is assigned. Assigning a handle later backfills its signals.

### 5.5 Built-in senders

The Client uses the same normalized shape through JMAP (`Prm/importChat`, `Prm/checkIn`, and an
internal call-log upload for Android), not the bridge endpoints.

### 5.6 Reserved: sending

`GET /api/bridge/v1/outbox` and `POST /api/bridge/v1/outbox/{id}/result` are reserved names for
a later "answer from UwUMail". Not built; the config answer will gain `canSend` then.

## 6. Handles and assignment

### 6.1 Suggestions

For each unassigned handle the server proposes cards, best first:

1. phone number equals a card's phone (E.164 compare),
2. e-mail equals a card's e-mail,
3. `displayName` matches a card's name or nickname (case and accent insensitive, token overlap),
4. the person chose this card for another handle with the same `displayName` in another channel.

The list "Wem gehört …?" (Heute and the channel page) shows the handle, its last messages (2
lines), the suggested cards and "new contact" / "ignore". Nothing is assigned automatically.

### 6.2 Chat export import (share sheet)

`Prm/importChat` takes an uploaded export (a text file or a zip with one) and a target channel.
Parsers live **here** only for formats that are plain text and documented by users' own
exports, selected by a `format` key the Client sends (`format: "lines-v1"`: the common
`[date, time] name: text` line format; more formats as plugins later). The parser is a pure
function with tests on fake data. Result: messages into the channel like a bridge would send
them, plus a `chatImported` suggestion with what the AI found (§9) when chats-AI is on.

## 7. Phone and Client sources

| Platform | Source | How |
|---|---|---|
| Android | call log | permission asked when the person turns it on; the app sends `{number, direction, startedAt, duration}` for calls since the last upload, once per day and when the app opens; only numbers that match a handle or a card phone are sent |
| Android, iOS | share sheet | "Chat exportieren" → UwUMail → `Prm/importChat` |
| iOS | Shortcuts automation | the app offers an App Intent "Kontakt mit … festhalten" (person + channel); the person sets up the "When I get a message from …" automation, the setup screen explains it |
| iOS | Control Center control, Action button, widget | App Intent "Gerade gesprochen": pick from the 4 most frequent people → `Prm/checkIn` |
| all | notification after an event | §9.3 |

## 8. Photo libraries

One trait in a new module `prm_photos`:

```rust
trait PhotoSource {
    async fn test(&self) -> Result<SourceInfo>;
    async fn people(&self) -> Result<Vec<PhotoPerson>>;           // id, name, face count
    async fn days_with(&self, person: &str, since: Date) -> Result<Vec<Date>>;
}
```

| Adapter | API | Notes |
|---|---|---|
| Immich | `/api/people`, `/api/search/metadata` with `personIds` and `takenAfter` | API key |
| PhotoPrism | `/api/v1/subjects`, `/api/v1/photos?q=subject:…&after=` | app password |
| Synology Photos | `SYNO.Foto.Browse.Person`, `SYNO.Foto.Browse.Item` with person filter (personal space) | account + password or app token; unofficial but stable |

- A daily job per source: `people()`, then `days_with()` for every person mapped to a card since
  `synced_at - 2 days`. Each day becomes a signal `channel = photos:<source>` (a built-in channel
  per source). A day with photos of two mapped people counts for both.
- Requests go through the egress proxy; private addresses allowed only when the admin allows
  them (`mayUsePrivateAddresses`, same rule as AI providers).
- People are mapped by the person (list like handles, suggestions by name). Nothing else is
  stored: no thumbnails, no asset ids.

## 9. AI

### 9.1 Provider

Uses the existing assistant (`uwumail-assist`): providers, quotas and the admin's policy. New
`AssistSettings` keys: `prm.ai.notes`, `prm.ai.chats`, `prm.ai.mail` each `{ provider: Id|null }`
(`null` = off). A provider counts as "local" when its endpoint is the server's own LAN model;
the settings screen shows "Lokal" / provider name / "Aus".

### 9.2 Capture (`Prm/capture`)

Input: text (typed or the client's transcript of a voice note), optional `contactIds` the
person picked. Output: a list of proposed entries, each a ready `ContactEntry` create (prm.md §5)
or a card property change, with a short reason. Proposals are returned, **not stored**; the
client shows them to tick and sends the ticked ones with `ContactEntry/set`. The prompt treats
the text as data (same rules as the other assist prompts). Voice notes are transcribed on the
device where the platform can (iOS/Android speech), otherwise by the provider; the audio is
never stored.

### 9.3 When the AI runs on chats

Never per message. Only at these moments, and only for conversations with new text since the
last run:

| Moment | What | Result |
|---|---|---|
| **Conversation went quiet**: no new message for 3 h after ≥ 10 new ones | facts, promises ("ich schick dir …"), life events, gift hints | suggestions on the card |
| **Before a planned meeting**: 2 h before an activity/event with the card | cheat sheet ("Spickzettel"): last thing, open things, ask about | stored on the card until the meeting ends, shown in the notification and profile |
| **Chat import** | same as "went quiet", over the whole import (chunked) | `chatImported` suggestion |
| **Weekly digest** (Sunday 18:00 local) | rhythm proposals, people drifting apart | digest notification + suggestions |
| **On demand** | "Zusammenfassen" button in the profile | answer only, nothing stored |

- A daily cap per account (tokens) on top of the provider quota; when reached, runs wait for the
  next day.
- After the meeting has ended (event end + 15 min) the app gets a push "Wie war …?" with actions
  👍 (writes an `activity` entry from the event), note, voice note, "didn't happen".

## 10. Suggestions

| `kind` | Made by | Payload | Accept does |
|---|---|---|---|
| `assignHandle` | rule (§6.1) | handle id, card ids | sets `contactId` |
| `assignPhotoPerson` | rule | person ref, card ids | sets mapping |
| `payment` | rule on mail ingest | direction, amount, counterparty, note, matching debt ids | settle a debt, or subtract (partial: the debt's amount drops, a `settledPart` note is added), or create a new debt |
| `rhythm` | weekly digest | days | sets `uwuStayInTouchDays` |
| `fact` / `lifeEvent` / `task` / `gift` / `askAbout` | AI (§9.3) | a ready `ContactEntry` create | creates it |
| `chatImported` | import | list of the above | creates the ticked ones |

- **Payments:** a detector in the existing mail pipeline (next to the shipment/receipt detectors)
  reads payment notices: sender verified by DKIM against a short built-in list of payment
  providers' domains (the list is data, not names in the UI), amount + currency + counterparty
  name/e-mail + note. Matching: counterparty → card (e-mail, then name); debts of that card in
  the matching direction (`iOwe` for money sent, `owesMe` for money received), exact amount first,
  then note ≈ debt title, then oldest. Never settles on its own.
- **Balance:** the profile shows the sum per direction; partial payments are kept as entries so
  the history adds up.
- `never` state: the same proposal (same kind + card + key) is not made again.
- Open suggestions older than 30 days are dropped.

## 11. Settings and presets

### 11.1 PRM switch

- One setting `prm.enabled`, **default `false`** for new accounts. Off means: Kontakte is the
  plain address book (list, search, card, edit, groups), no Heute page, no PRM fields or tabs,
  no PRM notifications, no bridges accepted (`/api/bridge/v1` answers 403 `prmDisabled`), no
  AI runs. Data already stored is kept, not shown, and comes back when switched on.
- Migration: accounts that already have PRM data (any `prm_entries` row or a `uwu*` card
  property set) get `prm.enabled = true`, so nobody loses what they use today.
- On: Kontakte gets the PRM pages, but the address book stays first: the search field sits at the
  top of the Kontakte sidebar on every page ("Kontakte suchen", ⌘K / Ctrl+K), typing shows
  matching cards at once, and "Alle Kontakte" is a normal alphabetical list with the PRM columns
  as an option. A setting `prm.start` (`today` | `all`, default `today`) picks the start page.
- The capability `urn:uwumail:jmap:prm` and `…:prmchannels` stay in the session either way; the
  account entry gets `enabled: Boolean` so clients know what to show.

- Every PRM 2 option is a setting of its own (`prm.*` keys, per account).
- **Per area preset** ("Kontakte", later "Spam", "Pakete" …): `off | balanced | on | custom`.
  The preset is not stored as a value of its own: the server compares the area's settings with
  the preset tables and reports the matching name, else `custom`. Choosing a preset writes all
  its keys in one call.
- **Global presets** for all of UwUMail ("Ruhig", "Ausgewogen", "Alles an"): set every area's
  preset at once. Defined in one table on the server so Client, Webmail and the portal agree.

| Setting | off | balanced | on |
|---|---|---|---|
| after-meeting notification | off | on | on |
| share sheet / chat import | off | on | on |
| Android call log | off | off | on |
| photo libraries | off | off | on |
| AI notes | off | Claude/first provider | Claude/first provider |
| AI chats | off | local | Claude/first provider |
| AI mail (payments etc.) | off | local | local |
| payment suggestions | off | on | on |
| rhythm suggestions | off | weekly digest | weekly digest |
| cheat sheet before meetings | off | on | on |

Bridges are never switched on by a preset (they need a container and a login).

The preset bar is a new component in UwUSuite-Design (`PresetBar`: segmented control with the
three presets + a read-only "Eigene" state, explanation line below), released there first. A
settings overhaul for Client, Webmail and the server portal (search, presets everywhere) is a
separate plan.

## 12. UwUMail-Bridges (separate repo)

- Private repo `MinifyX/UwUMail-Bridges`, one folder and one container image per bridge, a small
  shared library for the Bridge API (§5): token, batching, retry, `since`, status.
- Each bridge keeps its own login state in its own volume and exposes nothing to the network.
- Bridges filter out group chats before sending.
- First bridges, in order: the one for the most used messenger (linked-device protocol), the
  photo-sharing app's DMs, the gaming chat's **data package import** (a bridge that watches a
  folder for the official data export). Bridges that automate a person's own account go against
  the services' terms; the README says so, each is off until started on purpose.
- Anything that drives a personal account through a browser is **not** in this repo either; it
  stays private outside the project.
- Releases: images to ghcr (private), compose snippet in the README.

## 13. Limits

| What | Limit |
|---|---|
| custom channels per account | 20 |
| handles per channel | 5,000 |
| messages per call / per day per channel | 500 / 50,000 |
| message text | 20,000 chars |
| chat import upload | 50 MB, 200,000 lines |
| photo sources per account | 3 |
| open suggestions per account | 500 (oldest dropped) |

## 14. Clients

| Screen | Client (desktop + mobile) | Webmail |
|---|---|---|
| Heute | channel button per person (opens `link_template`), "Hab mich gemeldet", suggestions (payments, rhythm, "Wem gehört …?"), this week | same, desktop layout |
| Kontakte (PRM off) | the plain address book as today | same |
| Search | search field at the top of Kontakte on every page, ⌘K / Ctrl+K. Phone: large title „Kontakte“, the search field right under it, then a segmented control Heute / Alle Kontakte / Kanäle; the capture field belongs to Heute | same |
| Chat view | full read-only chat per conversation, search inside it | same |
| Profile | main button = most used channel; tags show "meist <Kanal>"; cheat sheet; timeline of signals grouped per channel and day, messages readable inline (read only) | same |
| Capture | sheet with text / voice note, proposals to tick | text only |
| Channels | list, create (name, icon, colour, link template), bridge token + status, per-channel "store text", delete | same |
| Assignment | "Wem gehört …?" list | same |
| Settings | preset bar + every option | same |
| iOS extras | App Intents, Control, widget, share extension, notification actions | – |
| Android extras | call log, share target, notification actions | – |

## 15. Order of work

1. **Server core:** channels, handles, messages, signals, Bridge API, JMAP types, last-contact
   integration, assignment suggestions. Tests with a fake bridge (plain HTTP calls in the
   integration binary).
2. **UwUSuite-Design:** `PresetBar`, neutral channel icon set, release.
3. **Client + Webmail:** Heute, profile, channels, assignment, settings; check-in; share import.
4. **AI moments + suggestions** (§9, §10), payments detector.
5. **Photo adapters** (Immich → PhotoPrism → Synology).
6. **Mobile extras:** iOS App Intents/Control/widget, Android call log.
7. **UwUMail-Bridges:** shared library + first bridge, then the others.
8. Release: Server → Webmail tag + pin → Client. Security review over the Bridge API, the import
   parser and the photo adapters before the release (`docs/security-audit-<version>.md`).

## 16. Open questions

None at the moment. Answered 15.12.2026: chat text never expires; chats are searched only in the
profile; a full chat view exists; one-to-one calls in chat services count as calls, group voice
rooms are not tracked; PRM is off by default (§11.1).
