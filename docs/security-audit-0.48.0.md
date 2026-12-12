# Security audit — autofill only on the From domain's DKIM, 0.48.0

A security pass over the code autofill change, branch `claude/code-autofill-dkim`, scope
`git diff v0.47.0...HEAD` (lockfiles left out) when it was taken. PR #109 then shipped in 0.47.1
first; its section below is kept as a second look at that code:

- Commit "Codes: autofill only on the From domain's own DKIM signature":
  `crates/uwumail-smtp/src/checks.rs` (`Verdict::dkim_aligned` with a DMARC record now
  `dmarc.dkim_result() == Pass`, without one the aligned signature as before),
  `crates/uwumail-store/src/verification.rs` (`find`: `autofill = auth.dkim_aligned`),
  `crates/uwumail-assist/src/rescan.rs` (`authenticity` from our own `Authentication-Results`),
  tests in `crates/uwumail-assist/tests/integration/rescan.rs`;
- Merge of PR #109 (portal information architecture): link and text changes in
  `crates/uwumail-web` (`alerts.rs`, `alert_texts.rs`, `health.rs`, `routes/*`, `vpn.rs`),
  `crates/uwumail-gateway` (pairing hint), and `web/src` (new pages `DeliveryPage`,
  `ServerSecurityPage`, `MaintenancePage`, redirect table `app/moved.ts`, routing in `App.tsx`).

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review only;
nothing was built or run for this pass. The DMARC behaviour was read in `mail-auth` 0.13.2
(`src/dmarc/verify.rs`), the version in `Cargo.lock`.

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| Low | 1 (AF-1) | 1 | 0 |
| Informational | 2 (AF-2, AF-3) | 2 | 0 |

Nothing High or Medium. The change narrows autofill: before, `autofill = dmarc_passed || dkim_aligned`,
so a DMARC pass on SPF alone was enough; now only DKIM is. Every place that reads
`Verdict::dkim_aligned` was checked for a wider meaning:

- `inbound.rs` `from_authentic` (`dmarc_passed || dkim_aligned || spf_aligned`, News and rules):
  with a record, the new `dkim_aligned` implies `dmarc.dkim_result() == Pass`, which already made
  `dmarc_passed` true. The disjunction is unchanged.
- `verification::find`: the guess gate (`dmarc_passed || dkim_aligned || spf_aligned`) is unchanged
  for the same reason; the signed-header path (`header_signed && dmarc_passed`) is untouched.
- Push and the per-sender share (`verification_codes.rs`: `announce` and `within_limit` key on
  `autofill`): fewer codes are pushed, none more.
- `submission.rs` (`dkim_aligned: own`, R30-01) and `verify_signatures` (fetched mail) are
  unchanged; fetched mail loses the `dmarc_passed` route to autofill, which only narrows it.

Forged results stay out: the re-scan reads only the topmost `Authentication-Results` above this
server's own `Received` line of mail its SMTP delivered (`trusted_headers`, `delivered_headers`), and
the new test with a foreign authserv-id holds. Multi-domain From (which `mail-auth` exempts from
DMARC) is refused by `from_fault` before the verdict.

The portal change adds no server route and no new API. The new links in alerts, health and mails are
string constants, the redirect table maps fixed old paths to fixed new ones (no value from the URL
goes into a target), and every new page sits behind the existing `role === "admin"` check in
`App.tsx`, in front of APIs that check the admin themselves. No open redirect, no path injection, no
new sink (`href` from data, `innerHTML`) in the diff.

## Threat model

1. **A sender on the internet** who wants a code or sign-in link offered for autofill under an origin
   that is not theirs: forged headers, a signature from a domain they control, a loose SPF record of
   a shared sending service, or a domain on a shared suffix.
2. **A third party the domain owner delegated a subdomain to** (an ESP signing as
   `d=esp.shop.example`) while the owner asks for strict alignment (`adkim=s`), as in R30-02.
3. **A signed-in non-admin** in the portal, for the IA change.

## Findings

### AF-1 — The re-scan ignores strict DKIM alignment again *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | AF-1 |
| Severity | Low |
| Component | `crates/uwumail-assist/src/rescan.rs` `authenticity` (`dkim_aligned`) |
| Attacker & preconditions | Threat 2. The From domain publishes DMARC with `adkim=s`; DMARC passes on SPF (envelope aligned with the From domain); a valid signature comes from another domain under the same registrable domain. |
| Cause | With a DMARC record the re-scan now sets `dkim_aligned` when `dmarc=pass` and *any* passing signer has the From's registrable domain (PSL, relaxed). Our `Authentication-Results` do not say on which method DMARC passed, so a pass on SPF plus a relaxed-aligned signer counts. Delivery itself uses `dmarc.dkim_result()`, which honours `adkim=s` and says no here. Before this commit the re-scan required `no_dmarc_record` for `dkim_aligned` (the R30-02 fix), so this partly undoes R30-02 for the re-scan. |
| Impact | A code from such mail of the last 24 hours is recorded with `autofill` at re-scan time, against the owner's strict policy; live delivery of the same mail does not. Dormant for now: `DETECTOR_VERSION` is still 2 (since 0.30.0), so servers that already ran that re-scan don't run it again until the detector version is raised. |
| Recommended fix | With a record, count only a signer that equals the From domain exactly: `dkim_aligned: if no_dmarc_record { any aligned } else { dmarc == "pass" && dkim_pass_domains.contains(from_domain) }`. That is never looser than delivery (a strict or relaxed DKIM pass on the From domain itself always aligns) and costs only relaxed cases in a one-off re-scan. Alternative: write the DKIM part of the DMARC verdict into our own results (e.g. a `policy.dkim=pass` property) and read that. Add a re-scan test: `dkim=pass header.d=esp.example.com; spf=pass smtp.mailfrom=…@example.com; dmarc=pass` for From `example.com` gives no autofill. |
| Status | fixed |

### AF-2 — With a DMARC record, alignment follows the DNS tree walk, the origin follows the PSL *(Informational, fixed)*

| Field | Content |
| --- | --- |
| ID | AF-2 |
| Severity | Informational |
| Component | `crates/uwumail-smtp/src/checks.rs` `verify` (`dkim_aligned` with a record) |
| Cause | `mail-auth` 0.13.2 implements DMARCbis: the organizational domain is found by a DNS tree walk; without `psd=` tags it is the shortest name with a record (`organizational_domain` → `walk.last()`). When a public suffix (notably a private PSL entry for shared hosting) publishes a DMARC record without `psd=y`, every tenant's signature aligns with every other tenant's From under relaxed alignment. The code's origin, however, is bound to the PSL registrable domain (`registrable_domain`), and the no-record branch also uses the PSL (`forward::aligned`). |
| Impact | Threat 1 on such a suffix: tenant A signs with its own `d=`, writes tenant B in From, and the guess is offered for autofill on B's origin. Not new: before this commit the same mail already got `autofill` through `dmarc_passed`. Needs a suffix operator that publishes DMARC without `psd=y`. |
| Recommended fix | Require both in the record branch: `matches!(dmarc.dkim_result(), DmarcResult::Pass) && dkim_aligned(&dkim, from_domain.as_deref())`. The PSL check then caps alignment at the registrable domain the origin uses, whatever the tree walk finds; strict policies still decide through the first half. Unit test with a stub verdict is enough. |
| Status | fixed |

### AF-3 — A failed DMARC lookup counts as "no record" *(Informational, fixed)*

| Field | Content |
| --- | --- |
| ID | AF-3 |
| Severity | Informational |
| Component | `crates/uwumail-smtp/src/checks.rs` `verify` (`no_dmarc_record`); compare `rescan.rs` |
| Cause | When the tree walk hits a DNS error, `mail-auth` returns an output without a record and with `TempError` for both results. `no_dmarc_record = dmarc.dmarc_record().is_none()` is then true, and `dkim_aligned`/`spf_aligned` fall back to plain relaxed alignment, which ignores an `adkim=s`/`aspf=s` the owner published. The re-scan reads `dmarc=temperror` as a record and is stricter, so the two disagree. Unchanged lines, but the autofill decision now rests on this split alone. |
| Impact | Only while resolving `_dmarc` of the From domain fails, which an outside sender cannot normally cause. Then the R30-02 case (delegated signer, strict policy) gets autofill. |
| Recommended fix | Treat a lookup error as "unknown", not "none": `let no_dmarc_record = dmarc.dmarc_record().is_none() && !matches!(dmarc.dkim_result(), DmarcResult::TempError(_) \| DmarcResult::PermError(_));` (then neither alignment counts and the guess is not offered for autofill). |
| Status | fixed |

## Portal information architecture (PR #109)

No findings. Checked: `alerts.rs`, `alert_texts.rs`, `health.rs`, `routes/gateway.rs`,
`routes/setup.rs`, `routes/stats.rs`, `routes/vpn.rs`, `vpn.rs` change only constant link paths and
help texts; `uwumail-gateway` only the printed pairing hint. In `web/src`, `MOVED[path]` is only
consulted after the admin check, with paths that start with `/admin`, so no prototype key of the
object literal can match; all targets are constants from the page path tables. `AdminSettingsPage`
now receives the session for the moved gateway/network section, as `MailFlowPage` did before.

## Fixes

All three were fixed in the same branch before the release, as recommended:

- **AF-1:** with a DMARC record the re-scan counts only a passing signature of the From domain
  itself (`rescan.rs`); re-scan test with a subdomain signer (`mail.example.com`, no autofill) and
  the From domain's own signature (autofill).
- **AF-2:** the record branch in `checks.rs` also requires the PSL alignment `dkim_aligned(...)`.
- **AF-3:** a DMARC lookup that ends in `TempError`/`PermError` is no longer "no record" in
  `checks.rs`; neither alignment counts then.

Tested: `cargo test --workspace --locked`, clippy, fmt.
