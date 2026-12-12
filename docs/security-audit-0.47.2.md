# Security audit — phased updates, 0.47.2

A security pass over the change that keeps updates Ubuntu holds back (phased updates) apart from the
waiting ones, on branch `fix/updater-phased-updates` (PR #114), scope `git diff v0.47.1...HEAD`:

- `deploy/host/helper` and `deploy/gateway/hardening/helper`: `apt_plan`, `phased_packages`,
  `count_updates`, `cmd_machine`, and on the gateway `cmd_report`; host helper version 8;
- the new field `phasedUpdates` through `crates/uwumail-tunnel/src/proto.rs` (`System`),
  `crates/uwumail-gateway/src/machine.rs`, `crates/uwumail-server/src/gateway.rs` (`machine_view`,
  `is_package_name`), `crates/uwumail-web/src/host.rs` and `gateway.rs`, up to
  `web/src/features/updates/UpdatesPage.tsx`;
- tests in `deploy/tests/helpers.sh`.

The review also looked at the new portal layout (PR #109, shipped in 0.47.1) for routing, rights and
redirects: `page()` in `App.tsx` still turns every non-admin away before any `/admin` route, `MOVED`
maps fixed paths to fixed paths (no open redirect), and nothing in `web/src` uses
`dangerouslySetInnerHTML`.

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review, plus
runs of `deploy/tests/helpers.sh`; the fixes were then tested (helper tests, unit tests).

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| Low | 0 | – | – |
| Informational | 4 (PU-1 to PU-4) | 4 | 0 |

Nothing from apt's output or from a report reaches a command line: package names pass
`^[a-z0-9][a-z0-9.+:-]{0,99}$`, at most 100 of them, and go to `jq` only as `--arg` data. The helpers
run without `set -e`, so a `grep -c` that finds nothing does not end a job. The root login banner on
the gateway gets only the number of held-back packages, through the existing `count` filter (digits,
at most six); names never reach the terminal, so G-4 (0.5.2) and GW-4 (0.16.0) still hold. The
portal renders the names as React text, at most eight plus a count.

## Threat model

1. **A server container somebody took over**, writing anything into the bridge directory.
2. **A gateway somebody took over**, writing its state directory (`machine.json` included) and
   sending any status through the tunnel.
3. **A signed-in non-admin** in the portal.

## Findings

### PU-1 — The server passed the gateway's package names on unfiltered *(Informational, fixed)*

| Field | Content |
| --- | --- |
| ID | PU-1 |
| Severity | Informational |
| Component | `machine_view` (`crates/uwumail-server/src/gateway.rs`) |
| Attacker & preconditions | Threat 2. |
| Impact | Only the helper filtered the names; a taken-over gateway could put any text, control or bidi characters into the note on the Updates page. No script runs (React text). |
| Fix | `machine_view` keeps only names that pass `is_package_name` (the helper's pattern), at most 100. Unit test `only_package_names_reach_the_portal`. |

### PU-2 — The helper's limit sat close to the tunnel's *(Informational, fixed)*

500 names of up to 100 characters come to ~50 KB, close to the 64 KiB a tunnel message may carry.
Both helpers now keep at most 100 names.

### PU-3 — `length` on something that is not a list *(Informational, fixed)*

`cmd_report` counted `.system.phasedUpdates // [] | length`, which is a character count for a
string. Only a wrong number could reach the banner (`count` lets digits through only). Now
`if type == "array" then length else 0 end`.

### PU-4 — The new report test failed at random *(Informational, fixed)*

`cmd_report | grep -q …` under `pipefail`: `grep -q` leaving early killed `cmd_report` with SIGPIPE.
The test now reads the report once and searches that.

## Not affected

- **Host side (threat 1):** the host helper writes `phasedUpdates` only into the container's own
  `machine.json`, which the container itself reads; the host helper's `report`/MOTD does not show it.
- **Compatibility:** `System` (tunnel) and `HostMachine` are `#[serde(default)]`; an older helper or
  gateway gives an empty list, and the portal treats the field as optional.
- **Counts:** the total comes from the same `dist-upgrade` plan the update job runs; the security count
  from `apt-check` is reduced to digits and capped at the total. Phasing is never worked around.
