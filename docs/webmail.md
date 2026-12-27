# Web mail

The mailbox in a browser, served by this server under `/mail`. It exists for the
case where the [app](https://github.com/MinifyX/UwUMail-Client) isn't there: a
borrowed laptop, someone else's phone, a quick look from work.

The interface lives in its own repository,
[UwUMail-Webmail](https://github.com/MinifyX/UwUMail-Webmail). It is the app's
own interface, cut down to what a browser does well, and it talks to this server
over JMAP. This page is about the server's half.

## How it gets in

There is no second login. Whoever is signed in to the portal is signed in to the
webmail, because it is the same session cookie — so two-factor, passkeys, the
session list and locking someone out all keep holding, without any of it being
built twice.

JMAP therefore accepts two ways of signing in:

| | Who uses it | What it has to send |
| --- | --- | --- |
| `Authorization: Basic` | Mail apps, with the account password or an app password | Nothing else |
| `Authorization: Bearer` | Mail apps, with an app password as a token ([jmap-tokens.md](jmap-tokens.md)) | Nothing else |
| The portal's session cookie | The webmail | The CSRF token in `X-CSRF-Token`, for anything but `GET` and `HEAD`; for the WebSocket, `?csrf=` and the server's own `Origin` |

Reading with the cookie alone is safe because the server sends no CORS headers
and the cookie is `SameSite=Strict`: another site can neither read an answer nor
get the cookie sent in the first place. Everything that changes something
carries the CSRF token, exactly like the portal's own JSON API.

Signing in this way is only for the webmail: it works while the webmail is
switched on, for accounts whose own switch is on, and never for a service
account or a shared mailbox — not even with a session cookie made some other
way. Their members open a shared mailbox in their own webmail. It deliberately does **not** look at the JMAP protocol switch — that
one decides what other mail programs may do with this account's password, and
taking someone's mail apps away should not quietly take away the browser too.

## Switches

| Where | What it does |
| --- | --- |
| Server → Settings → "Mailbox in the browser" (`http.webmail`) | The whole server. Off means `/mail` answers 404 and the session login for JMAP stops working. |
| People → a person → "Mailbox in the browser" | One account. Off means that person keeps every mail app and loses only the browser. |

Both default to on. As with every setting, the config file and `UWUMAIL_*`
environment variables win over the admin panel.

## What the server does that a browser may not

- **Cleaning message HTML.** `Email/get` offers `uwuSafeHtml` and
  `uwuHasRemoteContent` under the capability `urn:uwumail:jmap:webmail`. The
  rules are the app's (`crates/uwumail-jmap/src/safe_html.rs`): no scripts, no
  handlers, no frames, no forms, no `javascript:` — but tables, inline styles
  and the sender's layout survive, because that is what newsletters are made of.
  The webmail cleans a second time in the browser and shows the result in a
  frame without scripts, so a mistake in one place still has two doors to get
  past. HTML that would cost too much to clean gives `uwuSafeHtml: null`, and
  the text version is shown.
- **Telling its own notices apart.** `Email/get` offers `uwuSystemNotice`
  under the same capability: true only for mail this server wrote and put into
  the mailbox itself (security notices, admin alerts, reminders, bounces). It is
  stored with the mail when the server delivers the notice (`emails.system_notice`),
  never read from the message, so a header, the sender name "UwUMail" or
  `postmaster@` can not fake it, and mail stored over IMAP, JMAP import, Email/copy
  or a restore never has it. The webmail and the app show the UwUMail icon as the
  sender's picture for such mail, and only on accounts of a UwUMail server.
- **Building the message.** Sending goes through `Email/set` with a structured
  body, so the MIME is built here and not in a browser.
- **Fetching pictures.** A mail's remote pictures, once the reader lets them
  show, and the logos of company senders come through the server
  (`urn:uwumail:jmap:remote`, [jmap-remote.md](jmap-remote.md)). The sender
  sees the server — or the VPN in `[egress]` — and never who reads the mail.
  The page's policy allows pictures from its own origin only, so one that did
  not take that way can't load at all.
- **Unsubscribing with one click.** Where a newsletter offers RFC 8058's
  one-click unsubscribe, the server sends the POST (`Email/unsubscribe` under
  `urn:uwumail:jmap:unsubscribe`, [jmap-unsubscribe.md](jmap-unsubscribe.md)).

For a long time the webmail never asked the server to follow a
`List-Unsubscribe` link, because that lets a mail header decide where this
server sends requests. One-click unsubscribing changes that on purpose, but
only under rules that keep the header from choosing freely: a DKIM signature
that still holds must cover both `List-Unsubscribe` and
`List-Unsubscribe-Post`, each header must be there once, the link must be
`https` to a public address (checked again after name resolution, no redirects
followed), and the request leaves through `[egress]` like a remote picture,
without cookies, referrer or anything about the reader. Each message is sent at
most once in five minutes, and each login at most 30 times an hour.

Where that does not hold, the server answers `cannotUnsubscribe` and sends
nothing. The webmail then does what it always did: it sends the unsubscribe
mail itself where the newsletter offers one, and otherwise opens the sender's
page in a tab. When the server tried and failed (`unsubscribeFailed`), the
webmail says so and offers the same way.

## How the webmail gets into the binary

`webmail.pin` names the repository and one full commit hash. The container build
clones exactly that commit, builds it with pnpm, and `crates/uwumail-web/build.rs`
embeds the result next to the portal. A branch name would mean the same server
tag builds something different tomorrow, so it is always a hash.

Moving to a newer webmail is a change to `webmail.pin` — visible in the diff,
visible in the changelog, and one CI run to prove it still builds.

For working on it locally, point the build at a folder instead:

```bash
UWUMAIL_WEBMAIL_DIST=../UwUMail-Webmail/dist cargo build -p uwumail-server
```

Without either, the server simply has no webmail: `/mail` is not routed, the
portal offers no button, and everything else works as before.

- **Holding mail back.** "Undo send" and "send later" are the server's: every
  submission waits for the person's undo window (10 seconds unless they chose
  otherwise) or its own `sendAt`, survives a restart while it waits, and is
  cancelled with `undoStatus: canceled` ([jmap-sending.md](jmap-sending.md)).
- **Signatures and address suggestions.** The signatures of the sending
  addresses are `Identity` signatures kept on the server
  ([jmap-sending.md](jmap-sending.md#signatures)); recipients are suggested
  from the address books and the mail history with `AddressSuggestion/query`
  ([jmap-suggest.md](jmap-suggest.md)).
- **One connection.** Requests and push can share one WebSocket (RFC 8887,
  [jmap-tokens.md](jmap-tokens.md#websocket-rfc-8887)) instead of the
  EventSource plus separate requests.
- **New mail with the browser closed.** Switched on in the webmail's settings,
  the browser subscribes to Web Push for the server's VAPID key and registers
  the subscription with `PushSubscription/set` ([jmap-push.md](jmap-push.md)).
  The webmail's service worker (`/mail/sw.js`, served with `Cache-Control:
  no-cache`, its scope all of `/mail/`) sends the verification code back and,
  when a push says new mail was delivered, asks the server with the session
  cookie what is new and unread in the inbox and shows it. The subscription
  belongs to the session and ends with it; the webmail renews it on every
  start.
