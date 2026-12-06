# Honeypot

Two tools against people who should not be here, both admin-only and both under
*Logs → Honeypot* in the portal. The plan with the reasoning behind each rule is
in [plans/honeypot.md](plans/honeypot.md).

## A. Spam traps

Addresses that only spammers write to (`spam.traps`, see
[spam-filter.md](spam-filter.md#spam-traps)). A trap is always one exact address:
`*@`, a bare domain or a pattern is refused. Mail to a trap is accepted with
`250` like any other, learned as spam and dropped.

Each catch also goes on a block list that runs out 30 days after the last catch:

| Kind | Value |
|---|---|
| network | the sending network (/24 or /64), not for private addresses |
| domain | the domain of `MAIL FROM` and `From`; never one of ours |
| address | instead of the domain, at a freemail provider |
| link | link domains, except freemail, link shorteners, ours and very common ones |
| digest | SHA-256 of the text with case and spacing evened out, from 80 characters |

A later message from outside that matches gets `SPAM_TRAP_LISTED` worth the junk
score: Junk, not refused. A sender somebody here has as a contact or has written
to is never noted, never learned from and never matched. One catch adds at most
12 entries.

## B. Login honeypot

Only two things lead into it, never a real account:

- **Decoy accounts:** a login that does not exist here (`admin@`, `test@`, …).
  Any password works.
- **Bait credentials:** a login and password the portal makes up, shown once,
  meant to be left lying around. Only that password works.

A login that exists as an account, address or alias cannot be made a decoy or
bait, and real accounts are always checked first: a decoy that later becomes a
real address stops working. Every login, real or not, costs exactly one
password hash.

### Where it works

| Protocol | Behaviour |
|---|---|
| IMAP | login works, the session sees only the fake mailbox |
| SMTP submission | login works, every message gets `250` and a made-up queue id, and is dropped |
| JMAP, CalDAV, CardDAV | Basic auth with a decoy login goes to a separate router over the fake store |
| ManageSieve, portal, webmail | refused like an unknown login |

### Isolation

- The fake store is its own SQLite file and blob directory under
  `<data>/honeypot/`. It holds no account, mailbox or blob of the real store and
  has no handle on the main database except a weak link for the one login check
  and the log.
- Nothing leaves: the fake router's egress reaches nothing (not even DNS), the
  submission session never reaches the queue, and queue, push, reminders, AI and
  backups only run on the main store.
- Limits: 50 decoys, 50 baits, 10 MB per fake account, 5 fake sessions per
  network and 50 in all, at most 300 log entries per network and hour and 50,000
  in all. Attacker text is cut to 300 characters and stripped of control
  characters before it is stored; the portal shows it as plain text.

### Content

Generated in German or English on the first login, the same for the same decoy
every time: newsletters, invoices, colleague mail, sent mail, contacts and
appointments, all on reserved names (`example.com`, `*.example`). Some messages
hold bait links `/l/<token>`; opening one is logged, raises the alarm and
always shows the same harmless page, whether the token exists or not.

### Reaction

- Every step is logged: logins, IMAP commands, JMAP methods, DAV requests,
  sending attempts, opened links, blocks.
- An admin alert (`honeypot`, warning) while there was activity in the last 15
  minutes; it is mailed when it starts.
- The first honeypot login blocks the network for real accounts for 30 days on
  every login path. A blocked login gets the same answer as a wrong password.
  The fake mailbox stays open. Admins can unblock in the portal.
