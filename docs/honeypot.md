# Honeypot

Two tools against people who should not be here, both admin-only and both under
*Server → Security → Honeypot* in the portal. The plan with the reasoning behind each rule is
in [plans/honeypot.md](plans/honeypot.md).

## A. Spam traps

Addresses that only spammers write to (`spam.traps`, see
[spam-filter.md](spam-filter.md#spam-traps)). A trap is always one exact address
on a domain of ours: `*@`, a bare domain, a pattern, another server's domain or an
address that already gets mail here (mailbox, alias, `+tag` of one, forwarding
address, group, masked address; a catch-all does not count) is refused. Should an
address become real later, the real recipient wins and the trap stops catching
there. Mail to a trap is accepted with `250` like any other, learned as spam and
dropped. A message counts once, however many traps it went to: the filter learns
it once, and from one sending network at most 3 times a day.

Each catch also goes on a block list that runs out 30 days after the last catch:

| Kind | Value |
|---|---|
| network | the sending network (/24 or /64), not for private addresses and not when SPF or DKIM passed (a provider's or mail service's network, shared with everyone sending through it) |
| domain | the domain of a `From` its domain signed for (DMARC-aligned); never one of ours, nor one somebody here has a contact at or wrote to; counts once two networks were caught with it on two different days |
| address | instead of the domain, at a freemail provider (downloaded list plus a built-in one of the big international and German providers) |
| link | link domains, except freemail, link shorteners, ours, very common ones and the brands' own sites of the phishing check; counts once two networks were caught with it |
| digest | SHA-256 of the text with case and spacing evened out, from 80 characters; counts once two networks were caught with it |

"Two networks" means catches from two different sending /24 or /64 networks:
anybody can put a shop's link or text into a mail or sign a trap up at a shop, but
one sender alone cannot get it listed that way. Entries older than migration 0116 have no
networks noted and count again only after two new catches.

A later message from outside that matches gets `SPAM_TRAP_LISTED` worth the junk
score: Junk, not refused. A sender somebody here has as a contact or has written
to is never noted, never learned from and never matched; only a `From` its
domain signed for counts as that sender, as envelope and unsigned `From` are
anybody's to forge. One catch adds at most
12 entries (the digest before the links); a message is matched with up to 200,
so filler links do not hide a listed one.

## B. Login honeypot

Only two things lead into it, never a real account:

- **Decoy accounts:** a login that does not exist here (`admin@`, `test@`, …).
  Any password works.
- **Bait credentials:** a login and password the portal makes up, shown once,
  meant to be left lying around. Only that password works.

A login that exists as an account, address or alias cannot be made a decoy or
bait, and real accounts are always checked first. A real account, alias, group
or forwarding address made later with a trap's name deletes the trap, so it does
not come back when that address is deleted again; an older trap hidden that way
is marked *hidden* in the portal. With LDAP and `auto_create` on, no trap can be
made (or is suggested) on a domain the directory makes accounts for, and the
portal asks the directory before the honeypot, so a person's first login never
lands in a decoy. Every login, real or not, costs exactly one password hash.

### Where it works

| Protocol | Behaviour |
|---|---|
| IMAP | login works, the session sees only the fake mailbox |
| SMTP submission | login works, every message gets `250` and a made-up queue id, goes nowhere and is kept for the admin |
| JMAP, CalDAV, CardDAV | Basic auth with a decoy login goes to a separate router over the fake store |
| Portal login, webmail | the login works and gets a fake session: the webmail shows the fake mailbox over the fake JMAP router, the portal answers only the few calls the webmail needs (session, preferences, webmail flag, logout), nothing of the admin area or the account pages |
| ManageSieve | refused like an unknown login |

### Isolation

- The fake store is its own SQLite file and blob directory under
  `<data>/honeypot/`. It holds no account, mailbox or blob of the real store and
  has no handle on the main database except a weak link for the one login check
  and the log.
- The fake webmail session lives only in the fake store and in memory. The real
  portal and JMAP look a cookie up in the real store, where it does not exist, so
  the cookie opens nothing real, and the admin area answers it like no login.
  Such a login never counts as an unknown login for the portal's block either.
- Nothing leaves: the fake router's egress reaches nothing (not even DNS), the
  decoy SMTP session has a resolver without name servers, the submission
  session never reaches the queue, and queue, push, reminders, AI and
  backups only run on the main store. What the fake JMAP queues
  (`EmailSubmission`) is deleted within the hour, together with held sends and
  every message file nothing refers to any more.
- What a decoy login tried to send, over SMTP or JMAP, is kept in the main
  database with its log line and shown in the portal under *What was done*:
  envelope recipients, text and source, as plain text only. Nothing of it is
  rendered or loaded. Mail that goes only to addresses inside the fake store is
  not kept. Unknown addresses on the decoy's own domain look accepted and are
  logged like any other. A backup of the main database holds these mails as long
  as the backup itself is kept, also past the 90 days below. Opening one is
  noted in the audit log.
- Fake account ids follow the real ones with a small random gap, so an id does
  not give the fake mailbox away.
- Limits: 50 decoys, 50 baits, 10 MB per fake account (also the largest IMAP
  `APPEND` and SMTP message a decoy session takes), 5 fake sessions per network
  and 50 in all (a JMAP push stream holds its slot until it ends; the fake
  router has no JMAP WebSocket, so every method call is logged), at most 300
  log entries per network and hour, 1,000 per IPv6 /48, and 50,000 in all.
  Past the cap a line costs no write. Logins and blocks count only against
  their own network, not the /48, and are never pushed out by newer lines. Attacker text is cut to 300 characters and stripped of control
  characters before it is stored; the portal shows it as plain text. Of the mails
  a decoy tried to send the newest 500 are kept, at most 50 per network, each
  with its first 64 KB and its first 100 recipients. Sends have their own share
  of the log: 50 per network and hour, 100 per IPv6 /48; what goes past it is
  not logged.
- Retention: log entries and the mails kept with them are deleted after 90 days, blocks once they ran out.
  The admin overview lists the newest 500 blocks.

### Content

Generated in German or English on the first login, the same for the same decoy
every time: newsletters, invoices, colleague mail, sent mail, contacts and
appointments, all on reserved names (`example.com`, `*.example`). Some messages
hold bait links `/l/<token>`; opening one is logged, raises the alarm and
always shows the same harmless page, whether the token exists or not.

### What is recorded

Each log line has the time, address, login, protocol, what was done, and:

- **Program:** what the client says it is, which it can make up: the
  `User-Agent` for web, JMAP and DAV, the `EHLO` name for SMTP submission, the
  `ID` command for IMAP. An `ID` sent after the login is on its own line and
  the lines after it. A real account's `ID` is dropped with the connection
  and never logged.
- **Kind of password,** in the login line, never the password, a part of it,
  its length or a hash, as somebody real may have mistyped a login name:
  `common` (a short built-in list of default passwords, also with digits or
  signs at the end, digit rows, the login or its local part), `domain`
  (contains the name of one of our domains; its parts without the ending
  count from 4 letters on, except host names such as `mail` or `newsletter`), `bait` (a bait's own password), else `other`. Common means
  guessing; `domain` means somebody tries this server in particular.
- **Country and network operator** of the address, for blocks too. The portal
  looks them up when the page is opened, in a list the server downloaded, so
  no attacker's address is ever sent anywhere and older lines have them as
  well. The list is [IPtoASN's](https://iptoasn.com/) (public domain, PDDL
  1.0; about 11 MB packed), fetched weekly like the other
  [built-in lists](spam-filter.md#built-in-lists) and only while there is a
  decoy or bait; within ten minutes after the first one is made. Switch:
  `spam.feeds.ip2asn`. Without the list, for private addresses and for ones
  nobody announces, the page shows none. It says where the network is
  registered, not where the person sits.

### Reaction

- Every step is logged: logins, IMAP commands, JMAP methods, DAV requests,
  sending attempts, opened links, blocks.
- An admin alert (`honeypot`, warning) until there was no activity for a day; it
  is mailed when it starts, not when it ends. A login with a bait's password makes it a
  problem, mailed at once: whatever the bait was left in has been read.
- The first honeypot login blocks the network for real accounts for 30 days on
  every login path (portal, IMAP, SMTP, JMAP, DAV, ManageSieve, MCP) and for
  new OAuth tokens and app passwords (revoking a token still works). Private, loopback, link-local and CGNAT
  addresses are never blocked, so a reverse proxy must pass the client address
  through. Neither is a public address several real accounts logged in from
  lately (office, carrier NAT, VPN exit, see the login limiter's *shared*
  networks): there the login is logged as `notBlocked`, and a block that exists
  stops counting once the address turns out shared.
  A blocked login gets the same answer as a wrong password, but is not counted
  as a wrong password against the account. Open IMAP, ManageSieve and SMTP
  submission connections of real accounts from the network end at their next
  command.
  Portal and webmail sessions that real accounts already have are not deleted
  but refused while the block lasts: a shared NAT or a stolen cookie gets
  nothing, and after an unblock the people there are still signed in.
  The fake mailbox stays open. Admins can unblock in the portal; an admin
  session from the blocked network still reaches the honeypot and block pages
  (and nothing else) to do that. Without a portal session:
  `uwumail-server honeypot unblock <address>` (any address of the network); a
  running server takes it within an hour, or at once after a restart.
- JMAP and DAV send the password with every request; their login is logged
  once per network, login and protocol within 15 minutes, not per request.
