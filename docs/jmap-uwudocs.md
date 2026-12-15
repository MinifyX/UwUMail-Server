# JMAP extension: UwUDocs

UwUDocs is the suite's document server (invoices, letters). This extension connects a
person's account to their UwUDocs and files mails and attachments there: by hand, and the
receipts the server recognises ([jmap-receipts.md](jmap-receipts.md)) by themselves when that
is switched on.

## How files get there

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
address); `https://` checks certificates as usual. Limits: 100 MiB per file, 10 s to connect,
120 s per request.

The crate `uwudocs-link` holds a copy of UwUDocs' crypto and wire format
(`uwudocs-crypto/src/{lib,transport}.rs`, `uwudocs-core/src/wire.rs` in UwUDocs); a change there has to be
made here as well.

## Capability

`urn:uwumail:jmap:uwudocs`: in `capabilities` `{"maxSizeFile": 104857600}`, in the account's
`accountCapabilities` an empty object. The methods work on the own account only.

## UwUDocs/get

Answers `{accountId, connected, url, serverKey, autoReceipts, lastError, lastSentAt}`;
`serverKey` is UwUDocs' pinned transport public key (hex, 32 bytes; public, null when not
connected), so a client can reach UwUDocs at `url` itself and pin that key. `lastSentAt` is a
UTCDate or null, `lastError` the last failure as a German sentence. The token never comes back.

## UwUDocs/set

Arguments, all optional: `code` (a pairing code; connects, or connects again with a new code,
keeping `autoReceipts`), `url` (another address for the same UwUDocs, e.g. an internal one),
`autoReceipts` (boolean), `disconnect` (true removes the connection). Answers like
`UwUDocs/get`. A code or address that does not work is an `invalidArguments` whose description
says why, in German; `url` or `autoReceipts` without a connection, too.

## UwUDocs/send

`{emailId, blobId?, again?}`: with `blobId` (an attachment's, as `/jmap/download` takes it, and of this
mail) that attachment, otherwise the whole message as `<subject>.eml` (`message/rfc822`). The
document's date is the mail's `receivedAt`. Answers `{sent: true}`. What went there already
(by hand or by itself) is refused with `alreadyFiled` unless `again: true`. Not connected is
`forbidden`; when UwUDocs refuses or cannot be reached, `serverFail` with a German description
(also kept as `lastError`).

## UwUDocs/filed

`{emailIds?}`: what went to UwUDocs, of these mails or, without `emailIds`, of the whole account.
Answers `{accountId, list: [{emailId, blobId, filedAt}]}`; `blobId` is the attachment's (as in
`Email/get`'s `attachments`) or null for the whole mail, `filedAt` a UTCDate. Unknown ids are
left out. One call gives a client the marks for its receipts list.

What went there is noted per mail part (table `uwudocs_sent`) and goes with the mail, and with the
account. Disconnecting keeps it: the files are still in UwUDocs, and connecting again must not send
them twice.

## Receipts by themselves

With `autoReceipts` on, a receipt recognised at delivery is filed in the background: its PDF
attachments, or the whole mail when it has none. Each part of a mail goes only once (table
`uwudocs_sent`, also for what was sent by hand). Network errors and busy answers are tried
again after a minute and after ten; what fails in the end shows as `lastError`. Receipts found by
the look back over older mail are not filed.
