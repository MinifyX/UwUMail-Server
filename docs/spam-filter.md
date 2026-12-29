# Spam filter

The spam filter scores mail that arrives from other servers and decides
whether it goes to the inbox, waits a little, goes to Junk or is refused. It
judges the sending server, the authentication results, what the message itself
shows (its links, attachments and headers) and how the sender behaved before.
It learns from "Spam" / "Not spam" in the apps, both about senders and about
what spam looks like. Everyone can keep a list of senders that are always let
through or kept out and a list of suspicious words, and so can admins for a
domain or the whole server. Built-in lists from abuse.ch, mailcow and Rspamd
add known malware links and files, spam subjects, throwaway and freemail
domains and link shorteners. A virus scanner can look at every message before
it is taken; that one is not about points at all, see
[antivirus.md](antivirus.md).

## What gets scored

Only mail from other servers. Mail submitted by our own people is not scored,
and neither is mail from our own network (private, loopback and link-local
addresses): a scanner or NAS in the house has no reverse name and no DKIM, and
would only collect points for it.

Behind a server in `smtp.trusted_relays`, the filter scores the server that
talked to the relay. Behind a UwUMail Gateway it sees the real address of the
sending server, too.

Mail this server fetches out of a mailbox at another provider is scored as
well, but it was delivered once already: there is no sending server left to
judge, so the rules about one are replaced by rules of their own — what the
provider put its name to, and what it thought of the message. See
[fetch.md](fetch.md#what-the-filter-can-still-ask).

## What happens

| Score | Outcome |
| --- | --- |
| below `greylist_score` (2.0) | inbox |
| from `greylist_score` to below `junk_score` (5.0) | the sender is asked to come back later (`451`), once; then the message is delivered |
| from `junk_score` (5.0) | Junk |
| from `reject_score` (off) | refused in the SMTP dialogue (`550`) |

Greylisting remembers the sending network (IPv4 /24, IPv6 /64), the envelope
sender and the recipient. A well-behaved server retries after the delay
(`greylist_delay_secs`, 5 minutes) and is let through, and later mail from it
to the same person is not delayed again. Mail that scores below
`greylist_score` is never delayed, so confirmation codes from ordinary
services arrive at once. Setting `greylist_score` to `junk_score` turns
greylisting off.

While a sender is asked to come back, the message waits under *Mein Konto →
Spamfilter → Wartende Nachrichten* (`greylist_hold`). Retries of the same
message are one entry with a count of attempts: the same bytes, or the same
Message-ID from the same envelope sender with the same From (large senders
retry from another machine, which writes another `Received` line). Retries keep
an entry no longer than twice the waiting time from its first attempt. Once the
message arrives by itself, every waiting entry of it disappears (by Message-ID
only when the envelope sender is the same too); a retry of a message that was
already delivered or discarded by hand does not show up again. Whether a retry
is dropped because someone decided about it is still a question of the exact
bytes only — a Message-ID is a line anyone can write. Entries that were already separate
before 0.22 are not merged by the upgrade; they go once the message is
delivered or after their waiting time.

Refusing is off unless `reject_score` is set: any filter is wrong now and then,
and Junk loses nothing while a refusal does.

Everyone can set their own limits under *Mein Konto → Spamfilter*: from how
many points their mail goes to Junk, and from how many it is refused. Empty
follows the server. The Junk limit may be higher or lower than the server's;
the refusal limit can only be stricter, so a server-wide `reject_score` still
refuses. A message to several people is refused only when it would be
refused for every one of them; the others' limits put it into Junk for those
who wanted it refused.

DMARC comes first and does not depend on the score: mail that fails the
sender's `p=reject` policy is refused (unless `smtp.enforce_dmarc_reject` is
off), and `p=quarantine` puts it into Junk.

Allowed and blocked senders come before the score; see
[Allowed and blocked senders](#allowed-and-blocked-senders).

Mail in Junk is never forwarded to other addresses.

## Rules

### The sending server

| Rule | Points | When |
| --- | --- | --- |
| `DMARC_FAIL` | +2.5 | the From domain publishes DMARC and neither SPF nor DKIM passed aligned with it |
| `SPF_FAIL` | +2.0 | SPF says the server may not send for the envelope sender |
| `DKIM_FAIL` | +1.0 | a DKIM signature is there, but broken |
| `NO_AUTH` | +1.0 | neither SPF nor DKIM passed |
| `HELO_NOT_A_NAME` | +1.0 | the server greeted with an address, a name without a dot, or our own name |
| `NO_REVERSE_DNS` | +1.5 | the sending address has no reverse name |
| `GENERIC_REVERSE_DNS` | +1.0 | the reverse name is made from the address, as on home connections |
| `SPAMHAUS_ZEN` | +5.0 | listed by Spamhaus ZEN |
| `SPAMCOP` | +2.5 | listed by SpamCop |
| `BARRACUDA` | +2.0 | listed by Barracuda |
| `KNOWN_GOOD_SENDER` | −2.5 | at least 5 earlier messages, at most 10 % of them junk |
| `KNOWN_JUNK_SENDER` | +3.0 | at least 5 earlier messages, at least half of them junk |

### What the message contains

The message is read once, on a thread of its own: messages up to 25 MB, the
first 2 MB of their HTML, at most 10 link domains asked about, and zip archives
up to 25 MB looked into without unpacking them. Each rule counts once per
message. Reading takes time in proportion to the size of the message, whatever
it holds, and at most one message per processor core is read at a time; the
others wait their turn, so a burst of big messages cannot take every core from
delivery and the mail apps.

| Rule | Points | When |
| --- | --- | --- |
| `PHISHING_LINK_TEXT` | +3.0 | a link's text shows one site and the link leads to another (only without DMARC, see below) |
| `LINK_TO_IP` | +1.5 | a link leads to a bare IP address |
| `LOOKALIKE_LINK` | +3.0 | a link domain mixes Latin with Cyrillic or Greek letters, or spells a Latin-looking name in them |
| `FROM_NAME_SPOOFS_ADDRESS` | +3.0 | the sender's display name shows an address of another site, like "service@bank.example" |
| `SPAMHAUS_DBL` | +5.0 | a link domain is on Spamhaus DBL as a spam domain |
| `SPAMHAUS_DBL_MALICIOUS` | +6.0 | a link domain is on Spamhaus DBL for phishing, malware or a botnet |
| `SPAMHAUS_DBL_ABUSED` | +1.5 | a link domain is on Spamhaus DBL as a real domain that spammers abuse |
| `SURBL_PH` | +6.0 | a link's registrable domain is on SURBL's phishing list (only with `spam.uri_blocklists`) |
| `SURBL_MW` | +6.0 | … on SURBL's malware list |
| `SURBL_ABUSE` | +5.0 | … on SURBL's abuse list: spam sites, often on otherwise real hosting |
| `SURBL_CR` | +2.0 | … on SURBL's list of cracked sites, real sites taken over |
| `URIBL_BLACK` | +5.0 | … on URIBL black: domains used in spam |
| `URIBL_RED` | +1.0 | … on URIBL red: new domains just seen in spam |
| `URIBL_GREY` | +0.5 | … on URIBL grey: bulk senders people may well have signed up for |
| `EXECUTABLE_ATTACHMENT` | +3.0 | a program, script, shortcut, installer or disk image is attached |
| `MACRO_ATTACHMENT` | +2.0 | an Office file that can carry macros is attached |
| `HTML_ATTACHMENT` | +1.5 | a web page is attached, a common way to bring in a fake login page |
| `MAILING_WITH_DOCUMENT` | +3.5 | a mailing (`List-Unsubscribe` or `Precedence: bulk`) carries a PDF or Office document: the "catalogue" of cold advertising. Newsletters link, they do not attach |
| `DISGUISED_ATTACHMENT` | +2.0 | such a file hides its real ending: "rechnung.pdf.exe", a long gap of spaces, or direction marks |
| `ARCHIVE_WITH_PROGRAM` | +3.0 | a zip archive holds a program or a macro file |
| `ARCHIVE_UNCHECKED` | +0.5 | a zip archive has more than 10,000 entries, too many to look into |
| `MISSING_DATE` | +1.0 | no readable `Date` header |
| `MISSING_MESSAGE_ID` | +1.0 | no `Message-ID` |
| `DATE_IN_FUTURE` | +2.0 | the date is more than a day ahead |
| `DATE_IN_PAST` | +1.0 | the date is more than 30 days old |
| `SUBJECT_ALL_CAPS` | +1.5 | the subject shouts: at least 10 letters, none of them lowercase |
| `SUBJECT_HAS_RECIPIENT` | +1.5 | the subject holds a To address, as mass mailings fill it in ("[jo@example.com] - Your receipt") |
| `HTML_ONLY` | +0.5 | the message has HTML but no plain text version |
| `BASE64_TEXT` | +1.0 | plain ASCII text is base64-encoded, which only hides words from filters |
| `HIDDEN_TEXT` | +1.0 | more than 200 characters of text are hidden from the reader (only without DMARC) |
| `BAD_WORDS` | up to +10.0 | entries of the whole server's word list, see [Word lists](#word-lists) |
| `MALWARE_LINK`, `MALWARE_ATTACHMENT`, `DISPOSABLE_FROM`, `FREEMAIL_REPLYTO`, `LINK_SHORTENER` | see there | [built-in lists](#built-in-lists) |

Newsletters from real senders wrap their links in tracking addresses, so the
text shows the shop while the link leads to the mailing service, and they like
to hide a preview line. Both rules therefore only count for mail that DMARC
does not vouch for. Telling one site from another uses the last two labels of a
name, or three under shared endings like `co.uk` or `github.io`, not the full
public suffix list. The attachment endings are the ones the UwUMail apps ask
about before opening a file.

### Phishing checks

Phishing pretends to be someone the reader trusts. These checks compare the
sender, the display name, the links and the subject against a built-in list of
about 50 brands that phishing likes to imitate (banks, payment services, parcel
services, shops, streaming, mail and cloud providers, authorities) and, in the
AI spam check, against the domains of the reader's contacts. They need no
network.

A domain imitates a brand when it is one letter away from the brand's name
(`paypa1`, `amazom`), looks like it once confusable letters are mapped
(`rn` for `m`, `0` for `o`, Cyrillic `а` for Latin `a`), decodes from punycode
(`xn--…`) into such a name, or carries the name in one part of a hyphenated
label (`netfllx-billing`). The brand's own domains and its country domains
count as the brand itself. Regional names of Sparkassen and Volksbanken
(`sparkasse-musterstadt.de`) count only under `.de` and `.at`; the same prefix
under any other ending (`sparkasse-login.com`) is an imitation. A regional name
never vouches for a link whose text shows the brand's main site.

| Rule | Points | When |
| --- | --- | --- |
| `LOOKALIKE_BRAND_FROM` | +4.0 | the sender's domain imitates a brand |
| `BRAND_IN_FROM_DOMAIN` | +2.0 | the sender's domain carries a brand's name without being the brand (`paypal-service.example`) |
| `LOOKALIKE_CONTACT_FROM` | +4.0 | the sender's domain imitates the domain of one of the reader's contacts (AI spam check only) |
| `FROM_NAME_SPOOFS_ADDRESS` | +3.0 | the display name shows an address of another site |
| `FROM_NAME_SHOWS_DOMAIN` | +2.0 | the display name shows a domain of another site (not for mailing lists) |
| `BRAND_IN_FROM_NAME` | +2.5 | the display name is a brand's ("PayPal Service") and the mail comes from elsewhere (not for mailing lists) |
| `REPLY_TO_OTHER_SITE` | +0.5 | answers go to a different site than the sender's (not for mailing lists) |
| `LOOKALIKE_BRAND_LINK` | +3.0 | a link leads to a domain that imitates a brand |
| `BRAND_LINK_TEXT` | +3.0 | a link's text shows a brand's (or a contact's) address and the link leads elsewhere, whoever sent it |
| `PHISHING_LINK_TEXT` | +3.0 | a link's text shows another site than the target, which is neither the sender's own (a tracking link) nor a brand's; not for mail DMARC vouches for |
| `BRAND_IN_SUBJECT` | +1.5 | the subject names a brand together with a warning ("Konto gesperrt", "verify your account") and the mail is not from the brand |
| `CREDENTIAL_REQUEST` | +2.0 | the mail asks to sign in, confirm or update data (German or English) and its links lead somewhere else than the sender's own site, or it claims a brand it does not come from |

A newsletter whose link text shows its own shop while the link goes through a
tracking service is not counted (`TRACKED_LINK_TEXT`, 0 points), but only when
the From domain is authenticated (DMARC passed); otherwise anybody could have
written that From, and the link counts as `PHISHING_LINK_TEXT`. A user name
with dots ("lia.lunare") is not taken for a domain: only names with a known
ending are.

### Parcel mail

Fake shipping mail ("Ihr Paket wartet, bitte Zollgebühr zahlen") is a phishing classic. These
rules look only at mail whose From domain is not authenticated and that talks about a parcel; the
fee and link rules also need a carrier's name ("post" alone does not count) and something that
looks like a parcel number, so bills and newsletters with the same words stay out:

| Rule | Points | When |
|---|---|---|
| `PARCEL_FEE_UNAUTH` | +3.0 | the From domain is not authenticated and the mail asks for a fee (customs, delivery, storage) or to confirm or update the address |
| `PARCEL_BAD_NUMBER` | +2.5 | a tracking number with a check digit (DHL SSCC `0034…`, UPS `1Z…`) has the wrong one: no carrier hands it out |
| `PARCEL_FOREIGN_LINK` | +2.0 | the From domain is not authenticated, the mail names a carrier, and every link leads somewhere that is neither the carrier nor the sender's own site |

A shipping mail the filter doubts (anything above *Deliver*, or a brand or lookalike rule) only
becomes a parcel when its sender is authenticated, unless the sender is on the person's allowed
list. Mail in Junk never does, and moving a mail to Junk later takes the parcels along that came
only from it (docs/jmap-shipments.md).

### How well it does

`crates/uwumail-smtp/tests/corpus` holds 195 made-up mails in German and
English (108 wanted, 40 spam, 47 phishing, all with reserved domains; see its
README). A test in CI scores them with the message rules and the stated
authentication results, without the network, and fails when more than 1 % of
the wanted mail would go to Junk, more than 10 % would be greylisted, or less
than 70 % of the phishing would go to Junk.

| Rules alone, without reputation | 0.21 | 0.22 |
| --- | --- | --- |
| Wanted mail to Junk | 0 of 108 | 0 of 108 |
| Wanted mail greylisted | 7 | 0 |
| Phishing to Junk | 12 of 47 | 36 of 47 |
| Phishing at least greylisted | 18 of 47 | 43 of 47 |
| Spam at least greylisted | 24 of 40 | 25 of 40 |

On a local sample of about 500 real mails (never committed), wanted mail
greylisted by the message rules went from 41 to 2, mostly Instagram-style
user names that were read as link domains, with none to Junk before or after.
Spam that only a real network reveals (blocklists, reputation) and partner
fraud from a look-alike of a contact are left to the blocklists and the AI
spam check.

The AI spam check ([jmap-assist](jmap-assist.md#assistspamcheck)) builds on
these checks. An ignored test, `spam_eval` in `uwumail-assist`, runs the 0.21
and 0.22 ways against a model of your choice (`UWUMAIL_EVAL_LLM`); against
gemma-3-4b on half the corpus:

| Called right | 0.21 | 0.22 |
| --- | --- | --- |
| Wanted mail called legitimate | 50 of 54 | 51 of 54 |
| Wanted mail called spam or phishing | 0 | 0 |
| Phishing called spam or phishing | 13 of 24 | 17 of 24 |
| Phishing called legitimate | 2 | 0 |
| Spam called spam or phishing | 10 of 20 | 14 of 20 |

The rest is "suspicious". Reasons the mail did not back were dropped in 41
of 717.

### Unanswered questions and reputation

A question that could not be answered is worth nothing in either direction:
a blocklist that refuses to answer, a lookup that takes longer than 5 seconds,
or a DNS error.

Reputation counts every delivered message for its sender: by From domain when
the message passed DMARC, otherwise by sending network, because a domain name
that nothing vouches for could be anyone's.

What was learned never talks a message out of Junk. Once a message reaches
`junk_score` on its own merits — a listed sending server or a listed link is
enough since 0.39.0 — `KNOWN_GOOD_SENDER` and `BAYES_HAM` are left out. Before,
a sender whose mail was simply never marked collected −2.5 for its history and
−3.0 for its wording, and a link on a blocklist (+4.0) could not get past that.

### Examples

A forged message from a server without a reverse name, for a domain that
publishes DMARC, collects `DMARC_FAIL`, `SPF_FAIL`, `NO_AUTH` and
`NO_REVERSE_DNS`: 7.0 points, Junk.

A phishing mail that puts "www.bank.example" on a link to another site, shows
the bank's address as its display name and attaches "rechnung.pdf.exe"
collects `PHISHING_LINK_TEXT`, `FROM_NAME_SPOOFS_ADDRESS`,
`EXECUTABLE_ATTACHMENT` and `DISGUISED_ATTACHMENT`: 11.0 points before anything
about its server counts.

## Spam and Not spam from the apps

When someone moves a message into Junk or out of it, or a mail app sets the
`$junk` or `$notjunk` keyword, the sender's reputation follows and the
[learning filter](#the-learning-filter-bayes) learns the message. Every delivered
message counts once, when it arrives; marking it moves that count from good to
junk or back. Clicking back and forth never counts twice, and a mistake is
undone by marking the message the other way. The UwUMail apps move the message
and set the keyword together, which also counts once.

Moving spam from Junk to the Trash is tidying up, not "Not spam". Mail that was
never counted (from our own people or network, or from before the filter) has
nothing to move.

## The learning filter (Bayes)

The Bayes filter learns what spam and wanted mail look like on this server.
For every learned message it counts small pieces, called tokens: words from
the subject, words and word pairs from the text, the sites its links lead to,
the From domain, the mail program, the kind of message and the endings of
attachment names. A new message is taken apart the same way. Tokens that showed up mostly in spam point one way, tokens
from wanted mail the other, and tokens seen only a few times count little. The
150 most telling tokens are combined into a chance that the message is spam
(Robinson and Fisher's method, as in SpamBayes).

| Rule | Points | When |
| --- | --- | --- |
| `BAYES_SPAM` | up to +5.0 | the chance is 80 % or more, +5.0 at 100 % |
| `BAYES_HAM` | down to −1.5 | the chance is 20 % or less, −1.5 at 0 % |

In between it gives no points. For a message DMARC vouches for that collects
at most 1 point otherwise, it adds at most +3.5: word statistics tell one
newsletter from another well, but not a newsletter someone wants from one they
do not, and at full strength they put authenticated, otherwise spotless
receipts and newsletters into Junk on real mail. Such a message is greylisted
at most. Since DMARC costs a spammer nothing on a fresh domain, the limit only
holds for a sender with a known good history (at most a tenth junk), or while
the server's statistics are less than 99 % sure; it never holds for a sender
whose mail mostly went to Junk. The reputation is read before the limit is set. A person's own knowledge goes past that limit when it is 99 % sure,
so someone who keeps moving one newsletter to Junk gets it there. The sender reputation and the clear cases below
look at a message's points without the learned rules (these two and the
reputation rules), so what was learned never feeds on itself.

It learns from:

- **Marks.** "Spam" and "Not spam" in the apps (moving into or out of Junk, or
  `$junk` / `$notjunk`) teach the whole server and the person who marked the
  message. Changing one's mind unlearns the earlier verdict first.
- **Clear cases**, for the whole server only: 8 points or more on the
  message's own merits, or DMARC passed with nothing against it and not in
  Junk. Wanted mail is only learned this way while the server knows fewer than
  50 wanted messages or at most three times as many wanted as spam ones:
  almost all mail is wanted, and without that limit everything that arrives
  ends up looking like wanted mail, spam included.
- **Mail that is already sorted**, once and on request: in the portal under
  *Mein Konto → Spamfilter* for one's own mail, under *Server → Spamfilter* for
  everyone's, or with `uwumail-server spam learn [address]`. Mail in Junk
  counts as spam, read mail in the inbox and archive that is older than two
  weeks as wanted mail, at most 2,000 of each per person. This teaches the
  whole server and each person.

The server's knowledge counts once it has learned 50 spam and 50 wanted
messages. Every person also has their own knowledge, only from their own marks
and their own sorted mail. It counts once it reaches 50 and 50 as well and is then mixed with the
server's: 60 % their own at first, growing to 90 % by 500 learned messages.
That way the same newsletter can land in one person's inbox and in another
one's Junk. `uwumail-server spam stats` shows how far the server got.

Tokens are not stored as text. Each one is hashed with a secret key of the
server (HMAC-SHA-256, cut to 64 bits), so the database holds numbers instead
of words, and without the key nobody can check whether a word was learned.
Learning runs in the background. Tokens seen only once and not for 90 days are
forgotten, and what a message was learned as is forgotten after a year.

The update to 0.39.0 looks back once (migration 0101): mail of the last 30
days that is still in an inbox is weighed again from the hits the spam history
kept, with the weights above, and moved to Junk when it reaches the person's
limit. Mail marked "Not spam" and mail from an allowed sender stays. Moved mail
that is junk by the server's limit without the learned rules counts as junk for
its sender's reputation, and afterwards every person's
folders are queued for learning as under "Mail that is already sorted" — the
mail just moved included, as spam. The
network is not asked again, and a person's own Bayes knowledge and word lists
are not in the history, so they play no part.

With `spam.bayes` off, the filter gives no points and does not learn clear
cases, but it keeps learning from marks, so it is ready when it is turned on
again.

## The portal

The spam filter has one page per thing to look after. Admins find it under
*Server → Spamfilter*:

| Tab | What is there |
| --- | --- |
| Übersicht | how many rules there are (blocked, allowed, running out, unused), which rules decide the most, the filter's state, and a line to block or allow a sender at once |
| Regeln | every allowed and blocked sender and every word, for the whole server, each domain and each person, in one table |
| Einstellungen | switches and scores, see [Settings](#settings) |
| Listen | the built-in lists and word lists subscribed to by link |
| Lernen | what the learning filter knows, and learning from mail already sorted |
| Viren | the virus scanner |
| Verlauf | what was decided, message by message |

Everyone else has *Mein Konto → Spamfilter* with their own rules, their own
subscribed lists, their limits and what greylisting holds back.

### Rules

Senders (see [below](#allowed-and-blocked-senders)) and words (see
[Word lists](#word-lists)) are one table, searched, filtered, sorted and paged
by the server, so it stays quick with thousands of entries across many domains
and people:

- **Search** looks at the value, the note, and the domain or person a rule
  belongs to.
- **Scope** (admins): all, the whole server, all domains, all people, or one
  domain or person, picked from a searchable list that says how many rules
  each has.
- **Effect**: blocked, allowed, or words that give points; **kind**: address,
  domain, pattern, IP or network, host name, word, expression.
- **State**: rules that run out, rules that never decided anything, rules
  without a hit in 90 days. **Sort** by value, date, hits, last hit or end date.

The filters live in the address, so a filtered view can be bookmarked and the
back button brings the last one back.

Every rule can be changed in place: its value, what it does, whom it is for,
its note, its points (words) and **when it runs out**: for good, for 1, 7, 30,
90 or 365 days, or until a date. A rule that ran out stops counting at once and
is removed within ten minutes. Every rule also counts its **hits**, how often
it decided something and when last, so rules nobody needs any more are easy to
find.

Ticking rules gives the actions for all of them at once: allow, block, move to
another scope (admins), set an end date, remove. What does not fit — a value
already listed at the target, a full list — is skipped and reported, the rest
changes.

**Import** takes pasted lines or a text or CSV file, up to 20,000 lines: one
value per line, for senders optionally `allow` or `block` and a note after a
comma (`news@example.com, allow, newsletter`), all into one scope, with one end
date. **Export** writes the rules the filters show as CSV
(`type,list,kind,value,scope,note,points,expires_at,hits,last_hit_at,created_at,created_by`),
which Import reads back.

Admins look after people's own rules too, which the change log records. The
API behind the table is `/api/admin/spam/rules` (and `/api/account/spam/rules`
for one's own): `GET` with `search`, `scope`, `list`, `kind`, `state`, `sort`,
`desc`, `page` and `perPage`; `POST` for one rule, `PATCH …/rules/{sender|word}/{id}`,
`POST …/rules/bulk`, `…/rules/import` and `GET …/rules/export`.

## Allowed and blocked senders

Everyone keeps their own list of allowed and blocked senders in the portal
under *Mein Konto → Spamfilter*. Admins keep one for the whole server and one per
domain under *Server → Spamfilter → Regeln*, can change every person's too, or
use the command line.

| Kind | Example | Matches |
| --- | --- | --- |
| IP address or network | `192.0.2.10`, `198.51.100.0/24`, `2001:db8::/48` | the address of the sending server; networks may be at most /8 (IPv4) or /16 (IPv6) wide |
| Host name | `mx1.example.com`, `*.mail.example.com` | the reverse name of the sending server, but only if that name points back to the same address; `*.` matches the names below, not the name itself |
| Email address | `news@example.com` | the From address; blocking also looks at the envelope sender |
| Domain | `example.com` | the From domain and its subdomains; blocking also looks at the envelope sender's |
| Pattern | `*.tld`, `*newsletter*`, `*@example.com` | the whole From address, `*` standing for any text; blocking also looks at the envelope sender. Needs three characters besides `*` |

The portal and the command line guess the kind: an address or network, a `*.`
host name with a dot after it (`*.mail.example.com`), anything else with `*` as
a pattern, anything with an `@`, otherwise a domain. A single host name without
`*.` has to be chosen as a host name. Patterns are what Mailcow and Rspamd call
wildcards in their allow and block lists.

| List | A person's | A domain's or the server's |
| --- | --- | --- |
| Allowed | inbox | inbox |
| Blocked | Junk | refused in the SMTP dialogue (`550 5.7.1`) |

Allowed senders are never held back by greylisting, and their score cannot
refuse them or put them into Junk. A DMARC quarantine does not either, but a
failed `p=reject` policy is still refused. An allowed From address or domain
only counts when SPF or DKIM passed for that domain (or a parent or subdomain
of it), with or without a published DMARC policy, because anyone can write
any From. An address or a confirmed host name of the sending server cannot be
faked that way and always counts. Blocking needs no confirmation.

Which entry decides:

1. Within each list (the person's, the domain's, the server's), the most
   specific matching entry: an email address before a single IP address or
   exact host name, before a network or `*.` host name, before a domain, and a
   subdomain before its parent, before a pattern, a longer pattern before a
   shorter one. At a tie, blocking wins. So `boss@example.com`
   can be allowed while `example.com` is blocked in the same list.
2. If the server's or the domain's list blocks, the message is refused, no
   matter what a person allowed.
3. Otherwise a person's own list decides, then the domain's, then the server's.

The domain is the one of the address the message was sent to. When a message
goes to several people and a domain list blocks it for only some of them, the
others get it and the blocked ones find it in Junk, because the SMTP dialogue
can only refuse a message for everyone at once. Changes to the server's and
the domains' lists are in the change log.

```sh
uwumail-server spam block 198.51.100.0/24 --note "only ever sent spam"
uwumail-server spam allow news@example.com --domain example.org
uwumail-server spam block mx1.example.net --kind host
uwumail-server spam block '*.tld'
uwumail-server spam allow grandma@example.net --account someone@example.org
uwumail-server spam senders [--account someone@example.org]
uwumail-server spam unlist 12 [--account someone@example.org]
```

### Rule check

The portal checks the lists for entries that do not do what they seem to
(*Regelprüfung*). It ranks and matches exactly like the decision above and only
reports what it can prove; anything it cannot tell for sure it leaves alone.

| Hint | Means |
| --- | --- |
| Superfluous (*Überflüssig*) | another entry with the same effect covers it and decides at least as early, e.g. `news@example.com` allowed in a list that already allows `example.com`, or a person blocking what the server blocks already. Deleting it changes nothing. |
| Ineffective (*Wirkungslos*) | an allow that a block of the server or the domain overrides, fully or only partly (then the blocks are named) |
| Opposite overlap (*Gegensätzliche Überschneidung*) | an allow and a block that overlap without one containing the other, such as `*newsletter*` blocked and `*@example.com` allowed; the hint says which one wins where they meet. At most five per entry. |
| Duplicate (*Doppelt*) | the same entry twice in the same list; for word lists the only check, and only for exactly the same word or expression |

Expired entries are left out, and an entry only counts as covering another if
it does not run out sooner.

- *Regeln* marks each affected entry with its hint, and the *Mit Hinweis* chip
  shows only those.
- Saving a new or changed entry checks it first. A superfluous, ineffective or
  duplicate one gets a warning and has to be saved again (*Trotzdem speichern*);
  an overlap is saved without a warning and shows up in *Regeln*.
- *Aufräumen* lists every superfluous and duplicate entry and deletes them
  after a confirmation. *Rückgängig* in the message afterwards adds them again,
  but as new entries: their hit counts and dates start over.

Admins see the check over all scopes, people's lists included. Under *Mein
Konto* a person sees hints for their own entries only, and of a server or
domain entry just its value and whose list it is on, and only when it overrides
theirs; overlaps are only shown within their own list. A person's domain here is
the domain of their login. Since mail to an alias on another domain passes
that domain's lists instead, only the server's blocks make a person's entry
superfluous. The same check is offered over JMAP
([jmap-senders.md](jmap-senders.md), [jmap-spam-admin.md](jmap-spam-admin.md)).

## Word lists

Words, phrases and regular expressions that make a message suspicious. Like
sender lists, there is one per person (*Mein Konto → Spamfilter*), one per
domain and one for the whole server (*Server → Spamfilter*), and the command
line has `uwumail-server spam words`.

| Entry | Example | Matches |
| --- | --- | --- |
| Word or phrase | `casino`, `web development` | whole words in any case, with any whitespace between them |
| Expression | `/\sviagra\s/i` | a regular expression with the flags `i`, `m`, `s`, `x` (and `u`, which changes nothing), like Rspamd's regexp maps |

Each matching entry gives 2.5 points unless it was added with points of its
own, and all word lists together give at most 10. The subject and the text of a
mail are searched, its text version and its HTML version turned into text, up
to 200 KB together. The server's
list counts as `BAD_WORDS` for everyone and shows in the headers; a domain's
and a person's own lists count for that recipient only, within the same 10
points.

Expressions run on Rust's regex engine, which takes linear time whatever the
pattern: a list cannot slow the server down. In exchange, look-around and
back-references are not supported, and an expression that matches an empty
text is refused, because it would match every message.

Compiled, one person's lists (own entries and subscribed lists together) may
take 16 MiB, the whole server's and each domain's 128 MiB. Plain words take
little; a big expression like `/\w{50}/` takes a lot. What does not fit any
more is left out, in the order the entries were added, and the log says so. A
change compiles only the lists of the scope it belongs to again, in the
background: mail arriving meanwhile is judged by the lists as they were.

Entries can be typed in one per line, or a whole list can be pasted, for
example an Rspamd map. Lines starting with `#` are skipped; the portal and
the command line report what was added, what was already on the list and which
lines could not be used, and why.

A list can also be subscribed to by link. The server fetches it right away and
then every day, only over https, only from public addresses, without following
redirects, at most 1 MB, and only when it changed. Its entries replace those of
the last fetch; a fetch that fails or brings nothing usable keeps them. A
subscription can look in the subject only, for lists of spam subjects.

```sh
uwumail-server spam words add casino "web development" --points 3
uwumail-server spam words import bad_words.map --domain example.org
uwumail-server spam words subscribe https://lists.example.org/bad.map
uwumail-server spam words list [--account someone@example.org]
uwumail-server spam words remove 12
uwumail-server spam words unsubscribe 3
```

## Built-in lists

Lists the server fetches itself, each of which can be switched off under
*Server → Spamfilter* or in the config file (`[spam.feeds]`). Fetching means
the server contacts these providers regularly, similar to asking blocklists.
The lists are not part of UwUMail: every server fetches them from their
providers under their terms.

| List | Provider | Fetched | Rule | Points |
| --- | --- | --- | --- | --- |
| Malware links (`urlhaus`) | [abuse.ch URLhaus](https://urlhaus.abuse.ch/api/) | hourly | `MALWARE_LINK`: a link in the message is a known malware address that is online | +10.0 |
| Malware attachments (`malware_bazaar`) | [abuse.ch MalwareBazaar](https://bazaar.abuse.ch/export/) | hourly | `MALWARE_ATTACHMENT`: an attachment's MD5 or SHA-256 was reported as malware in the last two days | +10.0 |
| Spam subjects (`bad_subjects`) | [mailcow](https://github.com/mailcow/mailcow-dockerized) | daily | counts like the server's word list, in the subject only | +2.5 each |
| Throwaway addresses (`disposable`) | [Rspamd](https://rspamd.com/) | daily | `DISPOSABLE_FROM`: the From domain or a parent of it is a throwaway service | +1.5 |
| Freemail providers (`freemail`) | [Rspamd](https://rspamd.com/) | daily | `FREEMAIL_REPLYTO`: replies are meant to go to a freemail address although the sender has none | +2.0 |
| Link shorteners (`redirectors`) | [Rspamd](https://rspamd.com/) | daily | `LINK_SHORTENER`: a link goes through a shortener or redirector | +0.5 |
| Address origins (`ip2asn`) | [IPtoASN](https://iptoasn.com/), public domain (PDDL 1.0) | weekly | none: country and network operator in the [honeypot's log](honeypot.md#what-is-recorded) | – |

- **abuse.ch** needs one's own Auth-Key from
  [auth.abuse.ch](https://auth.abuse.ch/). Its
  [terms](https://abuse.ch/terms-of-use/) allow free use for non-commercial
  purposes only; commercial use needs a paid subscription. Without a key the
  two lists stay off. The key is stored like a password and only goes into the
  download address.
- **mailcow's** list is only reachable over plain http. So that a changed list
  cannot sort ordinary mail into Junk, expressions that match everyday subjects
  ("Hallo", "Rechnung September", …) are dropped when it is read.
- **Links** are never opened: `LINK_SHORTENER` only looks at the host name.
  Reading a malware address list compares whole addresses, without the part
  after `#`.
- **IPtoASN** (about 11 MB) is fetched only while the honeypot has a decoy or
  bait. Addresses are looked up in the downloaded file on this server; none is
  ever sent to the provider. The file lies in `cache/` of the data directory
  and is not in backups.

A fetch that fails, or brings no usable entries, keeps the values of the last
good one and is tried again an hour later. The portal shows for each list how
many entries it holds, when it was fetched and why it failed, with a button to
fetch it now; `uwumail-server spam feeds` shows the same.

## Headers

Every scored message gets two headers, so a mail app can filter on them and a
curious person can see why a message ended up where it did:

```
X-Spam-Score: 7.0
X-Spam-Status: Yes, score=7.0 required=5.0 tests=DMARC_FAIL,SPF_FAIL,NO_AUTH,NO_REVERSE_DNS
```

`X-Spam-Score` and `X-Spam-Status` a message brings along are always removed,
also when the filter is off or did not look, and so are `Authentication-Results`
in this server's name; that goes for mail submitted by local people as well.
Only what this server wrote is left for mail apps and the AI spam check.

With the virus scanner on, every message that is taken also says whether
anyone looked at it:

```
X-Virus-Scanned: yes (ClamAV)
```

The server log in the portal shows the score and the rules for every
received, held back and refused message.

## Blocklists and your DNS resolver

Blocklists are asked through the system resolver. Spamhaus does not answer
queries that arrive through big public resolvers such as Google Public DNS: it
replies with a "you may not ask" code (127.255.255.x), which the filter treats
as no answer. If the server uses such a resolver, Spamhaus ZEN and DBL never
count. DBL is asked about link domains only, never about IP addresses, which it
does not support.
A local resolver that asks the authoritative servers itself (for example
Unbound, or the one in your router if it does not forward to a public
resolver) fixes that.

Spamhaus allows small, non-commercial servers to use its public lists for
free. Bigger or commercial setups need Spamhaus' own terms; UwUMail Server
cannot use their paid query service yet. Turn `spam.blocklists` off if that
applies to you.

## SURBL and URIBL

Two more lists of link domains, [SURBL](https://surbl.org) (`multi.surbl.org`)
and [URIBL](https://uribl.com) (`multi.uribl.com`), are **off by default**.
Switch them on with `spam.uri_blocklists` (or `UWUMAIL_SPAM__URI_BLOCKLISTS=true`)
or in the portal under *Server → Spamfilter*, next to the other blocklists. Before you do:

- Both are free only for small, non-commercial servers; everything else needs
  their paid data feeds, which UwUMail Server does not use.
- Neither answers queries that arrive through public resolvers such as
  Google's 8.8.8.8 or Cloudflare's 1.1.1.1, and both refuse servers that ask
  too much. The same local resolver as for Spamhaus (see above) helps.

Each list is asked about the registrable domain of every link
(`click.mailer.example.com` becomes `example.com`), at most 8 domains per
message, and answers are reused for an hour. Their answer is a bit mask, and
each bit is a sub-list with its own rule: SURBL's phishing, malware, abuse and
cracked-site lists, URIBL's black, red and grey lists (see the table above).
A "your query was refused" answer — URIBL's 127.0.0.1, or SURBL's with the
lowest bit set, like 127.0.0.255 — is never a listing: it counts nothing and
is logged once as a warning, so you can find out why the lists never fire.

## Settings

All of these can be changed in the portal under *Server → Spamfilter*,
together with checking senders and following `p=reject`, or in the config
file:

```toml
[spam]
enabled = true              # score mail from other servers
blocklists = true           # ask Spamhaus ZEN, SpamCop and Barracuda
uri_blocklists = false      # ask SURBL and URIBL about link domains, see above
bayes = true                # the learning filter
junk_score = 5.0            # from here on: Junk
greylist_score = 2.0        # from here to junk_score: hold back once
greylist_delay_secs = 300   # how long a held-back sender waits
# reject_score = 15.0       # refuse from here on; off unless set

[spam.feeds]
urlhaus = true              # built-in lists, see above
malware_bazaar = true
bad_subjects = true
disposable = true
freemail = true
redirectors = true
ip2asn = true               # whose network an address is in, for the honeypot's log
# abuse_ch_key = "..."      # from auth.abuse.ch, non-commercial use only
```

The server refuses thresholds in the wrong order: `greylist_score` above
`junk_score`, or `reject_score` below it.

## Spam traps

An address that exists only to catch spam: nobody reads it, nobody is given it,
and it is never used to write to anyone. Whatever arrives there is spam by
definition, so the server learns from it without anyone marking anything —
straight into the whole server's [Bayes filter](#the-learning-filter-bayes).

Admins keep the list under *Server → Spamfilter* (`spam.traps`, one address per
line). A trap needs no mailbox and no account; it has to be on a domain of
ours and must not be an address that already gets mail here (that is refused,
and a real recipient always wins over a trap).

A trap answers exactly like a real address: the sender hears the same `250`.
One that said "no such mailbox" would be crossed off the spammer's list, and
then it would catch nothing. For the same reason two rules are set aside for
trapped mail:

* **It is never greylisted.** Greylisting works by sending a suspicious sender
  away in the hope that it never comes back — which is exactly what a trap must
  not do.
* **The score never turns it away.** A trap is there to collect the worst of
  what arrives, so `reject_score` does not apply to it.

What a virus scanner or a DMARC policy refuses stays refused. No amount of
learning material is worth keeping a virus for.

The message is learned and then let go: it reaches no mailbox, and nothing of
it is kept but what the [history](#headers) keeps of any message.

What a trap caught is also remembered for 30 days, so the same spam goes to
Junk for everybody else ([honeypot.md](honeypot.md), part A): the sending
network, the sender's domain (only the exact address at a freemail provider),
the link domains and a digest of the text. A later message that matches any of
these gets `SPAM_TRAP_LISTED`, worth the junk score: Junk, never refused on its
own. Every new catch starts the 30 days over. Senders anybody here has in an
address book or has written to are never put on the list and never matched
against it, and the message is not learned from either. Admins see the list,
and can take entries off it, under *Server → Security → Honeypot*.

Where to get such an address: an old one that only receives spam now does, and
so does a fresh one that is published nowhere. An address that was once real
and is still written to by people is a bad trap — it teaches the filter that
their mail is spam.

## Known limitations (security review)

These are left as they are on purpose, because their impact is low:

- **A provider that echoes a sender's parentheses into a comment, balanced again by the sender (0.22 R5 L-1, remainder).** An
  unbalanced `Authentication-Results` from another provider is now ignored, a method named twice keeps its worse result and
  a client address named twice counts as none. A sender who balances the parentheses themselves can still add a result
  that is not already present. This only matters if the provider writes unescaped sender text into a comment, and the
  sender can only add results that the provider's own results don't contradict.
- **A provider's client address written only in a comment is not read (0.22 R5 I-3).** The server then runs no SPF check of
  its own for that fetched mail and relies on the provider's results. This makes detection slightly weaker, but the
  server never trusts more because of it.
- **Mail stored before 0.22 counts as delivered by our SMTP (0.22 F-L3).** Migration 0074 sets
  `smtp_delivered` to 1 for every existing mail, so a copy someone put in by IMAP APPEND or import
  before the upgrade, with a forged header block of ours on top, is still read by the assistant.
  Mail stored from 0.22 on is marked by the path it came in by.
- **Mail between two local people counts as unchecked (info).** It goes through submission, not
  SMTP delivery, so the assistant sees no authentication for it and may show a phishing hint
  where none is needed. This fails safe.
- **Fetched mail counts as having no authentication results (0.22 L2).** A forged colleague that
  arrives through a fetched mailbox can still get the reduced history weight for mail without
  results, at most -1.5.
- **Mail from a colleague on the same server counts as having no authentication results (0.22 L3).**
  A real internal payment request can therefore be flagged as suspicious. This fails safe.
- **The reason check and the facts in the prompt use the unweighted history (0.22 L4).** A "known
  sender" reason can survive on a forged mail, but the verdict cannot become legitimate from it.
- **`EARLIER_IN_JUNK` is not weighted by authentication (0.22 L6).**
- **Domain signatures check `ifInState` before writing, not in the same transaction (0.22 webmail WF-3).** Two saves in the
  same instant can still overwrite each other. The signatures belong to the person, and only their own sessions write them.

