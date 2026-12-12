# JMAP extension: recipient limits

While someone writes, a client asks how large a message each recipient's server
takes and warns as soon as the attachments are too big, instead of the mail
bouncing after sending. It implements the OMXP draft capability
`urn:omxp:params:jmap:limits` (omxp-spec `spec/05-jmap.md` §1,
`spec/02-limits.md` §6) under UwUMail's own name until the draft is settled.

## Capability

`urn:uwumail:jmap:limits` in the session's `capabilities` and in the
`accountCapabilities` of mail accounts:

```json
"urn:uwumail:jmap:limits": { "maxAddresses": 100 }
```

## Recipient/limits

Arguments: `accountId`, `identityId` (accepted, not used yet) and `addresses`,
at most `maxAddresses` strings (`requestTooLarge` beyond).

```json
["Recipient/limits", {
  "accountId": "a1",
  "list": [
    { "address": "nyu@example.org", "transport": "local", "maxMessageSize": 52428800 },
    { "address": "bob@example.net", "transport": "smtp", "maxMessageSize": 36700160, "source": "smtp-size" },
    { "address": "carol@example.com", "transport": "smtp" }
  ],
  "notFound": ["kein-at"]
}, "0"]
```

| Property | Meaning |
| --- | --- |
| `transport` | `"local"`: a domain of this server; `"smtp"`: everything else |
| `maxMessageSize` | bytes, only when known. For `local` this server's `smtp.max_message_size` |
| `source` | `"smtp-size"` when the size is what the other server announced |

`notFound` holds the strings that are no address. An entry without
`maxMessageSize` means "not known", never "no limit": the client warns only
about what it knows.

## How the server finds out

- **Other servers:** `EHLO` at the domain's first MX host and the `SIZE` it
  announces (RFC 1870), then `QUIT`. Never `VRFY`, `RCPT TO` or anything else
  that asks about an address, so the other side learns nothing about who is
  being written to. The connection leaves the way delivery does (gateway
  included) and, like delivery, never to private addresses unless
  `delivery.allow_private_mx`.
- **Cache:** per domain, a size for 24 hours, "nothing found" for an hour. One
  domain is asked at most that often, whoever asks.
- **Limits:** at most 4 servers asked at a time, and one account makes the
  server ask at most 200 new servers per hour; past that the answer is "not
  known".
- **Wait:** the call returns after at most 2 seconds. A server that is slower
  is still asked, and the next call knows.
- **Relay or route:** when mail leaves through `delivery.relay` or a route for
  the domain, nothing is asked and the size is not known.
