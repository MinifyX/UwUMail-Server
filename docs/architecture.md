# Architecture

```
                         ┌──────────────── uwumail-server (one process) ───────────────┐
 other mail servers ───▶ │ :25   SMTP (MX)  ──┐                                          │
 mail apps          ───▶ │ :587  submission ──┼─▶ uwumail-smtp ──▶ uwumail-store ──▶ /data│
                    ───▶ │ :465  submission ──┘      │  ▲             SQLite + blobs     │
                    ───▶ │ :993  IMAP ───────▶ uwumail-imap ───────────┘                  │
                         │                           ▼  │                                │
 other mail servers ◀─── │                    delivery queue                            │
                         │                                                              │
 browsers, JMAP     ───▶ │ :443  HTTPS  JMAP, web portal (uwumail-web), health          │
 Let's Encrypt      ───▶ │ :80   ACME challenges, redirect to HTTPS                     │
                         └──────────────────────────────────────────────────────────────┘
```

## Crates

### `uwumail-store`

Everything persistent, under one data directory:

| Path | Content |
| --- | --- |
| `uwumail.db` | SQLite in WAL mode: settings, domains, DKIM keys, accounts, addresses, mailboxes, message metadata, threads, keywords, change log, full-text index, outbound queue |
| `blobs/ab/cd/<sha256>` | Raw messages, stored once per content and reference-counted by triggers |
| `tls/` | ACME account, certificates, self-signed fallback |

All methods are async and run SQLite on the blocking pool: one writer
connection (immediate transactions) and a small pool of read-only
connections.

Design choices that matter later:

- **Change log per account.** Every write bumps the account's `modseq` and
  records `(kind, id, created|updated|destroyed)`. JMAP `*/changes` and IMAP
  CONDSTORE/QRESYNC read from it; a broadcast channel wakes push connections.
- **IMAP UIDs from day one.** Mailbox membership stores the UID per mailbox,
  with `uid_validity` and `uid_next`, so IMAP needs no second index.
- **Threads by message id.** Every referenced message id is mapped to a thread,
  so replies that arrive before their parent still join the conversation.

### `uwumail-tnef`

A decoder for Outlook's winmail.dat (`application/ms-tnef`): attachments, the body (compressed
RTF, the HTML wrapped in it) and meetings as iCalendar, plus unwrapping of Microsoft Safe Links.
It depends on no other crate of the workspace, so the UwUMail client uses the same code. Stored
mail is never changed: `uwumail-store` `tnef` decodes the part whenever the search index, the
calendar, the spam check, the assistant or JMAP need what is inside
([winmail-dat.md](winmail-dat.md)).

### `uwumail-smtp`

- `inbound`: one session type for MX and submission. Uses `smtp-proto` for
  command and DATA/BDAT parsing (including SMTP smuggling protection).
- `checks`: SPF, DKIM and DMARC through `mail-auth`, with a TTL cache that
  tests pre-fill.
- `spam`: scores mail from other servers (authentication results, greeting,
  reverse name, blocklists, reputation) and decides between inbox,
  greylisting, Junk and refusing; see [spam-filter.md](spam-filter.md). Lookups
  are bounded in time and a question without an answer scores nothing. The
  message itself is read once on a blocking thread (`spam::content` with
  `html`, `links` and `attachments`) for phishing links, dangerous attachments
  and header oddities; link domains are asked about on Spamhaus DBL. Moving mail
  into or out of Junk moves the sender's count in the store. `spam::bayes` takes
  messages apart into tokens, hashed with a key of the server, and learns them
  from a queue in the store in the background.
- `clamav`: hands the whole message to a ClamAV daemon over its INSTREAM command before the
  filter scores anything, when the scanner is switched on. A find refuses the message; anything
  else that is not a clear "clean" lets it through with a header saying nobody looked, because a
  scanner that is away must not stop the post. See [antivirus.md](antivirus.md).
- `sender_lists`: allowed and blocked senders of a person, a domain and the
  server, decided per recipient before the score. Host names count only when
  the reverse name points back to the sending address.
- `spam::words`, `spam::feeds`, `spam::lists`: word lists compiled into regex
  sets per scope, and the built-in lists, kept compiled between messages and
  compiled again when a list or its switch changed. `fetch` fetches lists from
  public addresses only (a resolver that drops private ones), without
  redirects, size-capped, zstd unpacked, with ETag / Last-Modified.
- `outbound` + `client`: the delivery worker claims due recipients with a
  lease, groups them by domain, resolves MX (or a relay / static route),
  delivers with opportunistic TLS, and records the outcome per recipient.
  Every CR or LF on its own leaves as CRLF, so no receiver can read a line
  (or an early end of the message) that this server did not see; submitted
  mail is signed after the same change.
- `mta_sts` + `https`: our domains' policies, and the policies of domains we
  deliver to. Those are fetched over HTTPS with a valid certificate and cached
  until they expire; an enforced policy limits delivery to the MX hosts it lists
  and requires a certificate valid for the host.
- `dane`: DNSSEC-validated lookups of the MX and TLSA records of domains we
  deliver to (RFC 7672). Usable TLSA records make STARTTLS mandatory and replace
  the certificate check with theirs (DANE-EE: the key or certificate, DANE-TA:
  the chain up to it); DANE comes before MTA-STS, and answers that do not
  validate hold the mail back.
- `tlsrpt`: every delivery session to another domain's MX counts by the day
  with its policy and TLS result (`tls_rpt_sessions`); once the day is over,
  domains with a `_smtp._tls` record get a gzipped RFC 8460 report by mail
  (queued and DKIM-signed) or HTTPS POST. See [tls-reports.md](tls-reports.md).
- `reports`: DMARC aggregate and TLS reports addressed to `dmarc-reports@` and
  `tls-reports@` a hosted domain are unpacked (capped), checked to be about the
  domain and stored as numbers instead of landing in a mailbox.
- `dnscheck`: the records a domain needs (MX, SPF, DMARC, DKIM) and the
  recommended ones (TLS reporting, SRV, MTA-STS including the policy file, CAA,
  and in a DNSSEC-signed zone the TLSA record for the server's key), resolved
  from the root servers down.
- `dkim`: RSA-2048 and Ed25519 keys per domain; submitted mail is signed with both.
- `microsoft`: tells Microsoft's refusals and throttling (`S3150`, `5.7.708`,
  `4.7.650`, `5.7.515` ...) apart from ordinary bounces; the delivery worker keeps
  them as issues per sending address or domain for the admins, and bounces explain
  them ([microsoft.md](microsoft.md)).
- `bimi`: logos cleaned into SVG Tiny PS, mark certificates and the
  `default._bimi` record, hosted per domain ([bimi.md](bimi.md)).
- `forward` + `srs`: after local delivery, mail also goes to a person's confirmed
  forwarding addresses. Mail to other servers gets an SRS envelope sender on
  the person's domain (HMAC-SHA256, valid 21 days), so SPF passes there; DKIM
  signatures stay intact. Our own sender address is kept only when SPF or DKIM
  proved it; otherwise it is rewritten like anybody else's. Mail whose From did
  not pass DMARC and belongs to the domain the forward would go out with (a
  forgery of our own domain at `p=none` or without a record) is not sent to
  other servers: there it would pass as ours. It stays in the mailbox, as does
  any mail a forward reached nobody with. Suspicious mail (DMARC quarantine or a
  junk score) is never forwarded, and a `Delivered-To` header stops loops. Bounces to SRS addresses
  are only accepted with an empty sender and go back to the original sender.
  Forwarding addresses of a domain have no mailbox and pass everything on the
  same way; when nobody else would get a junk message, it is refused instead.
- `dsn` + `texts`: bounces in German or English. Mail to our own people uses
  the internal tone (playful by default), mail to anyone else the external
  tone (neutral by default).

### `uwumail-jmap`

JMAP over HTTP with axum. Ids are a type letter plus the database id (`m12`,
`e34`, `t56`); blob ids are content hashes (`b<sha256>` for whole messages
and uploads, `p<sha256>_<part>` for single MIME parts). States are the
account's change sequence number, so every `/changes` call reads straight
from the store's change log, and push listens to the same broadcast channel.
`EmailSubmission/set` goes through `Smtp::submit`, exactly like SMTP
submission: sender checks, DKIM, local delivery and the queue. Submissions
wait for the undo window or their `sendAt` in `email_submissions` (with a
reference to the message's blob) and a background task hands them over when
they are due, so they survive restarts ([jmap-sending.md](jmap-sending.md)).
`/queryChanges` reads the same change log: whatever changed since the query
state is removed and, where it matches now, added again at its place.
Requests and push also run over a WebSocket (`/jmap/ws`, RFC 8887), and
programs can use an app password as a bearer token, made for them at
`/jmap/token` ([jmap-tokens.md](jmap-tokens.md)). Apps that are closed get the
same `StateChange` as Web Push through their push subscriptions, encrypted and
signed with the server's VAPID key ([jmap-push.md](jmap-push.md)).
`Email/unsubscribe` sends a newsletter's one-click unsubscription (RFC 8058)
through the same egress as remote pictures, and only for a `List-Unsubscribe`
a DKIM signature still vouches for ([jmap-unsubscribe.md](jmap-unsubscribe.md)).
Remote pictures come through `/jmap/image`, fetched once for the whole server
into a shared disk cache (`uwumail-smtp` `remote_images`: single flight, fair
shares per person, sizes told from the first bytes) ([jmap-remote.md](jmap-remote.md)).
`Email/imageText` reads the text in a message's pictures with Tesseract, run as
a program of its own ([jmap-image-text.md](jmap-image-text.md)).
The AI assistant (`urn:uwumail:jmap:assist`) lives in its own crate,
`uwumail-assist`: providers and the admin's policy, the two API shapes (Chat
Completions and Anthropic Messages, streamed or not), prompts that treat the
mail as data, checked answers, quotas, and the label queue that inbound delivery
fills and a background worker empties ([llm.md](llm.md),
[jmap-assist.md](jmap-assist.md)).

### `uwumail-imap`

IMAP4rev1 and IMAP4rev2 on port 993 with its own parser. Flags are the email's
keywords (only IMAP atoms are stored, whichever way they come, and IMAP leaves
out anything else it might find), the UIDs are the store's per-mailbox UIDs, and CONDSTORE/QRESYNC read
the account's change sequence number and a table of UIDs that left a mailbox.
IDLE listens to the store's broadcast channel like JMAP push. Folders others
share with the account ([sharing](sharing.md)) show under `Shared/<login>/`
and are read and written in the owner's account, within the ACL's rights.

A connection stays open for hours, so it does not live off its login: before
every command (and on each change while it idles) the session checks the login
again (`Store::live_login`). A revoked app password, a signed-out OAuth app, a
new password, IMAP switched off, or the account disabled, moved to the trash or
deleted ends it with `* BYE`. ManageSieve does the same, and so do the JMAP
WebSocket and EventSource. Account ids are never handed out twice (the store
keeps each table's highest id in `id_high_water`), so an id a connection holds
can only ever mean the account it logged in to.

### `uwumail-dav`

CalDAV and CardDAV under `/dav`, merged into the HTTPS router. Collections and
entries live in the store with an ETag each; every change counts up the
collection's change number, which is both the CTag and the sync token.
Calendar objects are checked with `calcard`, which also works out when an
event happens for time-range queries.

### `uwumail-web`

The web portal: a JSON API under `/api` and the React app from `web/`
(Vite, Tailwind, i18next; Nyu and the design tokens come from the UwUMail
app). `build.rs` embeds `web/dist` into the binary, so the server stays one
file; a build without `web/dist` shows a simple landing page instead. The
app serves every page from one `index.html` and picks the page from the URL.

Everyone logs in at the same place and lands in "My account" (`/account`);
admins also get "Server" (`/admin`). Portal preferences (language, tone,
theme) are stored per account.

An account is a person, an admin or a service. A service is a mailbox that
belongs to a program: it has no portal password at all, `can_use_portal()` is
false for it everywhere a session is made, and an admin keeps its app passwords
on its page. Each account carries five switches — SMTP, IMAP, JMAP, CalDAV,
CardDAV — and with neither IMAP nor JMAP it has no mailbox: SMTP refuses mail to
its address at RCPT time with a `550`, or hands it to the one address named in
`redirect_to`, which has to belong to this server.

The server overview opens with a health check in five areas:

- **DNS:** the latest DNS check of each domain, TLS failures and our own mail
  failing DMARC according to last week's reports.
- **Certificate:** days left and whether the certificate matches the hostname.
- **Sending:** failed logins or connections from the queue worker, a delivery
  probe, stuck mail and a high share of bounces.
- **Storage:** free disk space in the data directory and mailboxes near their limit.
- **Login:** admins without a second factor.

DNS checks run every six hours. The delivery probe runs hourly for a relay and
every six hours for direct delivery, and only when no mail went out
successfully in that time. For a relay, the probe logs in and quits. For direct
delivery, it reads the greeting of Gmail's MX on port 25 and quits. It never
sends mail. Admins can run all checks at once with "Check now".

Every five minutes the same look, plus backups and certificate renewals, turns
into admin alerts: kept per finding in the store, mailed to the admins when
they are new, worse, still red a day later or fine again
([admin-alerts.md](admin-alerts.md)). What happens (mail in and out, refusals,
failed logins) is counted in memory, written into a table of days every minute
for the statistics page, and served to Prometheus under `/metrics` when that is
switched on ([metrics.md](metrics.md)).

### `uwumail-mcp`, `uwumail-news` and `uwudocs-link`

`uwumail-mcp` is the MCP endpoint through which AI assistants of a person's choice work with their mail;
every tool runs the JMAP methods in-process as that person ([mcp.md](mcp.md)). `uwumail-news` fetches,
reads and filters feeds before they reach the store ([news.md](news.md)). `uwudocs-link` seals mail and
attachments for a paired UwUDocs ([jmap-uwudocs.md](jmap-uwudocs.md)).

### `uwumail-server`

The binary: configuration (`figment`: TOML + `UWUMAIL_*` environment),
certificates (`instant-acme`, file reload, self-signed), HTTP(S) with `axum`,
listeners and graceful shutdown, and management commands. With a paired
gateway it runs the tunnel client: connections that arrive through the tunnel
go to the same SMTP sessions and HTTP apps as the local listeners, and the
delivery queue connects to other servers through the gateway.

### `uwumail-tunnel` and `uwumail-gateway`

The [UwUMail Gateway](gateway.md) is a separate program for a small VPS.
`uwumail-tunnel` holds what both sides share:

- **QUIC** (`quinn` on rustls and aws-lc-rs, TLS 1.3 only, ALPN
  `uwumail-tunnel/1`). The server dials out and keeps the connection alive with
  keep-alives every 10 seconds; after 30 silent seconds it counts as lost.
- **Identities:** a self-signed Ed25519 certificate per side, pinned by the
  SHA-256 of the certificate. The server trusts only the fingerprint from its
  pairing code; the gateway accepts any client certificate in the handshake and
  decides afterwards, by fingerprint, whether it is the paired server. Handshake
  signatures are always checked, so a side has to hold its key.
- **Pairing codes:** `uwugw1` + base32 of the gateway's addresses and tunnel
  port, its fingerprint, a 128-bit one-time token and a 4-byte checksum.
- **Streams:** one per carried connection, each starting with a JSON message
  behind a 4-byte length. The server's first stream is the control stream
  (`Hello` with the token while pairing, answered by `Welcome` or `Refused`).
  The gateway opens a stream per public connection (`Open`: service, client
  address). The server opens one per outgoing connection (`Connect`: address,
  answered by `Connected` or `Failed`).

`uwumail-gateway` keeps its key, the paired server and the current token in
its state directory, checks the pairing every two seconds (so `unpair` takes
effect while it runs), limits connections in total and per network, answers
`421` on the SMTP ports while no server is connected, and connects outwards
only to its mail ports on public addresses.

## Security notes

- Every message from outside passes `uwumail_store::mime_limits` before
  anything parses it in full: at most 64 levels of nesting, 5,000 parts and
  20,000 header fields (see [configuration.md](configuration.md#limits-on-the-shape-of-a-message)).
  SMTP checks it at the door, `Store::ingest` for every other way in, and the
  spam filter, JMAP and iMIP only parse through `mime_limits::parse_message`.
- Submission requires TLS before AUTH (configurable), limits login failures
  per network (/64 for IPv6), and checks both the envelope sender and every
  From address against the account's addresses.
- `Authentication-Results` headers that claim our host name are removed from
  incoming mail before we add our own.
- Received headers of submitted mail contain neither the client's IP address
  nor its HELO name (opt-in via `smtp.reveal_client_ip`).
- Every protocol asks the account first: a switch that is off turns any
  password into a refusal (`ProtocolOff`), before the password is even looked
  at, and however the password was made. For DAV the collection decides which
  of the two switches applies.
- Logins from mail apps (JMAP, SMTP) go through one check. App passwords are
  16 random characters (about 79 bits), so a SHA-256 lookup is enough; they
  carry scopes ("mail", "smtp"), an optional expiry and when they were last
  used. The main password is checked with Argon2id and only accepted while the
  person has no second factor and has not asked for app passwords only. A
  refused main password shows up in the person's activity list.
- Second factors: authenticator apps (RFC 6238, SHA-1, 6 digits, ±30 s, each
  code once) and passkeys (WebAuthn without attestation; ES256, EdDSA, RS256,
  verified with aws-lc-rs). The first one brings ten recovery codes, stored as
  SHA-256. Password links replace the password, never the second factor.
  Sensitive changes (second factors, app passwords, letting a new OAuth app
  in, forwarding to another server) need the password again unless the login
  or the last confirmation is younger than ten minutes.
- Changes to someone's login are written to their activity list and put into
  their inbox as a short notice, so a takeover does not go unnoticed.
- Web portal sessions: a random token in an `HttpOnly`, `SameSite=Strict`
  cookie (`__Host-` prefixed and `Secure` over HTTPS); only its SHA-256 is
  stored. Requests that change something need the session's CSRF token in
  `X-CSRF-Token`; logins share the per-network failure limit. The app is
  served with a strict Content-Security-Policy and `frame-ancestors 'none'`.
  Over the server's own HTTPS with a trusted certificate, responses carry
  `Strict-Transport-Security: max-age=31536000` (not with a self-signed one).
- Private keys and the ACME account are written with mode 0600; the container
  runs as an unprivileged user without any capability and with
  `no-new-privileges`; the low ports are opened by the
  `net.ipv4.ip_unprivileged_port_start` sysctl of its own network namespace.
