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
- The same on every redirect: each hop is a new request through the same check.
- The admin's allowlist (hosts by name, or addresses and networks like `10.0.0.0/8`) lets intranet feeds
  in. A host on it may resolve anywhere but to unspecified or multicast addresses.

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

Still to come in later steps: migrations (`0110_news.sql` onward: `news_feed`, `news_item`,
`news_source` with `folder`, `news_collection`, `news_item_state`, `news_notified`), the scheduler and
retention, JMAP, notifications and the newsletter bridge.
