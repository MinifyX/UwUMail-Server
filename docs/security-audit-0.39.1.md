# Security audit — 0.39.1, the Spam-Netz hub may sit in the local network

Scope: the change since 0.39.0 on `fix/spamnet-lan`: `Egress::dialer` in `crates/uwumail-smtp/src/egress.rs` gives requests for `Purpose::SpamNet` the reach `Reach::Lan` instead of `Reach::Public`.

Done with Claude, not an independent firm; it reads the code and does not replace a penetration test.

## Summary

| Severity | New | Fixed | Accepted / open |
|---|---|---|---|
| High | 0 | 0 | 0 |
| Medium | 0 | 0 | 0 |
| Low | 0 | 0 | 0 |
| Info | 1 | 0 | 1 |

## Findings

### SPAMNET-LAN-1 (Info, accepted): the hub's name may lead into the local network

Place: `Egress::dialer`, used by `spam/spamnet.rs` through `Egress::json_request`.

Cause: the guard against requests into the own network refused a hub whose name resolves to a private address, which is the normal case for a hub in the same house behind split DNS.

Why this is acceptable: the only caller with this purpose is the Spam-Netz client, and the address it asks is `spamnet.url`, which only an admin sets (config file or admin settings). No mail content and no user input chooses where the request goes. `json_request` still demands https, the certificate is checked against the public roots, redirects are answered and not followed, and the answer is capped. `Reach::Lan` adds private, CGNAT and unique-local addresses only; loopback, link-local (cloud metadata) and the unspecified address stay refused. The same reach is already in use for a UwUAuth the admin names.

What an admin can now do that they could not before: point the server at an https service in the local network and see whether it answers. An admin can already do that with the AI assistant's provider address.
