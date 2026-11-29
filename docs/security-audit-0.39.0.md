# Security audit — 0.39.0, spam weights, learning limits, the one look back (migration 0101)

Scope: the change since 0.38.2 on `feat/spam-overhaul`. That is the weights in `crates/uwumail-smtp/src/spam.rs`, `spam/uri_lists.rs` and `fetched.rs`, `convicted` and `bayes_points` in `spam.rs`, `takes_more_ham` in `spam/bayes.rs` and its use in `inbound.rs`, the new `spam/recheck.rs` with `delivered_in_inboxes` and `count_as_junk` in `crates/uwumail-store/src/spam_log.rs`, migration 0101, and the additions to `spam/phishing.rs`.

Done with Claude, not an independent firm; it reads the code and does not replace a penetration test. Nothing was run for the review; the fixes were tested afterwards.

## Summary

| Severity | New | Fixed | Accepted / open |
|---|---|---|---|
| High | 0 | 0 | 0 |
| Medium | 1 | 1 | 0 |
| Low | 2 | 1 | 1 |
| Info | 2 | 0 | 2 |

The threat model is the one in `docs/security-audit-0.38.0.md`: a stranger controls everything in an unauthenticated mail.

## Findings

### S-1 — The look back booked a sender as junk by one person's limit (medium, fixed)

- **Where:** `run_recheck` in `spam/recheck.rs`.
- **Cause:** mail was moved by the account's own Junk limit and with the learned rules counted, and every moved mail was then booked as junk for its sender. Reputation is shared by the whole server, so one account with a very strict limit would have marked a sender for everyone, and learned points would have fed back into reputation. Mail whose move failed was booked as well.
- **Fix:** mail is still moved by the person's limit, but only mail that reaches the server's `junk_score` without the learned rules counts for the sender, as at delivery, and only when its move succeeded.

### S-2 — A log entry without recipients skipped the allowed senders (low, fixed)

- **Where:** `allowed` in `spam/recheck.rs`.
- **Cause:** an empty or unreadable recipient list left no domain to ask the lists for, so the answer was "not allowed" and the mail could be moved.
- **Fix:** such mail stays where it is, as when the lists cannot be read.

### S-3 — The look back matches mail to the history by content alone (low, accepted)

- **Where:** `delivered_in_inboxes` in `spam_log.rs`.
- **Cause:** a byte-identical copy of a delivered message in another account's inbox (imported or fetched) is weighed by the hits of that other delivery, the sending address included.
- **Why accepted:** a stranger cannot aim this at someone's real mail, because the bytes have to match, and the look back runs once. Marked as a shortcut in the code.

### S-4 — Mail taken out of Junk over IMAP can go back once (info, accepted)

- **Where:** `delivered_in_inboxes`.
- **Cause:** only `$notjunk` protects a message. A move out of Junk over IMAP does not set it, but such mail has no "delivered" entry unless it was first delivered to the inbox, marked and moved back.
- **Why accepted:** rare, one time, and the mail is in Junk, not gone.

### S-5 — Learning spam by itself from 8 points instead of 12 (info, accepted)

- **Where:** `AUTOLEARN_SPAM` in `spam.rs`.
- **Cause:** a stranger whose mail scores 8 on its own merits teaches the server its wording a little sooner. Copied text of real mail could go along.
- **Why accepted:** the Bayes ceiling for DMARC-passing mail from known good senders is unchanged, marks by hand weigh as before, and the server's knowledge was so one-sided before (hardly any spam learned) that the filter did nothing.

## Checked and fine

- No `unwrap` or indexing in the new code; unreadable history falls back to empty and is skipped.
- The marker stays when the history cannot be read, and a second run finds nothing: moved mail has left the inbox and `rebook_verdict` does nothing for an unchanged verdict.
- The history is capped (200,000 rows, 30 days); limits are read once per account.
- New SQL uses parameters only.
- Taking the From as vouched for in `allowed` can only leave mail where it already is.
- Dropping the learned bonuses only touches mail that is at `junk_score` on its own evidence.
- `amazonmusic.com` is Amazon's; the new German phrases only add points.

## Dependencies

`cargo audit` reported new advisories while this release was open. lettre 0.11.24, url 2.5.9 and curve25519-dalek 5.1.0 close
the ones that reach the server (RUSTSEC-2026-0560 to -0565, -0592, -0620). Four more in zip 8 (RUSTSEC-2026-0545
to -0548) are fixed only in zip 9, which mail-auth cannot take yet; they are ignored in
`.cargo/audit.toml` with the reason: zip is built with deflate alone and reports are read from memory.
