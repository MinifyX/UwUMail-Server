# News

A reader for RSS, Atom and JSON feeds as its own area **News**, next to mail, calendars, contacts and
parcels. The server fetches the feeds, once per feed address for everyone subscribed; the webmail, the
apps and UwUNews for iOS only show them. Read and starred marks, sources and collections are the same on
every device over JMAP (`urn:uwumail:jmap:news`, like `urn:uwumail:jmap:shipments`).

The admin switches News on (`news.enabled`, off by default). Off means no capability, no UI and no
fetching.

## Decisions

| Topic | Decision | Why |
|---|---|---|
| Fetching | On the server, one request per feed address for all subscribers | Every device sees the same; a feed costs its publisher one request, not one per person and device |
| Parser | Taken over from UwUNews (`uwunews-feed`, commit 0b3ed8f): `feed-rs` for the formats, own OPML, discovery, filter rules and text | Already written and tested for exactly this; only its blocking fetcher was replaced |
| Item key | The feed's GUID, else the item's link, else `hash:` + SHA-256 of title and date | Stable across fetches without trusting `feed-rs`'s made-up ids (which change when a title is edited); an item repeated within one feed counts once |
| Full text | `dom_smoothie` (0.20), per source, off by default | A maintained Rust port of Mozilla's Readability.js: no JavaScript engine, no headless browser, the same results people know from Firefox's reader view |
| Cleaning full text | `uwumail-news` hands out the extracted HTML as it is; `uwumail-jmap` runs it through `safe_html` like mail before it goes out | `safe_html` lives in `uwumail-jmap`, which will depend on `uwumail-news`; the other way round would be a cycle. Pictures in it are never embedded: clients load them through the remote picture proxy (`remote.rs`) like a message's |
| Newsletter mailbox | Named "Newsletter", its own role `newsletter`. A folder of that name without a role is taken over (the role set) rather than making "Newsletter 2" | One folder people recognise in every client; IMAP sees an ordinary folder |
| Folders of sources | `news_source.folder`, optional. OPML import takes the outline groups over, export writes them back | Other readers export their feeds in folders; losing them on the way in would be a step back. Nested folders flatten into the outermost |
| Pictures in items | The cleaned HTML, `imageUrl` and `iconUrl` point at the remote picture proxy (`/jmap/image/{accountId}?url=…`, relative to the server); pictures that are not `http(s)` or `data:` are dropped, and so are styles and backgrounds | Mail leaves the choice to load pictures to the client; a feed is subscribed to on purpose, so its pictures load, but never from the reader's address. Styles could load from anywhere, so they go |
| Egress | Feed and article requests leave the way remote pictures do (`Purpose::Pictures`): through `[egress] proxy` when one is set and pictures take it | The same kind of request to the same kind of strangers; no new switch to explain. Addresses inside the network an admin allowed are reached directly, as the egress always does |

## Fetching (`crates/uwumail-news/src/fetch.rs`)

- Conditional GET with the ETag and Last-Modified of the last answer; a 304 costs nothing.
- When to ask again (`next_interval`): 30 minutes, or longer when the feed's `<ttl>` or `Cache-Control:
  max-age` say so (never sooner than 30 minutes because of them), never sooner than the admin's minimum,
  at most a day. After errors 30 minutes doubled per error in a row, at most a day. `Retry-After` (seconds
  or a date) is honoured up to a week.
- Limits: 30 s per request in all, 5 MB per answer (stopped while it streams in, or at once when
  `Content-Length` says more), 5 redirects followed by hand.
- XML: `feed-rs` reads with `quick-xml`, which resolves only the predefined and character entities.
  Entities a document declares are never expanded and external ones never loaded, so entity bombs and
  XXE get nowhere (tested).
- User-Agent `UwUMail-News/<version>`, no cookies, no referrer, nothing about people or the server.

### Server-side request forgery

Anyone can subscribe to any address, so the server must not become a way into its own network.

- Only `http` and `https`, no login in the address.
- Names are resolved by the fetcher, and every address is checked before connecting: nothing private,
  loopback, link-local, unique local, shared (CGNAT), multicast, unspecified or reserved, IPv4-mapped and
  NAT64 forms included (`uwumail_store::is_public_ip`, the check the rest of the server uses).
- The connection goes to the address that was checked, not the name: the egress dialer gets the IP
  itself, so a name that answers differently a second time (DNS rebinding) gets nowhere.
- Public addresses only on ports 80 and 443, so no request reaches a mail, SSH or admin port.
- The same on every redirect: each hop is a new request through the same check. Only permanent
  redirects (301, 308) move a feed to its new address; after a temporary one it stays where it was.
- The admin's allowlist (hosts by name, or addresses and networks like `10.0.0.0/8`) lets intranet feeds
  in, on any port. A host on it may resolve anywhere but to unspecified or multicast addresses.
- Looking up feeds (`NewsSource/discover`, creating a source by address) is limited to 30 per account in
  10 minutes, besides the 60 seconds per request.

## Full text (`crates/uwumail-news/src/fulltext.rs`)

The article page is fetched with the same fetcher (same limits, same checks), decoded in the charset its
`Content-Type` names, and `dom_smoothie` keeps the main content with links made absolute. The work runs on
a blocking thread.

## Layout

```
crates/uwumail-news/
  src/feed/      parse (RSS/Atom/JSON → Feed/Item), discover, filter, opml, text — from UwUNews
  src/fetch.rs   the fetcher: conditional GET, limits, SSRF checks, intervals
  src/fulltext.rs
  tests/integration/  one binary; feeds served by a fake server on 127.0.0.1, no internet
```

## Newsletter bridge

A source of kind `mail` is a rule on mail instead of a feed: the sender's address, its domain (and
every domain below it: `shop.example.com` takes `news.shop.example.com` too), or the list's `List-Id`
(the part in angle brackets). Stored in `news_source.mail_rule` as `{"type", "value"}`, lower case.

- **Delivery** (`crates/uwumail-smtp/src/inbound.rs`): after the spam check, a message that is not
  Junk, whose From authenticated (DMARC pass, or without a DMARC record an aligned SPF or DKIM pass:
  the bar of `trust.authenticated` in the MCP; with sender checks off nothing does) and that one of
  the person's mail sources matches (the narrowest wins: list, sender, domain)
  goes to their Newsletter mailbox instead of the inbox, past their Sieve rules (the source is the
  rule). Junk stays Junk and never becomes an item: spam is never news. A forged From is delivered
  as usual, Sieve included, so it cannot pass the person's rules by naming a newsletter's sender.
  Only SMTP delivery sorts this way; mail fetched from other accounts, imported or moved by hand stays where it lands.
- **Mail already there**: creating a mail source (`NewsSource/set`) takes the person's Inbox mail
  that came before by the same bar: of the newest 2000 Inbox mails that are not `$junk` (for a
  sender or domain rule: of those whose From fits), each the rule takes by its header, whose From
  this server's own `Authentication-Results` backs (only mail its SMTP stored, header block within
  16 KiB), leaves the Inbox for the Newsletter mailbox (other mailboxes it is in stay) and becomes
  an item, without a `NewsNotification` (it is not new). One such run per account at a time; a
  source made meanwhile takes only new mail. Archive and other folders are left alone, and
  destroying the source leaves the mail in the Newsletter mailbox.
- A domain rule needs a registrable domain (`shop.example`, not `com` or `co.uk`).
- **The mailbox**: role `newsletter`, named "Newsletter", made at the first matching mail. A top-level
  folder named "Newsletter" (any case) without a role is taken over instead (the role set). IMAP shows
  it as a plain folder without a special-use flag; JMAP shows the role.
- **Items**: each delivered mail is a `news_item` of that one person with `email_id` and `source_id`
  (no feed). Title, author, date and summary come from the mail; the content is the mail itself,
  shown with the mail display (`emailId`), images and unsubscribe included. Collections, search and
  filters work on subject and preview. The mail gives no new-mail push (the Newsletter mailbox is left
  out of `EmailDelivery` like Junk); a source with `notify` on announces each item as a
  `NewsNotification`, like a feed's, collections included.
- **Read**: an item's read is its mail's `$seen`, both ways. `NewsItem/set isRead` and
  `NewsItem/markAllRead` change the mail (as a server change, so labels learn nothing); `$seen`
  changed over IMAP or JMAP records the item as changed. Both `Email` and `NewsItem` move in push.
  Starred stays News's own.
- **Gone**: the item goes when the mail is deleted (and with its source), and as soon as the mail is
  marked as spam (`$junk`) or lies in Junk or Trash: spam is never news. "Not spam" or moving it
  back does not bring the item back. The News cleanup never
  touches these items or their mail; the folder's own rules do.
- **From a mail**: `NewsSource/suggest` lists the rules a mail offers, then `NewsSource/set` creates
  one. Mail that came before the source stays where it is.

## Settings

The admin's, in `[news]` (and the admin panel): `enabled` (off by default), `min_interval_minutes`
(15), `max_sources` per account (500), `allowlist` (hosts and networks inside). The person's:
`newsRetentionDays` in the preferences and UserSettings, one of 7, 14, 30, 60, 90 (default), 180, 365.

## Store (`crates/uwumail-store/src/news.rs`, migration `0110_news.sql`)

- `news_feed` and `news_item` are shared: one row per feed address, one per item of it (`feed_id` +
  `guid`). An item belongs to a person while they have a `news_source` for its feed.
- `news_item_state` holds read and starred per person and item; no row is unread.
- Collections keep their source ids (or none for all) and their rules as JSON. They are worked out
  when asked: the rules (`news::filter`, taken over from UwUNews; they live in the store because
  `uwumail-news` depends on the store, not the other way round) run over the candidates of the query.
- `news_fts` is a contentless FTS5 index like `email_fts`: title, summary, and the plain text of the
  feed's content or, once fetched, the full text.
- Changes go into the account's change log as `NewsSource`, `NewsCollection` and `NewsItem`. A new
  item of a shared feed is a created `NewsItem` for every subscriber; subscribing makes the feed's
  items created ones, unsubscribing destroyed ones (with the person's read and starred marks).

## Scheduler (`crates/uwumail-news/src/schedule.rs`)

Every minute, while `news.enabled`: up to 200 feeds whose `next_fetch_at` passed and that anyone
subscribes to, four at a time, one request each however many people have them. A good answer (or a
304) is recorded with the next time from `next_interval`; an error is kept on the feed
(`last_error`, `failures`), shown with every source of it, and backs off. New items of sources with
full text on get their article page fetched: 20 per feed and round at most, all of them within
60 s, so nobody's feeds hold a slot of the round for long; the rest are skipped. Parsing and the plain
text of items run on blocking threads.

A feed that answers from another address (a redirect) is moved there, so the next fetch goes there
directly. Is a feed with that address there already (OPML keeps the address as written, adding by
hand the one after redirects), its subscribers move over to it and the other row goes with its items:
one row and one fetch per address. Someone subscribed to both keeps one source.

Items dated before the longest retention of the feed's subscribers are not taken in at all, so the
cleanup and the next fetch do not take turns. Each person sees only the items within their own
retention (starred ones always), whatever others on the same feed keep.

## Retention

Once a day (whether News is on or not): feeds nobody subscribes to go with their items; an item goes
once it is older than every subscriber keeps items and nobody starred it. Dated items count from their
date, undated ones from the last time the feed listed them (else they would come back as new). This
only ever deletes items of feeds: never mail, and never a newsletter's item, which goes with its mail.

## Notifications

Over Web Push like the rest (`NewsNotification`, docs/jmap-push.md); the apps show them, on iOS with
the tap handled in `ios_notifications.rs` of the client.

- A source's first fetch after subscribing announces nothing (`news_source.primed`).
- Per round and person at most one push per collection and per source with notifications on, saying
  how many items are new, collections first. An item that would be in several goes with the first.
- `news_notified` remembers what was announced, so nothing is announced twice.
- The push carries `sourceId` or `collectionId`, `count` and `itemIds` (newest first): one item opens
  it, more open the list.

## AI assistants (MCP)

Assistants connected over [MCP](mcp.md#news) get News with the scopes `mcp:news.read` and
`mcp:news.write`, only while the admin has News on (off, the tools, the resource
`uwumail://news/unread` and the scopes in the portal are gone). The tools run the JMAP methods
below in-process, as the person. Everything a feed says is fenced as text of strangers, and reading
an item's text locks the conversation for changes like mail from a stranger. Removing a source,
marking all read and deleting a collection land in the activity log with undo, without an extra
yes. `news_notifications` lists what `news_notified` holds, newest item first. A newsletter item
follows the mail rules: search hits carry the mail's `trust` and `emailId`, items whose mail the
connection may not see (a hidden folder, "not for AI") are left out (search then gives no `total`),
`news_mark` answers `not_found` for them and `news_mark_all_read` leaves them as they are (it marks
item by item, at most 10,000 per call), and `news_get_item` reads it as `get_email` does, locking only
as that mail would. Code:
`crates/uwumail-mcp/src/tools/news.rs`, tests in `crates/uwumail-mcp/tests/integration/news.rs`.

## JMAP (`urn:uwumail:jmap:news`)

The template for the webmail, the apps and UwUNews for iOS. Code: `crates/uwumail-jmap/src/methods/news.rs`,
tests: `crates/uwumail-jmap/tests/integration/news.rs`.

### Session

Only while the admin has News on, for people with a mailbox, in their own account only (shared
accounts never have it). Off: the capability is missing from the session, and every News method
answers `accountNotSupportedByMethod`. Switching it, or changing its limits, changes the session
state, so clients fetch the session again.

```json
"capabilities": { "urn:uwumail:jmap:news": {} },
"accounts": { "a1": { "accountCapabilities": { "urn:uwumail:jmap:news": {
  "maxSources": 500, "maxCollections": 200, "minIntervalMinutes": 15,
  "retentionDays": [7, 14, 30, 60, 90, 180, 365], "defaultRetentionDays": 90
} } } },
"primaryAccounts": { "urn:uwumail:jmap:news": "a1" }
```

How long items are kept is the person's `newsRetentionDays` in `UserSettings`
(`urn:uwumail:jmap:settings`, one of `retentionDays`).

Ids: sources `ns…`, collections `nc…`, items `ni…`. Dates are UTCDate strings.

### NewsSource

| Property | Type | |
|---|---|---|
| `id` | Id | |
| `kind` | `"feed"` \| `"mail"` | `mail`: the newsletter bridge |
| `matcher` | `{ type: "sender" \| "domain" \| "listId", value }`\|null | `mail` only: what it takes |
| `url` | String\|null | the feed's address, as found (after redirects) |
| `title` | String\|null | the person's own name; null shows `feedTitle` |
| `feedTitle`, `siteUrl` | String\|null | from the feed, null until its first fetch |
| `iconUrl` | String\|null | through the picture proxy |
| `notify` | Boolean | a push per round with new items (default false) |
| `fullText` | Boolean | fetch each article's page (default false) |
| `position` | Number | order, the client's to keep |
| `folder` | String\|null | a group in the list; OPML folders |
| `lastFetchAt` | UTCDate\|null | last good answer |
| `lastError` | String\|null | last error, until the next good answer |
| `failures` | Number | errors in a row |
| `created` | UTCDate | |

- `NewsSource/get` (`ids` null = all), `NewsSource/changes`.
- `NewsSource/set`: `create` needs `url` and may set `title`, `notify`, `fullText`, `position`,
  `folder`; `update` changes those five; `destroy` unsubscribes, and the source's items go with
  their read and starred marks. `url` may be a feed, a web page or a bare host: the server looks
  for the feed (the address itself, the feeds the page names, then the usual paths). Errors in
  `notCreated`:
  - `multipleFeeds`: the page names several; `feeds` lists them as in `NewsSource/discover`. Create
    again with the chosen `url`.
  - `feedNotFound`: no feed there, or it could not be reached; `description` says why.
  - `overQuota`: as many sources as `maxSources`.
  - `alreadyExists`: the person already has that feed.
  The feed is fetched at the next turn of the scheduler (within a minute), unless someone already
  had it: then its items are there at once.
- `NewsSource/discover`: `{ accountId, url }` → `{ accountId, feeds: [{ url, title, siteUrl }] }`,
  without subscribing. Fails with `feedNotFound`.
- A newsletter source: `create` with `kind: "mail"` and `matcher` (no `url`, no `fullText`), plus
  `title`, `notify`, `position`, `folder`. A bad matcher is `invalidProperties`, the same one twice
  `alreadyExists`.
- `NewsSource/suggest`: `{ accountId, emailId }` → `{ accountId, emailId, matchers: [{ type, value,
  sourceId }] }`, the narrowest first (list, sender, domain); `sourceId` is the person's source with
  that matcher, else null. An unknown mail is `notFound`.

```json
["NewsSource/suggest", { "accountId": "a1", "emailId": "e42" }, "0"]
→ ["NewsSource/suggest", { "accountId": "a1", "emailId": "e42", "matchers": [
     { "type": "listId", "value": "news.shop.example.com", "sourceId": null },
     { "type": "sender", "value": "letter@news.shop.example.com", "sourceId": null },
     { "type": "domain", "value": "news.shop.example.com", "sourceId": null }] }, "0"]
["NewsSource/set", { "accountId": "a1", "create": { "m": { "kind": "mail",
     "matcher": { "type": "listId", "value": "news.shop.example.com" }, "title": "Shop" } } }, "1"]
```

```json
["NewsSource/set", { "accountId": "a1", "create": { "k": { "url": "https://cats.example.com/", "folder": "Tiere" } } }, "0"]
→ ["NewsSource/set", { "notCreated": { "k": { "type": "multipleFeeds", "properties": ["url"],
     "feeds": [{ "url": "https://cats.example.com/rss.xml", "title": "Katzen", "siteUrl": "https://cats.example.com/" },
               { "url": "https://cats.example.com/atom.xml", "title": "Katzen (Atom)", "siteUrl": null }] } }, … }, "0"]
```

### NewsCollection

A saved view over sources: worked out on every query, so changed rules apply at once, to old items too.

| Property | Type | |
|---|---|---|
| `id` | Id | |
| `name` | String | required |
| `symbol`, `color` | String\|null | for the client |
| `sourceIds` | Id[]\|null | null: all sources; otherwise the person's own sources only |
| `rules` | `{ any, all, exclude: String[], searchIn: "title" \| "titleAndContent" }` | words, case and accents ignored; all empty: everything |
| `notify` | Boolean | a push per round with new items in it |
| `position` | Number | |

`NewsCollection/get`, `/changes`, `/set` (create needs `name`; at most `maxCollections`, else `overQuota`).

### NewsItem

| Property | Type | |
|---|---|---|
| `id` | Id | |
| `sourceId` | Id | |
| `emailId` | Id\|null | a newsletter: the mail to show (Email/get); `isRead` is its `$seen` |
| `title` | String | |
| `link` | String\|null | the article |
| `author` | String\|null | |
| `publishedAt` | UTCDate\|null | |
| `receivedAt` | UTCDate | first seen by the server |
| `summary` | String | plain text, a few lines |
| `imageUrl` | String\|null | through the picture proxy |
| `hasFullText` | Boolean | |
| `isRead`, `isStarred` | Boolean | per person |
| `starredAt` | UTCDate\|null | |
| `contentHtml` | String | the feed's HTML, cleaned; only when asked for in `properties`, for at most 20 ids per call (`requestTooLarge`) |
| `fullTextHtml` | String\|null | the article page's main content, cleaned; only when asked for |

- `NewsItem/get`: `ids` is required (null is `requestTooLarge`); ids come from `/query`.
- `NewsItem/query`: `filter` is one object, every condition must hold (no operators):
  `sourceId`, `collectionId`, `isUnread`, `isStarred`, `text` (full-text search over title, summary
  and text), `before` (UTCDate: dated at or before). `sort` only `publishedAt` (newest first unless
  `isAscending`). Items without a date sort by `receivedAt`.
- `NewsItem/queryChanges`, `NewsItem/changes`.
- `NewsItem/set`: `update` with `isRead` and/or `isStarred` only. `create` and `destroy` are
  `forbidden`: items come and go with their feeds and the cleanup.
- `NewsItem/markAllRead`: `{ accountId, sourceId?, collectionId?, before? }` (none: everything)
  marks the unread ones read → `{ accountId, oldState, newState, markedIds }`. To undo, set
  `isRead: false` on `markedIds` with `NewsItem/set`.

```json
["NewsItem/query", { "accountId": "a1", "filter": { "collectionId": "nc3", "isUnread": true }, "limit": 50 }, "0"],
["NewsItem/get", { "accountId": "a1", "#ids": { "resultOf": "0", "name": "NewsItem/query", "path": "/ids" },
  "properties": ["title", "sourceId", "publishedAt", "summary", "imageUrl", "isRead", "isStarred"] }, "1"]
```

### HTML and pictures

`contentHtml` and `fullTextHtml` went through the same cleaning as mail (`safe_html`): no scripts,
handlers, frames or forms. On top of that, no `style` and no `background`, and every `<img src>` is
the proxy's address `/jmap/image/{accountId}?url=<encoded>` (relative: prefix the server's origin;
it takes the same login as JMAP, the webmail's cookie included). Pictures with other addresses are
dropped. Show the HTML the way mail is shown (sandboxed, no scripts).

### OPML

- `NewsOpml/import`: `{ accountId, blobId }` (an upload, at most 2 MB) → `{ accountId, created: [ids],
  notCreated: { "<xmlUrl>": SetError } }`. Every feed in the file, with its folder (nested folders as
  the outermost); nothing is fetched now, the scheduler does it. Feeds the person has are
  `alreadyExists`, past `maxSources` `overQuota`. An unreadable file is `invalidArguments`.
- `NewsOpml/export`: `{ accountId }` → `{ accountId, blobId, type: "text/x-opml", size }`, to download.

### Push

`NewsSource`, `NewsCollection` and `NewsItem` are data types in `StateChange` over EventSource,
WebSocket and Web Push, like any other, while News is on. A new item of a feed is a created
`NewsItem` for every subscriber. New items as a notification: `NewsNotification` (above).
