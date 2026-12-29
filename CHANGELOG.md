# Changelog

Each release gets a section here before its tag is pushed; CI copies the section into the GitHub
release. Versions follow semver; `-beta.N` versions are pre-releases.

## 0.64.0

The honeypot says more about who came. Migration 0127. A server with a decoy or bait now downloads the
list of networks from iptoasn.com once a week (switch: `spam.feeds.ip2asn`); no address is sent there.

- Honeypot: the log names the program behind a login (User-Agent, EHLO name or IMAP `ID`) and what kind of
  password was tried: a common default, one with our domain's name, the bait's own or something else. The
  password itself is never stored.
- Honeypot: country and network operator of each address, for blocks too. They come from a list the server
  downloads weekly from iptoasn.com while there is a decoy or bait (`spam.feeds.ip2asn`, on by default);
  no address is ever sent anywhere. Migration 0127.

## 0.63.1

Findings of the audit of 29 December 2026, and quieter honeypot alerts. No migrations. The webmail
moves to 0.58.1.

- Sending: the checks on who a message is from read it exactly as it goes out.
- Forwarding to other servers: mail with broken line ends in its headers stays in the mailbox.
- Outlook's winmail.dat: a series with very many exceptions is read in one go.
- SMTP: a client that makes too many mistakes is really disconnected, and one that never pauses runs
  into the time limit too.
- Fetching from other providers: several people's mailboxes are fetched side by side, so a provider
  that hardly answers holds up nobody else.
- News: pages with an absurd number of links, tags or levels are left alone, and full texts are made
  one at a time.
- Gateway: a tunnel client has to show that its address is real before it gets a place, strangers have
  five seconds, and one IPv6 site gets four places.
- Honeypot: opening a link with a decoy's login in it no longer blocks the network.
- Honeypot: a wave of bots is one alert mail, not one per visit and another when it is over. A login
  with a bait's password is a problem and mailed at once.
- AI assistants: attached pictures are read within limits, one at a time.
- Downloads: a type with a comma is served as plain bytes.
- VPN: a setting may not contain a backslash, which could end a line of `.env.vpn` early.
- Dependencies updated, among them rusqlite 0.44, russh 0.67 and quick-xml 0.43.

## 0.63.0

**This update deletes data for good.** The PRM, Space and the receipts are gone from the server, and
migration 0123 deletes everything stored in them. There is no export and no way back except a
backup made before the update. Update the webmail and the apps too: older ones lose these areas.
Migrations 0123 to 0126. The webmail moves to 0.58.0. Findings and fixes of the audit before this
release: docs/security-audit-0.63.0.md.

- PRM removed: notes, activities and reminders about people, chats, call and photo sources,
  suggestions, the "today" page, its calendars (one with events of your own in it stays, without
  the PRM's events), its AI and its assistant tools (`mcp:prm.*`; a connection keeps its other
  rights, one that had only these may do nothing). Contacts, groups, pictures and the birthday
  calendar stay as they are.
- Space removed: notes, journal, year reviews, their AI and pushes. Its tasks stay: the CalDAV list
  "Space" is an ordinary task list now. Reminders of tasks no longer ring through the server,
  reminders of events do.
- Receipts removed: the recognition, the receipts stored so far, the mails kept for them after their
  deletion, and the link to parcels. The label for invoices stays.
- Contacts: one contact, an address book or all of them download as vCard, exactly as stored
  (docs/jmap-contacts.md), and in the webmail a contact shows the mail from and to its addresses.
- UwUDocs: filing a mail or an attachment by hand works as before; `autoReceipts` and `serverKey` are
  gone from `UwUDocs/get` and `UwUDocs/set`, and nothing is filed by itself any more.
- New: mails and attachments can go to Paperless-ngx or Papra instead of UwUDocs, one of them per
  account (docs/jmap-uwudocs.md). Connections to UwUDocs stay. For a Paperless-ngx or Papra in the local
  network, switch on *Document services may be in the local network* under *Settings → Extra services*
  (`filing.allow_private`). It is off, except where own AI providers in the local network were allowed
  before the update (migration 0125); from then on neither switch affects the other.
- UwUDocs is reached like every other service outside: through the proxy of `[egress]` when one is set,
  never at the server itself, and an error no longer names hosts or ports. In the local network it
  works as before. The connection goes when an account becomes a service or a shared mailbox.
- Shared mailboxes: the right to change a flag counts however a client spells the keyword.
- Honeypot: a blocked network gets in through an OpenID Connect provider no more either.
- Honeypot: the log shows the mail a decoy login tried to send, with recipients, text and source as plain
  text. Kept are the newest 500, at most 50 per network, up to 64 KB each, for 90 days (migration 0126, docs/honeypot.md).
- LDAP: an entry that cannot be read is a refused login. When the directory has no address for a person,
  the filter or DN template has to look at `{email}`; one with only `{user}` refuses the login now
  (docs/login-oidc-ldap.md).
- AI assistants: a draft that replies to, forwards or attaches a stranger's mail sets the write lock like
  reading that mail, and showing an assistant a hidden folder asks for the password.
- `update.sh`: a run that stops before the new version starts puts `compose.yaml` and `.env` back.
  `--force` (*Take the new one* in the portal) counts even after `--keep-compose`, a relative `--dir`
  works through a self-update, and a run after a rollback follows the tag from before again.
- `.env`: `UWUMAIL_EGRESS_FALLBACK` is empty now, so the portal can change what happens while the proxy
  is away; `update.sh` empties an untouched `block`, which stays the default. `install.sh --language`
  takes all six languages.
- The machine's helper and the gateway's: a failed `apt` step is reported as failed, a gateway update
  that does not come up brings the old gateway back, two jobs in a row both run, and a long log keeps
  its end while the job runs. `install.sh` for the machine notices that UwUMail moved.
- Gateway `install.sh` opens every port `sshd` listens on, and `--check` no longer asks apt.
- Parcels: an invoice that also names a parcel stays in the Inbox, a mail about several parcels leaves
  only with the last of them, and neither ends up in the Trash. A carrier whose requests are used up
  no longer holds back the others, and a look back that was started again is not ended by the old one.
- Backups take the list of mails from the same snapshot as the database, so mail that goes or comes
  meanwhile cannot leave a gap. A damaged snapshot is kept, named in the portal and no longer stops
  later backups or restores from the others.
- Mail is written to disk for good before it counts as taken, so a power cut cannot leave a mail
  without its text. Files left over from a crash are cleaned up.
- After a restart, mail that was just being sent goes out at once instead of after the old wait.
- Event alerts survive an error while they are worked out and changes made at that moment, and those due
  within seconds ring too.
- AI assistants: the last announced news include newsletters.
- Portal: lists such as networks and allowed servers take a new line while typing, the *More* sheet on
  phones is a real dialog, every page names itself in the browser tab, the rule scope works by keyboard
  and closes with Escape, and copying says when it did not work. Error messages are read aloud, file
  buttons and choices show the keyboard focus, and a failed DNS check in the setup can be repeated.
- Signing in from an app fills in the address the app names (`login_hint`, docs/oauth.md).
- Webmail, filing: it says when something is already filed and offers *File again*. The address of a
  connected document service can be changed in place, and disconnecting asks first.
- Webmail, writing: an address still being typed is taken along when sending, and one that is not
  complete stops the mail. Sending and closing wait until every file is read in, a draft opened
  from another app is updated instead of doubled, and a mail that could not go out stays a draft.
- Webmail, conversations: archiving, moving and marking as spam leave sent mail, drafts and what is in
  the trash where they are. A selection stays until the action worked, and an action that failed says why.
- Webmail: mails, parcels and news sources that could not be loaded show an error with *Try again*
  instead of an empty list.
- Webmail: mail rules changed elsewhere meanwhile are no longer overwritten, and editing a contact
  keeps the fields the editor does not show.
- Webmail: an event keeps its length when its start is changed.
- Sending: a server that answers too slowly or without end no longer holds up the queue, a mail with
  umlauts in its headers goes only to servers that take them, and servers that only offer `AUTH LOGIN`
  work as a relay. Bounces are plain ASCII and name the right arrival time, and a database error while
  a mail is taken or sent is tried again instead of losing a copy, a forward or an invitation.
- Submission removes `Resent-Bcc` like `Bcc`.
- Masked addresses: a mail to a switched-off address and to another one of the same person goes to the
  Inbox, not to the Trash.
- Vacation replies and "seen before" count only what was really sent.
- Spam filter: the text and the HTML version of a mail are both read, and links in unusual spellings are
  recognized, also when tags or hidden text split the name a link shows. Learning goes on after a database error.
- A mail or calendar file made to cost much work is read within limits: many parts, deep nesting, long
  repeat rules, HTML that grows while it is cleaned. A mail whose HTML cannot be cleaned within them
  shows its text.
- IMAP: `SENTON`, `SENTSINCE` and `SENTBEFORE` go by the sender's own date, a client that stops reading
  is let go after a minute, and a `LIST` takes 100 patterns at most.
- Moving calendars and contacts: entries the other server did not hand out are named in the report, and
  when only the calendars or only the contacts can be found, these come and the other is shown as failed.
- An update of the machine or the gateway that was cut off, by a restart for example, counts as failed
  after 50 minutes and no longer blocks every later one.
- The setting presets (`presets`, `UserSettings/applyPreset`) are gone, they only served PRM and Space.

## 0.62.0

No migration. Update the server before the apps that offer „Als Paket erkennen“. The webmail moves
to 0.57.0.

- Webmail 0.57.0: Space redesigned (Heute overview with cards, a slim capture bar, sections Heute,
  Aufgaben, Notizen and Journal), the reader's bars like Apple Mail with one complete „…“ menu,
  „Als Paket erkennen“, on phones the reader only scrolls up and down and HTML mail runs edge to
  edge, UwUSuite-Design 2.10.0.
- ammonia 4.2.7 (RUSTSEC-2026-0716).
- Parcels: a carrier's own authenticated mail is read as parcel mail even when it looks like a
  newsletter. DHL's announcement in its Christmas layout (List-Unsubscribe, an advert for its app,
  a shop called „… Couponing …“ in the subject) was taken for advertising and made no shipment. The
  shop in „Ihre <Shop> c/o <Dienstleister> Sendung“ is now the shop alone.
- „Als Paket erkennen“ (docs/jmap-shipments.md): `Shipment/fromEmail` reads one mail as parcel mail
  on the person's word, lifts earlier „Kein Paket“ notes for it and notes the parcel as the
  person's own (`source: "client"`, kept by rescans); without a number it answers a suggestion for
  the „Sendung hinzufügen“ dialog, whose `create` now takes `emailId`. `learnSender` (default on)
  teaches the sender (kept until removed), so its later authenticated mail counts as parcel mail; `Shipment/learned`
  lists and removes taught senders. `undo` takes it back. Capability property `fromEmail: true`.
- Security review of „Als Paket erkennen“: a taught sender's mail still makes no card with an
  impostor's or phishing's signs („verify your details“, parcel fees, a carrier's name on foreign
  mail) or as a return label; `undo` keeps a parcel made by hand for the mail and forgets only a
  sender it taught itself.

## 0.61.1

Webmail only; no migration.

- The webmail moves to 0.56.0: deleting a mail takes it out of the list at once while Nyu plays and
  the server deletes in the background (a failure brings the mail back with a message), and the
  new notifications from UwUSuite-Design 2.7.

## 0.61.0

Update the server before the webmail and the apps. Space AI sorting is on by default where an AI
assistant is configured (`space.ai`, preset `quiet` turns it off); nothing is sent before someone
captures a note. The webmail moves to 0.55.0 (Space in the webmail).

- Space, phase 1 (docs/jmap-space.md): a private area for quick notes, notes, one journal entry per
  day and tasks. New capability `urn:uwumail:jmap:space` with `Space/capture`, `SpaceNote/*`,
  `Journal/*` and `SpaceTask/*`. Note and journal text is sealed with the server key. Tasks are
  VTODOs in a CalDAV list "Space", so Apple Reminders and Thunderbird sync them both ways; buckets
  Heute/Bald/Geplant/Irgendwann map to `DUE` and `X-UWUMAIL-SPACE-BUCKET`, sub-tasks to
  `RELATED-TO`. Migration 0119. The server key sits in the same database, so a stolen database or
  backup reads as well; the sealing keeps text out of extracts and logs only.
- Space, phase 2 (docs/jmap-space.md): the AI sorts captured notes in the background with the
  person's assistant provider (counted as feature `space`): tasks, reminders, events in the own
  calendar (with other people only as `EventSuggestion`), notes and journal text, each with its
  source note; the note becomes `processed` with its `results`. `SpaceNote/process` sorts inbox
  notes on demand, `SpaceNote/undo` takes the results back. The model sees only the note, today and
  the time zone, never the journal. New user setting `space.ai` (on by default, in the presets as
  area `space`). `SpaceTask.alert` writes a VALARM; reminders of Space tasks (VALARMs, or the due
  time) ring as `SpaceReminder` over EventSource, WebSocket and Web Push. VALARMs from Apple
  Reminders and other CalDAV clients ring too; migration 0120 plans the tasks already there. Local
  times fall back to Europe/Berlin while the default calendar has no zone. A note nothing could be
  made of stays in the inbox with `sortError`; undo leaves results changed since alone.
- Space, phase 3 (docs/jmap-space.md): the journal gets `mood` (1–5 and a label), `prompt` and
  `photos` (uploads checked by their bytes and sealed with the server key, served as `J…` blobs);
  `Space/prompt` gives the writing prompt of the day from a built-in German/English list or, with
  `space.journal.prompts: "ai"`, made by the AI from recent entries that are not private. The
  evening review pushes `SpaceReview` (done tasks, open ones) at `space.journal.reviewTime`;
  `SpaceTask/moveToTomorrow` moves the rest. Notes, journal entries and tasks take `links` to
  contacts, mails, events and UwUDocs documents, `Space/linksFor` finds them from the other side,
  and AI results carry `suggestedLinks` to contacts they name. Tasks show `completedAt` and
  `repeats`. New settings `space.journal.mood`, `.photos`, `.prompts`, `.review` (in the presets)
  and `.reviewTime`. Migration 0121. Photos from Immich are not offered yet.
- Space, phase 5 (docs/jmap-space.md#year-review): `Space/review` writes an AI review of one to
  five years in the background (feature `space`, daily limits) as a journal entry of its own with
  `review` (counts per year, themes, people, highlights, a comparison for several years, or an
  `error` like `sortError`); a single past year is kept on 31 December, else on the day asked.
  Years with nothing in them answer `nothingFound` without making an entry.
  The model reads done tasks, unsorted notes and journal entries that are not private (text and mood),
  the names of linked contacts and counts per month, trimmed to 60,000 characters; never a private
  entry or another review. The new setting `space.review.december` (in the presets, off in
  `quiet`) pushes `SpaceYearReview` once from 1 December, 18:00 (only with a usable AI provider), without
  asking the AI. Journal
  entries take the filter `review`. Migration 0122 rebuilds `space_journal` so a review can share
  a day with the day's entry.
- Space hardening after the security review: a task `due`/`alert` with a year outside 1970–9999
  is refused instead of crashing the server; `SpaceNote/undo` keeps a journal entry that got a
  photo, mood, link or edit since and never cuts the AI text out of the person's own words; notes,
  journal and photos also stay within a smaller account quota; a row that cannot be unsealed is
  left out (logged) instead of failing every read, and no new sealing key is made while sealed
  Space data exists; one sort worker per person queues captures; `Space/review` refuses a second
  review before reading the Space; the AI writing prompt is cached per de/en; an evening review
  error for one account no longer stops everyone's; accounts with the December offer off are
  looked at once a year (turned on later in December, the offer waits for next year); reminder
  pushes leave out a UID over 255 bytes.

## 0.60.2

- UwUDocs: Receipts filed by themselves leave out PDFs that are no receipt by their name (terms,
  cancellation forms, privacy notes, activity reports). A mail with only such PDFs is filed as a
  whole mail.

## 0.60.1

- Spam filter rule check: no more false overlaps. Rules that could only meet on a made-up address
  (`*hoosport*` or `*-nl*` next to `*@example.org`) are no longer reported as overlapping or partly
  ineffective; only a rule that holds another one counts.

## 0.60.0

Update the server before the webmail and the apps. PRM stays off for everybody who has not used it
yet (`prm.enabled`); accounts that already have PRM data get it switched on.

- PRM 2: channels. A person makes their own channels for the chat services they use (name, neutral
  icon, colour, link template); `mail`, `calendar`, `call` and `manual` are built in. Handles on a
  channel are assigned to contacts, with suggestions. New JMAP objects `PrmChannel`, `PrmHandle`,
  `PrmMessage`, `PrmSignal`, `PrmSuggestion`, `PrmPhotoSource`, `PrmPhotoPerson` and the methods
  `Prm/importChat`, `Prm/callLog`, `Prm/checkIn`, `Prm/capture`, `Prm/summarize`
  (docs/jmap-prm-channels.md).
- Bridge API next to `/jmap` (docs/bridge-api.md): a bridge with its channel token (`uwub_…`)
  sends 1:1 messages and calls; groups are refused. Chats are stored in full, read only, never
  expire, and are searched only in the contact's profile, never in the mail search. Limits: 20
  channels, 50,000 new or changed messages per channel and day, 120 requests per minute, bodies up
  to 16 MB. PRM off answers 403.
- Chat exports can be imported from the share sheet (`Prm/importChat`), Android sends its call log.
- Suggestions are never applied on their own: payments in both directions (also partial, only from
  DKIM-aligned mail of payment services), facts, life events, tasks, gifts, "ask about", a cheat
  sheet before a meeting, "Wie war …?" after it, a contact rhythm (at most once per person, from
  four contacts, only in the weekly digest, with "Nicht mehr vorschlagen") and the weekly digest.
  Clients accept with `accept`, the server applies it.
- AI only at fixed moments (a chat went quiet, cheat sheet, capture, summary on demand), never per
  message. Provider per source (notes, chats, mail): local, Claude or off; local never falls back
  to a cloud provider. Daily cap 200,000 tokens, usage feature `prm`.
- Photo libraries as a source of "seen together" (people linked to contacts).
- Settings: every PRM option on its own, presets per area (Alles aus, Ausgewogen, Alles an) and
  global presets (`UserSettings/applyPreset`).
- Security review of the new code: docs/security-audit-0.60.0.md.
- Webmail 0.54.0 (PRM 2: Heute, all contacts, channels, chats, presets).
- Migrations 0117_prm_channels and 0118_prm_suggestions.

## 0.59.0

- Honeypot: the fake mailbox cleans up after itself. What it "sent" over JMAP and message files
  nobody needs any more are deleted every hour, so a decoy login can no longer fill the disk. IMAP
  and SMTP take no message over 10 MB from a decoy, and the fake mailbox has no JMAP WebSocket, so
  every call is logged. Fake account ids no longer give the honeypot away.
- Honeypot: the log keeps entries for 90 days, and blocks that ran out are deleted. A flood of log
  lines (also from many IPv6 /64s of one /48) is capped without writing, and can no longer push the
  logins and blocks out of the log. The block overview shows the newest 500. New decoys are only
  suggested as `admin@` and `test@`.
- Honeypot: a decoy login from a public address several real accounts use (office, carrier NAT, VPN)
  no longer blocks it, it is only logged. A right password from a blocked network no longer counts
  as a wrong one against the account, and open IMAP, SMTP and ManageSieve connections from there end.
  The block now also covers MCP, new OAuth tokens and app passwords; revoking a token still works.
- Honeypot: an admin behind a blocked address can still open the honeypot page and lift the block;
  without a portal session `uwumail-server honeypot unblock <address>` does it.
- Honeypot: a new account, alias, group or forwarding address deletes a trap with the same name, so
  the trap does not come back later; older ones show as hidden. With LDAP accounts made at the first
  login, the directory is asked before the honeypot, and no traps can be set on its domains.
- Spam traps: a message counts once, however many traps it went to. Links, texts and signed sender
  domains are only blocked once traps caught them from two different networks, a sender domain also
  on two different days, and never a domain somebody here has a contact at or wrote to. So nobody
  can get a shop blocked alone, for example by signing a trap up for its newsletter. The spam filter
  learns from traps at most 3 times a day per network.
- Spam traps: a trap can no longer shadow a real address. Addresses that already get mail (mailbox,
  alias, forwarding, group, masked address) or are not on one of our domains are refused as traps,
  and an address that becomes real later always wins.
- Spam traps: more freemail providers (posteo.de, mailbox.org, freenet.de, outlook.de, yahoo.de,
  gmx.at/gmx.ch and others) are built in, so a trap never blocks a whole provider there. Many filler
  links in front of a blocked link or text no longer hide it.
- UwUDocs: what went to UwUDocs is remembered for clients. `UwUDocs/filed {emailIds?}` lists it
  (`{emailId, blobId, filedAt}`), `UwUDocs/send` refuses something filed already with
  `alreadyFiled` unless `again: true`, and `UwUDocs/get` also gives UwUDocs' public `serverKey` so
  the apps can reach UwUDocs themselves. Each file now tells UwUDocs where it comes from
  (`source`, `uwumail:<emailId>/<blobId>`; older UwUDocs ignore it) (docs/jmap-uwudocs.md).
- Shipments: Amazon orders that arrive in one parcel become one card. When Amazon's own,
  authenticated mail about a parcel under way links another order's tracker (the „In Zustellung“
  mail shows one order's number and the other's *Lieferung verfolgen* link), that order's one open
  card of the last 30 days is merged into the parcel's card, as a manual merge would. Cards the
  person took apart stay apart, ignored orders and delivered parcels are left alone.

## 0.58.0

- Tracking pixels: the webmail and the apps no longer fetch tracking pixels in mail (tiny or hidden
  pictures, and the open-pixel addresses of the big sending services). The stored mail is not changed
  and links are never touched. New settings under *VPN & proxy*: `egress.trackers` (the default for
  everyone, on), `egress.trackers_enforce` (nobody can switch it off, and the picture proxy refuses
  trackers too) and `egress.trackers_extra` (own patterns like `pixel.example.net` or
  `news.example.org/t/`). The session's `urn:uwumail:jmap:remote` capability tells the readers
  (`trackers`), and the synced user setting `blockTrackers` (`server`, `on`, `off`) is accepted
  (docs/jmap-remote.md, "Trackers"). Update the server before the webmail and the apps.
- Spam filter rule check (*Regelprüfung*): the portal marks entries that do nothing or not what
  they seem: superfluous, ineffective (overridden by a server or domain block), opposite overlaps
  between an allow and a block, and duplicates. *Regeln* shows the hint per entry and a *Mit
  Hinweis* chip. A person gets the same check for their own list over JMAP (`SenderList/findings`,
  `SenderList/check`, docs/jmap-senders.md); server and domain entries are only named when they
  override one's own.
- Spam filter for admins over JMAP: `urn:uwumail:jmap:spamadmin` lets the apps manage the server's
  and the domains' rules, the rule check and the spam settings, with the portal's validation and
  change log (docs/jmap-spam-admin.md). Only for admins who logged in fully; app passwords and AI
  assistant connections get `forbidden`.
- Sender pictures: Apple contact photos are cut the way Contacts shows them (`X-ABCROP-RECTANGLE`)
  instead of showing the whole photo. When the picture decoder is busy, cropping waits at most 2 s
  and then shows the whole photo.
- Webmail 0.53.0: tracker blocking in the reader and a setting for it, dark mode leaves photos and
  pastel areas alone and recolours graphics without white corners, `>` quotes in text mail become
  quote blocks (long ones folded), delete/archive/move/read/flag/labels change the lists at once,
  and portrait contact photos sit in the middle of the avatar circle.
- Security review: docs/security-audit-0.58.0.md (a person's rule check no longer checks all server
  and domain rules against each other on every request).

## 0.57.1

- Webmail 0.52.0: receipts on desktop in three columns: sum tiles, filters, the receipts by month
  and the chosen one with its amount, data, source and PDF preview.

## 0.57.0

- UwUDocs: an account can be connected to its own UwUDocs with the pairing code UwUDocs shows
  ("Mit UwUMail verbinden"). Then a mail or one of its attachments can be filed there by hand, and,
  when switched on, receipts file their PDFs (or the whole mail) by themselves, each only once.
  Files are sealed to the UwUDocs owner's intake key and sent in a request sealed to UwUDocs' pinned
  key; the stored token can only add files. JMAP capability `urn:uwumail:jmap:uwudocs` with
  `UwUDocs/get`, `/set` and `/send` (docs/jmap-uwudocs.md).
- Webmail 0.51.0: "In UwUDocs ablegen" in the message menu and the attachment viewer, and a
  UwUDocs section in the settings (migration 0115).

## 0.56.0

- Parcels: tracking mail now goes to "Pakete" inside the Inbox (IMAP `INBOX/Pakete`), so other
  mail apps sort it there too. Tracking mail that came before this release leaves the Inbox once
  as well. With `shipmentArchive` on, mail of a parcel that is gone moves to the folder "Pakete"
  in the Archive (migration 0114, docs/jmap-shipments.md).
- Webmail 0.50.0: the parcel view on desktop in three columns: parcels, the chosen one with its
  history, buttons and its mails, and the mail itself beside it.

## 0.55.0

- Sender logos: mail a sending service such as Sendcloud sent shows its shop's website icon, found
  through the Reply-To, a link to the shop's domain the sender's name carries, or another mail of
  the same parcel; never the service's own logo (docs/sender-logos.md). Webmail 0.49.0: a parcel
  instead of the blob when no shop is found.

## 0.54.0

- Parcels: tracking mail leaves the Inbox. A mail that makes or moves a shipment goes to the new
  folder "Pakete" inside the Archive (mailbox role `shipments`) and shows with its parcel. A mail
  with a receipt stays. When the parcel goes (30 days after delivery), the new preference
  `shipmentArchive` decides: on (default) keeps the mail in the Archive, off moves it to the Trash.
  "No parcel" brings the mail back to the Inbox (docs/jmap-shipments.md, "Tracking mail").
- Webmail 0.48.0 and portal: the switch "Versand-Mails archivieren".

## 0.53.0

- News: marking a sender as a newsletter now also takes the mail already there: of the newest 2000
  Inbox mails, those the rule takes and whose sender this server authenticated move to the
  Newsletter mailbox and become items, without a notification (docs/news.md). A domain rule needs a
  registrable domain. Security pass: docs/security-audit-0.53.0.md (NB-1 to NB-5 fixed).
- Portal: the eye in password fields (login, choosing a password, setup) sits inside the field again
  (@uwusuite/design 2.4.1).

## 0.52.0

- Webmail 0.47.0 (receipts: card above the mail, receipts list, business marking, export).
- Sender logos, the open points of docs/security-audit-0.51.0.md: the server now picks a shop's
  Reply-To address for its logo by the clients' rule itself (listed sending service, shop name in
  the sender's name; SL-1); a calendar reminder counts as the server's own notice only for an event
  in a calendar of one's own that no feed fills (SL-2); the logo check reads only the first 64 KiB
  of a mail (SL-3); `message=none` asks for no company logo (SL-4, for the app). Asked for one mail,
  a person's Libravatar picture shows only when that mail passed DMARC or carries a DKIM signature
  aligned with its From; a forged From shows initials (SL-5).
- Receipts („Belege“, docs/jmap-receipts.md): payments, invoices and refunds from authenticated
  PayPal, Stripe, Klarna and shop mail become receipts with amount, payee, method and numbers. A
  shop's invoice and the payment for the same order are one receipt, and it joins the order's
  shipment (`Shipment.receipts`). Receipts can be marked business (also for every new receipt of
  a payee, by its name and sender's domain); a business receipt keeps its mail and PDFs when the
  mail is deleted, still counted against the quota (any other keeps only its own fields), and
  waits 30 days in the trash. Export as CSV or ZIP with the PDFs (`Receipt/export`, one ZIP at a time, at most 100 MB).
  Switched with shipments; the look back for parcels reads receipts too (they do not count as
  parcels found), and the last 30 days of every account with shipments on are read once after the
  update (migration 0113).
- Security audit: docs/security-audit-0.52.0.md (RC-1, RC-2, RC-4, RC-5 fixed; RC-3, RC-6, RC-7 open).

## 0.51.0

- Sender logos: a company's logo shows only as far as the mail itself authenticated. Asked for one
  mail (`pictureUrl` with `message=<emailId>`), a BIMI logo needs DMARC to have passed, a website
  icon a DKIM signature aligned with the From domain (and DMARC, where the domain has a record); a
  forged From gets no logo at all. BIMI logos count only under an enforced DMARC policy
  (`p=quarantine`/`reject`, `pct=100`) and are cleaned to SVG Tiny PS like our own; SVG website icons
  likewise. A start page or `/favicon.ico` that redirects to another domain gives no icon.
  "No logo" is now kept a day instead of a week; the answer carries `X-Picture-Source`
  (`bimi`/`website`). A shop's address in Reply-To of a sending service's mail gets the website
  icon at most, never the BIMI logo (security-audit-0.51.0 SL-1). See docs/sender-logos.md.
- The server's own notices no longer carry the mark when the text inside comes from outside: a
  bounce for a forwarded mail (SRS) and a reminder for someone else's invitation are delivered as
  plain mail, and the remote server's reply in a bounce is cut at 300 characters
  (security-audit-0.50.0 DS-1).
- Portal on design 2.2.0.
- Webmail 0.46.0 (from 0.45.0): Nyu's cameos with painted event poses, sender logos only for mail
  that authenticated (`message=` on the picture request).
- Security review of the new code: docs/security-audit-0.51.0.md.

## 0.50.0

- Design 2.1 in the portal: Nyu is the painted chibi catgirl now, loaded at run time from
  `/nyu/` (new route, files from `/usr/share/uwumail/nyu` or `UWUMAIL_NYU_DIR`). The official
  image gets the poses from the private Nyu repo; a server built from source has none and shows no
  Nyu at all (docs/branding.md).
- Accent colour (pink, violet, blue, teal, graphite) under *Darstellung*, kept as the account
  setting `accent`. `/branding.css` now sets `--uwu-accent*` instead of `--uwu-pink*`; pink keeps
  the admin's colour.
- The server's own notices are marked (`uwuSystemNotice`), so webmail and app show them with the
  UwUMail icon.
- Webmail 0.45.0 (from 0.43.0): moving mail into folders by drag and drop, the UwUMail icon for the
  server's own notices, design 2.1 (painted Nyu, accent colour).
- CI: tests run with cargo-nextest.
- Security review of the new code: docs/security-audit-0.50.0.md.

## 0.49.0

- Codes: sign-in links ("magic links") show at the top like codes, with an "Open link – host"
  button instead of copying. They are also found when the button leads to another domain than the
  sender's, as long as the From domain's own DKIM signature vouches for the mail and it comes from
  no freemail domain, no platform (`Reply-To`/`Sender` of another domain) and carries no invitation;
  such links are marked `foreign`, and webmail and app show the target host with an "Other domain"
  tag. Click trackers (`/ls/click`, `/wf/click`), IP addresses and local names are no sign-in links;
  DKIM signatures with `l=` no longer count as aligned. Signed link mails go into the automatic
  cleanup like code mails. The look for codes in the mail of the last day runs once more
  (detector 3).
- Webmail 0.43.0: the "Open link – host" button and the other-domain warning.
- Push previews: the open findings PP-1 to PP-5 of docs/security-audit-0.47.0.md are fixed
  (`EmailDelivery` only dropped where a preview went out, one preview per subscription and interval,
  control and bidi characters removed).
- Security review of the new code: docs/security-audit-0.49.0.md.

## 0.48.0

- Codes: autofill only when the From domain's own DKIM signature vouches for the mail (and DMARC
  passed on it, where the domain has a record). A DMARC pass on SPF alone now shows the code like
  SPF alone: with a warning, never filled in or pushed. Guessed codes from signed mail stay
  autofill codes (docs/verification-codes.md).
- Webmail 0.42.0: a code read from the text of DKIM-signed mail shows as an autofill code, without
  the warning.
- Updates: packages Ubuntu holds back as a phased update no longer count as open updates; the
  count follows the plan `apt-get dist-upgrade` really runs, and the Updates page lists them as
  "held back by Ubuntu, comes on its own" for this machine and the gateway's VPS. Needs helper 8
  (offered on the Updates page) and, for the VPS, gateway 0.48.0.
- Security review of the new code: docs/security-audit-0.48.0.md.

## 0.47.1

- Shipments: shop mails through platforms are recognised. Shopify's order confirmation („Deine
  Bestellung 1234 ist bestätigt!“) is an order; Sendcloud's „versandbereit“ is a parcel with the
  number from the shop's tracking page (`*.shipping-portal.com`, also AfterShip, ParcelPanel, Narvar,
  17TRACK, ShipStation, parcelLab …) and joins that order. DHL numbers `00340433…` are known too.
  Cart reminders make no shipment. A platform is never the shop (docs/labels.md, "Shipments").
- Security review of the new code: docs/security-audit-0.47.1.md.

## 0.47.0

- Updates: a restart asked for from the portal (this machine or the gateway's VPS) is counted down
  next to the machine, with a button that calls it off. Only the restart the portal asked for is
  called off, never one an admin or unattended-upgrades planned; a try that fails says why right
  there. Needs helper 7 (offered on the Updates page) and, for the VPS, gateway 0.47.0.
- Web Push: a subscription with keys that names `EmailPreview` gets sender and subject of new mail
  (encrypted, shortened), so the iOS notification extension can show a real notification while the
  push service still reads nothing (docs/jmap-push.md).
- Security review of the new code: docs/security-audit-0.47.0.md.

## 0.46.0

- Webmail 0.41.0: right-clicking a mail in the list opens the full action menu (reply, reply all,
  forward, archive, read/unread, flag, move, remind, spam, delete), with the labels below; with
  several mails selected it acts on the selection.

## 0.45.0

Security audit and review from 12.12.2026. Nothing critical or high was found; these are the fixes.

- Spam traps: the known-sender exemption only counts a DKIM/DMARC-proven From, so a forged contact
  address no longer skips the trap list. Authenticated mail no longer puts the sending network
  (/24) on the list, and link hosts of brands from the phishing table are never listed.
- IMAP honeypot: at most 50 commands are logged per decoy session.
- Contacts (PRM): at most 100 addresses per mail are recorded; ContactEntry answers
  `accountNotSupportedByMethod` when CardDAV is switched off.
- Shipments: a shared view only shows a shipment when all of its mails are readable; new index
  on `shipments (account_id, merged_into)` (migration 0111); `Shipment/get` without ids returns at
  most `maxObjectsInGet`.
- News: feed lookups are limited to 30 per account per 10 minutes; `NewsItem/get` with
  `contentHtml`/`fullTextHtml` takes at most 20 ids; public feeds only on ports 80/443 (other
  ports via the allowlist); a temporary redirect no longer moves a feed's URL for good; a news
  round starts no new feeds after 4 minutes; `NewsItem/query` uses the indexes.
- AI connections (MCP): widening an existing connection's scopes or shared mailboxes asks for the
  password and is written to the audit log; switching MCP off for a person or server-wide ends
  open sessions. Pending-approval reads no longer open a write transaction.
- Updates: the gateway is only offered a newer version, never a downgrade; new tests for takeover,
  timeout and stop of an update run.
- Supply chain: cargo-audit pinned in CI, release checkout without persisted credentials, ClamAV
  and gluetun images pinned by digest; serde 1.0.230, pin-project-lite 0.2.19.
- Webmail 0.40.0: shop logos no longer come through general mail services (SendGrid, Mailgun …),
  links in feed articles go through the link check, the unread-news count loads no articles,
  approvals are only polled with AI access on.

## 0.44.0

- Admin and account portal, from a UI check on phone and desktop in light and dark: the new-move
  page no longer scrolls sideways on phones; long dialogs keep their buttons in a fixed footer;
  sub-page tabs sit in one row that scrolls sideways instead of wrapping; readable text and links
  use the tested ink colours (`text-muted`, `text-pink-ink`) instead of `faint` and plain pink;
  the phone tab bar says "Warteschlange"; known fetch errors such as a refused password are shown
  in the UI language; chart labels no longer overlap at the right edge; spam scores use the local
  decimal separator; the calendar import uses the suite's upload button.
- Web: @uwusuite/design 1.20.0 (menus in the top layer, scrolling tab rows, accent-coloured
  checkboxes, larger touch targets on phones).
- Webmail 0.39.0: shop logos for shipping services, the fixes from the same UI check (reader
  toolbar, composer footer and menus on phones, save buttons out of the scroll area, dark composer
  header, contrast) and the mail list width fix.

## 0.43.2

- Contacts: the one-time backfill of "last contact" after the PRM update (0.41) failed at every
  start on columns the calendars table doesn't have; it runs through now, so cards that existed
  before PRM get their last contact from older mail and events.

## 0.43.1

0.43.0 was never published as an image or release: its image scan stopped at a glibc advisory.

### Security

- News security: mail goes to the Newsletter mailbox only when its From authenticated (DMARC pass or
  aligned SPF/DKIM); a forged sender is delivered as usual, Sieve included. Over MCP a newsletter
  item takes `mcp:mail.read` to read and `mcp:mail.write` to mark; without it marking leaves it as it is.
- Runtime image: the distroless base with libc6 2.41-12+deb13u6 for CVE-2026-136270.

## 0.43.0

- News: a reader for RSS, Atom and JSON feeds as its own area next to mail, calendars, contacts and
  parcels (see `docs/news.md`). The server fetches each feed once for everyone subscribed
  (conditional GET, protection against server-side request forgery, optional full text); sources
  with folders, collections with word rules, read and starred marks, OPML import and export,
  notifications over Web Push and retention per person (7 to 365 days, 90 by default). Off until
  the admin switches it on (`[news] enabled`, also in the admin panel).
- JMAP: `urn:uwumail:jmap:news` with `NewsSource`, `NewsCollection` and `NewsItem` (get, query,
  changes, set, `NewsItem/markAllRead`, OPML) and the push type `NewsNotification`.
- MCP: News tools with the scopes `mcp:news.read` and `mcp:news.write` (search, read, mark, sources,
  collections, OPML export); changes can be undone like the rest.
- Newsletter bridge: a source can be a sender, a domain or a mailing list instead of a feed;
  matching mail goes to the new *Newsletter* mailbox instead of the inbox and shows up in News.
- Shared mailboxes: members who may send as one can read and set its out-of-office reply over
  JMAP (`VacationResponse` in the shared account), so the apps manage it next to their own.
- Webmail 0.38.0: the News area with sources, collections, reader, OPML, newsletters as a source and
  retention.

### Security

- News hardening: a feed keeps at most its newest 1000 unstarred items, dates ahead are taken as
  now and oversized items are cut; each scheduler round takes at most 25 feeds of one account and
  10 of one host, with 10 s for an answer's headers; feed lookups have one 45 s deadline and parse
  off the runtime, one `NewsSource/set` looks up five addresses at most (`rateLimit`); OPML import
  writes at most once per free place and parses nested folders in linear time; collection rules
  look at the first 5000 characters, and `NewsItem/markAllRead` matches outside the writer.
- lettre 0.11.26 (from 0.11.24) for RUSTSEC-2026-0665 to RUSTSEC-2026-0669 and p521 0.14.1 (from
  0.14.0) for its advisory.

## 0.42.0

- MCP: AI assistants (Claude, ChatGPT, local agents) can work with a person's mail, calendars,
  contacts, rules and people's notes over the Model Context Protocol at `/mcp` (Streamable HTTP,
  2025-11-25; see `docs/mcp.md`). Off until the admin and the person switch it on; sign-in with
  `uwu_mcp_` tokens made on the new *AI access* page. OAuth sign-in is not built yet.
- MCP: the assistant only sees the folders chosen per connection (Junk and Trash hidden by
  default), never mail labelled *Not for AI* or anything in its thread, and shared mailboxes only
  as set per connection.
- MCP: mail text reaches the assistant as fenced data with trust facts (known sender,
  DMARC/SPF/DKIM, spam score); hidden HTML text is removed. Reading mail from a stranger locks
  writing for the session until the person says yes in the client.
- MCP: sending to people not written with before, deleting for good, emptying the Trash, the
  vacation reply, invitations and deleting people's notes wait for the person's yes in the
  client, the webmail, the app or by push (approvals expire after 24 hours). Drafts the assistant
  writes carry `$aiDraft`.
- MCP: activity log without content, undo for 7 days (portal and `undo_action`), resources with
  subscriptions and prompts in the person's language.
- JMAP: `McpApproval/get`, `/query`, `/changes` and `/set` and the push type
  `McpApprovalRequest` (`docs/jmap-mcp.md`).
- Portal: *My account → AI access* with connections, scopes, folders, shared mailboxes,
  approvals, activity and undo; admin switch and limits.
- Webmail 0.37.1: approvals of AI assistants (banner, list, detail, push notifications), with every
  change of a changed event shown; the "Written by" note on AI drafts, and the *Not for AI* label.

### Security

- A security review of the MCP endpoint before the release found 14 issues (5 medium, 7 low,
  2 informational); all are fixed except two limits that are written down
  (`docs/security-audit-0.42.0.md`).
- serde_json 1.0.157 (from 1.0.151) for RUSTSEC-2026-0649 (a `RawValue` read from a map skipped
  JSON validation) and RUSTSEC-2026-0650 (parsing untrusted JSON could overflow the stack); this
  covers every JSON the server parses from outside, `/mcp` included.

## 0.41.1

First published release of 0.41: the 0.41.0 tag never produced a release, because the image scan stopped it before anything was pushed. Everything listed under 0.41.0 ships here.

### Security

- The container image now uses a distroless base with OpenSSL 3.5.10-1~deb13u1, which fixes CVE-2026-107494 and CVE-2026-124709.

## 0.41.0

- PRM: private notes about people for the webmail and the apps (`urn:uwumail:jmap:prm`, see
  `docs/jmap-prm.md`). Per account and never in the vCard: favorites, tags, archive, how you
  met, food notes, stay in touch with a due date, and the last contact from mail, calendar
  events and activities.
- PRM: new `ContactEntry` type for notes, relationships (mirrored on the other card), pets,
  life events, activities, reminders, tasks, gifts and debts.
- PRM: activities, reminders and stay-in-touch dates appear as private, read-only events in two
  new calendars ("Aktivitäten", "Erinnerungen an Personen"); the settings
  `prm.activitiesCalendar` / `prm.remindersCalendar` move them or turn them off.
- PRM: `Email/query` filter `uwuContact` for a person's mail history, and a vCard download per
  card.
- Spam filter: the opt-in Spam-Netz (shared spam list) is removed; its stored data is deleted on update.
- Spam traps remember what they caught for 30 days (sending network, sender domain or freemail
  address, link domains, text digest); matching mail goes to Junk for everybody. Sender keys only
  count from a signed `From`, link domains and text digests only after two catches. Contacts and
  people anybody here wrote to are never listed. Admins see and edit the list under Logs → Honeypot.
- Honeypot: decoy accounts and bait credentials lead into a separate fake mailbox over IMAP,
  SMTP submission, JMAP, CalDAV/CardDAV and the webmail (with a fake session that opens nothing
  else in the portal). Nothing there touches real data or sends mail out;
  every step is logged, admins get an alarm, bait links are tracked, and the attacker's network
  is blocked for real accounts for 30 days, including portal sessions it already had (admins can
  unblock). Private, loopback and CGNAT addresses are never blocked. See docs/honeypot.md.
- Webmail 0.36.0: contacts as a relationship manager (overview, history and plan tabs).
- Security audit: docs/security-audit-0.41.0.md.

## 0.40.2

- Portal: tab rows (Settings, Spam filter, Accounts and domains, …) wrap onto a second line on
  narrow windows instead of being cut off at the edge.
- Portal: rows that were too tight on phones and small windows now wrap: fetched mailboxes (no
  more sideways scrolling), shares in Calendars and Addresses, cleaning up verification codes.
- Portal: the spam rules table gives the rule more room, and the AI usage tiles no longer break
  numbers across lines.

## 0.40.1

- Webmail 0.35.1: in dark mode, large black areas in images (a bold letter in a logo, a black box)
  turn light instead of vanishing on the dark background. Colored areas and photos stay as they are.

## 0.40.0

- Shipments, reworked: rules and the model write through one way. Both go through the same
  normalizing, the same check digits and the same matching, and a mail that has told of a parcel
  never makes a second one. Before, the model reading a mail after the rules could add its own card
  for the same parcel under another shop name or a slightly different number.
- Shipments: tracking numbers must pass their check digit where the shape has one (UPS, postal S10),
  also those the model names. Order numbers and invoice numbers that only looked like a
  parcel number no longer make cards.
- Shipments: one shop under two spellings ("Beispiel GmbH", "Beispiel Online Shop") is one shop, and
  a carrier's mail that names the shop joins the order that was waiting for its number.
- Shipments: food delivery, downloads, licences, subscriptions and invoices are no parcels.
- Shipments: cards can be put together and taken apart again (`mergeIds`, `unmergeIds`, the new
  property `merged`). A deleted card stays away: the server remembers its numbers, order and mails
  for 90 days, and with `onDestroyIgnoreSenders` its senders for good. `Shipment/ignored` lists and
  takes back those senders. See `docs/jmap-shipments.md`; nothing existing changed its name or
  meaning.
- Shipments: on update, cards that only mail made are built again from the last 30 days with the new
  detection. Cards a person added, renamed, marked by hand or hid stay as they are.
- Webmail 0.35.0: merge and split cards, "Kein Paket", and where each entry of a parcel came from.

## 0.39.2

- Spam: advertising that brings a "catalogue" goes to Junk. A mail that says of itself it is a mailing
  (`List-Unsubscribe` or `Precedence: bulk`) and still carries a PDF or Office document gets the new
  rule `MAILING_WITH_DOCUMENT` (+3.5). Such mail came cleanly signed from freshly registered domains
  that no list knew yet, and scored 0.
- Spam: car makers (Porsche, Mercedes-Benz, BMW, Audi, Volkswagen) are known brands, so a sender
  domain that only carries their name counts as `BRAND_IN_FROM_DOMAIN`.

## 0.39.1

- Spam-Netz: a hub in the server's own network is reached. Where the hub's name resolves to a local
  address, as it does behind split DNS, fetching and reporting failed with "the link does not lead
  to a public address". Requests to the hub may now go to private addresses as well, still over
  https only and without following redirects; loopback and link-local stay refused.

## 0.39.0

- Spam filter: a clear sign decides again. A sending server on Spamhaus ZEN or a link on Spamhaus
  DBL, SURBL abuse or URIBL black is worth 5.0 instead of 4.0 and so enough for Junk by itself, and
  the junk folder of a fetched mailbox counts 4.0 instead of 2.5. On a real mailbox most spam that
  reached the inbox had exactly one of these and was talked out of Junk by what the server had
  learned.
- Spam filter: what was learned no longer rescues such mail. `KNOWN_GOOD_SENDER` and `BAYES_HAM` are
  left out once a message reaches the Junk score on its own merits, and `BAYES_HAM` takes off at
  most 1.5 instead of 3.0.
- Spam filter: the Bayes filter no longer drowns in wanted mail. It learns wanted mail by itself only
  while it knows at most three times as many wanted as spam messages, and learns spam by itself
  from 8 points instead of 12.
- Spam filter: one look back after the update (migration 0101). Mail of the last 30 days that is
  still in an inbox is weighed again from the spam history and moved to Junk when it is junk by the
  new weights; mail marked „Kein Spam“ and mail from allowed senders stays. After that the Bayes
  filter learns every Junk folder and inbox as they are now. Nothing learned is thrown away.
- Phishing checks: `amazonmusic.com` is Amazon's own, and „Konto wurde deaktiviert“, „Konto
  reaktivieren“, „vorübergehend gesperrt“ and „vorübergehend eingeschränkt“ count as asking for a
  login.
- Dependencies: lettre 0.11.24, url 2.5.9 and curve25519-dalek 5.1.0, which close advisories in how
  addresses and URLs are read and in the AVX-512 arithmetic (RUSTSEC-2026-0560 to -0565, -0592, -0620).
- Container image: newer distroless base (Debian 13.8) with the fixed libzstd (CVE-2026-124851).

## 0.38.2

- Parcels: a status word in a promise no longer counts. „Sobald deine Bestellung versendet wird,
  senden wir dir eine Versandbestätigung“ made an order confirmation „Versendet“; now a phrase after
  „sobald“, „wenn“, „once“, „when“ and the like in the same sentence is ignored, and „Bestätigung für
  deine Bestellung“ and „Auftragsbestätigung“ mean ordered. Cards only mail made are read again once
  more (migration 0100, as 0099), as a status never goes back by itself.

## 0.38.1

- Parcels: fewer false cards. A bare run of digits counts as a tracking number only right after a
  word such as „Sendungsnummer“ (or in the carrier's own mail), never inside a link and never for
  Amazon, and only beside a second sign: a link to the carrier, the carrier as sender, or the
  shop's order. A 12-digit DHL number needs its check digit. A number in a mail whose subject is
  about neither an order nor a shipment makes no card (Amazon's Prime welcome, „Prüfen Sie, ob eine
  Nachricht wirklich von Amazon stammt“). No card either for a parcel the person sends
  (Einlieferungsbeleg, Online-Frankierung, Paketmarke), a carrier's name on mail from another
  domain, a fee for a parcel from anyone but the carrier, a request to check one's details, or a
  subject with the recipient's own address. An order number needs four characters with three
  digits and is no date, so `1px` from a style sheet is none.
- Parcels: every card that only mail made is read again with these rules (migration 0099), also
  the ones from before 0.38.0, so a split Amazon order that showed as two becomes one and contract
  mail (e.g. STRATO „Paket“) is no parcel any more. Named, hidden and app-added cards stay, and so do
  cards whose mail is gone or in Junk.
- Parcels: a mail ruled out above still has its numbers asked of the carrier when it is
  unauthenticated, and goes to Junk if the carrier never heard of them; the assistant makes no card
  of it either. A From on a carrier's domain counts as the carrier only when authenticated
  (`docs/security-audit-0.38.1.md`).
- Spam filter: new rule `SUBJECT_HAS_RECIPIENT` (+1.5) for a subject holding a To address. Measured
  on public spam, phishing and ham corpora with a new ignored test (`public_corpus` in
  `crates/uwumail-smtp/tests/integration/corpus.rs`, folder in `UWUMAIL_PUBLIC_CORPUS`): 114 of 1455
  spam mails and none of 1653 ham mails have it. On the same corpora no spam or ham mail makes a
  parcel card any more (17 and 2 before).

## 0.38.0

- Parcels: IKEA's („ist fast bei dir … voraussichtlich Freitag, 06.11.2026.“) is now *Unterwegs*
  with its expected day; a date that ends the sentence was not read before.
- Parcels: `shopTrackingUrl`, the shop's own tracking page (*Beim Shop ansehen*), from
  authenticated mail only and only on the shop's own domain, without tracking parameters
  (`utm_`, `fbclid`, `gclid`, …) or fragment; it is never opened by the server. Update: every account looks back 14 days once
  more (migration 0096).
- Fake shipping mail: new spam rules `PARCEL_FEE_UNAUTH`, `PARCEL_BAD_NUMBER` and
  `PARCEL_FOREIGN_LINK` (docs/spam-filter.md), only for unauthenticated mail that names a carrier
  and a parcel number. A shipping mail the filter doubts is no parcel
  unless its sender is authenticated, and moving a mail to Junk removes the parcels that came only
  from it.
- Spam-Netz: the server can fetch a list that UwUMail servers keep together and score mail by it
  (`SPAMNET_DIGEST`, `SPAMNET_DOMAIN`, `SPAMNET_IP`, `SPAMNET_FROM`, at most 6 points together;
  none for authenticated mail from contacts), and report what people move into or out of Junk and what the filter refuses. Only text
  fingerprints, link domains, the sending server's address and the sender's domain (only when
  DMARC-aligned) leave the server, plus host name and version at registration; never recipients or content, never mail from own domains or authenticated mail from
  contacts. Both off by default (`[spamnet] fetch`, `report`); portal card under *Spamfilter →
  Listen*, `egress.spamnet` on the VPN page, privacy text in docs/spam-filter.md. Migration 0098.
- Parcel lookup: the server can ask DHL/Deutsche Post, UPS and FedEx through their official APIs (with
  their free developer keys) how a parcel is doing; other carriers keep the link from the mail. UPS
  and FedEx are not yet tested with real keys. Off by default; switch it
  on under *Settings → Apps & webmail → Parcel lookup*. Only the tracking number goes to the carrier's
  fixed address, never a link from a mail. Every 2 hours (every 30 minutes while out for delivery), up
  to 30 days after the last mail, never after delivery. Each account can switch it off under *My
  account → Parcels*; the questions can take the VPN (`egress.parcels`). **Operators: mention it in
  your privacy policy before switching it on.**
- JMAP: `lookupCarriers` in the shipments capability, `lookedUpAt` and `lookupError` on `Shipment`,
  and `Shipment/refresh` to ask the carrier now (at most every 5 minutes per parcel). Events from the
  carrier have `source: "carrier"`. An account can refresh at most 20 parcels in 5 minutes.
- Spam: a suspicious mail about a parcel number the carrier's official API clearly does not know
  goes to Junk, noted as `PARCEL_NUMBER_UNKNOWN`; never for allowed senders, at most 5 checks a day
  per sender. An error, a bare 404 or a timeout at the carrier changes nothing, and the move
  teaches the spam filter nothing.
- Portal: a one-time card on the overview about what is new.
- Parcels: a cancelled contract („Kündigung für Ihr … Paket“, a hosting or phone plan) is no
  longer an order.
- Parcels: when a shop splits an order (Amazon ships some items under another order number), the
  shipping mail finds its order by the item quoted in the subject and no second parcel appears.
- Webmail 0.34.0: *Beim Shop ansehen*, *Jetzt aktualisieren* and the carrier's last answer on a
  parcel.

## 0.37.3

- Updates page: *Neu starten* only shows when the machine (or the gateway VPS) needs a restart, next
  to the note that says so. That other services run on the machine is now a plain grey note, not a
  yellow warning: nothing is wrong.

## 0.37.2

- Parcels can be marked by hand in the webmail: *Status setzen* offers every step the parcel can
  still take (shipped, out for delivery, delivered, picked up, …), and the toast's *Rückgängig*
  takes it back. `Shipment/set` takes `removeEvents` (`[{at, status}]`) for that: it removes
  events an app added before and works the status out again; events from mail stay
  (docs/jmap-shipments.md).
- Parcels: mail in the Trash counts for the look back, only Junk is left out. People bin a shop's
  mail once read while the parcel is still on its way. Update: every account looks back 14 days
  once more (migration 0095).
- Parcels: a failed delivery can end *Zugestellt* (delivered on the next try) instead of only
  being tried again.
- Webmail 0.33.0.

## 0.37.1

- Parcels: a shop that signs as „Apple“ for the order and „Apple Store“ for shipping is one shop,
  so both mails make one parcel. Shipping mails in the plural („Deine Artikel wurden versendet“)
  now move it to *Versendet*.
- Parcels: tickets for events (print@home, e-tickets, ticket shops) are no parcels any more. When a
  mail's text part only holds a placeholder, its HTML part is read instead.
- Parcels: Amazon delivering itself names no carrier and no number; its own tracker becomes the
  „Sendung verfolgen“ link, and „Ankunft heute 18h – 22h“ becomes the expected window. Carrier and
  number are still taken when the mail names them, and the carrier's page then replaces the link.
- Update: parcels without a number that only mail made (no name given, not hidden, nothing from an
  app) are removed once and their mail is read again with these rules (migration 0094). Apps learn
  of it through `Shipment/changes`.

## 0.37.0

- Parcels can be switched off for the whole server: the admin setting `shipments.enabled`
  (*Settings → Apps & webmail*, or `[shipments] enabled` in the config file) takes effect at once. Off hides
  parcels in the portal, the webmail and the apps: no detection, no rescans, `Shipment/*` answers
  `accountNotSupportedByMethod`, and `urn:uwumail:jmap:shipments` is left out of the JMAP session.
  Stored parcels are kept and come back when it is switched on again. The account switch still
  works on top and still deletes (docs/jmap-shipments.md).
- JMAP session: with parcels off for an account, `urn:uwumail:jmap:shipments` stays in the top-level
  `capabilities` (it can be switched on) but leaves that account's `accountCapabilities` and
  `primaryAccounts`; `Shipment/*` then answers `accountNotSupportedByMethod` instead of `forbidden`.
  Apps and Home Assistant should look at the account capability.
- Gateway: after a restart its machine reports again within two minutes. The daily report waited
  up to two hours at random after a boot too, and until then the portal kept asking for a restart
  that had already happened. Reaches the gateway with its next update.
- Host access: the portal sees what the machine's helper writes again. The shared directory was
  missing setgid, so `machine.json` and the job states were unreadable for the container and the
  portal said the helper had not reported. Run `install.sh` once (helper version 6).
- Webmail 0.32.0: parcel detection switch in *Settings → Mail*; with it off, or off on the server,
  the Pakete view and the parcel chips are gone.
- Host access: `install.sh` adds the `/host` volume line to a `compose.override.yaml` you wrote
  yourself, marked `# uwumail-host`, checks the result with `docker compose config` and puts the
  file back if that fails. `--remove` takes out only those lines.

## 0.36.0

- Parcels: shipping mail (DHL, Deutsche Post, Hermes, DPD, GLS, UPS, FedEx, Amazon and others) becomes a
  shipment with carrier, tracking number, status, delivery window and pickup place. JMAP extension
  `urn:uwumail:jmap:shipments` (`Shipment/get|changes|query|queryChanges|set|rescan`, push type
  `Shipment`, docs/jmap-shipments.md), meant for the apps and Home Assistant. Found from the labels
  when the mail arrives; when the model is allowed to label mail, it helps with the rest. Shared
  mailboxes show their parcels to everyone who may read them. Switched off on the account page
  (*Parcels*), which deletes them all. Tracking pages are never fetched.
- Calendars: built-in holiday calendars for Germany (all 16 states), Austria and Switzerland, and a
  week-number calendar, switched on in *Account → Calendars* or by apps over JMAP. They are
  read-only, follow the setting, and move along with an account move from another UwUMail server.
- Webmail 0.31.0: the Pakete view (today, on the way, delivered, hidden), a parcel chip on mails,
  adding a parcel by hand.
- Security review of the new code (docs/security-audit-0.36.0.md): tracking links only on each
  carrier's own domains, unauthenticated mail cannot end a parcel, and shared views see only the
  mails they may read.
- Dependencies: zip 9.5 for the attachment check, minimatch override in the portal.

## 0.35.2

- Updates: a machine without a helper is shown the one command that installs it (fetched, checked,
  installed, container recreated once), not `update.sh`, which never installed one.
- Updates: "Continue without the helper" puts the hint away for good. The page then only shows the
  command to run by hand, with a way back to installing the helper.
- Restart from the portal (machine and gateway, helper 5): the restart is scheduled in the
  foreground and what `shutdown` says is kept. Where logind does not take it, a systemd timer
  restarts the machine instead; if neither works the job fails with the reason, instead of looking
  done while nothing happens.
- Gateway: after a job was asked for it reports every few seconds for two minutes, so the portal
  learns how a restart went right away, not with the next five-minute heartbeat.

## 0.35.1

- Webmail 0.30.1: notes stay while the pointer or focus is on them, and form fields get their hint
  and error linked by the design package itself.
- Admin app on UwUSuite-Design 1.16.0: hints and errors of fields are announced by screen readers,
  dialogs start on their first control, menus close with Tab and return focus, and toasts stay
  while hovered or focused.

## 0.35.0

- Updates, built anew: *Server → Updates* is the one place for all of them. *Update everything*
  takes the system updates of the gateway's VPS, the gateway, the system updates of this machine,
  the helper and the server in one run, in that order, and shows each step with its output. The
  run is kept on the server, so it goes on through the server's own replacement and from any
  browser. A step that fails stops the run: try again, skip it, or stop.
- Nothing restarts unasked. When the machine or the VPS wants a restart the page says so, and the
  button asks first.
- A `compose.yaml` changed by hand no longer ends at the console: the page asks whether to keep it
  or take the new one (`update.sh` ends with 4 for it). The server step always names the channel,
  so a version pinned by an earlier rollback no longer holds it back.
- A new major version of the operating system is shown, never installed.
- The overview and the gateway's setup only say how things stand and point to the update page.
  `/api/admin/host/jobs` and `/api/admin/gateway/jobs` are gone; it is `/api/admin/updates/run`.
- The machine's helper is version 4 and comes along with this update. A machine or a gateway
  without any helper still needs its one command once; the page shows it.

## 0.34.0

- People can search their own deleted mail in the backups and take it back themselves: by
  subject, sender, recipient and date, across all snapshots at once, with a preview, into a
  folder `Restored <date>` (docs/backups.md, docs/jmap-backups.md). The server keeps an index
  of the snapshots' headers for that; the admin can switch it off under *Backups*.
- New JMAP extension `urn:uwumail:jmap:backups` (`BackupEmail/query`, `/get`, `/restore`).
- Webmail 0.30.0: *Search the backups* in the trash, with preview and restore of several mails
  at once; links in mails no longer open embedded parts.

## 0.33.0

- Motion from UwUSuite-Design 1.15.0, subtle and still under reduced motion: after signing in
  the portal opens out of the logo once, the active menu entry slides as one pill, pages fade
  in, the overview's tiles come in one after the other and their numbers count up.
- Webmail 0.29.0: the same motion (opening out of the logo after loading, sliding pill in the
  rail, mail, calendar and contacts fade in), and Enter no longer fires while a Japanese,
  Chinese or Korean word is still being composed.
- The portal's assistant settings also wait for an IME composition before Enter.

## 0.32.0

- Deleting an account now also drops the mail it still had waiting in the outgoing queue,
  instead of sending it anyway.
- The portal uses UwUSuite-Design 1.14.0 for its dialogs, status dots, setting rows, tiles,
  progress bars and icons; the local copies are gone. Screen readers now read a setting's hint
  next to its choice buttons, and progress bars no longer need inline styles.
- Webmail 0.28.0: theme, fonts, icons and basic controls come from the shared design package.
  The command palette closes when you click beside it.
- Invented examples in tests and the portal's mock data only use reserved names and addresses.

## 0.31.2

- The portal's list of accounts and an account's page show the profile picture instead of the
  blob: a service's or shared mailbox's always, a person's only when they show it to people on
  this server (not set to "Nobody").

## 0.31.1

- The portal shows a blob avatar (blobatar) instead of initials for accounts, services and
  shared mailboxes. The blob comes from the login, so it stays the same everywhere.
- The account menu at the bottom of the sidebar shows your profile picture, or your blob when
  you have none.
- UwUSuite-Design 1.13.0.

## 0.31.0

Fixes from a full audit of the server, the portal and the webmail.

### Upgrade notes

- Migrations 0089 and 0090 run at the first start (a lease column for the outbound queue, one
  duplicate index dropped). Both are quick.
- Queued mail of an account that is suspended, disabled or lost SMTP no longer goes out: a
  suspended account's mail waits for the end of the suspension, the others fail with a bounce.
- JMAP `/changes` returns at most 5000 entries per call (`hasMoreChanges` says when to ask
  again). `EmailSubmission/query` is paged and returns `total` only with `calculateTotal`.
- Calendars can only be shared with a person's own address (login, alias or sub-address), not
  with a masked, group, forwarding or catch-all address.
- A certificate covers at most 100 names (Let's Encrypt's limit); installs with more domains get
  the first 99 extra names.

### Changed

- Portal and webmail: dialogs, the phone menu and calendar cards no longer close on a click or
  tap beside them. They close with X, Escape, Back or Cancel, or when the action is done. Menus
  and dropdowns behave as before.
- The portal uses the shared UwUSuite design 1.12.0 (buttons, form controls, menus, toasts,
  cards, icons), offers a high-contrast choice in the appearance settings, and no longer flashes
  white before dark mode loads.
- Webmail 0.27.0 (the audit fixes of 0.26.0, and blob avatars instead of initials).
- Update logs list the applied database migrations.
- Security updates for libraries (ammonia, quinn, russh).

### Fixed

- Inbound: a temporary storage error for one of several recipients answers 451 for the whole
  message instead of losing that recipient's copy. A forward that could not be stored or queued
  is retried instead of being answered with 250.
- Submission: when the queue cannot take the remote recipients after local copies were stored,
  the sender gets a failure notice for them instead of an error that led to duplicates.
- Outbound: a recipient is leased while a delivery runs, so a slow delivery is not started
  twice, and a failed queue update after a delivery no longer sends the mail again every hour.
- IMAP: sessions report messages deleted by other sessions in one pass; SEARCH keeps only the
  header fields it was asked for and handles long message sets quickly; a cross-account COPY or
  MOVE that fails partway removes the copies it made.
- JMAP: `Email/query` sorts only up to the requested page when no total or anchor is needed;
  `Identity/set` checks the whole identity before creating it; `AssistLabel/set` and
  `AssistProvider/set` have the size limits of every other `/set`; `EmailSubmission/get` refuses
  requests that are too large; `CalendarEvent/get` without ids stops reading at the limit;
  shared-account thread lookups load their emails in one query; sharing with an account that no
  longer exists returns `unknownPerson`; a failed `shareWith` update keeps the existing shares
  and is capped per calendar.
- Backups: a mailbox restore is refused when its snapshot has disappeared since it was opened, a
  failed backup no longer leaves its database copy behind, the command line's check and restore
  take the backup lock, and the server shuts down cleanly once a restore has stopped its
  services.
- The client address is taken from every `X-Forwarded-For` header line, not only the first.
- Mailbox discovery for fetch accounts is rate-limited per hour.
- A person created as both admin and service becomes a service account.
- Assistant: only event participants count as possible own addresses, and non-streamed replies
  are charged by answer characters, not by JSON size.
- The gateway's job log tail is limited by size, so a status message always fits.
- Portal: logging out says when the server did not end the session, the alerts card shows a
  readable error with a retry button, clearing the spam log reports failures, the profile
  picture setting shows the right confirmation text, and screen readers announce the title of
  every dialog.
- Webmail: thread lists and bulk actions work beyond 500 mails, forwarding keeps the original
  attachments, Ctrl/Cmd+Enter twice no longer sends twice, draft autosave no longer uploads
  every attachment again, a reply to your own mail goes to its recipients, and the webmail
  recovers when the server was briefly unreachable at start.

## 0.30.2

- Bundled SQLite 3.54.1 (rusqlite 0.41) against CVE-2026-119375 / RUSTSEC-2026-0459.
- `/healthz` follows the suite format: besides `status`, `version` and `uptimeSeconds` it lists
  `checks` (`database`) and answers 503 when the database does not respond.

## 0.30.1

First published release of 0.30: the tag build of 0.30.0 stopped before it published anything,
because its amd64 binary still did not start on CPUs without AVX (a build cache from the
ubuntu-26.04 runner). 0.30.1 is 0.30.0 built afresh; the notes for 0.30.0 below apply.

## 0.30.0

### Upgrade notes

- The amd64 image of 0.29.1 does not start on CPUs without AVX (it exits with code 132, SIGILL,
  for example in a VM with the CPU type `qemu64` or `kvm64`). 0.30.0 is built the way 0.28.1 was
  again, and CI now starts the binary on such a CPU before it publishes. On those machines, update
  from 0.28.1 straight to 0.30.0.
- After the update the server looks once, in the background, for codes in the mail of the last
  24 hours that has none yet (marked done as `verification-rescan:2` in the settings, the
  detector's version, so later releases that leave the detector alone do not read again). Only
  mail this server's SMTP delivery stored is read, judged by the `Authentication-Results` it wrote
  itself. Only codes that are still valid then are kept, and they do not count toward the hourly
  limit per sender.

### Fixed

- Codes in mail that apps on this server send through authenticated submission to a local
  account (for example "Dein Anmeldecode: 133900") are found now. Detection also runs for mail
  forwarded inside the server and for Sieve redirects to local accounts. Such a code is filled in
  only when the sending account is the only account with addresses on its registrable domain; on
  a domain several people share it is shown, but not filled in or pushed.

### Added

- Codes made of letters and digits (`K7P-2QX`, `AB12CD`) and codes in groups (`123 456`,
  `123-456`, `G-123456`), only next to a code word. Digit groups and `G-123456` are returned as
  digits only, codes with letters keep their hyphens, the way people type them.
- Code words, validity phrases and words that rule a number out in German, English, French,
  Spanish, Italian and Dutch. Codes in the subject alone, in a table cell, in a big digit block
  and with one cell or span per digit.

### Changed

- A DKIM signature that passes for the From domain (same registrable domain) is enough for a code
  without a DMARC record, also for autofill. An aligned SPF pass alone gives a code that is shown
  but never filled in and not pushed; such guesses have their own hourly limit and cannot use up
  the one of real codes. When the domain publishes DMARC, its result decides. Anything else still
  gives none. See `docs/verification-codes.md`.
- Codes spread over one cell or line per digit are joined only when they stand alone: a
  neighbouring letter cell, a numbered list or a count (`1 2 3 4 5`) is no longer read as a code.

## 0.29.1

First published release of 0.29: the 0.29.0 tag never produced a release, because the image scan stopped it before anything was pushed. Everything listed under 0.29.0 ships here.

### Security

- The container image now uses a distroless base (Debian 13.7) with zlib 1.3.1-1+deb13u1, which fixes CVE-2026-76844 and CVE-2026-85091.

## 0.29.0

### Upgrade notes

- Fetched mailboxes that could send before this version have to prove their address once before
  it can be used as a sender again. This happens on its own with the next fetch run (a mail with
  a code goes to the address, the fetch picks it up); a paused fetch has to be resumed first. When
  the other provider sorts that mail into Junk, turn on fetching Junk for that mailbox or move the
  mail to the inbox there. The portal's fetch page shows which addresses are still waiting.
- Web sessions now end 30 days after login at the latest, so sessions older than that end with
  the update and people sign in again.
- Three database migrations run on start (an index on emails, the sender proof, the change
  history floor). They are quick, but the update cannot be rolled back to 0.28.x afterwards
  without the backup update.sh takes before it.

### Added

- `account protocols --internal-only on|off` sets "Only send within this server" on the command
  line, and `account list` shows it.

### Security

- Sending as a fetched address needs proof that the address is the account's: the next fetch run
  mails the address a code, which the fetch brings back in. At most one such mail a day per
  address, however many fetched mailboxes or accounts name it, and at most 10 a day per account;
  accounts that are disabled, suspended, internal-only or without SMTP get none. See
  `docs/fetch.md`.
- Second-factor codes: tries are counted before they are checked, so parallel requests cannot
  try more codes than allowed (portal login and JMAP token endpoint). A database error while
  checking no longer counts as a wrong code.
- Wrong tokens count against a login only when the account exists, and the login limiter adds no
  new keys when it is full. Forwards of unproven envelope senders carry NOTIFY=NEVER, also when
  they are given up. Mail is parsed with the MIME limits everywhere (assistant, labels,
  verification codes, footers).
- CalDAV/CardDAV: a multiget REPORT answers each href once and refuses more than 500 (507);
  calendars and address books of one account hold at most 1 GiB, or the account's quota when
  that is lower (507 Insufficient Storage).
- winmail.dat: a recipient table that declares millions of empty rows no longer takes memory
  without limit. ZIP attachments with more than 10,000 entries are not looked into and score
  `ARCHIVE_UNCHECKED` (+0.5), and entries are counted before the archive is opened.
- Kept copies of refused mail are capped at 1 GiB in total.
- Dependencies: pageant 0.2.5; `cargo audit` passes again.

### Fixed

- Mail from an account that may only send within this server could still leave through someone
  here who forwards elsewhere, also as a member of a group. Now it stays with them, and only this
  message's forwarding to other servers stops. See
  [docs/jmap-sending.md](docs/jmap-sending.md#sending-only-within-this-server).
- Refused mail marked **Fixed** no longer goes out again for accounts that are disabled, have
  SMTP turned off or no longer own the sender address. Refusals for unknown recipients (5.1.x)
  are grouped per address and keep no copy. Microsoft's block list causes only group Microsoft's
  own consumer domains (hotmail, outlook, live, msn), no look-alikes.
- A queued message whose content cannot be read for the moment is tried again later instead of
  failing at once.
- Backups: the daily backup no longer starts while a whole-server restore is being fetched, the
  fetched restore is not backed up itself, and *Back up now* refuses while the command
  line is running a backup. Backups, restores and the restore swap at start share a file lock
  (`backup.lock`), so the command line and the server no longer run one at the same time, and a
  crashed backup no longer blocks the next. A restore that fails halfway puts every file it
  replaced back, not only the database and its journal.
- `update.sh` waits up to 15 minutes while the new version is still migrating, checks that the
  rolled-back version really comes up after a failed update, and never rolls back once the new
  version has migrated the database; it says so plainly and what to do.
- A database error during passkey login no longer counts as a wrong try.
- Refreshing a calendar subscription from the portal no longer fetches it twice.

### Changed

- JMAP change history and IMAP vanished UIDs are kept for 90 days. A client with an older state
  gets `cannotCalculateChanges` (JMAP) or a full VANISHED list (IMAP QRESYNC) and syncs again.
  Old history is pruned in small batches, and VANISHED is worked out as UID ranges.
- Deleting a large mailbox works in blocks and no longer holds up other writes.
- Faster IMAP sequence sets, blob lookups (new index), thread visibility checks and the queue list
  (the portal lists the oldest 500 messages).
- Portal: `vite` 8.3.3.

## 0.28.1

### Added

- Refused mail can be marked **Fixed** (*Server → Queue → Refused mail*): it goes back into the
  queue, together with every other refusal with the same cause (for Microsoft the same block
  list code such as S3150 across hotmail.com, outlook.com and live.com, otherwise the same reply
  code to the same domain). For this, a refused mail from one of the server's own accounts keeps
  its message (up to 10 MB) for the 30 days it stays on the list; bounces and forwards keep
  nothing. Mail of a sender who is suspended, in the trash or deleted stays on the list. Entries
  from before this version have no copy and are only taken off the list. See
  `docs/microsoft.md`.

## 0.28.0

### Added

- Outgoing spam scan: mail that one of the server's own people sends to other servers (SMTP
  submission and JMAP) is checked with the word lists, the Bayes filter, the link and URI lists
  and the virus scanner before it leaves. At or above the reject threshold (`spam.reject_score`,
  10 points by default) it is refused with "550 5.7.1 This message looks like spam and was not
  sent" (JMAP: `forbiddenToSend`). Mail within the server is not affected. See
  `docs/outbound-abuse.md`.
- Sending limits per account: at most 500 recipients an hour and 2000 a day, from every door
  together (`smtp.max_recipients_per_hour` / `_per_day`, 0 = no limit). Over the limit, SMTP
  answers 451 4.7.1 and JMAP `rateLimit`; a single message with more recipients than a whole
  hour or day allows is refused for good (550 5.5.3, JMAP `tooManyRecipients`).
- Send suspension: spam refusals, hitting the sending limit (once per window) and complaints
  count as strikes, and refusals for addresses that do not exist (5.1.x) are counted on their own. After 3 strikes or 25 hard bounces within 60 minutes,
  the account may not send to other servers for 60 minutes. Mail inside the server still works.
  All four values are settings (*Settings → Receiving*, 0 turns a limit off). The person gets a
  clear error with the minutes left, and admins get an alert. *Server → Logs → Sending* lists the
  suspensions with the time left and can lift one early. Suspensions survive a restart.
- Complaints: ARF feedback reports sent to `abuse@` of any of the server's domains (for example
  from Microsoft's JMRP) are stored and listed on *Server → Logs → Sending*. They are tied to the
  sending account by the original Message-ID, never by the recipient. A complaint counts as a
  strike only when it passed DMARC and comes from the domain the mail went to (or from
  Microsoft's JMRP), at most once per reporter domain and window. The mail itself is still
  delivered normally.
- Login block exemptions accept host names (for example a dynamic DNS name). The server resolves
  them every 5 minutes (A and AAAA, at most 16 addresses each) and keeps the last addresses when a
  lookup fails. Only public addresses are used. The Blocks page shows each name with its
  addresses. Only the login block is affected.

### Changed

- Portal: the "New" tag in the menu now only appears for features that came with an update of
  the server (not on fresh installs of that version) and disappears on all devices once you open
  the entry.
- When Microsoft blocks the server's address (S3150 and similar), mail is no longer bounced at
  once. It is held and tried again every 45 minutes for up to 48 hours, and only then bounced.
  The sender gets a delay notice on the first hold. The Microsoft page and the admin mail show the
  address, how many recipients are held, and the steps to get delisted (sender.office.com, the
  confirmation mail, SNDS). A block counts as over as soon as mail to Microsoft goes through
  again.

## 0.27.0

### Fixed

- An alias added to an account later, by an admin or by the person themselves, now shows up as a
  sender identity right away. Until now only the addresses an account had when its identities
  were first read became identities. The server already let the account send as a later alias,
  but webmail and mail apps did not offer it as a sender. Removing an alias also removes its
  identity, unless the account may still send as it some other way (a send-as domain, a group or
  a shared mailbox). Aliases added before this release don't get an identity automatically: add
  it once in the identity settings, or remove the alias and add it again.

### Added

- Admins can let a person send only within this server: a new switch "Only send within this
  server" on the person's page (off for everyone, logged in the audit log). Such an account can
  still write to every address on this server's domains, masked-only domains included. Recipients
  elsewhere are refused: in a mail app at the `RCPT` step with "550 5.7.1 This account may only
  send to addresses on this server", in the webmail and over JMAP they come back to the sender in
  a bounce while the people here still get the message. A message with nobody here at all is
  refused as a whole. Mail held back for later is checked again when it goes, and mail already in
  the outgoing queue bounces at its next attempt. Switched on for a shared mailbox, it also holds
  for its members when they send as it. Forwarding only goes to people on this server (existing
  targets elsewhere are skipped while the switch is on), forwarding addresses pass such mail on
  only to their targets here, away replies only answer senders on this server, and sending
  through a fetched mailbox's provider is switched off. Mail apps can see it in the JMAP session
  (`uwuInternalOnly` and `uwuInternalDomains` in the submission capability). See
  [docs/jmap-sending.md](docs/jmap-sending.md#sending-only-within-this-server).

### Changed

- **Webmail 0.25.0 (`3695165`): only sending within this server.** For such an account the
  webmail says so under the sender, marks recipients elsewhere and won't send to them, and shows
  the server's refusal as such.

## 0.26.2

### Fixed

- Verification codes in HTML-only mail are found again when the code stands in a table cell or a
  heading of its own: the text ran into the next sentence ("842526Dieser Einmalcode …"), and the
  space after a bold code went missing ("9063ist der Code"). The guess now reads such mail with
  each block on a line of its own.
- A validity written after the number ("5 Minuten gültig") or as a word ("verfällt nach zwei
  Minuten", "expires in ten minutes") is read; such codes counted as valid for 15 minutes.

### Added

- The guess also finds sign-in and confirmation links (`kind: "link"`): exactly one `https` link
  to the From domain behind a button such as "Sign in" or "E-Mail bestätigen", in mail that says
  it was asked for or expires, not in list, bulk or reply mail and without a redirect in the
  link, and only with DMARC passed like every guess. See
  [docs/verification-codes.md](docs/verification-codes.md) and
  [docs/security-audit-0.26.2.md](docs/security-audit-0.26.2.md).

## 0.26.1

First published release with verification codes: the 0.26.0 tag never produced a release, because the image scan stopped it before anything was pushed. Everything listed under 0.26.0 ships here.

### Security

- The container image now uses a distroless base with OpenSSL 3.5.7-1~deb13u3, which fixes CVE-2026-75804 and CVE-2026-84782. UwUMail itself uses rustls, and nothing in the image uses QUIC or DTLS. The accepted findings for these two are gone from `.trivyignore`.

## 0.26.0

### Added

- Verification codes (OMXP draft, Phase 1): the server finds sign-in codes and confirmation links
  in incoming mail, from a `Verification-Info` header its sender signed with DKIM (and DMARC
  passed), or otherwise by a careful guess from the text of mail that passed DMARC. At most 10
  per sender and hour. A signed code skips greylisting within that limit and at most 30 times
  per account and hour. Codes are forgotten after 30 days. See
  [docs/verification-codes.md](docs/verification-codes.md).
- JMAP `urn:uwumail:jmap:verification`: the Email property `verification`,
  `VerificationCode/query` for the codes still valid, and an encrypted Web Push with the code for
  subscriptions that name `VerificationCode`, with high urgency and a TTL until it expires. See
  [docs/jmap-verification.md](docs/jmap-verification.md).
- Portal: the page *Verification codes* (`/account/codes`) switches the guess off and sets when mail
  with an expired code moves to the Trash (never, right away, after a day or a week; a day unless
  changed). Both sync to the apps as `verificationHeuristics` and `verificationCleanup`.
- Outgoing mail signs `Verification-Info` with DKIM (oversigned), so it can't be added on the way,
  and submission removes the header, so users can't have the domain vouch for codes of their own.

### Changed

- **Webmail 0.24.0 (`74b1be3`): redesign, code bar and security fixes.** The webmail follows
  UwUSuite-Design 1.9: an icon bar, a top bar with global search (⌘K; the command palette moved to
  ⌘⇧K), list and reader in one card, the list grouped by day, and a tab bar on phones. A bar above
  the list shows the active verification codes with sender, countdown and a copy button. Also in
  this webmail: a font rewrite that a mail could stall no longer can, stricter frames for reader
  and print, and more attachment types count as programs.
- Portal redesign: UwU Sans and JetBrains Mono bundled, tokens from UwUSuite-Design 1.9, a sidebar
  with a switch between *My account* and *Server* (a tab bar on narrow screens), large page titles,
  an account overview with tiles and next steps, and a server overview with status, accounts with
  tags and storage bars.

## 0.25.0

### Added

- Pairing with UwUAuth under *Server → Settings → UwUAuth*: paste the pairing code (or the text of
  its QR code), and the OpenID Connect login is set up without copying a client ID or secret.
  Unpairing switches it off again. See [docs/uwuauth.md](docs/uwuauth.md).
- SCIM 2.0 at `/scim/v2` for UwUAuth: people become mailboxes that log in with UwUAuth, are locked
  and unlocked, made admins, and moved to the trash from there. Only addresses on domains of this
  server; groups are kept but change nothing about mail. Mailboxes that were here before only get
  UwUAuth's id noted: they are linked at the first UwUAuth login with a verified email, and SCIM
  does not lock, promote or remove them. Wrong SCIM tokens have a limit of their own, apart from
  wrong passwords. Pairing asks for the password on an older login.
- OpenID Connect: `auth.oidc.sync_admin` applies the admin claim at every login,
  `auth.oidc.scopes` sets the scopes asked for, and `auth.oidc.private_network` allows a login
  service in the local network (its host only, HTTPS with a trusted certificate still required).

### Fixed

- The server builds on macOS again (the DANE resolver setup used a Linux-only error type).

## 0.24.2

### Fixed

- Mail to domains below `.me` or `.org` (and other zones amid a DNSSEC key rollover) no longer
  stays in the queue with `DNSSEC: the MX records of … do not validate`. The DNSSEC lookups for
  DANE now go over TCP: the zone's key set no longer fits a UDP answer, came back truncated, and
  failed to decode, so every name below it looked bogus.

### Security

- rustls-webpki 0.103.16, webpki-roots and webpki-root-certs 1.0.10: distrusted emSign
  intermediates are no longer accepted (RUSTSEC-2026-0381, -0382, -0383).

## 0.24.1

### Fixed

- Mail to servers with a self-signed X.509 v1 certificate (e.g. Proxmox Mail Gateway) no longer
  stays in the queue with `UnsupportedCertVersion`. Such certificates are now accepted for
  opportunistic TLS, with the handshake signature still checked against the certificate's key.

## 0.24.0

### Added

- **Webmail 0.23.0 (`88dc6d4`): organising, snooze, templates and search operators.** Mailboxes
  can be hidden from the unified views and counts, extra folders shown in the unified inbox,
  mailboxes reordered, folders pinned as favorites or hidden, and everything marked as read
  (Shift+I) with undo. Mail can be snoozed and comes back unread; text templates with
  placeholders, a reminder for a mentioned but missing attachment, and search operators
  (`from:`, `subject:`, `has:attachment`, `is:unread`, `before:`, `after:` …). Notifications can
  be muted per mailbox and paused during quiet hours. All of it syncs with the UwUMail apps
  (0.11.0-beta.4).
- **More settings sync between the webmail and the apps.** The synced settings
  (docs/jmap-settings.md) take new keys: accounts left out of the unified views
  (`unified.hidden:<address>`), folders added to the unified inbox
  (`unified.folders:<id>`), the order of the accounts (`accounts.order`), favorite and
  hidden folders (`folders.favorite:<id>`, `folders.hidden:<id>`), notifications muted per
  account and quiet hours (`notify.muted:<address>`, `notify.quietHours`), the reminder
  about a missing attachment (`compose.attachmentReminder`), snoozed mail (`snooze:<id>`)
  and text templates (`template:<id>`). The server checks each value as strictly as the
  existing keys.

### Fixed

- `assist.currency` and `nyu.animations` can be removed from the synced settings again;
  setting them to `null` was refused as an invalid property.

### Security

- **Dependency updates:** ammonia 4.2.4, rustls 0.23.46 and ruzstd 0.9.1 close the advisories
  cargo audit reported against 4.2.3, 0.23.45 and 0.9.0. The zip 8 advisories about extracting
  archives to disk (RUSTSEC-2026-0367/-0368/-0369) are ignored in `.cargo/audit.toml`: mail-auth
  still needs zip 8, and neither it nor the spam check ever extracts an archive.

## 0.23.2

0.23.1 was tagged but never built: the release stopped at the dependency audit. This release
is 0.23.1 plus what is below.

### Changed

- **Shared networks are not blocked at once.** A network that more than one account has logged
  in from (an office, a university, one address for many of a carrier's customers) counts as
  shared for a year after its last login. A login nobody could have meant from there is counted
  like any other failed login instead of keeping everyone behind it out for a day. The server
  only knows networks it has seen logins from.
- **The gateway hears about a blocked network later.** A network kept out for 24 hours or 7
  days is refused by the server at once, as before, but handed to the UwUMail Gateway's firewall
  only when it has come back ten times, and again every ten times after that. One bad login no
  longer becomes a firewall rule, and whoever was just blocked is refused by the same server in
  the same words as anyone who mistyped a password too often.
- **Bans at the gateway leave port 25 alone.** They cover the login ports (80, 443, 465, 587,
  993) only, and no longer count towards fail2ban's week-long `recidive` ban. A provider's shared
  address that someone guessed passwords from can still deliver mail. Takes effect once the
  gateway is updated (`install.sh` on the VPS).

### Security

- **Mail HTML is cleaned by ammonia 4.2.3** (was 4.2.0), which closes two ways around the
  cleaning: SVG animation tags (RUSTSEC-2021-0158) and `url("")` in style attributes
  (RUSTSEC-2021-0157).

## 0.23.1

### Added

- **A login nobody here could have meant blocks its network at once.** Something that is not a
  mail address (`root`, `admin`), or an address that is neither an account nor an alias here and
  does not resemble one, keeps the network it came from out for 24 hours, on every way in
  (portal, IMAP, SMTP, ManageSieve, JMAP, CalDAV/CardDAV); for 7 days when it comes back within
  30 days. What looks like a slip of the keys is counted as before (3 within 15 minutes): up to
  two typing mistakes in an address that exists, the right name at the wrong domain, a `+tag`,
  or just the name without the domain. Never blocked at once: networks with a successful login
  in the last 30 days, private and local addresses, and servers where LDAP makes accounts at the
  first login. Blocks survive a restart and reach the UwUMail Gateway for their whole length.
- **Server → Logs → Blocks.** Who is kept out, why, with which login, and for how long; a
  button lets an address back in, at the gateway too. A list of addresses and networks that
  are never blocked (an office, a monitoring host).
- **The live log can be narrowed to kinds of lines:** logins, failed logins, blocks, incoming
  mail, outgoing mail, gateway, system. Several can be chosen at once.
- **Server → Queue shows the mail other servers refused.** Sender, recipient and what the other
  server answered, for 30 days, also after the queue has forgotten the message. The alert
  "many messages were refused by other servers" now links straight to it.

### Changed

- The portal answers a login that is not a mail address like any other wrong login
  (`401 invalidCredentials`, was `422`).

### Fixed

- No more warning "Illegal SNI extension: ignoring IP address presented as hostname" in the
  log of the server and the gateway. It was written whenever a client (mostly a scanner)
  connected by IP address instead of by name, and never meant that anything was wrong.

## 0.23.0

### Added

- **Mail apps can make their own app password with OAuth.** A new OAuth scope `app-password`
  (listed in `scopes_supported`) and the endpoint `POST /oauth/app-password`: an app signs in
  through the portal as usual, then trades its access token in once for a named app password
  (`{ "name", "scopes"? }` → `201 { "id", "name", "username", "password", "scopes" }`). The
  sign-in behind the token ends right there, so the app keeps only the app password, which shows
  up under *Security → App passwords* like any other. The UwUMail app uses this to set up an
  account without anyone typing a password into it. The consent page says plainly that the app
  wants an app password; that consent is never remembered, so each one is asked for. A token
  without the scope gets `403 insufficient_scope`. See docs/oauth.md.

### Changed

- App password names may now have up to 80 characters (was 60), and no control or bidi characters.
- No "new app signed in" mail for a sign-in that only asked for an app password: the app
  password made with it sends its own.

## 0.22.4

### Fixed

- **Dialogs open again in Safari.** Safari (WebKit on macOS and iOS) drew every dialog of the
  admin portal and the webmail as an empty, invisible box: only the blurred background appeared,
  so nothing could be created or edited there. The webmail is now 0.22.4 (`43934fd`), which also
  brings UwU Sans without the `:3` and `<3` ligatures.

## 0.22.3

### Fixed

- **Links in mails open again in Safari.** The webmail (now 0.22.3, `b0a9903`) shows mails in a
  sandboxed frame; Safari (WebKit on macOS and iOS) never ran the webmail's listeners in it, so a
  click on a link opened the page inside the frame instead of asking first, and shortcuts and
  dates in the mail did nothing. Mail content itself still can't run anything.

## 0.22.2

### Fixed

- **A move brings a message in all its folders.** A message the old provider shows in several
  folders (Inbox and Archive, Gmail's labels) came into the first folder only and was counted as
  "left out" in the others. It is now one email here in all of those mailboxes, as a label would
  be, and counts as copied. A move leaves a message out only when the folder's own mailbox here
  holds it already (a round again, or mail that came here directly during the MX switch).
- **A different message under a reused Message-ID is no longer lost.** Any email of the account
  with the same Message-ID made a move leave a message out, even with other content. Now only the
  same bytes elsewhere make it one email in two mailboxes; anything else is stored.
- **Unreadable messages are counted.** A message nested too deep or made of too many parts to be
  read safely was left out without being counted anywhere; it now counts as "not readable".

### Added

- **What a move left out, by reason and as a list.** Admin moves (per mailbox and in all) and a
  person's own move count `messagesKnown` (here already), `messagesTooLarge` and
  `messagesUnreadable` apart; `messagesSkipped` stays the total. *Show left out* on both pages
  lists the messages with folder, sender, subject, date, size and reason ("too large" with this
  server's limit), the first 1000 per mailbox or move, from `GET /api/admin/moves/{id}/mailboxes/
  {mailbox}/skipped` and `GET /api/account/moving/{id}/skipped`. For messages too large only their
  headers are fetched.

## 0.22.1

### Fixed

- **Moves no longer stop with "a mailbox with this name already exists here".** A folder at the
  old provider whose name starts or ends with a space ("Kunden ") is stored without it; its
  subfolders and the next round looked for the name with the space, did not find it and tried to
  make the folder a second time. They now find it, so the move goes on where it stopped. Restoring
  folders from a backup looks names up the same way.

## 0.22.0

**Webmail 0.22.0** (bundled): base labels with an overlap warning and an earlier description you can
forget, the facts and reasons behind the AI spam check, time ranges kept in found dates, and domain
signatures with a domain picker, "Gilt für" including all domains, placeholders and a note on the
company footer.

### Added

- **Eight base labels for everyone**: Rechnung, Versand, Termin, Newsletter, Konto & Sicherheit,
  Persönlich, Arbeit/Geschäftlich and Werbung (Invoice, Shipping, Appointment, Newsletter,
  Account & security, Personal, Work & business, Promotions in English), each with a fixed,
  non-overlapping definition and examples, switched on or off one by one (`auto`). A label of the
  same meaning someone had already (`Rechnungen`, `Termine` …) becomes the base label; own labels
  stay.
- **At most a main label and a second one, and none when in doubt.** Every way that puts labels on
  now says how sure it is; a main label needs 0.8, a second one 0.88, and base labels that exclude
  each other (personal and newsletter, say) never go on together. Four new detectors (account,
  personal, work, advertising) and stricter old ones; facts read from every mail (sender type,
  List-Unsubscribe, amounts, invoice and tracking numbers, codes, greetings …) decide with them.
- **The model only in doubt, held to the facts.** The label worker decides with rules, detectors,
  learned senders, similar mails and the classifier first and asks the model only about the labels
  they leave open, with the facts, hints and the person's corrections; it answers yes, no or
  unsure. A lone yes is never a second label, a mass mail is never personal, and a model saying
  yes to everything is not believed. On a corpus of 234 invented mails, labels without a model
  went from 74 % to 98 % precision (recall 33 % → 67 %), and with gemma-3-4b from 57 % to 95 %
  (recall 84 % → 81 %); on 508 real mails from 24 % to 96 % (recall 89 % → 64 %).
  Notifications of apps and social networks (followers, recaps, mentions) are never newsletters or
  promotions, a test mail gets no label, an invoice needs an invoice word, number, amount or PDF and
  a shipment a tracking number, carrier or shipping word. A label taken off a sender's mail by hand is not put on that sender's
  mail by itself again, by the model neither.
- **Similar mails** decide labels: with the new admin provider kinds *OpenAI embeddings*, *Ollama
  embeddings* and *OpenAI-compatible embeddings* by vectors of the person's labeled mails (one byte
  per dimension, deleted with the mail), without one by their words.
- **Corrections teach more**: taking a label off a sender's mail by hand keeps it off that sender's
  mail, and hand-labelings are shown to the model as examples (sender domain, subject, start of
  the text; the newest few per label).
- **Overlap warning**: `AssistLabel/checkOverlap` tells which labels a new or changed label would
  overlap with (same name, the meaning of a base label, largely the same words); the webmail warns
  while a label is written.
- **Small-model hint**: the portal warns for chat models below 7 billion parameters and recommends
  Qwen3-8B, Qwen3-14B or gemma-3-12b-it; docs/llm.md has a llama.cpp setup for chat and embeddings.
- **Moving a whole domain, by the admin** (Admin → People → Moves): a wizard makes the domain
  (with DKIM) and the mailboxes if they are missing, takes the people as a table or a CSV list
  (`;` or `,`, with or without header, errors by line) with old login, password, name, address
  here, quota and aliases, and copies mail over IMAP (folders and special-use folders merged,
  nothing twice by Message-ID, flags and dates kept) and contacts and calendars over
  CalDAV/CardDAV (autodiscovery, presets for mailcow/SOGo, Nextcloud, iCloud, GMX and WEB.DE,
  `.vcf`/`.ics` upload per mailbox, Kolab-style IMAP contact and calendar folders). Progress per
  mailbox and overall, readable errors, retry with a new login, pause/continue, a small
  configurable number of mailboxes at once, and moves go on after a restart.
- **Delta sync until the MX switch:** mailboxes keep syncing on a schedule until the admin
  finishes the move (with an MX check); the last round runs, then the old passwords (sealed until
  then) are wiped.
- **Password links for a moved domain:** one invite link per new mailbox (7 days), with copy
  buttons, CSV download and a printable overview; mailboxes that already have a password get
  none, and the list says so.
- **Single mailbox moves by the admin** in the same wizard, into an existing mailbox or a new one;
  personal moves under My account → Moving share the copying code and the progress.
- **Signatures per domain.** Pick a domain and write one signature for all your addresses there,
  apply it to several or all domains, and give single addresses their own only where needed
  (portal and webmail). Placeholders `{name}`, `{adresse}`/`{address}` and `{domain}` are filled per
  address. JMAP `Identity/get` returns the effective signature, so every mail program keeps
  working; new extension `urn:uwumail:jmap:signatures` (docs/signatures.md,
  docs/jmap-signatures.md). Where all addresses of a domain had the same signature, the update
  makes it the domain's.
- **Company signature per domain** for admins: as a template people without their own get, or as
  a mandatory footer the server appends on sending, through JMAP and SMTP submission alike, before
  DKIM signing. Only the body text parts are rewritten; signed or encrypted mail (S/MIME, PGP) is
  left alone and a footer already there is not added twice.
- **AI spam check: facts decide, the AI explains.** The server first weighs what it knows
  (authentication, its spam filter, your history with the sender, the new phishing checks) into a
  score; the score sets which verdicts are possible, and the model may only choose among them.
  Every reason must quote the mail or cite one of the facts; reasons it makes up are dropped and
  counted. The confidence now comes mostly from the facts. `Assist/spamCheck` returns the weighing
  (`facts`), `reasonDetails` and `droppedReasons`; webmail 0.22.0 shows them. Against a small local
  model (gemma-3-4b) on half the corpus, phishing called phishing rose from 54 % to 71 % and spam
  from 50 % to 70 %, with no wanted mail called spam (before: 2 phishing mails called
  legitimate); on real wanted mail of strangers, 1 of 40 was called spam instead of 3.
- **Phishing checks without the network.** Look-alike, homoglyph and punycode domains of about 50
  brands (and, in the AI spam check, of your contacts' domains), a display name showing another
  address or domain, a brand's name in the display name or subject of mail from elsewhere, link
  text naming a brand while the link leads elsewhere, a request for login data with links off the
  sender's site, and a Reply-To to another site. New rules in docs/spam-filter.md.
- **A spam corpus for CI.** 195 made-up German and English mails (wanted mail, spam, phishing, all
  with reserved domains) and a test that fails when more than 1 % of the wanted mail would go to
  Junk or less than 70 % of the phishing would.

### Changed

- **Fewer false positives.** On the corpus, phishing that goes to Junk by the rules alone rose
  from 26 % to 77 % while wanted mail stays out of Junk and is no longer greylisted (7 before).
  User names with dots in link texts are no longer taken for domains, which greylisted many
  social-network notifications. The Bayes filter adds at most +3.5 to mail DMARC vouches for
  that trips nothing else (it alone put authenticated receipts and newsletters into Junk), unless
  your own marks make it 99 % sure.

### Security

- **Company footer: no text can become a MIME boundary** (review SIG-1). A rewritten part whose
  text has a line starting with `--` is written as quoted-printable with every leading `-` of an
  encoded line (soft line breaks too) as `=2D` (R2-SIG-1), and a message that would not keep its
  MIME structure and the content of every other part goes out without the footer, so no part
  appears after the virus scan. With several `From` addresses, the first footer of their domains
  applies.
- **The size limit counts the footer** (SIG-4): a message that only fits without the company
  footer is refused at submission (`tooLarge`), also for undo send and send later.
- **Submission refuses a malformed header block** (SIG-6), as inbound mail already did: a `Bcc`
  below a line that is no header field went out to every recipient.
- **SignatureSettings/set writes each domain and identity once** (SIG-2): duplicate domain keys
  (`*`/` *`, `Example.ORG`/`example.org`) count once, the last wins; an account has at most 2000
  identities.
- **Moves keep mail filed in "Kalender" or "Contacts" folders** (review MOV-1): only messages that
  are nothing but a contact or calendar object, of a kind the move takes, become contacts or
  events; everything else, and every object whose import fails, is copied as mail.
- **Password links CSV without formulas** (MOV-2): cells starting with `=`, `+`, `-`, `@`, tab or
  CR get a leading `'`.
- **A refused move leaves nothing behind** (MOV-3): limits and busy mailboxes are checked before a
  domain, mailbox or alias is made, and what was made is taken back when the move fails.
- **One move per mailbox at a time** (MOV-4): an admin's move and the person's own move exclude
  each other; a trashed account's move entries stop and lose their old passwords; the move page
  reads only its own people and polls every 5 s instead of 3 s.
- docs/signatures.md: the footer is best effort, not a compliance guarantee, the Sent copy has no
  footer, and clients must sanitise signature HTML (SIG-3, SIG-5).
- **Imports cannot fill the memory** (review M-1): moves, personal moves and fetched mailboxes ask
  for `RFC822.SIZE` first and fetch small messages in portions of about 16 MiB and large ones
  alone; a fetch may take only a little more than the sizes given; all imports share a 512 MiB
  budget of fetched mail; message bodies are moved out of the answer instead of copied. A message
  larger than `smtp.max_message_size` is skipped and counted with the skipped ones. A move the
  server went down during at three starts in a row is paused as `interrupted` instead of crashing
  it again (migration 0075).
- **An understated size skips one message, not the whole import** (review MFIX-M1): a body larger
  than its `RFC822.SIZE` allows (Exchange only estimates it) is read past instead of failing the
  portion, fetched again on its own with room for `smtp.max_message_size`, and skipped (UID in the
  log) if it still does not fit, so fetched mailboxes and moves keep going past it.
- **One import holds no more than the room it counted** (review MFIX2-H1): a portion ends at the
  first message it read past, which comes again alone and the rest after it; a body larger than
  `smtp.max_message_size` is let go at once; answers for UIDs that were not asked for, or twice,
  are left out; only literals of at most 64 MiB are kept (larger ones are only read past); a
  request above the 512 MiB budget is an error instead of a smaller permit.
- **Submission removes `X-UwUMail-Label`** a sender wrote, as inbound delivery already did.
- docs/moving.md and docs/signatures.md list the known limitations the review left as they are.
- **Regional bank names only under their own endings (SPAM-1).** `sparkasse-…` and `volksbank-…`
  count as the bank's own domain only under `.de` and `.at`; `sparkasse-login.com` and the like are
  imitations again, and such a domain never vouches for a link that shows `sparkasse.de`.
- **Tracking links only for authenticated senders (SPAM-3).** A link whose text shows the sender's
  own site and leads elsewhere is a harmless tracking link only when DMARC vouches for the From
  domain; from a spoofable domain it counts as `PHISHING_LINK_TEXT` (+3) again, in the filter and
  in the AI spam check.
- **Phishing checks stay cheap on hostile headers (SPAM-4).** The display name (256 characters),
  subject and text are capped inside the checks, host names longer than DNS allows are skipped,
  brand names are split into words once, at most 2,000 contact domains are compared, and the AI
  spam check parses the mail and runs the checks off the async runtime.
- **Word statistics held back only for proven senders (SPAM-2).** The +3.5 limit for authenticated,
  otherwise spotless mail now holds only for a sender with a good history or while the server's
  Bayes is less than 99 % sure, and never for a sender whose mail mostly went to Junk; a throwaway
  domain with its own DMARC no longer slips into the inbox on clean content.
- **Waiting messages cannot be taken over by a guessed Message-ID (SPAM-5).** A retry only joins a
  waiting entry with the same Message-ID when envelope sender and From match too, an arriving
  message only removes waiting entries by Message-ID from the same envelope sender, and retries
  keep an entry at most twice the waiting time from its first attempt.
- **AI spam check reasons must really cite (SPAM-6).** A fact counts only when the reason's
  `evidence` is just that fact's number and the reason is about the fact's topic; a fact number in
  the reason text proves nothing, and reasons naming a phone number or address that is neither in
  the mail nor in the facts are dropped.
- **No verdicts from the sender (client review C-1, server side).** `X-Spam-Status`/`X-Spam-Score`
  a message brings are removed even when the filter did not look, and submitted mail loses
  `Authentication-Results` in this server's name and spam verdicts before local delivery. The AI
  spam check and the label facts read only the block this server wrote on top (its own `Received`
  up to the next one); for another account's mail only what stands above the first `Received`,
  without counting a good filter score, and "suspicious" is always allowed there.
- **Embeddings only with consent (LABELS22-M1).** Mail goes to the admin's embeddings provider only
  while AI labels are on on the server and for the person, the person may use the assistant, and
  their chosen labels model is one of the server's (not a personal or local one). Mail in Junk or
  Trash is never embedded and no similar mail.
- **Known senders by an index, exactly, and only when authenticated (LABELS22-M2, -L1).** Delivery no
  longer reads every vCard of the recipient's address books for every message: a new index of card
  addresses (migration 0072, filled once at start) is kept with every card write. A sender counts
  as known only by exactly a card's address (not a prefix of one) and only when authentication
  backs the From address.
- **An adopted label keeps your own description (LABELS22-L2).** A label of yours that becomes a
  base label because of its name keeps the description you had written as `previousDescription`
  (migration 0073, shown in `AssistLabel/get`); the model gets it as a hint next to the definition.
- **Correction examples without codes, and gone with AI labels (LABELS22-L3).** Examples kept from
  hand-labelings mask runs of four digits or more and web addresses, are only sent while AI labels
  are on, and are deleted when AI labels are switched off.
- **Neighbour search off the async runtime (LABELS22-L4).** Comparing a mail with the person's
  examples (words or vectors) runs on a blocking thread, the mail's words are made a set once, and
  `AssistLabel/apply` runs one call at a time per person.
- **Authenticated means aligned, in the AI paths too (R2-M1).** The AI spam check and the AI labels
  call a From authenticated only when DMARC passed, or — without a DMARC policy — a DKIM signature
  or SPF pass belongs to the From domain, a parent or a subdomain of it, as the SMTP checks decide
  it. A pass for the sender's other domain, or a DMARC failure, no longer makes a contact "known"
  or a lookalike link a tracking link. `Authentication-Results` is read with comments and quoted
  strings handled, so a quoted envelope sender cannot inject a result.
- **Regional bank prefixes hide nothing (R2-L1).** A `sparkasse-…`/`volksbank-…` domain under
  `.de`/`.at` counts as the bank's own only when the From is authenticated, and never vouches for a
  request for a login or data: `CREDENTIAL_REQUEST` fires even for a freshly registered domain with
  its own DMARC.
- **Verdicts only in mail delivered here (R2-L2).** Mail stored by IMAP APPEND or JMAP import can
  carry a forged copy of this server's header block; the AI spam check and the AI labels now read
  that block only in mail this server's SMTP delivery stored (migration 0074 `smtp_delivered`;
  copies keep the mark, mail stored before the update counts as delivered).
- **Reasons and examples, tightened (R2 info).** A number an AI spam reason names must stand within
  one number of the mail, and a reason calling the sender verified needs authentication behind it.
  Correction examples also mask codes of letters and digits (`AB7-K2X`), and a mail with a one-time
  code keeps no example.
- **An extreme date from the model can no longer stop the server (final review DATES-H1).** Event
  extraction ignores start and end dates outside 1970–2200 before doing any date arithmetic, so a
  model answer (or a personal provider) naming the year 262142 no longer overflows and aborts.
- **`Authentication-Results` read whole and one way (R3-L1, R3-L2, client C4-1).** The parser is
  shared by the strip of forged results and the assistant (`uwumail_smtp::auth_results_parts`,
  `authserv_id`), reads every part however many DKIM results come first, and never keeps a word or
  part a limit cut: a signer `victim.example.<own domain>` can no longer read as the victim's. A
  stored message cut for parsing inside its header block leaves the cut header out.
- **Warnings stay warnings, praise stays praise (R3-L3, R4-L1).** "Unverified", "not trustworthy",
  "isn’t trustworthy", "doesn't seem genuine", "kein verifizierter Absender" and other negated
  praise no longer count as calling the sender verified, so the AI spam check keeps such reasons. A
  negation counts only right before the praise in its own clause: "No red flags: verified sender",
  "no doubt trustworthy" or "nicht nur ein verifizierter Absender" are still praise and dropped when
  the From is not authenticated.
- **Trace headers read strictly everywhere (R4 I-2, I-4, I-6).** `Authentication-Results` words end
  only at ASCII whitespace, fetched mail reads the provider's results with the same parser, and
  `Assist/spamCheck` takes `Authentication-Results`, `Received` and `X-Spam-Status` values up to
  16,000 characters (apps leave out longer ones, never cut them).
- **Another server's results believed only when well formed (R5 L-1, client C6-2, C6-3).** For
  fetched mail and the AI spam check of another account, an `Authentication-Results` with an
  unclosed comment or quote or a stray `)` counts as no result: a provider that echoes a sender's
  parenthesis into a comment could otherwise let the sender add `dmarc=pass` or a `client-ip`. A
  method named twice keeps its worse result, a failed DKIM result that names no signer outweighs a
  pass, and a client address named twice counts as none. Only ASCII whitespace is trimmed from
  domains and at header folds, and a domain with a Unicode space in it is none. The AI spam check
  also reads "Phishing? No… verified sender" and "no less trustworthy" as praise.
- **No direction tricks on the spam card (webmail review WF-2).** Phishing details, the facts' details,
  the model's reasons and their quotes come without Unicode bidi controls.
- **An adopted label's earlier description can be forgotten (webmail review WF-1).**
  `AssistLabel/set` takes `previousDescription: null`; the model gets no hint from it from then on.
- **A forged colleague is no known sender (final client review).** The AI spam check counts the
  reader's history with an address in full only when authentication backs the From, not at all when
  DMARC failed or the results leave the From unaligned, and at half weight, at most 1.5 in all, when
  the mail carries no results. Gift-card and urgent-transfer cues stay on unless the sender is both
  known and authenticated, so CEO fraud from a forged address can come out as spam or phishing.
- **Amounts found in one pass (final client review X-1).** Thousands of rejected copies of an amount
  before the real one no longer make label facts take seconds; facts are made once per mail and off
  the async runtime.
- **Known limitations documented.** Three low-impact remainders are written up in `docs/spam-filter.md`, "Known
  limitations (security review)": sender-balanced comment echoes, client addresses written only in comments, and the
  non-atomic `ifInState` check on domain signatures.
- **No startup rewrite of every mail (R3 I-2).** Migration 0074 now adds `smtp_delivered` with a
  default instead of updating every row. Correction examples mask digits of any script.
- Low findings of the review that were left as they are are listed under "Known limitations
  (security review)" in `docs/spam-filter.md`, `docs/labels.md`, `docs/moving.md` and `docs/signatures.md`.

### Fixed

- **Appointments keep their times.** "Samstag 03.10.26, zwischen 10:00 und 12:00" becomes
  10:00–12:00 instead of an all-day event. The webmail's date finder knows "zwischen … und",
  "10.00–12.00", "halb drei", "nachmittags", "c.t.", parcel time windows and date ranges with
  "zwischen", and offers fewer false ones (login and pickup timestamps, billing periods, phone
  numbers, "Auftrag … vom"); titles and places no longer read "Betrag", "Datum" or "Dorf". "Check
  with AI" keeps a time range, is told to set all-day only when the mail gives no time, and its
  answer never replaces a found time with a whole day (or the other way round). The server turns
  an all-day answer with a time of day into a timed event and counts an all-day end as the last day.
- **Wartende Nachrichten: retries of one message are one entry.** A greylisted sender that comes
  back several times no longer fills the list with copies; the entry shows how often it tried and
  when it last did. Once the message arrives, every waiting copy disappears, and a retry of a
  message already delivered or discarded by hand no longer comes back onto the list.
- **Push no longer reports a change with an older state.** A change notification handled late
  read changes written meanwhile and sent them with the older state (JMAP push and web push); it now
  reads only up to its own state.

## 0.21.2

**Webmail 0.21.2** (bundled): its own font, **UwU Sans** (based on Atkinson Hyperlegible Next, with
Nyu as a character: ":3" becomes Nyu and "<3" a heart, never in times like 10:30 and never while
typing), and a font picker under Settings → Appearance (UwU Sans, Rubik, DM Sans or the system
font, kept on the device).

### Fixed

- **HTML mails without a font of their own no longer show up in Times.** They get the chosen font;
  under Settings → Reading → Sender fonts, serif fonts like Times or Georgia are replaced by it
  too (can be turned off), and a missing Calibri or Aptos falls back to it.

## 0.21.1

**Webmail 0.21.1** (bundled): PDF attachments are previewed again (they were always refused as
"not a PDF"); the spam check says how sure it is in words instead of a percentage and notes when
the server lowered the model's verdict.

### Fixed

- **The spam check no longer calls ordinary invoices spam.** The model gives its reasons before
  its verdict, may only name what is really in the mail or the server's findings, and tells apart
  what a mail says already happened ("amount received") from what it asks of you. The findings
  explain the spam filter's points and rules. When the server's facts clearly speak for a mail
  (known sender, DMARC passed, 0 points or less, not in Junk), "spam" or "phishing" becomes
  "suspicious" at most half sure, and `modelVerdict` says what the model said.
- **Summaries no longer turn "paid" into "to pay".** They keep what already happened apart from
  what is asked of you, say so when nothing is, and speak to you informally ("du").

## 0.21.0

**Labels** ([docs/labels.md](docs/labels.md), [docs/jmap-assist.md](docs/jmap-assist.md#labels)):

- **Labels work without AI.** Creating, editing and filtering labels needs no AI provider any more,
  and new mail gets labels by itself without one, during delivery and before the person's Sieve
  rules: by a label's own **conditions** (sender, subject, text, attachment; up to 10, all or any),
  by built-in **detectors** for invoices, appointments, newsletters and shipping notices (German and
  English, made to rather miss one than label wrongly), by **senders** the person gave the label by
  hand twice, and by each label's **classifier**, which learns from the person's own labeling and
  acts once it has 15 examples and is at least 99 % sure. On by default; *Labels without AI* in
  the assistant's settings switches it off. The method is documented step by step, so the UwUMail
  app labels the mail of its other accounts the same way.
- **Labels learn from you.** Putting a label on or taking it off by hand (webmail, any JMAP app, or
  an IMAP app's keywords) teaches senders and the classifier; taking one off forgets the sender.
  What the server or the AI does teaches nothing. *Undo* in the label log counts as taking it off.
- **The log says why.** Every label put on by itself is logged with where it came from (`rule`,
  `detector`, `sender`, `classifier` or `ai`) and a reason code with details, so apps can explain it
  in their own words.
- **The AI only judges what is left.** It gets only the labels not on the mail yet and never takes
  one off.
- **"Label again"** (`AssistLabel/suggest`): the model judges every label for one mail, a reason
  first, and proposes up to two new labels when none fits. It changes nothing by itself; the token
  estimate on the button knows it too.
- **Counts and push.** Labels carry their number of mails and unread mails (mail only in Junk or
  the Trash does not count) and how many examples the classifier has; they change with the mail and
  are pushed like folders.
- **Sieve rules** can set a label (`addflag "<keyword>"`) and test for one: labels put on before the
  script show up as `X-UwUMail-Label` headers only the script sees; such headers a sender wrote are
  removed ([docs/sieve.md](docs/sieve.md#labels)).
- Migration `0065_labels.sql`.

**AI for mail from other accounts** ([docs/jmap-assist.md](docs/jmap-assist.md#foreign-mail)): a new
policy switch, off by default, lets people use the assistant in the UwUMail app for the mail of
their other accounts (Exchange, Gmail, IMAP): summaries, spam check, dates, replies and labels. The
app sends that mail's text along; the server keeps nothing of it but the usage, which counts against
the same daily limits. Each server provider has an option *Mail from other accounts* (on for
existing providers; the switch decides).

- **Auto-labels no longer put labels on mail they do not fit.** The model had to name a label
  before saying why, so small models listed every label and then explained that it did not fit
  ("not financial transactions"), and the label was set anyway. Now it judges every label with a
  reason first and then `fits` true or false; only labels that fit are set.
  Providers that hold the model to the answer's shape (OpenAI, llama.cpp, Ollama …) now also get
  the keys in that order (they had them sorted, `fits` first) and one verdict per label, so a small
  model no longer stops after the first label or proposes new labels before judging the old ones.

**Webmail 0.21.0** (bundled): sidebar, list and reader can be resized by dragging (per device,
double-click resets) and the reader fills its pane; labels get their own sidebar section with unread
counts, filter chips, grouping, `label:` search, a picker on `L`, drag and drop and their own
settings section; "Label again" in the AI menu; rules can set and test labels. Uploads (attachments,
rules, profile pictures) work again with every account id.

**Security**: a review of the whole server before this release found three high, eight medium and
about twenty low issues, all fixed. None reaches another account's mail.

- One incoming mail with a very long subject could keep a worker busy for minutes while labels
  without a model were decided; a winmail.dat with crafted HTML or deeply nested messages could do
  the same, or take a lot of memory. Both are linear and bounded now, and run off the server's
  async workers.
- `Email/get` and `Email/parse` do each thing once per email (repeated properties and ids no longer
  multiply the work) and share a 50 MB budget for body values; `Email/import` takes at most 500
  emails; at most 32 push connections per account, 100 streams per HTTP/2 connection; at most 100
  keywords per email. Push and Web Push leave calendars and contacts out for apps without the
  `dav` scope.
- IMAP and ManageSieve limit connections per client address (50 and 20) and take only small
  literals before login.
- Labels: learned senders count only when SPF, DKIM or DMARC vouch for the From address (never with
  the sender checks switched off); nothing is
  learned while labels without a model are off, or from someone a folder is shared with (a shared
  mailbox's members excepted); the learning queue is bounded per account; label counts read only
  the account's own mail; `X-UwUMail-Label` headers a sender wrote are removed from the stored mail
  too; a label named like a junk or system mark gets the keyword `label-<name>`. Migration
  `0066_label_limits.sql`.
- A person's own AI providers and keys go when their account becomes a shared mailbox or service.
- No delivery to MX hosts on private addresses (`delivery.allow_private_mx` for LAN-only setups);
  MTA-STS policies only from public addresses; only Microsoft's own servers raise Microsoft block
  issues; token counts a provider reports are capped.
- Portal: a stored LDAP, OIDC, relay or Loki secret is not sent to a changed address without being
  entered again; VPN files with the private key need the password; signing out clears the
  browser's site data; downloads never come back as script or HTML.
- Container: no file capability any more, `no-new-privileges` on; release files and the image carry
  build provenance, which `install.sh` and `update.sh` check when `gh` is logged in. A kept
  (hand-edited) `compose.yaml` should swap `cap_add: NET_BIND_SERVICE` for the new `sysctls` and
  `security_opt` lines ([docs/deployment.md](docs/deployment.md)).

## 0.20.0

**Mail from Outlook and Exchange** ([docs/winmail-dat.md](docs/winmail-dat.md)):

- **winmail.dat (TNEF) is decoded.** Attachments, including long Unicode names and attached messages,
  show up as normal JMAP attachments; the body (compressed RTF, including HTML wrapped in it) is
  shown when the mail has no better one. Meeting requests, answers and cancellations inside
  winmail.dat reach the calendar like iMIP invitations and appear as an `invite.ics` attachment.
  Search, previews, `hasAttachment`, the spam check and the AI assistant see what is inside (search,
  preview and `hasAttachment` for mail delivered from now on). Stored mail stays byte for byte as it
  came (DKIM keeps verifying), IMAP is unchanged; decoding happens when the mail is read. The
  decoder is its own crate, `uwumail-tnef`, shared with the UwUMail client.
- **Microsoft Safe Links** are unwrapped in previews, the search index and the links the assistant
  gets; the webmail shows and opens the real address.

**Delivering to Microsoft** ([docs/microsoft.md](docs/microsoft.md)):

- Refusals and throttling by Outlook.com, Hotmail and Microsoft 365 (`S3150`/`S3140`, banned
  senders, `5.7.606`–`5.7.7xx` such as `5.7.708`, `4.7.650`/`4.7.500`, `5.7.515`, `5.7.509`) are
  recognised during delivery and kept as issues per sending address or domain, with first and last
  seen and a count. They show in the server overview and a banner with the code, the address, what
  it means and a link to Microsoft's delisting form; admins get an alert mail, at most once a day
  while a block lasts. Issues close by themselves a day after mail to Microsoft goes through again,
  or by hand. Migration `0061_microsoft_issues.sql`.
- The sender's bounce explains in plain words that Microsoft is blocking or throttling the server and
  that the admins know. **Changed:** bounces to your own users now come in the user's language
  instead of the server's.
- New *Server → Microsoft* page: a checklist of Microsoft's 2025 sender rules (SPF, DKIM, DMARC and
  alignment, reverse DNS, TLS, one-click unsubscribe) and step-by-step guides for SNDS, JMRP and
  delisting.

**BIMI per domain** ([docs/bimi.md](docs/bimi.md)): upload the logo as SVG, the server cleans it
into SVG Tiny PS and hosts it (with an optional VMC/CMC) at `https://<host>/bimi/<domain>.svg`,
suggests the `default._bimi` record, checks it with the DNS check, puts it in through the
Cloudflare button and says whether DMARC is strict enough. BIMI logos show in Gmail, Apple Mail,
Yahoo and others, not in Outlook; Gmail and Apple need a mark certificate. Migration `0062_bimi.sql`.

**AI costs count everything a request can cost** ([docs/jmap-assist.md](docs/jmap-assist.md#assistestimate), [docs/llm.md](docs/llm.md)):

- Price lists are read in full from LiteLLM and OpenRouter: thinking (reasoning) tokens, cached
  prompt tokens, fees per request, pictures, web searches and higher prices for large prompts. A
  price per request can also be set by hand (`pricePerRequest`).
- `Assist/estimate` lists each model call (`calls`, including the retry without answer schema,
  weighted by how often it happens), adds the API's framing, the typical thinking of reasoning
  models (`reasoningTokens`), the text read from pictures (`imageCount`, `imageTokens`), a worst
  case (`cost.max`) and the split of the cost (`cost.parts`). It learns from the last 50 real
  requests per provider, model and feature (`calibrated`).
- The real cost uses what the provider reported: cached tokens, thinking, request fees, OpenRouter's
  own `usage.cost`. Usage keeps `reasoningTokens`, `cachedTokens` and `calls`; thinking tokens count
  toward the daily token limit. The portal shows the whole price sheet and a thinking column in the
  statistics. Migrations `0063_assist_cost_details.sql`, `0064_assist_calibration.sql`.

**Webmail 0.20.0** (bundled): Safe Links show and open their real address, Teams meeting links get
a join bar, and the AI estimate tooltip shows the worst case ("≈ 1.250 Tokens · ≈ 0,02 € (max.
0,05 €)"), a short breakdown and whether it is calibrated.

## 0.19.0

**What an AI request costs, before you click** ([docs/jmap-assist.md](docs/jmap-assist.md#assistestimate), [docs/llm.md](docs/llm.md)):

- New JMAP method `Assist/estimate` (`{ accountId, method, arguments }`) answers what
  `Assist/compose`, `Assist/summarize`, `Assist/spamCheck` or `Assist/extractEvents` would take:
  `inputTokens`, `outputTokens`, `totalTokens`, provider and model, and `tokensLeftToday` /
  `requestsLeftToday`. The server builds the exact prompt the real call would send, but never asks
  the provider and never counts against the daily limits. Tokens are counted at about four
  characters each (one per Chinese, Japanese or Korean character), now including the answer's JSON
  schema; output is a typical answer size per method. Pictures are only looked up in the OCR
  cache, never read for an estimate. At most four estimates run at once per person.
- Webmail: hovering (or long-pressing) any AI action shows "≈ 1.200 Tokens · ≈ 0,02 € · 48.000
  heute übrig".
- **Costs**: prices come from the LiteLLM price list, OpenRouter's model list (once an OpenRouter
  provider exists) and the ECB's daily exchange rates, fetched once a day through the egress; the
  last good copy is kept when a fetch fails. Admins and people with their own keys can set a
  model's price by hand (`inputPricePerMillion`, `outputPricePerMillion`, USD); Ollama is free.
  `Assist/estimate` and `Assist/usage` take `currency` and answer `cost: { amount, currency, usd }`.
  Currency follows the language (Japanese yen, Chinese yuan, euros otherwise; English readers may
  pick US dollars, synced as `assist.currency`).
- People always see the costs of their own providers; for server-wide providers the admin decides
  per provider (*Kosten anzeigen*, `showCostToUsers`, off by default). The portal shows prices on
  the provider lists, cost columns in the usage statistics and when prices were last fetched.
  Every request stores its cost in USD at the time; usage from before 0.19.0 has none. Migration
  `0059_assist_costs.sql`.

**Find appointments on a click**: `Assist/extractEvents` works whatever `assist.refineEvents` says;
the webmail's new *Termin suchen* uses it.

**Webmail 0.19.0** (bundled): token and cost estimates on AI buttons, *Termin suchen*, and Nyu
reacting to what you do — waving sent mail goodbye, closing the box on archive, a party hat on a
contact's birthday, hearts for mail from contacts, a nightcap late at night, thinking while the AI
works — with *Darstellung → Nyu-Animationen* (An / Reduziert / Aus).

**Fixes**

- The synced setting `mail.detectEvents` (date detection on or off) was rejected since 0.18.0, so
  the choice never followed the account. The server now accepts it, and `nyu.animations` and
  `assist.currency` too.
- Revoking an app password also ended the push subscriptions and open IMAP/SMTP connections that
  apps had made with the account password, once they were older than that second (it moved the
  same stamp a new password moves). A new password, second factor or the app-password rule still
  ends them; an app password going away no longer does. Migration `0060_password_changed.sql`.
  This was also why a web push test failed now and then in CI.

## 0.18.0

**Fetched mailboxes at Microsoft and Google sign in there** ([docs/fetch.md](docs/fetch.md#microsoft-and-google)):

- Microsoft has switched passwords off for IMAP and SMTP at Outlook.com, Hotmail and most Microsoft
  365 tenants (`NO Basic authentication is disabled.`). Fetched mailboxes there now sign in with
  OAuth 2 and log in with SASL XOAUTH2, for fetching and for answering from the address.
- *Mein Konto → Abrufkonten* recognises Microsoft and Google addresses (their own domains, and
  Microsoft 365 and Google Workspace by the domain's mail servers) and offers *Mit Microsoft
  anmelden* / *Mit Google anmelden* first, a password as the fallback. The sign-in is proven with a
  real login before it is saved.
- **Microsoft** works out of the box: the device code flow with the client ID UwUMail ships with —
  a big code, a copy button and the link to microsoft.com/devicelogin; the server asks Microsoft at
  its interval. Admins can set their own Entra app under *Einstellungen → Anmeldung*
  (`fetch.oauth.microsoft_client_id`).
- **Google** uses the authorization code flow with PKCE and the admin's own *Web application*
  client (`fetch.oauth.google_client_id`, `fetch.oauth.google_client_secret`), with the way back
  (`/api/account/fetch/oauth/callback`) tied to the browser that set off.
- Refresh and access tokens are sealed like provider passwords, renewed before they run out, a
  rotated refresh token is kept, and a provider that is down is asked again with a growing wait. A
  grant the provider ended stops the mailbox, shows *Anmeldung abgelaufen – erneut anmelden* and
  sends its owner a notice once. All requests to the providers go through the egress, with the
  proxy and its fallback when fetching takes it.
- Microsoft's "Basic authentication is disabled" is its own error, not a wrong password: runs stop
  asking, the owner is told once, and the row offers *Auf Microsoft-Anmeldung umstellen*. Mailboxes
  that still log in with a password at Microsoft or Google can switch under *Bearbeiten*.
- New endpoints under `/api/account/fetch`: `provider`, `oauth/start`, `oauth/flows/{flow}`,
  `oauth/callback`; creating and editing a fetched mailbox take `oauthFlow`. Migration
  `0056_fetch_oauth.sql`.

**Remote pictures without the wait** ([docs/jmap-remote.md](docs/jmap-remote.md)):

- Webmail: a mail's text shows at once when its pictures may load. Every picture waits in its place
  with a shimmer, sized by the server before it arrives, so nothing jumps; a thin bar counts them in
  ("Bilder werden geladen 12/30"). Pictures that can't be had end as a quiet box of their size,
  tracking pixels as nothing. Before, one dead tracking host kept the mail hidden for up to 20 s in
  the automatic dark mode.
- Pictures in messages are fetched once for the whole server and kept on disk for up to 7 days,
  shared by everyone who reads the same message (`cache/images`, left out of backups). New admin
  setting `egress.image_cache_mb` (default 1024, *VPN & proxy* in the portal; 0 turns it off); the
  least recently used pictures go first. Readers asking for a picture already on its way wait for the
  same request.
- A dead host costs a picture 4–6 seconds instead of 20 (4 s to connect, 6 s to the answer, 5 s
  without a byte, 20 s in all), and each person has their own share (8 at a time, 64 for everyone)
  instead of one queue of 32 for all requests of the server. Pictures speak HTTP/2 to their hosts
  and keep the connection, so one tunnel through the proxy serves a whole newsletter.
- New `imageSizesUrl` (`POST /jmap/image/{accountId}/sizes`): the sizes of a message's pictures,
  streamed as NDJSON as soon as their first bytes show them, so the reader holds each picture's
  place before it arrives. Pictures are answered with `X-Image-Width`/`X-Image-Height`.
- Picture types are checked against their bytes; an SVG passes only as an SVG.
- **Egress proxy circuit breaker:** a proxy whose name does not resolve, that is not there, turns the
  login down or refuses tunnels to many hosts in a row rests for 30 s. Requests meanwhile go straight
  or stay away as `egress.fallback` says, without waiting for it, and the log says so once instead of
  once per picture.

**Text in pictures** ([docs/jmap-image-text.md](docs/jmap-image-text.md)): new JMAP extension
`urn:uwumail:jmap:imagetext` with `Email/imageText`, which reads the text in a message's embedded
pictures, picture attachments and (only when asked, through the cache and egress) remote pictures
with Tesseract (`deu+eng`), at most 20 per message, two at once on the server, 20 s each, results
kept by the picture's hash. New `[ocr]` section (`enabled`, `command`, `languages`). The Docker image
now carries Tesseract with German and English (about 40 MB more); without it the capability says
`unavailable`.

**Birthdays** ([docs/birthdays.md](docs/birthdays.md)):

- A **birthdays calendar** per account ("Geburtstage"/"Birthdays" in the person's language), made
  from the birthdays and anniversaries of their own address books, year-less dates and Apple's
  labelled dates included. It is read-only over CalDAV and JMAP, follows every card change in the
  same transaction (ETags, CTags, sync tokens and JMAP states move with it), can be hidden and
  coloured, and never counts as busy. Existing contacts get theirs when the server starts.
- CalDAV sees one yearly all-day event per date titled "Max Muster (*1996)"; JMAP names each year's
  instance with the age ("Max Muster (30)", "Hochzeitstag von Max Muster (5 Jahre)") and adds
  `uwuBirthday` (contact, kind, year). 29 February falls on 28 February in other years.
- **Reminders per contact** (off by default): `uwuReminders` on `ContactCard`, stored as
  `X-UWUMAIL-REMINDER` lines that phones keep, fired as alarms by phones and by the server's alert
  worker.
- **Moving birthdays out of other calendars:** the JMAP extension `urn:uwumail:jmap:birthdays`
  finds yearly birthday events (German and English titles, 🎂, Google/KDE markers), matches them to
  contacts by name (umlauts either way) and moves them, deleting the event only together with the
  card write (`Birthdays/scan`, `Birthdays/import`).
- The alert worker no longer expands never-ending series that have no alert at all.

**AI assistant** ([docs/llm.md](docs/llm.md), [docs/jmap-assist.md](docs/jmap-assist.md)):

- Providers set up by the admin under *Server → Settings → AI assistant*: OpenAI, Anthropic Claude
  (API keys only; Claude subscriptions cannot be used by other programs), Google Gemini, Mistral,
  OpenRouter, Ollama and any OpenAI-compatible server, each for everyone, some domains or some
  people, for some or all features, with daily limits per person in requests and tokens. Models are
  listed from the provider, with cheap defaults.
- People may bring their own providers when the admin allows it (off by default), in the local
  network only when allowed too. **Experimental:** signing in with a ChatGPT subscription the way
  the Codex CLI does, marked as such and not an API OpenAI offers.
- Features, all asked from the server: writing and rewriting in the composer (presets, own
  instructions, reply context, streamed preview), summaries of a mail or a conversation, "Auf Spam
  prüfen" with the server's own signals next to the model's verdict, `Assist/extractEvents` for dates
  with participants matched to the mail and the address book (`assist.refineEvents`, off by
  default), and opt-in **auto-labels**: the person's own labels as keywords, put on in a background
  queue after the spam filter, never on Junk, each with its reason and one-click undo.
- Mail is treated as data: no tools, answers of a fixed shape checked by the server, quoted history
  left out, sizes capped, nothing done without a click except the person's own labels.
- Keys and tokens sealed at rest and never shown again; every request from the server with timeouts
  and size limits; people's providers can't reach the server itself or, unless allowed, the local
  network; `egress.assist` sends the requests through the VPN. Usage per person and day for the
  admin and the person.
- New JMAP extension `urn:uwumail:jmap:assist` (`AssistProvider`, `AssistSettings`, `Assist/*`,
  `AssistLabel`) with streaming as server-sent events at `/jmap/assist/stream`. Migration
  `0058_assist.sql`.

**Security** ([docs/security-audit-0.18.0.md](docs/security-audit-0.18.0.md)): a review of everything
new found one high and eight medium issues, all fixed before release, nothing that reaches another
account's mail and no panic on text from outside.

- A full birthdays calendar no longer breaks calendar listings (and holds the database writer) after
  a language change; `Birthdays/scan` reads bounded entries one at a time; `uwuBirthday` only in the
  birthdays calendar.
- A fetched mailbox signed in at Microsoft or Google keeps its provider's servers, so its access
  token goes nowhere else; sign-in starts are limited per person.
- Dead hosts someone asks for no longer make the egress proxy rest for everyone.
- AI requests are counted before they are made (streams that are left and requests side by side
  included), and before any mail or picture is read for them; the providers' event streams are read
  in linear time; one person's label queue or slow provider holds up nobody else.
- Smaller fixes: OCR within its deadline and memory, unique cache temp files, NAT64/6to4 addresses
  as private as the IPv4 address in them, one ChatGPT renewal at a time, no key hint of the admin's
  key for people, headers escaped in prompts.

**Fixed**, found in a test of the update on a real stack:

- Birthdays written as `--10-15` (by Google, and by the birthday import into vCard 3.0 cards) or as
  `1996-10-03` in a vCard 4.0 card came over JMAP without their day, so the webmail showed them
  wrong, and saving such a contact there took it out of the birthdays calendar.
- An AI provider the admin sets up at a local name with a dot (`http://ollama.lan:11434`) was
  refused for its plain `http://`; the connection already takes that only into the local network.

**Webmail 0.18.0** (its version now follows the server's): appointments found in mail text,
HTML and pictures (bar above the mail, underlined dates, prefilled event editor; the AI only on a
click or when *refine with AI* is on), pictures that hold their final size with a progress bar,
the birthdays calendar with ages, anniversaries, reminders and moving birthday events into
contacts, and the AI assistant in the composer, the reader and the settings. Its security review:
W-39 to W-47 in the webmail's docs/security-audit-0.18.0.md.

## 0.17.1

**Masked addresses for UwULock Server, without the mailbox**
([docs/jmap-masked-email.md](docs/jmap-masked-email.md#apps-allowed-masked-addresses-only-the-maskedemail-scope)).
UwULock Server makes masked addresses for its people, also for the official Bitwarden apps, and
should not be able to read their mail for that. The new OAuth scope `maskedemail` allows exactly
this and nothing else:

- Its token opens the JMAP session with only the MaskedEmail capability, `Core/echo`,
  `MaskedEmail/get`, `/set` and `/changes`, and push for `MaskedEmail` changes over the event stream
  and the WebSocket. Every other method answers `forbidden`; IMAP, SMTP, ManageSieve,
  CalDAV/CardDAV, uploads, downloads and the picture proxy refuse the token, and shared accounts
  stay out of sight. The masked address policy of the domain and the person holds as for anyone.
- The consent page says plainly that such an app cannot read or send mail; *My account → Security*
  lists it with a "Masked" pill and signs it out, as any app.
- Masked addresses made by an app signed in with OAuth say so: `createdBy` is `OAuth:<app name>`
  (before: `JMAP`), and *My account → Masked addresses* shows who made each one.

## 0.17.0

**Profile pictures** ([docs/profile-pictures.md](docs/profile-pictures.md)):

- Everyone can set a picture of themselves under *My account* (and in the webmail's settings);
  admins set them for services, shared mailboxes and groups, and one logo per domain stands in for
  every address of the domain without a picture of its own. Pictures are cut square, scaled to at
  most 512 × 512 and stored anew without the file's metadata.
- Who sees it is chosen per person: nobody, people on this server (the default) or everyone. An admin
  can forbid "everyone" for the whole server or per domain.
- "Everyone" means other mail servers and apps: the server is a **Libravatar** provider at
  `/avatar/<hash>` (the DNS check recommends the `_avatars-sec._tcp` record), and a person can have
  a small copy sent along in every mail's **`Face:` header** (off by default). Masked addresses never
  get or reveal a picture.
- **Sender pictures per address:** `pictureUrl` answers with the reader's own contact photo first,
  then the person's picture (someone on this server, a `Face` from mail a DKIM signature of the From
  domain covers, or Libravatar where the domain publishes it — never Gravatar), then the domain logo
  and company logos as before. New JMAP extension `urn:uwumail:jmap:profile`
  (`ProfilePicture/get` and `/set`); `pictureUrl` takes `source=logo` and `local=1`.
- Contact photos that are only a link are fetched by the server through the egress, never by the
  browser.

**One-click unsubscribe** ([docs/jmap-unsubscribe.md](docs/jmap-unsubscribe.md)): `Email/unsubscribe`
sends a newsletter's RFC 8058 one-click POST from the server, only when a valid DKIM signature covers
`List-Unsubscribe` and `List-Unsubscribe-Post`, only to public https addresses, through `[egress]`
like remote pictures, without cookies, referrer or redirects; at most once per message every five
minutes and 30 an hour per login.

**JMAP Calendars complete** ([docs/jmap-calendars.md](docs/jmap-calendars.md)):
`Principal/getAvailability`, `CalendarEventNotification`, `CalendarEvent/copy` and `/parse`,
`queryChanges` for queries that expand recurrences, drafts, custom time zones, invitations to single
instances, default alerts (also as CalDAV default alarms), alerts rung by the server (a
`CalendarAlert` push or a reminder mail), and per-person properties of shared calendars and events:
name, colour, order, visibility, availability and alerts stay each person's own and never touch the
owner's data.

**Webmail 0.12.0:** pictures in the contact editor (choose, drop, paste, camera, company logo, crop
to a circle), sender pictures per address everywhere a person appears, *Settings → Profile picture*,
one-click unsubscribe through the server.

**Portal:** *Updates* is its own entry in the server menu instead of a tab of the overview.

**Security** ([docs/security-audit-0.16.0.md](docs/security-audit-0.16.0.md),
[docs/security-audit-0.17.0.md](docs/security-audit-0.17.0.md)): every open Low finding of the 0.16.0
audit is fixed, and a review of everything new found and fixed one critical and three high issues
before release.

- OAuth: self-registered apps nobody allowed are forgotten after a day and can no longer fill the app
  table; errors only go back automatically to apps allowed before or on the device (no open
  redirect); allowing a new OAuth app or forwarding to another server asks for the password again.
- Mail forging one of our own domains that DMARC did not stop is no longer forwarded to other
  servers; unproven own-domain senders get SRS. Outgoing mail carries no lone CR or LF (SMTP
  smuggling). The two-`From` and header checks run on every incoming message, fetched mail included.
- Shared folders no longer show the owner's activity elsewhere in JMAP states, change lists, push or
  IMAP `HIGHESTMODSEQ` (now per folder); a narrowed share applies from the next IMAP command.
- Push subscriptions only reach https on port 443. Free/busy answers only for a person's own
  addresses (never masked ones) and only to people of the same domains or who share a calendar.
  Control characters from other accounts can no longer break CalDAV/CardDAV sync.
- Single-mailbox restore reads a snapshot within strict limits; changing the SFTP backup host or
  user asks for the password again.
- Gateway: one IPv6 /48 holds at most 100 connections (`max_connections_per_ipv6_site`); unpaired
  tunnel peers get one stream, 256 KB and a few handshakes. The root helpers print no terminal escape
  sequences, and the OpenVPN file filter is an allowlist.
- New code: a time zone rule or contact photo value with multi-byte characters, or an out-of-range
  day, could stop the server (fixed before release); invitations from elsewhere no longer bring the
  organizer's alarms along, and reminder mails are limited; our DKIM signatures cover `Face`;
  private events show only their times to people they are shared with, also over CalDAV, and those
  people can't change or delete them.
- Webmail 0.12.0: invitations, cancellations and answers in a mail only count from the organizer or
  an invited participant (WEBMAIL-2); links in events always go through the link check (WEBMAIL-3).
- The health overview names domains that nobody can make masked addresses on since the 0.16.0
  upgrade (MD-1).

**Upgrading:** migrations 0049–0055 run on the first start (calendar per-person data, drafts,
notifications, event versions, alerts, per-folder change counters, profile pictures) and index
existing contact photos once. Worth knowing:

- People a calendar is shared with keep their own name and colour for it now; renaming it for
  everyone is the owner's.
- Invitations from elsewhere lose the organizer's alarms; set your own or use default alerts.
- JMAP apps of people with shared folders reload those accounts once
  (`cannotCalculateChanges`).
- Push subscriptions to other ports than 443 stop receiving pushes.
- To let other servers find public pictures, add the `_avatars-sec._tcp` SRV record the DNS check
  suggests.

## 0.16.0

**Domains only for masked addresses** ([docs/jmap-masked-email.md](docs/jmap-masked-email.md#switching-it-on)):

- A domain can be **masked-only**: chosen when adding it (*Add domain → Only masked addresses*,
  `uwumail-server domain add --masked`), or by turning a domain into one that carries nothing but
  masked addresses (`domain kind <domain> masked`). It has no people, aliases, groups, forwarding
  addresses or catch-all; DKIM, DNS records, MTA-STS and reports work as for any domain, and
  postmaster@ and abuse@ still reach the admins. Turning it back into a mail domain is always
  possible.
- Per domain, the admin decides where its people may make masked addresses: **off**, on **their
  own domain**, on **masked-only domains** (which ones is chosen per domain) or **both**, and which
  domain a new one gets when the app does not say (password managers). Each part can be set
  differently for a single person on their page.
- *My account → Masked addresses* offers exactly the allowed domains. Over JMAP, the MaskedEmail
  capability of the account lists them with the default, and `MaskedEmail/set` takes an optional
  `domain` (a UwUMail addition; Fastmail's apps are unaffected).
- The webmail (0.11.0) has a page for masked addresses under *Settings → Masked addresses*: make,
  copy, switch off, delete and restore them, with the domain choice.
- A message to two masked addresses of the same person turns both on and notes it on both; before,
  the second stayed pending and was deleted a day later.

**Upgrading:** a domain that was open for masked addresses becomes "own domain" for **its own**
people. People of other domains can no longer make new ones there; the ones they made keep working.
A domain that only carried masked addresses (nobody's login is on it) therefore offers them to nobody
after the upgrade: make it masked-only (*its page → Make it masked-only*) and choose it under the
mail domains' masked address settings. `PUT /api/admin/domains/{domain}/masked-addresses` is replaced
by `…/masked-policy` and `…/kind`.

**Security** ([docs/security-audit-0.16.0.md](docs/security-audit-0.16.0.md)): a full audit of
server and webmail, and every finding from Medium up fixed, 42 in all. Most were ways for one input
to take the whole server down or make it use far too much memory or CPU:

- A deeply nested message sent to port 25 crashed the server, and again at every retry (critical).
  Every message now passes a cheap check of its shape before it is parsed: at most 64 levels, 5,000
  parts and 20,000 header fields ([configuration.md](docs/configuration.md#limits-on-the-shape-of-a-message)).
- Crashes from broken dates (IMAP APPEND before login, invitations, CalDAV), from a user-chosen IMAP
  server's `LIST` answer, and from deep `bodyStructure`; memory bombs in `Email/set`, JMAP result
  references, IMAP FETCH and SEARCH; quadratic loops in the spam filter and when reading a website
  for a sender picture.
- **Logins:** one limiter for every protocol (portal, IMAP, ManageSieve, SMTP, JMAP, DAV), counted
  before the password is checked, and a server-wide cap on password checks running at once, which
  answers "try again later" when it is full. Ten failures over IMAP now also hold that network off
  the portal ([deployment.md](docs/deployment.md)).
- **Ids are never handed out twice:** a purged account's id went to the next new account, and an
  IMAP or WebSocket connection still open from the old one then acted on the new one. IMAP,
  ManageSieve, the JMAP WebSocket and event stream now end with their login (password change,
  revoked app password or OAuth app, disabled account).
- App passwords and OAuth tokens limited to `mail` no longer reach calendars and contacts over JMAP;
  that takes `dav`. Tokens from `/jmap/token` made before 0.16.0 are `mail`-only and see calendars
  again once the app asks for a new one.
- Scheduled mail is cancelled when the login that scheduled it ends or the account is disabled.
- Turning a person into a service or shared mailbox also removes their forwarding, fetched
  mailboxes and moves, and switches off their active Sieve script, calendar subscriptions and
  masked addresses.
- JMAP keywords must be IMAP atoms, so nobody can put fake IMAP answers into another person's mail
  app; bad ones already stored are removed.
- **Limits:** JMAP uploads count against the quota (1 GiB a day at most), mail methods have
  per-request bounds ([jmap-clients.md](docs/jmap-clients.md#limits)); one calendar change mails
  at most `max_recipients` outside people; SMTP allows 20 connections per client address
  (`smtp.max_connections_per_client`; raise it if a proxy hides client addresses) with deadlines;
  IMAP closes connections that do not log in within three minutes; word lists, calendar moves,
  free-busy, S3 listings and the IMAP client of fetch and moving are bounded.
- Fetch and moving connect only to the public address they checked; DANE can no longer be switched
  off with a forged MX answer; a TLS-RPT record can name at most five report addresses.
- Folder backups never follow symlinks on the target; the gateway no longer counts failed
  handshakes against the paired server; its installer and `scripts/deploy-gateway.sh` were
  hardened.
- Webmail 0.11.0: attachment names, links and `List-Unsubscribe` addresses are checked in linear
  time; before, a crafted mail could freeze the tab.

## 0.15.0

**Turning accounts into shared mailboxes** ([docs/groups.md](docs/groups.md#turning-an-account-into-one)):

- An existing person or service becomes a shared mailbox with *Turn into a shared mailbox* on its
  page, members chosen right there; mail, folders, addresses and storage limit stay. A person's
  password lives on as an app password, so their mail apps keep working.
  `uwumail-server account shared <address> on --member … --sender …` does the same.
- *Make it a plain service* turns a shared mailbox back into a service: the members lose it, mail,
  addresses and app passwords stay.
- A shared mailbox is a service with members now: it has **app passwords** and protocol switches, so
  a scanner, a shop or a mail app can log in as it over SMTP, IMAP, JMAP and DAV, while nobody
  signs in to the portal or the webmail as it. IMAP or JMAP has to stay on.
- A shared mailbox may be a member of a group.

**Services stay out of the portal, harder** ([docs/configuration.md](docs/configuration.md#accounts-people-and-services)):

- A service never takes a password kept at an LDAP directory, for the portal or for mail apps.
  Before, a person from the directory turned into a service still got into IMAP, SMTP and JMAP with
  the directory's password.
- Setting a password for a service is refused (`serviceAccount`); services get app passwords only.
- Becoming a service also removes password links, apps signed in with OAuth and the tie to an LDAP
  directory or OpenID Connect provider, and the folders and shared mailboxes others shared with the
  account (only people share with people).
- Tests for every way in: portal, webmail, OpenID Connect, LDAP and OAuth.

## 0.14.0

The "Later" list of the roadmap, almost all of it in one release.

**Moving from another provider** ([docs/moving.md](docs/moving.md)), under *My account → Moving*:
the old address and its password (an app password where the provider wants one) are all it takes.
The server finds the provider's IMAP server the way fetched mailboxes do, logs in once, and copies
every folder in the background with its dates and read, flagged and answered marks. The special
folders go into ours, and nothing comes twice (by Message-ID or content, so a Gmail message with
several labels comes once). It works in five-minute turns, continues after a restart, and pauses
with a plain reason when the mailbox here is full or the password was refused. *Sync again* later
fetches only what arrived since, and *Done, delete login* forgets the sealed password. Gmail,
Outlook.com, GMX and WEB.DE get hints about app passwords and switching IMAP on. It connects only
over TLS to public addresses, through the egress proxy when fetching takes it, and starting or
continuing a move is limited to ten an hour per person.

**Groups, shared mailboxes and masked addresses** ([docs/groups.md](docs/groups.md),
[docs/jmap-masked-email.md](docs/jmap-masked-email.md)):

- **Groups** (*Accounts & domains → a domain → Groups*): one address such as `info@` or `vorstand@`
  for several people.
  - Every member gets the mail in their own mailbox, with their own spam filter, sender lists, Sieve
    rules and forwarding. A full mailbox is only that member's loss.
  - A group can be open to anyone, only to its members, or only to its domain. Other senders are
    refused with `550 5.7.1`, and mail from elsewhere must pass SPF or DKIM to claim a member's
    address.
  - Members can be allowed to send as the group, and find its address among their identities.
  - Over JMAP, groups are principals of type `group`.
- **Shared mailboxes** (*Accounts → Shared mailboxes → New shared mailbox*): a mailbox such as
  `support@` with its own storage that nobody signs in to.
  - Its members see every folder of it, new ones included: in mail apps under `Shared/<address>/`,
    and in the webmail as an account of its own.
  - Members who may send answer with its address, and a copy lands in its Sent folder.
- **Masked addresses** (*My account → Masked addresses*, once an admin opens a domain for them): a
  random address like `maple.otter482@example.org` for each website.
  - On, it delivers to the Inbox. Off, mail goes quietly to the Trash. Deleted, mail is refused, and
    the address is never handed out again.
  - Password managers can make them through Fastmail's JMAP MaskedEmail extension
    (`https://www.fastmail.com/dev/maskedemail`). Addresses they made that get no mail within a day
    go away by themselves.
  - One can reply as a masked address.

**Signing in with OAuth** ([docs/oauth.md](docs/oauth.md)): mail apps that speak OAuth sign in
without an app password. The server is an OAuth 2.0 / OpenID Connect provider: apps register
themselves (public clients only), open the portal, where the person logs in as always – second
factor and passkey included – and agrees, and get an access token for an hour and a refresh token
that is swapped on every use; one that comes back after it was swapped ends the sign-in and the
person gets a mail. PKCE (S256) is required, redirect addresses are https, the device itself or
an app scheme, and tokens are kept as hashes only. IMAP, SMTP submission and ManageSieve take the
token as OAUTHBEARER or XOAUTH2, JMAP, CalDAV and CardDAV as a Bearer token, each within the
scopes `mail`, `smtp` and `dav`. Every app shows up under *My account → Security* and on the
person's page for admins, and can be signed out there.

**Logging in with OpenID Connect or LDAP** ([docs/login-oidc-ldap.md](docs/login-oidc-ldap.md)),
under *Server → Settings → Login*:

- **OpenID Connect:** a *Log in with …* button for Authentik, Keycloak, Authelia and the like.
  The code flow with PKCE, state and nonce; the ID token is checked against the provider's keys.
  A login finds its account by the provider's subject, the first time by a verified address, and
  can make new accounts in chosen domains, admins by a group claim. A second factor set up here
  is still asked for. Requests leave over https to public addresses only.
- **LDAP:** the directory's password in the normal login form (ldaps or STARTTLS), found by a DN
  template or a search with a service account, with filters and names escaped and empty passwords
  never sent. Accounts can be made at the first login or moved to the directory by an admin; mail
  apps may use the directory password as long as main passwords are allowed.
- Both have a *Test connection* button. Secrets from the admin panel (these, and the relay, Loki
  and proxy passwords) are now stored sealed in the database.

**New mail with the app or the browser closed** ([docs/jmap-push.md](docs/jmap-push.md)): the server
now speaks JMAP `PushSubscription` (RFC 8620, 7.2). The webmail uses it for notifications with the
tab closed, and the Android app uses it through a UnifiedPush distributor instead of a foreground
service.

- **What leaves the server:** only which data changed and its new state, never a sender or a
  subject. The message is encrypted for the device (RFC 8291) and signed with the server's own key
  (VAPID, RFC 8292), which the JMAP session announces (RFC 9749).
- **How subscriptions work:** each new subscription must first send back a code the server pushed to
  it. It lasts a week at a time and is renewed by the app. It belongs to the login that made it (the
  webmail's session, an app password or the password) and ends with it.
- **When pushes go out:** changes are bundled for two seconds, with at most one push every five
  seconds. New mail (unread, not in drafts, sent, junk or trash) arrives as `EmailDelivery` with
  high urgency.
- **Where they go:** only to public `https://` addresses, straight from the server, without
  redirects. A push service that no longer knows a subscription (404, 410) ends it; other failures
  are tried again later.
- **Webmail files:** its service worker is served at `/mail/sw.js`, always fresh and allowed to talk
  to this server only.

**Backups to S3 or a folder, and single mailboxes back** ([docs/backups.md](docs/backups.md)):
besides an SFTP server, backups now go to an S3 bucket (Amazon, MinIO, Backblaze B2, Hetzner Object
Storage, Wasabi and others; free endpoint, path or virtual-host style, Signature Version 4, plain
http only inside the own network) or to a folder such as a mounted disk. Settings from before stay
SFTP. Under *Server → Overview → Backups → Restore one mailbox* an admin opens a snapshot, picks a
person and all or some folders, and their mail comes back while the server keeps running, into a new
folder "Restored <date>" next to what is there, checked against its hash and without anything the
mailbox still has. For admins the same as `uwumail-server backup restore-mailbox --account LOGIN
[--folder …]`. `backup restore` also takes `--s3 s3://bucket/folder` and `--folder PATH`.

**A calmer server overview, alerts and statistics** ([docs/admin-alerts.md](docs/admin-alerts.md)):

- **Simple or everything:** each admin chooses at the top of *Server → Overview*. *Simple* is one
  traffic light made of every health area and open alert, only what is yellow or red with what to
  do about it, and shortcuts to people, domains and backups; the rest of the menu folds away under
  *More*. Admins who never chose keep seeing everything.
- **Alerts:** every five minutes the server looks at itself — the health areas (DNS, TLS and DMARC
  reports, certificate, sending, queue, disk, virus scanner, second factors) plus failed or old
  backups and certificate renewals failing for a day — and keeps what it finds as alerts. Admins
  get a mail in their own language and tone when something is new or gets worse, once a day while
  it stays red (until someone clicks *Got it*), and once more when it is fine again; each admin
  picks all, only problems, or none.
- **Statistics** under *Server → Statistics*: mail received and turned away (unknown recipients,
  spam, viruses, rules, greylisting), sent, delivered, retried and given up, failed logins per
  protocol and storage, for 30 days or 12 months as bar charts and as a table. Only numbers per
  day are kept, for 400 days.
- **Prometheus metrics** ([docs/metrics.md](docs/metrics.md)): `GET /metrics` with accounts,
  domains, storage and disk, queue, the statistics' counters, health per area, open alerts,
  certificate expiry, last backup, uptime and version. Off by default; switched on under
  *Server → Statistics* or with `[metrics]`, it needs a bearer token (`metrics.token`), allowed
  networks (`metrics.allowed_networks`) or both, and never answers everyone.

**TLS reports to other domains and DANE** ([docs/tls-reports.md](docs/tls-reports.md)):

- **Reports we send:** every delivery to another domain's mail server counts by the day, with the
  policy it followed (MTA-STS, DANE or none) and whether TLS worked. Once the day is over, domains
  that ask for it with a `_smtp._tls` record get a TLS report (RFC 8460): by mail from
  `noreply-tls-reports@` your domain, DKIM-signed, or posted to their https address, to public
  addresses only. Your own domains never get one. *Accounts & domains → Reports → Reports we send*
  lists what went out and why a report could not be sent; `[reports] send_tls_reports` (on) switches
  it off.
- **DANE for mail we send:** domains whose MX records and TLSA records validate with DNSSEC get
  their
  mail only over STARTTLS with the certificate those records name (DANE-EE or DANE-TA, before
  MTA-STS). Records that do not validate hold the mail back instead of sending it unchecked; a
  resolver that strips DNSSEC only turns DANE off, with a note in the log.
- **DANE for mail to us:** in a DNSSEC-signed zone the DNS check recommends `TLSA 3 1 1` for the
  server's key, and Let's Encrypt renewals now keep that key so the record stays valid. A published
  record that no longer matches the certificate turns the overview red, and the portal reminds you
  to publish the new record before the key ever changes.

Migrations 0040 to 0046 add the tables of moves from other providers (0040), groups and shared
mailboxes (0041), masked addresses (0042), TLS report counts and sent reports (0043), OAuth apps,
sign-ins, tokens and logins at other providers (0044), daily statistics and alerts (0045) and push
subscriptions (0046).

**Updating.** `cd /opt/uwumail && sudo bash update.sh`, or *Update now* under *Server → Updates*, is
all it takes: the migrations run by themselves when the server starts, and there is nothing to set.
A few things work from the start: the statistics count, admins get alert mails (the first look after
the update may send one about what was already yellow or red; each admin picks *All*, *Only
problems* or *None* below the alerts on the overview), mail to domains with DANE records is sent
DANE-checked, and domains that ask for TLS reports get them (`[reports] send_tls_reports` turns that
off). Everything else waits to be switched on or used. Secrets saved in the admin panel from now on
are stored sealed, so going back to 0.13 afterwards means entering them again. The webmail moves to
the merge commit of its pull request #9, which brings notifications with the tab closed, also for
mail in shared mailboxes. The UwUMail app 0.5.0-beta.4 uses the new push on Android through
UnifiedPush.

## 0.13.0

**Calendars and contacts from elsewhere** ([docs/calendar-import.md](docs/calendar-import.md)), under
*My account → Calendars & contacts → Bring them over*:

- **Files:** `.ics` and `.vcf` files up to 20 MB go into a new or an existing calendar or address
  book. They are cut into single entries the way CalDAV keeps them (an event with its exceptions and
  time zones), vCard 2.1 becomes 3.0, and entries without a UID get a lasting one, so importing a
  file twice changes nothing twice. A report lists what was left out and why. For admins the same as
  `uwumail-server import ics|vcf FILE --account LOGIN`.
- **Subscribed calendars:** an iCal address (`https://` or `webcal://`), such as holidays, a club's
  dates or a Google calendar's secret address, fills a calendar the server fetches again every 15
  minutes to once a day, asking only for news (ETag, Last-Modified). Such a calendar is read-only
  over CalDAV (403, no `write-content` privilege) and JMAP (`myRights`), stays out of free-busy,
  invitations and the default, and keeps its entries when the feed answers with an error or anything
  that is not a calendar. The address is stored sealed and only its host is ever shown or logged.
  Reminders of feeds are dropped unless asked for.
- **Moving from another provider:** the address and an app password find the CalDAV and CardDAV
  servers (known providers such as iCloud, WEB.DE, GMX, Posteo, mailbox.org and Fastmail, the
  domain's SRV/TXT records, `.well-known`) and take every calendar and address book over in one
  request; the password is kept nowhere. Google and Outlook.com, which offer no way in for a server
  of one's own, are recognized and explained.
- All of it leaves like fetched mail (`egress.fetch`), over https to public addresses only, with
  every redirect checked again; a login never follows a redirect to another site. 30 such requests
  per person and hour.

Migration 0039 adds the table of subscribed calendars.

**Updating.** `cd /opt/uwumail && sudo bash update.sh`, or *Update now* under *Server → Updates*,
is all it takes: migration 0039 runs by itself when the server starts, and there is nothing to set.
The webmail stays at the commit 0.12.2 pinned; it already shows subscribed calendars as read-only,
since it follows `myRights`.

## 0.12.2

**Remote pictures in Firefox.** The webmail showed no remote pictures at all in Firefox and the
browsers built on it (Zen, LibreWolf, …): the server fetched them fine, but the frame a message is
shown in allowed pictures from `'self'`, and Firefox reads `'self'` there as `about:srcdoc` rather
than the webmail's own address, so it blocked every one. The frame now names the webmail's address
itself. Chrome, Safari and the UwUMail apps were not affected. The webmail is pinned to its commit
with the fix.

## 0.12.1

**Remote pictures through the VPN again.** With the VPN or a proxy set, the server looks up a
picture's address itself and has the proxy connect there. On a machine with IPv6 the first
addresses tried were IPv6 ones, often every one of them for a CDN. The VPN usually has no IPv6,
and gluetun drops such a connection silently instead of refusing it, so each try waited ten
seconds and the picture gave up: no remote pictures and no sender logos in the webmail or the apps
while the VPN was on. Through a proxy IPv4 is now tried first, IPv6 only after it. Without a proxy
nothing changes.

## 0.12.0

**Programs sign in with a token.** An app password with the *mail* use now also works as
`Authorization: Bearer <token>` on every JMAP endpoint (session, API, upload, download, push).
Programs can get one themselves: `POST /jmap/token` trades login, password and, with two-factor
authentication, a code for a new named app password. It shows up in *My account → Security* like
any other, with the usual notice mail, and wrong tries are throttled like Basic logins
([docs/jmap-tokens.md](docs/jmap-tokens.md)).

**JMAP catches up.**

- **Push over WebSocket** (RFC 8887) at `/jmap/ws`: requests, responses and push with
  `WebSocketPushEnable`/`Disable` and `pushState`, also through the gateway.
- **Undo send on the server:** every JMAP submission waits for the person's undo window (off, 5,
  10, 20 or 30 seconds; default 10) and can be taken back with `undoStatus: canceled`. The window
  is set in *My account → Forwarding & sending* or as `undoSendSeconds`.
- **Send later:** `EmailSubmission` with `sendAt` or FUTURERELEASE (`HOLDFOR`/`HOLDUNTIL`) up to
  30 days ahead. Held mail is kept in the database and survives restarts
  ([docs/jmap-sending.md](docs/jmap-sending.md)).
- **`Email/copy`** between your own account and accounts that share folders with you, within the
  folder rights.
- **`/queryChanges`** for Email, Mailbox, EmailSubmission, SieveScript, ContactCard and
  CalendarEvent (without `expandRecurrences`), with `canCalculateChanges: true`.
- **Signatures** of every sending address can be edited in the portal; they are the ones JMAP
  `Identity` serves.
- **Address suggestions** (`AddressSuggestion/query`, `urn:uwumail:jmap:suggest`): recipients
  from the address books and recent mail, ranked ([docs/jmap-suggest.md](docs/jmap-suggest.md)).
- **Tested with other programs:** aerc and Fastmail's JMAP-TestSuite
  ([docs/jmap-clients.md](docs/jmap-clients.md)). That turned up and fixed: session URLs on
  `https://localhost` for HTTP/2 clients, uploads answering `201` (aerc could not send; now `200`),
  Mailbox/query without AND/OR/NOT filters, paging and tree options, Mailbox/set refusing unchanged
  server-set properties, and several details of Email/get and Email/set (line endings, address
  names, `us-ascii` for parts without a charset, grouped addresses, dates with offset, header forms
  on create, `notFound` in `blobNotFound`).

**IMAP4rev2 and shared folders.** IMAP speaks IMAP4rev2 (RFC 9051) beside IMAP4rev1: `ENABLE
IMAP4rev2`, ESEARCH answers, no RECENT, UTF-8 mailbox names; also BINARY, UNAUTHENTICATE and
SEARCHRES. Folders can be shared with people on your server — to read, to read and write, or
everything — from *My account → Addresses and storage*, over JMAP (`shareWith`) or with IMAP ACLs
(RFC 4314). IMAP shows them under `Shared/<person>/`, JMAP as an extra account per person with
`myRights` and Principals, and the webmail as "Shared by …". Mail filed there counts against the
owner's storage ([docs/sharing.md](docs/sharing.md)).

**Calendars.**

- **Invitations** (iTIP/iMIP): people on the server get invitations, updates and cancellations
  straight into their calendars, everyone else by mail in the sender's language, and answers come
  back into the organizer's event. Invitations arriving by mail land in the default calendar,
  waiting for an answer; answers and cancellations only count when SPF/DKIM vouch for the sender.
- **CalDAV scheduling** (RFC 6638) for Apple Calendar, Thunderbird and DAVx5, and
  `sendSchedulingMessages` in JMAP Calendars.
- **Shared calendars and address books** between people on the server (read, read and write,
  everything) over CalDAV, CardDAV and JMAP, with push, from the new page *My account → Calendars &
  contacts* ([docs/calendars.md](docs/calendars.md)). `shareWith` uses the principal ids of
  Principal/get (`p12`) for mailboxes, calendars and address books alike.
- **Signed Apple profiles:** the configuration profiles for iPhone, iPad and Mac are signed with
  the server's certificate and show as "Verified". With a self-signed certificate they stay
  unsigned.

**Spam filter: SURBL and URIBL.** The link blocklists `multi.surbl.org` and `multi.uribl.com` can
be switched on next to the other blocklists (`spam.uri_blocklists`, off by default: they are free
only for small servers and do not answer through public resolvers). The registrable domain of up
to 8 links per message is asked; the answers become `SURBL_PH`, `SURBL_MW`, `SURBL_ABUSE`,
`SURBL_CR`, `URIBL_BLACK`, `URIBL_RED` and `URIBL_GREY`. "Query refused" answers never count and
are logged once.

**Gateway: one button for Cloudflare.** In the setup assistant and under *Server → Overview → Mail
flow*, a button points the host name's A/AAAA records at the gateway's addresses (not proxied),
along with `mta-sts`, `autoconfig`, `autodiscover`, `mail`, `imap` and `smtp` names that already
are A/AAAA records. It shows what would change first and only replaces addresses that point
elsewhere after you confirm.

**Roadmap.** An optional external Rspamd and external mailboxes as JMAP accounts are no longer
planned.

Migrations 0036 (held submissions), 0037 (folder sharing) and 0038 (calendar sharing and
Schedule-Tag) run by themselves on the first start.

The webmail is [UwUMail Webmail 0.10.0](https://github.com/MinifyX/UwUMail-Webmail/tree/v0.10.0):
undo send and send later from the server with a "Scheduled" view, signatures per sending address,
recipient suggestions, folders and calendars others share, "Share…" for your own, push over
WebSocket and Accept / Maybe / Decline for invitations.

## 0.11.0

**Your own name, logo and colour.** *Server → Settings → Branding* turns UwUMail into your
server's own ([docs/branding.md](docs/branding.md)):

- **Logo:** PNG, JPEG, WebP or SVG up to 512 KB. It replaces Nyu in the sidebar, on the login
  page, in the webmail and in the browser tab. It is kept in the database, so it is in every
  backup, and served in a sandbox where an SVG cannot run scripts.
- **Name:** shown instead of "UwUMail" in the portal and the webmail, and as the sender of the
  mail the server writes (security notices, bounces to your own people, forwarding confirmations,
  the test mail). Autoconfig, Apple profiles, authenticator apps and passkeys show it too.
- **Accent colour:** pick one of eight presets or any colour. Every shade for the light and the
  dark theme is worked out from it and moved until buttons and links read at WCAG 4.5:1 or
  better; a preview shows both before saving. Without a chosen colour nothing changes, and the
  pink stays exactly as it was.
- **Nyu and the kaomoji** can be switched off: no cat anywhere, no faces, and the portal, the
  webmail and the mail to your own people all in the plain tone.

The settings are also `brand.name`, `brand.color` and `brand.mascot` in the config file and on the
command line.

**Six languages.** The portal, the webmail and the mail the server writes now also speak French,
Dutch, Japanese and Simplified Chinese, beside German and English, in both tones. "Same as the
browser" picks the first of the browser's languages the server speaks. Bounces, security notices,
forwarding confirmations, the test mail, the names of the first calendar and address book and
the pages on port 80 are translated too. The language setting under *Mail from the server* and
the synced `language` preference take `fr`, `nl`, `ja` and `zh`.

**Accounts & domains.** *Server → Accounts & domains* gathers *Accounts*, *Domains* and *Reports*
under one entry with tabs, like the other pages since 0.10.0. The addresses stay the same.

The webmail is [UwUMail Webmail 0.9.0](https://github.com/MinifyX/UwUMail-Webmail/tree/v0.9.0).

## 0.10.0

**A tidier server menu.** The admin part of the portal had grown to thirteen entries. It now has
eight, and the pages that belong together share one page with tabs, like the spam filter:

- *Server → Overview* has the tabs *Overview*, *Mail flow*, *Backups* and *Updates*. The overview
  shows a tile for each of them — whether mail gets through, when the last backup ran, whether a
  new version or a system update is waiting — and the last change anyone made; a click opens the
  tab. *Mail flow* is what used to be *Setup*: reachability, gateway, sending route, reverse DNS,
  blocklists and a test message. The setup assistant itself is only for the first start now.
  The card for the machine and its helper moved to *Updates*.
- *Server → Logs* has the tabs *Live log*, *Changes* (the change log) and *Log shipping*
  (Grafana Loki).
- *Server → Settings* has the tabs *General*, *Sending & receiving*, *Apps & webmail* and
  *VPN & proxy*, which used to be a page of its own.

Every tab has its own address. Old bookmarks keep working: `/admin/setup`, `/admin/log` and
`/admin/vpn` lead to their tabs, and the hints in the health overview open the right tab.

## 0.9.3

**Everything from the portal.** Nothing about the VPN or an update needs the command line any more,
once the machine's helper is version 3:

- *Server → Updates* has an *Update now* button. After the password the helper fetches `update.sh`
  from the newest release, checks its checksum and runs it on the machine: backup, `compose.yaml`,
  images, and back to the old version when the new one does not come up (shown as *rolled back*).
  The page follows its output while the server is replaced and offers to reload once it is done.
- The helper updates itself: *Server → Overview* offers *Update helper* when there is a newer one,
  and `update.sh` now always takes the helper along, from the portal and from the command line.
- *VPN & Proxy* has *Remove VPN* next to *Switch the VPN off*: it takes out the container,
  `.env.vpn`, the OpenVPN file and the keys stored in the portal, and sends everything straight
  again. Switching off keeps the settings for next time, as before.

What the helper takes from the server stays a verb from a fixed list — never a command, a path, an
address or a version. An update is always the newest release from GitHub, checked against its
`sha256`, so a server somebody took over can ask for the newest UwUMail and nothing older or
elsewhere. This revises A-6 of the 0.4.0 review, which kept updates to a person on the machine.

**One last time on the machine:** a helper from before this release cannot update itself yet. The
portal shows the command — `cd /opt/uwumail && sudo bash update.sh` — which brings UwUMail and the
helper up to date together; after that everything happens in the portal.

`update.sh` now ends with exit code 3 when it rolled back, instead of 1.

## 0.9.2

**Provider files are recognised.** Reading a WireGuard `.conf` under *VPN & Proxy* now tells from
the file whose it is — NordVPN (`Endpoint = …wg.nordhold.net`), Mullvad, Proton VPN, Surfshark,
IVPN, AirVPN, Windscribe — switches to that provider and takes over the country from the server's
name (a NordVPN file named `de1380-nordvpn.conf` sets *Germany*). Before, the file was read into
whatever provider happened to be selected and its location was left out. A file nobody knows is
taken as an own server, and a server named in it instead of an IP address is now looked up when
saving rather than refused.

**The VPN can always be switched off.** *Switch the VPN off* only showed while gluetun reported
`running`, so a VPN that kept restarting could not be stopped from the portal, and without a new
enough helper switching off was refused altogether. The button now shows whenever anything of the
VPN is left, sends everything straight again at once, and asks the helper to stop gluetun where
there is one. A job the helper has not started yet shows as *waiting*, and the page follows it
until it is done, instead of going on showing the state from before.

## 0.9.1

**Only names nobody owns in examples.** Tests, docs, sample data and placeholders used
`example.de`, `verein.de`, `shop.de` and a few other invented names under real endings, which
somebody owns and whose mail servers would get anything sent there by mistake. They now use the
names reserved for this (`example.com/net/org`, `.example`, `.test`, `.invalid`) and addresses from
the documentation networks; [CONTRIBUTING.md](CONTRIBUTING.md) says so for the future. Real names
stay only where they are real: provider lists, blocklists, public suffixes and the tests that check
those.

**A flaky test fixed.** The two JMAP push tests waited a fixed 200 ms for their event source, which
was too short on a busy machine. They now wait for the server's answer, after which the
subscription is guaranteed to be in place.

Nothing changes for a running server.

## 0.9.0

**VPN & proxy in the portal.** *Server → VPN & Proxy* sets up the VPN for remote pictures without
touching a file: pick the provider (NordVPN, Mullvad, Proton VPN, Surfshark, IVPN, AirVPN,
Windscribe, every other provider gluetun knows, or an own WireGuard or OpenVPN server), paste the
key or read the provider's `.conf` or `.ovpn` file, choose countries or cities, and press *Save and
connect*. The machine's helper (`deploy/host`, now version 2) writes `.env.vpn`, adds `vpn` to
`COMPOSE_PROFILES` and starts gluetun; the portal follows it with the log and points the way out at
it. Without the helper the portal shows `.env.vpn` and the command to copy. Keys are stored in the
database and never sent back to the browser; the helper passes on only gluetun's own variables,
only values without quotes or line breaks, and refuses `.ovpn` directives that start programs or
read files.

The way out can now be changed while the server runs, and each kind of request that tells about
readers takes it by choice: remote pictures and sender logos (on), the check for new versions and
fetching from other mailboxes (both off by default). A proxy of one's own (`http://` or
`socks5://`) and the fallback are set on the same page. New settings `egress.pictures`,
`egress.updates` and `egress.fetch`; the empty `UWUMAIL_EGRESS_*` variables `compose.yaml` passes on
no longer lock the setting. See [docs/configuration.md](docs/configuration.md#remote-pictures-through-a-vpn).

**The spam filter, rearranged.** The page that showed every setting and every list one below the
other is now tabs — overview, rules, settings, lists, learning, viruses, history — and the overview
says at a glance how many rules there are, which ones decide the most, and blocks or allows a
sender in one line. Allowed and blocked senders and words are **one table of rules**, searched,
filtered, sorted and paged by the server, so a server with many domains, people and thousands of
entries stays usable:

- search by value, note, domain or person; filter by scope (the whole server, all domains, all
  people, or one of them from a searchable list with counts), effect, kind and state;
- every rule can be edited in place and moved to another scope, and many at once can be allowed,
  blocked, moved, given an end date or removed;
- rules can **run out** (for 1, 7, 30, 90 or 365 days, or until a date) and are removed by
  themselves;
- every rule counts its **hits** and when it last decided something, so rules nobody needs any
  more are easy to find;
- **import** pasted lines or a text or CSV file (up to 20,000 lines, senders with `allow`/`block`
  and a note per line) and **export** what the filters show as CSV;
- admins look after people's own rules too.

My account gets the same table for one's own rules. Migration 35 adds the end date and the hit
counters. The API is `/api/admin/spam/rules` and `/api/account/spam/rules`, see
[docs/spam-filter.md](docs/spam-filter.md#the-portal). The older sender and word endpoints stay.

## 0.8.0

**Contacts over JMAP** (webmail [v0.8.0](https://github.com/MinifyX/UwUMail-Webmail/releases/tag/v0.8.0)).
The address books people already keep over CardDAV are now JMAP Contacts too
(`urn:ietf:params:jmap:contacts`, RFC 9610), the way the calendars became JMAP Calendars in 0.7.0:
address books with a default one per account, and cards that travel as JSContact over JMAP and
stay vCards on disk, so a phone over CardDAV and the webmail over JMAP see the same contacts, with
changes and push for both. The webmail and the apps get a contacts section beside mail and
calendar, with "add to contacts" for senders and attached vCards, and recipient suggestions name the
address books first. Migration 34 gives every account a default address book. See
[docs/jmap-contacts.md](docs/jmap-contacts.md).

**Pictures in mail come through the server.** A picture loaded from its sender tells them the mail
was opened, when and from where. The server now fetches a mail's remote pictures and a company
sender's logo for its readers (`/jmap/image` and `/jmap/picture`, announced as
`urn:uwumail:jmap:remote`, see [docs/jmap-remote.md](docs/jmap-remote.md)), and the webmail and
the apps use it; the webmail's own policy no longer lets the browser load a picture from anywhere
else. Only public addresses are fetched, redirects are checked again, and a picture has to be one.
These requests — and only these — can go through a VPN: `compose.yaml` has an optional `gluetun`
service behind the `vpn` profile, set up with the `UWUMAIL_EGRESS_*` values in `.env.example`, or
any HTTP-CONNECT or SOCKS5 proxy under `[egress]`. While the proxy is away, pictures wait (`block`,
the default) or go directly (`direct`). The admin panel shows it under Server settings → *Pictures
in mail*, with a button that tests the way out. Mail delivery, DNS and blocklists keep leaving
directly.

**Reviewed before release.** Everything since 0.7.1, and a fresh read of the whole server, had a
security review ([docs/security-audit-0.8.0.md](docs/security-audit-0.8.0.md)): two High and
fourteen Medium findings, all fixed with a test, the Low ones listed with their reasons.

- A backup target can no longer switch a backup's encryption off, or hand a restore a database of
  its choosing: with a key configured, only encrypted objects are accepted, and every object is
  checked against its own content. Names from the target's listing are checked and every read has
  a limit, so a broken or hostile target can't bring the server down either.
- A `BDAT` chunk is measured against the message size limit before it is read, as `DATA` always
  was. `BDAT 0 LAST` is answered at once.
- A `From` that names addresses in more than one domain is refused like two `From` headers are,
  because DMARC has nothing to say about it. The client's `HELO` goes into this server's own
  `Received` header only as a host name or an address literal.
- Signing in: a successful login forgives only its own failures. After ten wrong passwords a login
  gets one try every 30 seconds; after ten wrong second-factor codes the account's second factor
  rests for 15 minutes and the owner gets a notice. Web, IMAP, SMTP and ManageSieve share this.
- The web ports close connections that send nothing for 20 seconds and take at most 4096 at once,
  128 from one network (behind a reverse proxy only the total counts).
- The DNS check now recommends a CAA record that lets only this server's Let's Encrypt account
  issue certificates for its name, so a compromised gateway VPS can't get one. The Cloudflare
  button writes it only when ticked. [docs/gateway.md](docs/gateway.md) explains why.
- The root helpers on the gateway and the host no longer touch files by name in directories the
  other side can write to.
- IMAP `LIST` patterns, mailbox discovery, the fetch worker, contact and calendar queries, and the
  sender-picture cache all have limits now that could be run up before.
- The webmail's review ([v0.8.0](https://github.com/MinifyX/UwUMail-Webmail/releases/tag/v0.8.0),
  its docs/security-audit-2026-09.md) fixed two ways a crafted mail could freeze the tab.

The webmail's attachment previews for text, tables, calendar files, contacts and PDFs now show on
a real server: its policy blocked them before, which nobody had noticed because the demo has none.
A reopened reply draft keeps its threading, and embedded pictures in the reader use their
attachment directly.

## 0.7.1

**Images follow dark mode** (webmail [v0.7.1](https://github.com/MinifyX/UwUMail-Webmail/releases/tag/v0.7.1)).
When a mail is shown dark, newsletter images with white paper baked in are recoloured to match: the
paper takes the colour behind the image, text and lines turn light, colours keep their hue. Photos,
large shapes and light text on coloured buttons stay as they are. The work happens in the browser,
in a worker, so large images never make the page stutter. The webmail can read embedded images and
remote ones whose server allows it; the others stay as the sender made them. It is on by default
and can be switched off under *Lesen*.

The settings extension takes the new key `darkImages`, so that switch follows the account between
the webmail and the apps.

## 0.7.0

**The webmail gets a calendar, mail rules and folders** (webmail [v0.7.0](https://github.com/MinifyX/UwUMail-Webmail/releases/tag/v0.7.0)).
A switch at the top of the sidebar leads from the mail to a calendar with month, week and day views
and an agenda on the phone: click or drag to make an event, drag it to move or stretch it, open it
for the full editor with place, notes and repeats, and choose "only this one" or "the whole series"
when deleting from a series. Calendars keep their colour, can be hidden, renamed, made the default
or deleted. Under Settings → Rules, mail can be sorted as it arrives — by sender, recipient, subject
or mailing list into a folder, marked as read, flagged, moved to the trash or passed on — and the
editor writes the account's Sieve script for it. Folders can be made, nested, renamed and deleted
from the sidebar, and Trash and Junk have a button that empties them.

**Calendars over JMAP.** The calendars people already keep over CalDAV are now JMAP Calendars
too (`urn:ietf:params:jmap:calendars`, the draft in the RFC editor queue), so the webmail and the
apps can show and edit them: calendars with their colour, visibility and default, events with
title, place, time zone, all-day and repeats, and a query that expands a series into its instances
for a month or a week. One instance can be moved, renamed or taken out of its series; that becomes
an override or an exclusion the way iCalendar has it. See
[docs/jmap-calendars.md](docs/jmap-calendars.md) for what is supported and what is not (sharing,
invitations and server-side reminders are not).

There is no second copy: events stay iCalendar on disk, in the same calendars. What a phone stores
over CalDAV shows up in JMAP's changes and push right away, and what the webmail writes moves the
sync token and the ETag, so the phone fetches it on its next sync. Everything written over JMAP
goes through the same check as a CalDAV PUT, with the same size limit, so a phone can always read
it and store it back; changed instances are written out whole for CalDAV clients. Dates, time
zones, titles and repeats have limits of their own, which the session announces, and expanding
repeats stops after 10 000 occurrences per series or five seconds per query. Accounts without
calendars, like services, don't get the capability. Migration 32 adds whether a calendar is shown
and which one is the default; the first calendar of every account becomes its default.

**Mail rules on the server.** Everyone can have their mail sorted as it arrives — into folders,
marked as read or flagged, passed on, or thrown away — and it happens on the server, so the rules
hold for every app and while every device is off. The rules are standard Sieve scripts, one of them
active per account. The webmail and the apps are getting a rule editor that writes them; anything
else that speaks Sieve can manage them too: JMAP clients through `urn:ietf:params:jmap:sieve`
(RFC 9661), and Thunderbird's Sieve add-on, Roundcube or `sieve-connect` through ManageSieve on
port 4190 (RFC 5804). See [docs/sieve.md](docs/sieve.md).

A script can file by folder path or by JMAP mailbox id, make a missing folder, set flags and
keywords, discard, and test headers, addresses, the envelope, the body and the size, with
variables and numeric comparisons. What it asks for is checked when it is stored, against exactly
what delivery carries out: `vacation`, `reject`, `regex` and the like are refused then, with the
line that asked, instead of failing quietly on the first mail. Junk stays junk — the spam filter and
the sender lists decide first, and rules only see the mail you want. A script that fails, runs too
long or points at a folder that does not exist leaves the message in the inbox.

A rule can pass a message on only where forwarding could: to people on this server, or to an
address elsewhere that confirmed it through the forwarding link, once per message, with SRS and the
same loop protection. A rule can't turn the server into a mail cannon, and a redirect that is not
allowed keeps the message here instead of losing it.

ManageSieve wants STARTTLS before it offers a login, and takes the same passwords, app passwords
and lockouts as IMAP; the account's IMAP switch covers it. It listens on 4190, set by
`listen.managesieve` and `UWUMAIL_MANAGESIEVE_BIND`, and the installer checks that port like the
others. On a machine where something else already holds 4190 — a Dovecot next door, say —
`update.sh` moves UwUMail's to the next free port rather than failing to start. It is not carried
through the UwUMail Gateway yet; the webmail and the apps manage rules over JMAP and don't need it.

**Reviewed before release.** The new calendars, rules and ManageSieve had their own security
review ([docs/security-audit-0.7.0.md](docs/security-audit-0.7.0.md)). What it found is fixed in
this release: ManageSieve no longer lets a connection pile up memory or stay open without logging
in, a script that runs away no longer holds up delivery, a redirect that reaches nobody keeps the
message, one mail can't make a pile of folders, and calendar requests and blob reads have a budget
of their own. Event ends across a daylight-saving change are now calculated on the clock, not the
calendar. The webmail's review of the same features is in its docs/security-audit-2026-09.md.

## 0.6.3

**The webmail catches up with the app** (webmail [v0.6.3](https://github.com/MinifyX/UwUMail-Webmail/releases/tag/v0.6.3)).
↑ and ↓ open the previous and next mail, also while reading one; Shift extends the selection and
Ctrl+A selects everything loaded in the list. Every row has a spam button on hover, and spam can be
a swipe on the phone. The full addresses of a message — from, reply-to, to, cc, bcc — fold out
under the header and show on hover. A link from a mail no longer opens straight away: a question
shows its full address first, with its real domain in bold, a warning when it isn't what the text
claims, and where a tracking or redirect link leads, worked out without ever loading it. Domains can
be remembered, and the question can be switched off under *Lesen*, except for disguised links,
which always ask. Hovering a link shows where it goes at the bottom of the mail. Sending can be
undone for a few seconds, and signatures are back. The webmail had its own security review
(W-12 to W-21) — see its docs/security-audit-2026-09.md.

The portal takes spam as a swipe action, too.

**The webmail and the apps keep their settings in step.** A new JMAP extension,
`urn:uwumail:jmap:settings`, holds one settings document per account: theme, tone, language, how
mail is shown, the undo window for sending, trusted senders, remembered link domains, per-sender
appearance and signatures. Every device reads it at start and hears about changes over push, so a
signature written on the PC is there in the webmail and on the phone, and a sender trusted on one is
trusted on all. Lists are kept one key per entry, so two devices adding at the same time never
overwrite each other. See [docs/jmap-settings.md](docs/jmap-settings.md).

Everything in it is on a whitelist with rules for its value and limits for its size, because what
one device writes is handed to all the others. Theme, tone, language and the webmail's mail choices
are not stored a second time: they are the portal's preferences, so a change in the portal shows up
in the apps too, and the other way round. One write may name at most as many keys as an account may
keep, removals included, so a single request can't keep the database busy with thousands of them.

The portal had been turning away the webmail's own mail preferences — conversations, density,
remote images, mail appearance, sender pictures and swiping — as unknown, so they never reached the
server and every new browser started from the defaults. It takes them now.

## 0.6.2

**A fetched mailbox brings the mail that was already in it.** Fetching started where the folders
stood on the first run, so everything that was in the mailbox before — often years of it — stayed at
the provider for good, and the only way over was a command on the server. Now it comes when it is
asked for: *Vorhandene Mails übernehmen* when a mailbox is added, on by default, or later with the
clock button in the mailbox's row.

It comes the way the migration import copies a mailbox rather than the way new mail arrives: with
the date it had at the provider and read or unread as it was there — not as a heap of new mail from
today — and filed where the provider had it, the inbox into the inbox and the junk folder into Junk,
without the spam filter judging months-old mail again against DKIM keys the senders have long
rotated. What is already here, by whatever way it came, is recognised and not brought twice, so
asking for it on a mailbox that has been fetching for months is safe. Every run takes 200 messages
of it per folder next to the new mail, and the next portion follows half a minute later until it is
all here; a full mailbox makes it wait at the provider the way it makes new mail wait. Afterwards it
is marked as read or deleted there like any other message.

The dialog's hint about deleting at the provider said only mail that arrived is ever deleted; since
0.6.1 mail the filter refuses is too, and it now says so. A message a provider names in its search
and then does not hand out is now written to the log instead of being passed over in silence.

## 0.6.1

**A mailbox somewhere else needs an address and a password, nothing more.** Setting one up meant
knowing what the provider calls its IMAP server, which port it listens on, and whether it wants the
whole address as the login or only the part before the `@`. Almost nobody knows that about their own
free mail account, and the page guessed it from a short list in its own code — which got iCloud
right and everything else by luck.

The server now works it out. It asks the domain's own SRV records first, then the autoconfig file
the provider publishes, then Mozilla's collection for the providers that publish nothing, and only
then guesses the usual names. mail.de and iCloud answer at the very first step, GMX, web.de and
t-online at the third.

Nothing is stored on the strength of a guess: the server **logs in for real** before the mailbox is
kept, so what is saved is what a connection answered to. That also settles the one thing no source
states reliably — iCloud and web.de want the part before the `@` on the way in, and the whole
address on the way out. A wrong password ends the search where it is, instead of trying the next
candidate with it and filling the provider's lockout counter. The outgoing server is proven
separately and left out when it does not answer, and the dialog says so rather than quietly
dropping the switch.

The choices that are really somebody's own stay where they were, in front: what happens at the
provider afterwards — mark as read or delete for good — how often, whether the junk folder comes
too, and whether this address answers its own mail. The server names only come out for whoever wants
to type them, and by themselves when no provider answered, so a mailbox at a provider nobody has
heard of can still be set up by hand.

Two things this reaches out for: the provider's own file, and Mozilla's collection, which learns the
domain of the address being set up. Both go through the same door as the subscribed word lists —
HTTPS, valid certificates, public addresses only — and so do the logins.

**A fetched mailbox no longer keeps what this server refused.** Mail the filter turned away — a
virus, a blocked sender, a DMARC policy that rejects, a score over the limit — was left untouched
at the provider, so that nothing was ever destroyed there. In practice that meant a free mail
account filling up with exactly the mail this server had already thrown out, run after run, with
nobody emptying it. Refused mail is now dealt with at the provider like mail that arrived: marked
as read, or deleted, by what the mailbox is set to. What was refused and why stays in the history
under Spam filter; the message itself is gone for good only where the mailbox is set to delete.

This deliberately turns back part of the fix for **S-8** in
[docs/security-audit-0.5.2.md](docs/security-audit-0.5.2.md), which had made refused mail stay at
the provider. What S-8 was really afraid of still cannot happen: an answer of "later" —
greylisting — leaves the message where it is, and so does mail this server has nowhere to put,
because a mailbox it fetches into is gone or takes no mail. That one is a mistake on this side, not
a verdict on the message, and somebody's mail is not deleted over it.

**A full mailbox no longer costs mail.** It used to count as a refusal, so everything that arrived
at the provider while there was no room here was stepped past for good — making room afterwards
brought none of it back. It now counts as "later", the way it is answered at the door: the folder
waits, and the mail comes as soon as it fits. Without this, the change above would have gone
further and deleted it at the provider.

## 0.6.0

**The log goes to Grafana Loki, and the gateway's comes along.** Under *Server → Logs* the server
can now send its log lines to a Grafana Loki by itself — your own log server or Grafana Cloud, with
no login, a username and password, or a token — so nothing like Alloy or Promtail has to run next
to it. Lines go out in batches, wait in memory while Loki is away, and never hold up mail; the
panel shows what was sent, what waits, and what went wrong. *Send a test line* tries an address
before anything is saved. Every line carries `app`, `instance`, `source` and `level` labels and is
the same JSON the server writes with `log.format = "json"`, so one set of queries fits both ways
in. Log lines contain login names and IP addresses, so switching this on asks the admin to agree to
sending exactly that off the server; without that agreement the server refuses to switch it on,
from the panel, the terminal and the config file alike.

The UwUMail Gateway now hands its own log to the server through the tunnel. Its lines show up on
the portal's *Logs* page marked *Gateway* and go on to Loki with `source=gateway`, so the VPS
nobody logs into says what it has to say where people look. While the server is away the gateway
keeps its last 1000 lines for it. Both sides only do this when both are new enough: an older
server never asks, and an older gateway never sends.

## 0.5.2

**A security release.** The sixth review looked at everything 0.5.0 added — above all the fetch
feature (pulling mail from other mailboxes and sending as the fetched address) and the spam traps —
at the gateway and tunnel, and re-read the rest of the server; the whole webmail was read alongside.
Details in [docs/security-audit-0.5.2.md](docs/security-audit-0.5.2.md) and, for the webmail, in its
own repository. Every Critical, High and Medium finding is fixed here, each with a regression test.

The one that mattered most: **outgoing mail was routed by the envelope address alone**, so a user
who registered a fetched mailbox for someone else's address could intercept that person's outbound
mail or send as them. Routing and send-as ownership are now scoped to the account, a fetched
mailbox must be a real one elsewhere (not a hosted address), and sending from it needs one
successful fetch first. Alongside it: **DMARC could be bypassed** on the receive path with a second
`From` header, a malformed header line, or a HELO address literal behind a trusted relay — all
refused now; fetched mail no longer trusts a sender-written `Authentication-Results` or a private
`client-ip`; the session cookie is read per transport again; fetched mail is no longer lost or
destroyed at the provider when it is refused, held or the account is trashed; the fetch and send-as
workers only reach public hosts; the SMTP "sending" switch holds on the JMAP door too; and a spam
trap no longer shields its co-recipients. The gateway expires an unused pairing code, stops trusting
a migrated address, and its root helpers no longer follow planted symlinks or run gateway-chosen
commands; the release now gates on `cargo audit` and checks the version against the tag.

The webmail reveals a hidden Bcc, cleans pasted content, keeps a mail's CSS out of the printed
header, does not auto-load remote images for junked mail, names the address an unsubscribe sends to,
and flags more disguised links and dangerous files. It is pinned to its 2026-09 security commit.

## 0.5.1

**The webmail answers on its own address again.** `/mail` worked and so did every path below it,
but `/mail/` — with the slash, which is the address the webmail is built with and therefore the one
a bookmark holds — answered with a not-found. One route was missing between the exact path and the
wildcard below it, because a wildcard wants at least one character after the slash. Found by trying
the release on the test machine before it went anywhere else.

The webmail itself is unchanged: this builds the same commit `webmail.pin` named for 0.5.0.

## 0.5.0

**Security.** Everything new here was reviewed afterwards, and the webmail's own repository with
it, which nobody had read before: [docs/security-audit-0.5.0.md](docs/security-audit-0.5.0.md).
Nine findings, all fixed before this release.

**A mailbox in the browser, under `/mail`.** Getting to your own mail away from your own machine
meant the app: on a borrowed computer, at work or on somebody else's phone there was simply no way
in. The server now brings a mailbox for the browser with it.

It is the UwUMail app's interface, cut to what a browser is good at: reading, writing, folders,
search, conversations, attachments with a preview, reporting spam, blocking a sender,
unsubscribing from a newsletter, keyboard shortcuts — and on a phone the same view as the app,
swipes and all. It can go on the home screen too.

Whoever is signed in to the portal is signed in here. No second password, no second login:
two-factor, passkeys, the session list and locking someone out hold here just as well, because it
is the same session.

Message HTML never reaches the browser unfiltered. The server cleans it by the same rules as the
app, the webmail cleans it a second time, and what is left is shown in a frame without scripts
that loads nothing from other servers until somebody asks it to.

Whoever does not want any of it switches it off: once for the whole server under Settings, and per
account under People. Mail programs are never affected either way.

Not there yet, and meant for the next version: undo send, signatures, sender pictures and address
suggestions. Unsubscribing opens the sender's own page instead of taking the one-click route —
that one would have meant the server calling on an address a mail header named.

The webmail lives in its own repository, [UwUMail-Webmail](https://github.com/MinifyX/UwUMail-Webmail),
and the image is built from the commit `webmail.pin` names: `02bd99d` for this release.

**Greylisting keeps the mail now instead of throwing it away.** When a message looks suspicious,
the server asks the sending server to come back later — real mail servers do, a few minutes on,
and spammers mostly never. That filters well and feels terrible: the mail somebody is waiting for
sits nowhere for a quarter of an hour, and the one that never comes back leaves no trace at all.

The message is now kept while its sender is being asked to come back. Under Spam filter there is a
second tab with whatever is being held right now, and the number beside it says so without opening
it. Every entry shows the sender and the subject and nothing else: whoever wants to read a waiting
message delivers it to their own mailbox first, where a mail program does the usual about pictures
and links. A settings page is the wrong place to show a message the filter has just called
suspicious.

Three ways out, and all three are about this one message: deliver it, throw it away, or throw it
away and let the spam filter learn from it. Throwing away asks first, because the sender's second
attempt will not bring the message back — a row somebody decided about stays behind as a note to
self and keeps the retry from delivering twice or from undoing a discard. Letting a sender through
for good stays an entry in the sender list: the moment the filter has just called a message
suspicious is the wrong one to take its sender off the check for ever, not least because the
envelope address that would land there can be forged.

Delivery itself is unchanged: left alone, the mail still arrives when its sender comes back. Kept
for two days, at most 5 MB per message and 200 messages per person; past that it is greylisted the
way it always was. No admin route leads to these rows — they hold whole messages, and a message
belongs to the person it was addressed to. Off with `spam.greylist_hold`, which also clears out
what is already being kept.

**Every port can move, and the installer asks before it starts.** The mail ports were nailed to
25, 465, 587 and 993, so a machine that already ran something on one of them needed an edited
`compose.yaml` — and an edited `compose.yaml` is what `update.sh` has to stop and ask about. They
now read the same `.env` variables the web ports always have: `UWUMAIL_SMTP_BIND`,
`UWUMAIL_SUBMISSIONS_BIND`, `UWUMAIL_SUBMISSION_BIND` and `UWUMAIL_IMAPS_BIND`, a port or an
`address:port` each.

Only where UwUMail listens moves. From the outside the numbers stay what they are, because other
mail servers only ever try 25 and mail apps expect 465, 587 and 993, so whatever sits in front
sends them on — one field in a router's port forwarding — and behind a gateway the question does
not come up at all.

`install.sh` looks at all six before it writes anything, instead of letting the start fail at the
end on a machine that already looks installed. Every taken port becomes a question with the first
free port as its suggestion, and the answer goes into `.env`. With `--yes` or without a terminal
it stops and names each one with its flag (`--https-bind 8443` and the rest): quietly moving a
mail server's port 25 means mail that never arrives, and that is worse than an installer that did
not run. `update.sh` lifts all six out of a hand-edited `compose.yaml` now instead of two.

**Installing, in four ways from beginning to end.** [docs/install.md](docs/install.md) walks
through a machine of its own and a machine that already runs other containers, each with and
without a gateway, instead of asking the reader to pick the right box at every step. With the
part nobody had written down: which ports have to arrive, how to forward them on a FRITZ!Box, a
Telekom Speedport, a UniFi gateway or an OPNsense, what IPv6 needs instead, and when forwarding
cannot work at all — DS-Lite, a blocked port 25, reverse DNS the provider made up — which is the
moment to put a gateway in front.

**Three smaller things in the installer and the updater.** Every line they set rewrote the `.env`
through a copy next to it, and that copy was made with whatever umask the shell had — 0644 on a
stock Ubuntu, in a directory every user may read, holding what the `.env` holds. Both make it with
0600 now, like the file they replace, and both clear it away when a run ends early. A port is
checked for being a port: `70000` had the right shape, went into the `.env`, and let the start fail
at the end anyway, which is the one thing looking at the ports first is meant to prevent. And a
pairing code is held to the characters a pairing code has, so a line break in one cannot put a
second setting into the `.env`.

## 0.4.0

**Security.** Everything new here was reviewed afterwards, together with every way into the
server: [docs/security-audit-0.4.0.md](docs/security-audit-0.4.0.md).

**One script to set it up, one to update it.** A new machine now needs two lines:

```bash
curl -fsSLO https://github.com/MinifyX/UwUMail-Server/releases/latest/download/install.sh
sudo bash install.sh
```

It asks for the host name and a few other things — every answer is a flag too — writes
`/opt/uwumail`, brings the virus scanner along unless the machine is too small for it or you say
no, installs the helper for system updates, starts the server and shows the one-time code.

Later on, `cd /opt/uwumail && sudo bash update.sh`. A server that is already running gets the
script once with
`curl -fsSLO https://github.com/MinifyX/UwUMail-Server/releases/latest/download/update.sh` in its
directory, and from then on the script keeps itself up to date. It fetches a newer `update.sh` and hands over
to it, backs up, brings `compose.yaml` up to date, pulls and waits for the server's own health
check — and when that does not answer, puts the version from before back and says so. A
`compose.yaml` you edited is not walked over: what fits goes into `.env` (a moved web port, a
pinned tag, the virus scanner), and anything else stops the update with a diff and `--force`.
Both scripts check what they download against a `sha256` published next to it.

**The update button is gone from the portal.** *Server → Updates* still says what is new and what
changed; the machine does the update, with `update.sh`. The helper beside the server now only
does what only root can: install the system's updates and restart the machine. It no longer takes
a version number from the container, so a job is one verb and nothing else.

**Accounts instead of people, and mailboxes for programs.** *Server → Personen* is *Server →
Konten* / *Accounts*, with filters for people, services and a single domain. A **service** is a
mailbox that belongs to a program: it never signs in to the portal, has no password of its own,
and gets in with app passwords an admin makes on its page. A person becomes a service and back
with one button; the mail stays, and the password they had lives on as an app password that does
not expire.

Every account has five switches — SMTP, IMAP, JMAP, calendars, contacts. A switch that is off
holds every password at the door, whatever the password says it may do, because the check happens
at the login. With neither IMAP nor JMAP an account has no mailbox at all: mail to it is refused
at the door, or handed to the one address you name instead. A sender that only sends now costs
nothing and fills nothing up.

App passwords follow the same switches: the page that makes one only offers uses the account
actually has, and one whose every use is switched off is refused instead of handed out.

**The change log opens.** Every entry folds out to who did it, what it was about, when, from
where, and the details exactly as they are stored. Twenty actions that used to read as their raw
name now have a sentence of their own.

**One panel instead of two views.** The Simple/Pro switch is gone and everything is simply there.
A calmer view for people who only want the traffic light may come back later, more deliberately.
For an admin the two menu groups fold away instead, and the browser remembers which.

**Settings from the terminal.** `uwumail-server settings list|get|set|unset` reaches the same
settings as the panel, with the same checks and the same order — which is how the installer
switches the scanner on before there is a portal to log into. Secrets are written with `-` and
read from standard input, so they stay out of the shell history.

**Fixed.** On the gateway, the helper that carries out what the portal asks for kept starting
itself instead of doing the work: the guard that tells the copy from the original had lost its
variable, so no gateway job ever ran. An app password whose every use is switched off is refused
now instead of being handed out and never opening anything.

## 0.3.0

**Security.** Both of the additions below were reviewed afterwards:
[docs/security-audit-0.3.0.md](docs/security-audit-0.3.0.md). Two small findings, both fixed.

**A virus scanner, if you want one.** ClamAV can now look at every message before it is taken.
It runs in its own container beside the server — clamd wants two gigabytes of memory and a
writable place for its signatures, which a read-only image on a Raspberry Pi does not have — and
it stays out of the way until you ask for it: `docker compose --profile antivirus up -d`, then
switch it on under *Spam filter → Viruses*.

A find means the message is never accepted: the sending server gets a `554` and tells its own
sender, and the find is written into the spam history with its name. Our own people are checked
the same way, so nothing infected leaves the house either. A scanner that is away never stops the
post: the message goes on and carries `X-Virus-Scanned: no (…)`, the server log says why and the
health overview turns red. The new page shows the version, the age of the signatures and what was
turned away in the last thirty days, and sends the harmless EICAR test file on a button press.
The whole story: [docs/antivirus.md](docs/antivirus.md).

**DNS records at Cloudflare.** TXT values now go there in quotes, and split into several strings
once they outgrow the 255 bytes one string may hold — the way Cloudflare's own dashboard writes
them, so it stops marking our records as unquoted. A record that is already right but sits there
without quotes gets them on the next run, which changes nothing about what DNS answers.

A record that works but does not read the way UwUMail would write it — a DMARC policy with other
tags, TLS reports going to another address — still counts as fine. It now says so in the DNS
check, and the Cloudflare button offers to bring it into our wording under its own heading,
unticked. MX and SPF carry a warning there: rewriting them means exactly our value, so another
sender or a second MX would fall away.

## 0.2.3

**Security.** Two of these are reachable from the internet without a login, and both stop the mail
until the server is restarted. If you run UwUMail, this is the release to take.

- **A search could end the whole server.** `(`, `NOT` and `OR` each make the IMAP search parser
  call itself, and nothing counted the levels — while a command line may be 64 KiB, which is far
  more nesting than any stack holds. A stack overflow cannot be caught: it takes SMTP, IMAP, JMAP,
  the portal and the queue with it, and the next line takes the restarted one again. The parser now
  refuses anything nested deeper than real clients ever go.
- **A stranger could make the server set aside a message worth of memory per connection.** `APPEND`
  may carry a whole message, and that much was reserved the moment a literal was *announced* —
  before the bytes arrived and before anyone had logged in. The generous limit now belongs to people
  who are logged in.
- A message far too big to be a report is no longer unpacked as one, an announced literal length can
  no longer wrap, and the helpers that run as root now check what they are handed on both sides and
  refuse to install an older version than the one running.
- The whole stack was reviewed, the desktop client for the first time:
  [docs/security-audit-2026-09-18.md](docs/security-audit-2026-09-18.md). Nine findings, all fixed.
  The two above were found by a new randomized parser test that runs in CI
  (`crates/uwumail-imap/tests/robustness.rs`).

**Updates from the portal.** With a small helper installed beside the container
([docs/install.md](docs/install.md#buttons-for-the-machine-itself-optional)), *Server → Updates* now
does it instead of showing a command:

- **Update now**, or on a day and time you choose. It backs up first, and a failed backup means
  nothing is touched — with one deliberate way past that for a server with nowhere to back up to.
- A scheduled update keeps out of the backup's way: not in the half hour before one, not while it
  runs, not in the half hour after. When its minute falls inside that window it waits and tries
  again, for up to six hours.
- The update replaces the container that asked for it, so the page keeps knocking through the gap
  and the result is there when the server comes back.
- If the new version does not answer its health check, the tag from before goes back.

**The machine, and the gateway's.** The portal can install the system's updates and restart either
machine. On the mail server's own machine it says plainly that something else may be running there
and that this is nobody's responsibility but yours. On the VPS it can also fetch and install a newer
gateway. Nothing but a word from a fixed list and a version number ever crosses over; the addresses
and the checksums come from the helper's own constants.

**Restoring a backup.** From the portal, beside the snapshot, or from the setup assistant on a
machine that has no server yet — which is what you want when it stands in for one that died.
Afterwards backups are switched off (the snapshot carries the old server's target), this machine's
gateway pairing is kept, and the database from before is kept beside the new one.

> The backup and restore functions in this release are **untested in practice**. The code is there,
> the unit tests pass and the refusal path was checked on a real machine — but no snapshot has been
> fetched from a real backup server and put back yet. Do not rely on it as your only way back.

**Reports.** *Server → Reports* shows what other servers report about your domains: DMARC and TLS,
who reported, how much passed, which connections failed, and a curve over time. What a report says
is kept, not only how much it counted.

**Spam history.** A second tab on the spam page shows what the filter decided for every message and
why. The subject of spam is always kept; the subject of clean mail stays hidden until you ask for
it.

**On a phone.** The portal no longer scrolls sideways. That was two things: grid and flex children
default to a minimum width of their content, and buttons refused to wrap. Both are fixed
everywhere, not page by page.

**Smaller things**

- *Server → Settings → Sending* says when mail leaves through a UwUMail Gateway, so nobody changes
  something there that the gateway decides.
- The gateway installer and the setup assistant say that the VPS belongs to the gateway alone.
- Backups remember when a run started and finished, and can start on a minute rather than an hour.
- A restore checks a snapshot before writing it and carries on after a connection breaks.
- A report with a made-up date can no longer crowd out the real ones.

## 0.2.2

- **The installer never actually switched the firewall on, and then said it had.** `ufw status`
  answers `Status: inactive` when it is off, and the check looked for "active" without anchoring
  it — which matches "in-active" just as happily. So the installer believed ufw was already
  running, skipped switching it on, stood the old nftables rules down, and printed a summary
  saying the firewall was up. A gateway updated with 0.2.0 or 0.2.1 that had the handwritten
  nftables rules is left with **no firewall at all**. Update to this version, or switch it on by
  hand with `ufw --force enable`; `sudo bash install.sh --check` now says truthfully which of the
  two it is.
- Same mistake in the report the portal reads: a firewall that was off was shown as active.
- The order is safer as well now. ufw goes on before the old rules come down, so there is no moment
  without a firewall, and ufw is told to load its rules again afterwards — stopping nftables runs
  `nft flush ruleset`, which empties the table for everyone, and systemd does not always finish
  that before the next command runs. The run ends with one last check that the firewall is really
  up, and says so loudly if it is not.
- The check for the SSH rule asks `ufw show added` instead of `ufw status`, which prints no rules
  at all while ufw is off — that is exactly when the check matters, right before switching it on.

## 0.2.1

- The installer recognises the gateway's own handwritten firewall rules in both wordings it went
  out in, not just the one from `docs/gateway.md`. On a machine with the other one, 0.2.0 switched
  ufw on and left nftables running beside it: two firewalls with their own idea of what is open,
  which is a bad thing to go looking for later. Rules that are not the gateway's are still left
  alone and only reported.

## 0.2.0

- The UwUMail Gateway looks after the machine it runs on. The same install command as always does
  it — a first install, an update, and a check that what was set up is still there — and it now
  sets up ufw with the ports the gateway needs and the port SSH really listens on, fail2ban against
  SSH guessing, and unattended-upgrades for security updates only, never rebooting on its own. It
  reports what it found instead of changing things quietly, and files you edited afterwards are
  left alone: the new version lands beside yours as `.new`. `--no-harden` skips all of it,
  `--check` changes nothing and only reports. See `docs/gateway.md`, "What it does to the machine".
- Updates on the gateway show up in the portal under *Server → Setup*: how many wait, how many are
  security updates, whether a restart is due, whether a newer system version is out — with the
  whole SSH command to install them, ready to paste. The same thing greets you when you log into
  the gateway over SSH. Nobody logs into a VPS for weeks, so it says so where it is noticed.
- Nothing on the gateway can lock your server out. Its address changes every night, and behind
  carrier-grade NAT the neighbours share it, so the address a stranger brute-forces SSH from today
  can be the one your server connects from tomorrow. Every ban is TCP only while the tunnel is QUIC
  over UDP, so a ban cannot touch it; fail2ban asks before each ban and is told where the tunnel
  comes from; and a timer frees an address that was banned before your server moved onto it. When
  your server moves off an address, the gateway stops vouching for it — last night's address
  belongs to the next customer by morning. IPv6 counts as the whole /64 that one connection is
  handed, IPv4 as the single address.
- Guessing at mailbox names is stopped sooner than guessing at passwords: three tries at logins
  that do not exist here, instead of ten. Whoever works through `info@`, `sales@` and `admin@` is
  reading the address book, not getting close to a password. Three and not one, because at one try
  the block itself would answer "does this mailbox exist?"; what the other side is told stays word
  for word the same either way, and the password check still runs against nothing, so the clock
  gives nothing away. A network that is turned away is handed to the gateway, which keeps it off
  its public ports for an hour — only the server can see a failed login, since the gateway carries
  TLS it cannot read.
- Port 25 has no ban list on purpose, and gets none: the gateway cannot see who fails to log in
  there, so a jail could only count connections, and banning a mail server for connecting often
  means losing its mail.
- The handwritten nftables rules this page used to hand out are stood down by the installer when it
  finds them, and kept as `/etc/nftables.conf.before-uwumail-ufw`. Any other rule set is left alone
  and reported instead.

## 0.1.2

- UwUMail Gateway: `uwumail-server gateway pair <code>` pairs from the command line, for when the
  portal cannot be reached and the code should not go into the configuration. It takes effect after
  a restart. A pairing code that the gateway shows again with other addresses or another port is
  taken over while the gateway has not accepted the pairing yet; before, the server kept the
  addresses that never worked.
- Gateway on the VPS: `uwumail-gateway code`, `unpair` and `check-config` read
  `/etc/uwumail-gateway/gateway.toml` by themselves. Before, only the service did: with
  `public_addresses`, `tunnel` or `state_dir` set, the pairing code carried the wrong addresses or
  port, and `check-config` checked the defaults instead of the file. Update the gateway for this,
  with the same commands that installed it (`docs/gateway.md`, "Install the gateway").
- Certificate: after a failed order the server asks Let's Encrypt which names it refused. When its
  own name is among them, as while the tunnel to the gateway is down, it leaves none out and tries
  again in an hour; otherwise it leaves the refused ones out for a day. Before, any failure left
  every extra name (`imap.`, `autoconfig.`, `mta-sts.` and the like) off the certificate for a day.
  That still happens when Let's Encrypt names none, for example when the order fails before any
  name is checked.
- Forgetting a gateway: the portal and the command line said the server pairs again by itself when
  the code stays in the configuration. It tries with a new key, the gateway refuses that, and mail
  to other servers waits in the queue. The texts say so now, and what to do instead.
- Portal: an app password and the recovery codes stay on screen when you click beside the window,
  and Escape or the X asks first. They are shown once and nowhere else.
- `deploy/next-to-mailserver`: `UWUMAIL_PROXY_BIND` in `.env`, for example `127.0.0.1:8080`, binds
  the plain HTTP port 8080 to one address, so only the reverse proxy reaches it. The line belongs
  to that folder's `compose.yaml`, not to the server: an installation from before this version
  takes the current `compose.yaml` first, otherwise it does nothing.

## 0.1.1

- Apple configuration profiles: an iPhone ended up with an empty file and refused it as an invalid
  profile. Safari asks for the link twice — once to download the profile, once to install it — and
  the link burned on the first request. It now works until its ten minutes are up, and it arrives
  as a profile instead of as a download.
- Installing next to another web server: `UWUMAIL_HTTP_BIND` and `UWUMAIL_HTTPS_BIND` in `.env`
  move UwUMail's web ports, and `deploy/behind-proxy` has ready files for Caddy and other reverse
  proxies. A reverse proxy that reaches port 80 gets a page saying what to change instead of a
  redirect loop, the log names once per start a proxy that is missing from `http.trusted_proxies`,
  and `check-config` checks that list.
- UwUMail Gateway: the pairing code goes into `.env` as `UWUMAIL_GATEWAY_CODE` before the first
  start, so the setup assistant is reachable through the gateway right away; `docs/install.md`
  follows that order now. The certificate is ordered as soon as the tunnel is up, instead of up to
  an hour later.
- Portal: a form dialog stays open when you click beside it, and Escape or the X asks before
  throwing away what you typed.
- The new `.env` lines belong to `compose.yaml`, not to the server: an installation from before
  this version loads the current `compose.yaml` first, otherwise they do nothing.

## 0.1.0

The first version I use instead of mailcow.

- Mail: SMTP with DKIM, SPF, DMARC, MTA-STS and TLS reports; JMAP; IMAP on port 993 with IDLE,
  CONDSTORE and QRESYNC; calendars and contacts over CalDAV and CardDAV.
- Mail apps: autoconfig, Autodiscover and Apple configuration profiles with their own app password.
- People and domains: aliases, sub-addresses, catch-all, forwarding with confirmation, forwarding
  addresses without a mailbox, sending as a whole domain, app passwords, authenticator apps and
  passkeys.
- Spam filter: rules, reputation, Bayes, greylisting, sender lists with patterns, word lists,
  built-in lists and limits per person.
- UwUMail Gateway: a VPS in front of a server at home, over a QUIC tunnel.
- Moving from mailcow: export script, import of people with their password hashes, aliases,
  settings, DKIM keys, calendars and contacts, and copying mail over IMAP;
  `uwumail-server account admin` names the admin afterwards.
- Backups: nightly to SFTP, deduplicated and encrypted, with restore from the command line.
- Updates: the portal shows new versions of the chosen channel and the commands to update.
- Installing: a step-by-step guide in `docs/install.md`, images tagged `latest`, and a ready
  gateway for amd64 with every release.
