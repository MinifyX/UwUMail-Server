# Security audit — honeypot (decoys, spam traps, bait links), 0.59.0

A dedicated pass over the whole honeypot as it stood on main at 0.58.0 (five lenses: authentication
boundary, IP block, fake-mailbox containment, spam traps, portal and bait links), each finding
checked by an independent reviewer. All confirmed findings are fixed in 0.59.0; the fix branches
got a second review, whose findings are fixed too. Details of the behaviour: docs/honeypot.md.

## Findings (all fixed)

- **medium** (auth-boundary) An LDAP user who has no account yet is sent into the decoy instead of their real first login. Location: crates/uwumail-store/src/honeypot/mod.rs:197 (taken), crates/uwumail-web/src/routes/auth.rs:108-126 (login order), crates/uwumail-web/src/routes/external_login.rs:128-151 (ldap_account), crates/uwumail-store/src/security.rs:851 (mail ports).
- **low** (auth-boundary) A decoy that a later real account hid becomes active again after that account is deleted. Location: crates/uwumail-store/src/honeypot/mod.rs:255-279 (honeypot_trap and taken, checked at lookup time); crates/uwumail-store/src/directory.rs:851 and crates/uwumail-store/src/moves.rs:819 (DELETE FROM accounts); account creation does not touch honeypot_decoys or honeypot_baits.
- **low** (auth-boundary) A honeypot block does not end IMAP, SMTP or ManageSieve sessions that are already open. Location: crates/uwumail-store/src/security.rs:729-747 (live_login), crates/uwumail-imap/src/session.rs:575-590 (login_holds), crates/uwumail-imap/src/managesieve.rs:675; SMTP submission keeps `self.account` for the whole connection.
- **medium** (ip-block) A decoy login from a shared public address locks every real user behind it out for 30 days. The F-2 fix does not cover this case.. Location: crates/uwumail-store/src/honeypot/mod.rs:417-426 (honeypot_block) and :475-484 (is_honeypot_blocked_at).
- **medium** (ip-block) An admin behind a blocked address cannot reach the unblock page, and there is no other way to unblock. Location: crates/uwumail-web/src/session.rs:58 (Session extractor), crates/uwumail-web/src/routes/auth.rs:155/210, crates/uwumail-web/src/routes/honeypot.rs:100-110 (unblock), honeypot/mod.rs:421 (comment 'The admin's own networks are never blocked').
- **medium** (ip-block) A correct password from a blocked network counts as a wrong password against the account everywhere. Location: crates/uwumail-store/src/security.rs:782-786 (honeypot_gate returns MailAuthDenied::Invalid); callers crates/uwumail-imap/src/session.rs:723, crates/uwumail-smtp/src/inbound.rs:1206, crates/uwumail-jmap/src/auth.rs:378 (JMAP+DAV), crates/uwumail-jmap/src/token.rs:83-87, crates/uwumail-imap/src/managesieve.rs:~643.
- **medium** (ip-block) The MCP endpoint (/mcp) ignores honeypot blocks. Location: crates/uwumail-mcp/src/lib.rs:236-269 (authorize).
- **low** (ip-block) The OAuth token and app-password endpoints still issue credentials to a blocked network. Location: crates/uwumail-web/src/routes/oauth.rs:524-575 (token: refresh_token / authorization_code) and :733-800 (app_password).
- **low** (ip-block) The honeypot block list and its in-memory map grow without limit, and the admin overview returns every block. Location: crates/uwumail-store/src/honeypot/mod.rs:417-450 (honeypot_block), :456-467 (restore), :488-505 (honeypot_blocks_at, no LIMIT), crates/uwumail-web/src/routes/honeypot.rs:42; migration 0107 honeypot_blocks.
- **high** (containment) Fake store is never garbage-collected, so a decoy session can fill the server's disk. Location: crates/uwumail-server/src/serve.rs:422 and 570 (collect_garbage runs only on the main store); crates/uwumail-store/src/blobs.rs:182-202; crates/uwumail-store/src/honeypot/mod.rs:774 (open_decoy); crates/uwumail-smtp/src/submission.rs:631 (enqueue into the fake queue).
- **low** (containment) Decoy IMAP/SMTP sessions get the full 50 MB APPEND/DATA buffer although the fake account only has 10 MB. Location: crates/uwumail-imap/src/session.rs:334 (APPEND literal limit = self.imap.max_append) and :698/:711 (APPENDLIMIT advertised); crates/uwumail-smtp/src/inbound.rs:1235-1243 (decoy MAIL skips the SIZE check).
- **low** (containment) JMAP over WebSocket and EventSource inside the fake mailbox are neither logged nor held by the session cap. Location: crates/uwumail-server/src/honeypot.rs:112-147 (switch: the slot `_slot` and the log line only cover the request that returns the response).
- **low** (containment) Fake accounts are trivially recognisable by their id (a1000000001). Location: crates/uwumail-store/src/honeypot/mod.rs:41 (FIRST_ACCOUNT_ID = 1_000_000_000); shown via crates/uwumail-jmap/src/ids.rs:6 (accountId) and crates/uwumail-web/src/routes/auth.rs:36 (session_body account.id).
- **medium** (spam-traps) Second-catch rule for link/digest keys is defeated by one message to two traps (or the same attacker twice). Location: crates/uwumail-smtp/src/inbound.rs:2075-2090 (per-recipient note_trap_catch), crates/uwumail-store/src/honeypot/traps.rs:104 (hits = hits + 1) and :128 (hits >= 2).
- **medium** (spam-traps) A single signed mail to a trap blocks the sender's whole domain server-wide, e.g. after a bot or attacker signs the trap up at a shop. Location: crates/uwumail-smtp/src/spam/traps.rs:105-114 (domain key), crates/uwumail-store/src/honeypot/traps.rs:126-128 (domain counts from the first catch).
- **low** (spam-traps) With the freemail feed off or not yet downloaded, one signed mail blocks a whole freemail provider. Location: crates/uwumail-smtp/src/spam/traps.rs:18-35 (FREEMAIL builtin), :112-114.
- **low** (spam-traps) Spam trap address can shadow a real account, alias or forward and silently swallow its mail. Location: crates/uwumail-web/src/settings.rs:250-273 (is_one_address only), crates/uwumail-smtp/src/inbound.rs:1376 (trap check runs before resolve_recipient/forward lookup).
- **low** (spam-traps) Bayes learns every unauthenticated trap catch with no rate or source limit. Location: crates/uwumail-smtp/src/inbound.rs:2084-2094.
- **low** (spam-traps) Match-time key truncation lets spam evade digest/link entries by adding filler links first. Location: crates/uwumail-store/src/honeypot/traps.rs:71 (usable -> truncate(12) also used by trap_listed), crates/uwumail-smtp/src/spam/traps.rs:116-130.
- **low** (portal-bait) A real user who mistypes into a decoy is silently locked out for 30 days, and so is everyone on their public IP. Location: crates/uwumail-store/src/honeypot/mod.rs:417 (honeypot_block), :289 (honeypot_grant), :694 (honeypot_suggestions).
- **low** (portal-bait) Honeypot HTTP paths write to the main store on every request, with no per-session cap (unlike IMAP). Location: crates/uwumail-server/src/honeypot.rs:169-180 (link), :147 (switch); crates/uwumail-web/src/routes/honeypot.rs:155 (fake_answer); crates/uwumail-store/src/honeypot/mod.rs:524-553 (honeypot_log).
- **low** (portal-bait) An attacker can flush the honeypot log and wipe the evidence of an earlier intrusion. Location: crates/uwumail-store/src/honeypot/mod.rs:35-36, :545-549.
- **low** (portal-bait) Honeypot data has no time-based retention. Location: crates/uwumail-store/src/migrations/0107_honeypot.sql (honeypot_events, honeypot_blocks); crates/uwumail-store/src/honeypot/mod.rs:488-512.

## Review of the fixes (all fixed)

- **medium** Migration number 0116 is already used by origin/feat/prm-channels (0116_prm_channels.sql, plus 0117_prm_suggestions.sql). Location: crates/uwumail-store/src/migrations/0116_trap_sources.sql, crates/uwumail-store/src/db.rs MIGRATIONS.
- **medium** The finding about one signed mail blocking a whole domain is only partly fixed. Location: crates/uwumail-store/src/honeypot/traps.rs note_trap_catch / trap_listed (domain kind); crates/uwumail-smtp/src/inbound.rs receive() network = spam::network_of(ip).
- **low** trap_block_sources gets one row per key for every new sending network: up to 12 rows per trapped message from a fresh /24 or /64. Location: crates/uwumail-store/src/honeypot/traps.rs note_trap_catch (INSERT OR IGNORE INTO trap_block_sources).
- **low** The new in-memory caps also apply to 'login' and 'block' lines. Location: crates/uwumail-store/src/honeypot/mod.rs may_log() / honeypot_log().
- **low** The honeypot check was also added to the RFC 7009 revoke endpoint. Location: crates/uwumail-web/src/routes/oauth.rs revoke() (~line 637).
- **low** The traps branch wrote its three bullets in German. Location: CHANGELOG.md ## Unreleased.
- **low** In both branches the new function was inserted between an existing doc comment and the function it documents. Location: crates/uwumail-imap/src/session.rs ~line 230 (max_append); also fix/honeypot-traps crates/uwumail-web/src/routes/settings.rs ~line 138 (check_traps).

## Refuted

- A decoy session learns the exact server version: `/healthz` already tells anyone.
