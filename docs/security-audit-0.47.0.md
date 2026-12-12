# Security audit — calling off a restart from the portal, 0.47.0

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
| Low | 2 (RC-1, RC-2) | 2 | 0 |
| Informational | 3 (RC-3 to RC-5) | 3 | 0 |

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
