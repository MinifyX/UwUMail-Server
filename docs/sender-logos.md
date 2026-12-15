# Sender logos

Next to mail from a company the webmail and the apps show its logo: the BIMI logo the domain
publishes, or else its website's icon. The server fetches and keeps both
([jmap-remote.md](jmap-remote.md#company-logos)), so the company never learns who reads its mail.
This page is about *when* a mail may show one. A logo looks like a seal; a forged From must not
borrow it.

## Order

For one sender the picture is, from the top: the UwUMail icon for the server's own system mail,
then the person-pictures of [jmap-remote.md](jmap-remote.md#sender-pictures) (contact photo, people
here, Face, Libravatar, our domains' logos), then **BIMI**, then the **website icon**, then the
initials (the blob).

## What a mail must pass

Asked for one mail (`pictureUrl` with `&message=<emailId>`), the server reads that mail's own
`Authentication-Results`, the one it wrote at delivery, the way the code autofill does
(`uwumail_assist::logo_gate`):

| Logo | The mail must have | The domain must have |
|---|---|---|
| BIMI | DMARC `pass` | `default._bimi` with an `https` `l=`, a single DMARC record with `p=quarantine` or `p=reject`, `pct=100` (or none), no `sp=none` |
| Website icon | a passing DKIM signature whose `d=` has the registrable domain of From (relaxed alignment), and DMARC `pass` if the domain publishes a record | a start page at `https://<domain>/` or `https://www.<domain>/` that stays on the domain, or `/favicon.ico` |

Anything else, and any mail not stored by this server's SMTP (IMAP `APPEND`, import), gets no
company logo. A mail that allows neither asks nobody outside.

- **Shop mail through a sending service** (`pictureAddress`, an address of the mail's Reply-To):
  only by the same rule the clients pick it with, decided here: From at a listed sending service
  (`crates/uwumail-jmap/src/sending-services.txt`), the sender's name carrying the shop's domain
  name, no mail provider. Then the shop's website icon shows when the service's own DKIM signature
  held for its From domain; never its BIMI logo, since the service's signature doesn't vouch for
  the brand.
  Asked for the service's own From with `message=`, the server finds the shop itself: the Reply-To
  by that rule, else the first link in the mail to a domain the sender's name carries ("fainz®" and
  `https://fainz.de/`), else the Reply-To of another mail of the same parcel (the shop's order
  confirmation). Without a shop there is no picture; the clients show a parcel. A listed sending
  service never gets its own logo.
- **A person's Libravatar picture** comes from outside too, so for one mail it shows only when that
  mail passed DMARC or carries a DKIM signature aligned with its From (`bimi` or `website` above),
  and never for a shop's Reply-To address. Contact photos, people here and Faces (already DKIM-bound
  to the domain) are not gated (security-audit-0.51.0 SL-5).
- `message=none` (or any id that is no mail of the account) asks for no company logo and no
  Libravatar picture; contact photos and people here still: for a mail the server can't check,
  like one fetched over IMAP.
- **Logos never come from the mail itself**: no embedded pictures, no `cid:`, no remote images.
- Without `message`, `pictureUrl` answers as before (composer, contacts, "take the company logo"):
  there is no mail there whose From could be forged.

## Fetching

- Only the registrable domain is asked, never for mail providers, through the egress (public
  addresses only, no private, loopback or link-local ones; proxy when one is set). DNS goes out
  directly.
- BIMI: the SVG (at most 64 KB) is cleaned to SVG Tiny PS by the same code that cleans our own
  domains' logos (`uwumail_smtp::bimi::tiny_ps`): no scripts, event attributes, `foreignObject`,
  links, `<use>` of anything outside, CSS `url()`, embedded pixel pictures. What it refuses is no
  logo. An SVG website icon is cleaned the same way; pixel icons (PNG, JPEG, GIF, WebP, ICO, at
  most 256 KB) are known by their first bytes.
- Redirects: a start page or `/favicon.ico` that ends up on another registrable domain gives no
  icon (`www.` and other subdomains are the same domain). An icon the page links on a CDN is fine.
- Kept in memory for the whole server: a logo for a week, "none" for a day.

## Answer

The picture comes with `X-Picture-Kind`, `X-Picture-Domain` and, for a company's logo,
`X-Picture-Source: bimi` or `website`; always with `X-Content-Type-Options: nosniff`,
`Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; sandbox` and
`Content-Disposition: attachment`.

## Not (yet)

- **Verified marks**: the `a=` certificate (VMC/CMC) is not checked, so no logo is marked
  verified. That needs the mark certificate roots and the logotype hash compared with the SVG.
- `BIMI-Selector` headers: always `default._bimi` of the registrable domain.
- Pixel icons are not scaled to one size.

## Tests

`crates/uwumail-smtp/src/pictures.rs` (DMARC policy, SVG cleaning with hostile SVGs, redirects
off the domain, cache), `crates/uwumail-assist/src/rescan.rs` (which mail may show which logo),
`crates/uwumail-jmap/tests/integration/pictures.rs` (`message=`, end to end).
