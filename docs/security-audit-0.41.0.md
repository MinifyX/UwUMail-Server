# Security audit — 0.41.0 (PRM, SpamNet removal, honeypot)

Scope: `git diff main...release/0.41.0`. This covers contact PRM (store, JMAP `urn:uwumail:jmap:prm`,
calendar markers, `uwuContact` filter, vCard blobs), the removal of SpamNet (migration 0103), and the
honeypot: spam traps, decoy logins on IMAP/SMTP-AUTH/JMAP/webmail/DAV, the fake mailbox, and blocks.

Done with Claude, not by an independent firm. It is an honest sweep, not a certificate. No exploit
code or payloads are written down.

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| Critical | 1 | 1 | 0 |
| High | 1 | 1 | 0 |
| Medium | 1 | 1 | 0 |
| Low | 3 | 1 | 2 |

## Findings

### F-1 · Critical · The server did not start after the update

`crates/uwumail-store/src/migrations/0108_trap_blocks.sql`

0105 and 0108 both created the index `contact_emails_email`. 0108 failed, so `Database::open`
failed on every install and every new database. This came in when the two feature branches were
merged.

**Fix:** removed the second `CREATE INDEX` from 0108.

### F-2 · High · One decoy login could lock out a whole network

`crates/uwumail-store/src/honeypot/mod.rs` (`honeypot_block`)

A decoy login blocks its network (/32, /64) for 30 days for real accounts. The only exception was
the admin's exempt networks. Behind a reverse proxy, NAT or CGNAT, one decoy login (decoy names
like admin@ are guessable) locked out everyone who shared that address, on purpose or not.

**Fix:** loopback, private, link-local, CGNAT and ULA addresses are never blocked. This uses the
same `public()` check the login limiter already uses. A reverse proxy must still pass the client
IP through, as before.

### F-3 · Medium · Forged senders and links could poison the trap list

`crates/uwumail-smtp/src/spam/traps.rs` (`keys`), `crates/uwumail-store/src/honeypot/traps.rs`
(`trap_listed`)

Domain and address keys came from the envelope and from an unsigned `From`. Link and text keys
counted after a single catch. One mail to a trap could therefore bury a shop's, a bank's or a
carrier's mail on the whole server for 30 days.

**Fix:**
- Sender keys only come from a `From` its domain signed for (`from_verified`).
- Link and digest keys only count once a trap has caught them twice.
- The sending network stays a key; it cannot be forged over TCP.

### F-4 · Low · The fake mailbox's session cap gave decoys away

`crates/uwumail-server/src/honeypot.rs`

Once the cap was full, decoy logins got 429, which real logins never get.

**Fix:** past the cap the request goes to the real handlers, which refuse a decoy like a wrong
password.

### F-5 · Low · open · `ContactEntry/get` with `ids: null` loads everything before cutting

`crates/uwumail-jmap/src/methods/contact_entry.rs`

The store returns up to 50,000 entries of the caller's own account, and only then are they cut
to 500. It only affects the caller's own account and is bounded. Accepted for now. The fix is a
`LIMIT` in the store query.

### F-6 · Low · open · PRM markers recognised by resource name

`crates/uwumail-jmap/src/methods/calendar_event.rs` (`prm_markers`)

A user can name their own CalDAV event like a PRM one and get a marker for it. This only touches
their own account and exposes no data. Accepted for now. The fix is a server-set flag.

## Checked and fine

- All PRM reads and writes are scoped to the logged-in account (`visible_card`, `VISIBLE`,
  `contact_cards`). Read-only sharees cannot change the vCard.
- A login that is a real account or address is never a trap (`taken()`, checked at login time).
- Decoys are isolated:
  - IMAP and SMTP switch to the fake store, and decoy mail never leaves (`Egress::nowhere`, no DNS).
  - The real JMAP router treats a decoy as an invalid login.
  - The decoy web cookie exists only in the fake store.
  - The admin honeypot routes need `Admin`.
- Log lines are cleaned (control and bidi characters removed, cut to 300 characters).
- Real and fake logins each do exactly one password hash.
- 0103 removes SpamNet, including its `config.overlay` keys, behind a `json_valid` guard.
