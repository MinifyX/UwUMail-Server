# Security audit — 0.39.2, mailings that carry a document

Scope: the change since 0.39.1 on `fix/catalog-spam`: the rule `MAILING_WITH_DOCUMENT` in `crates/uwumail-smtp/src/spam/attachments.rs` and five car makers in the brand list of `crates/uwumail-smtp/src/spam/phishing.rs`.

Done with Claude, not an independent firm; it reads the code and does not replace a penetration test.

## Summary

| Severity | New | Fixed | Accepted / open |
|---|---|---|---|
| High | 0 | 0 | 0 |
| Medium | 0 | 0 | 0 |
| Low | 0 | 0 | 0 |
| Info | 1 | 0 | 1 |

## Findings

### CATALOG-1 (Info, accepted): a sender chooses whether the rule applies

Place: `attachments::judge`.

Cause: the rule reads two headers and the attachment's file name, all of which the sender writes. Leaving out `List-Unsubscribe` and `Precedence: bulk`, or naming the file differently, avoids it.

Why this is acceptable: the rule only ever adds points, so nothing a sender writes makes a mail look better than before. Bulk senders that drop the unsubscribe header lose delivery at the large providers, which is why this advertising carries it. No new parsing: the headers come from the parser already in use, the file name goes through the existing `ending` and `shown` helpers, the attachment's content is not read, and the rule is recorded once per mail however many documents are attached.

The new brands use the existing matching and add no code path.
