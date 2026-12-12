# Security audit — calling off a restart, push previews, 0.47.0

A security pass over the change that lets the portal count down and call off a restart it asked for
(Server → Updates), on branch `feat/reboot-cancel` (PR #108), scope `git diff v0.46.0...HEAD`:

- `deploy/host/helper` and `deploy/gateway/hardening/helper`: `do_reboot` (named timer unit),
  `note_reboot` (writes `reboot.json`), the new verb `reboot-cancel` (`do_reboot_cancel`);
- `crates/uwumail-server/src/host.rs` (reads `reboot.json`, allows the verb),
  `crates/uwumail-gateway/src/machine.rs` (reads it on the VPS, allows the verb),
  `crates/uwumail-tunnel/src/proto.rs` (`GatewayStatus.reboot_at`),
  `crates/uwumail-server/src/gateway.rs` (`machine_view`);
- `crates/uwumail-web/src/update_run.rs` (steps `hostRebootCancel`, `gatewayRebootCancel`);
- `web/src/features/updates/UpdatesPage.tsx` (`RebootCountdown`).

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review only;
the fixes were then tested (`deploy/tests/helpers.sh`, unit and integration tests).

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| Low | 5 (RC-1, RC-2, PP-1 to PP-3) | 5 | 0 |
| Informational | 5 (RC-3 to RC-5, PP-4, PP-5) | 5 | 0 |

Nothing lets the container or the gateway write or delete outside its shared directory: `reboot.json`
is written with `safe_write` and `mv -fT` like every other file there, and removed with `rm -f --`,
which never follows a link. The verb is on the allow list at every level (helper, gateway, server),
takes no options, and starting a step still needs an admin with password confirmation, audited.

## Threat model

1. **A server container somebody took over**, writing anything into the bridge directory and asking
   for any job the helper offers.
2. **A gateway somebody took over**, writing its state directory and sending any status through the
   tunnel.

## Findings

### RC-1 — Calling off any planned shutdown, not just the portal's *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | RC-1 |
| Severity | Low |
| Component | `do_reboot_cancel` in both helpers |
| Attacker & preconditions | Threat 1 or 2. |
| Impact | `shutdown -c` cancels every scheduled shutdown, including one an admin or unattended-upgrades planned. Asked for over and over, that keeps a machine on an old kernel. Before this change the partner could only cause a restart, not prevent one. |
| Recommended fix | Call `shutdown -c` only when logind's own file (root's, not the partner's) says `MODE=reboot` and carries this helper's wall message. |
| Fix | Done: otherwise the job fails with "this restart was not asked for here". The stand-in timer is stopped by its own unit name only. |

### RC-2 — A gateway could break the Updates page with an absurd time *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | RC-2 |
| Severity | Low |
| Component | `machine_view` (`crates/uwumail-server/src/gateway.rs`), `HostBridge::view`, `RebootCountdown` |
| Attacker & preconditions | Threat 2 (or 1 for the host's file). |
| Impact | A `rebootAt` far in the future makes `Intl.DateTimeFormat` throw in the portal, and the whole page fails to render. No panic or overflow in Rust. |
| Fix | Only a time within the next day gets through, on the server (both sources) and again in the portal. Test: `i64::MAX` in `reboot.json` gives no time. |

### RC-3 — Leading zeros in logind's `USEC` *(Informational, fixed)*

Bash would read them as octal. The file is root's, so harmless; now read as base 10 (`10#`).

### RC-4 — A named timer unit left behind blocks the fallback *(Informational, fixed)*

`systemd-run --unit=uwumail-reboot` fails while a failed unit of that name is loaded; `do_reboot`
now runs `systemctl reset-failed` for it first.

### RC-5 — The restart button stayed hidden for a time already past *(Informational, fixed)*

The portal hides it only while the restart is still ahead, with the same check as the countdown.

## Fixes

All five are fixed on the same branch before the release. Not verified live: that logind writes
`WALL_MESSAGE=` into `/run/systemd/shutdown/scheduled` exactly as passed to `shutdown` (the case RC-1
relies on); if it does not, calling off fails visibly instead of cancelling something else.

## Push previews (PR #106)

Also in this release: Web Push `EmailPreview` (`crates/uwumail-jmap/src/webpush/mod.rs`,
`crates/uwumail-store/src/push.rs`, `docs/jmap-push.md`), scope `git diff v0.46.0 258c2409`.
Nothing High or Medium: previews go out only to subscriptions with keys that named the type (no
plain-text fallback), read rights of shared folders are checked live per mail, the SQL binds every
value, logs carry no content, and the worst-case payload (~2 KB) stays under the Web Push limit.

| ID | Severity | Component | Cause | Recommended fix | Status |
| --- | --- | --- | --- | --- | --- |
| PP-1 | Low | `flush()` with `previews()` | `EmailDelivery` is dropped for preview subscribers even when no preview came about (a database error is swallowed, or there was no preview), so the device gets nothing. | Drop `EmailDelivery` only for the pairs a preview was actually sent for. | fixed (fix/push-preview-audit) |
| PP-2 | Low | `push_preview` | The query has no upper `modseq` bound, so mail arriving between the change scan and the query is previewed now and again next round (count too high). | Pass the round's `modseq` and add `c.modseq <= ?`. | fixed (fix/push-preview-audit) |
| PP-3 | Low | `previews()` | Previews bypass `min_interval` and are spawned without a limit: a sender of many mails causes an urgent push every ~2 s per device, many at once in big shared mailboxes. | A semaphore as for codes, and at most one preview per subscription and `min_interval`, the rest summed in `count`. | fixed (fix/push-preview-audit) |
| PP-4 | Info | `preview_json` (`clip`) | Control and bidi-override characters in name and subject reach the notification and can make it misleading. | Strip them before cutting, optionally cut on grapheme boundaries. | fixed (fix/push-preview-audit) |
| PP-5 | Info | `preview_json` | The address is cut with the subject's limit (120). | Its own constant, or name the limit in the docs. | fixed (fix/push-preview-audit) |

All five were fixed after the tag on `fix/push-preview-audit`, for the next release; none let the push service or another account read
mail.
