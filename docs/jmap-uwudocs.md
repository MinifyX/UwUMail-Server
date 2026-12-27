# JMAP extension: filing documents (UwUDocs, Paperless-ngx, Papra)

This extension connects a person's account to one place for documents (invoices, letters) and
files the mails and attachments they pick there: UwUDocs, the suite's document server,
Paperless-ngx or Papra. The names say UwUDocs because it came first; they stay for released apps.

## UwUDocs

UwUDocs shows a pairing code once ("Mit UwUMail verbinden"):

```text
uwudocs1:<base64url without padding of {"url", "key", "token", "intake"}>
```

`url` is UwUDocs' address, `key` its transport public key (hex, 32 bytes), `token` an intake
token and `intake` the owner's intake public key (hex, 32 bytes). The server keeps the token
sealed like other secrets (`Store::seal_secret`).

Each file goes to UwUDocs' intake, as UwUDocs' own scanner agent does it:

1. `IntakeHead {filename, content_type, created_at, source?}` is framed with the bytes and sealed with
   HPKE (X25519, HKDF-SHA256, ChaCha20-Poly1305) to the intake key. UwUDocs stores it sealed
   and reads it only once the owner logs in. `source` names the origin with JMAP ids,
   `uwumail:<emailId>` or `uwumail:<emailId>/<blobId>`; it is left out when unset, and UwUDocs
   versions that do not know it ignore it.
2. That goes as `POST /api/intake` with `X-Intake-Token` inside a request sealed to the transport
   key, posted to `{url}/api/sealed`. The reply must open with the key of that request.

So the token can only add files, never read anything, and a proxy or plain `http://` sees only
ciphertext and cannot answer in UwUDocs' place. `http://` is therefore allowed (an internal
address); `https://` checks certificates as usual. Addresses in the local network work without the
admin's switch, but never the server itself or link-local addresses. Requests take the way out set for
the assistant (`[egress] assist`), and errors do not say why an address could not be reached. Limits: 100 MiB per file, 10 s to connect,
120 s per request.

The crate `uwudocs-link` holds a copy of UwUDocs' crypto and wire format
(`uwudocs-crypto/src/{lib,transport}.rs`, `uwudocs-core/src/wire.rs` in UwUDocs); a change there has to be
made here as well.

## Paperless-ngx and Papra

Both take an address and a token, sealed like UwUDocs' and used against their official APIs:

| | Paperless-ngx | Papra |
| --- | --- | --- |
| Token | the person's API token (`Authorization: Token …`) | an API key with `documents:create` (`Bearer …`) and the organization's id |
| Check on connecting, only reads | `GET /api/statistics/` | `GET /api/api-keys/current`, and `GET /api/organizations/{id}` if the key has `organizations:read` |
| Filing | `POST /api/documents/post_document/` with `document` and `created` | `POST /api/organizations/{id}/documents` with `file` |

- **Addresses**: `https://` on the internet, and private networks or `http://` there only with the admin's
  switch *Document services may be in the local network* (*Settings → Extra services*,
  `filing.allow_private`, off by default). It has nothing to do with the switch for people's own AI
  providers; an installation that had that one on when this one came starts with this one on too. On, everyone with an
  account can make the server send requests to addresses in its local network, never to the server itself or
  link-local addresses. UwUDocs does not need it. Redirects are not followed, answers are read up to 1 MiB, and what
  a service answered never appears in an error.
- **Whole mails** go to Paperless-ngx only when its mail parsing (Tika and Gotenberg) is on. Without it
  the refusal says so; attachments work either way. A mail that does not start with `Received:` gets an
  empty `Return-Path:` line in front, or Paperless-ngx would take it for plain text.
- **Duplicates** count as filed and answer `alreadyFiled`. Papra says so at once. Paperless-ngx 3
  refuses them only with `PAPERLESS_CONSUMER_DELETE_DUPLICATES` on and otherwise keeps both. It reads a
  file only after taking it, so the server watches `GET /api/tasks/` for a few seconds; a failure after
  that, or when the token may not see tasks, shows only in Paperless-ngx.
- Whether a Paperless-ngx token may add documents shows only when the first file goes there.

## Capability

`urn:uwumail:jmap:uwudocs`: in `capabilities` `{"maxSizeFile": 104857600, "kinds": ["uwudocs", "paperless",
"papra"]}`, in the account's `accountCapabilities` an empty object. A server without `kinds` knows
only UwUDocs. The methods work on the own account only.

## UwUDocs/get

Answers `{accountId, connected, kind, url, organizationId, lastError, lastSentAt}`; `kind` is `uwudocs`,
`paperless`, `papra` or null, `organizationId` Papra's or null, `lastSentAt` a UTCDate or null, `lastError` the last failure as a German sentence. The token never comes back.

## UwUDocs/set

One connection per account; a new one replaces the old. One of:

- `{code}`: a pairing code, connects UwUDocs, or connects it again with a new code;
- `{kind: "paperless", url, token}`;
- `{kind: "papra", url, token, organizationId}`;
- `{url}`: another address for the same UwUDocs, e.g. an internal one. Not for the others: their
  stored token never goes to a new address, connecting again needs it;
- `{disconnect: true}`: removes the connection.

Answers like `UwUDocs/get`. Input or a connection that does not work is an `invalidArguments` whose
description says why, in German; nothing is changed then.

## UwUDocs/send

`{emailId, blobId?, again?}`: with `blobId` (an attachment's, as `/jmap/download` takes it, and of this
mail) that attachment, otherwise the whole message as `<subject>.eml` (`message/rfc822`). The
document's date is the mail's `receivedAt`. Answers `{sent: true}`. What went there already
is refused with `alreadyFiled` unless `again: true`. Not connected is
`forbidden`; when the service refuses or cannot be reached, `serverFail` with a German description
(also kept as `lastError`).

## UwUDocs/filed

`{emailIds?}`: what went to the connected service, of these mails or, without `emailIds`, of the whole
account; without a connection what went to any.
Answers `{accountId, list: [{emailId, blobId, filedAt}]}`; `blobId` is the attachment's (as in
`Email/get`'s `attachments`) or null for the whole mail, `filedAt` a UTCDate. Unknown ids are
left out.

What went there is noted per service and mail part (table `uwudocs_sent`) and goes with the mail, and with the
account. Disconnecting keeps it: the files are still there, and connecting again must not send
them twice.
