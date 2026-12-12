# Security audit — system notice mark, Nyu's poses, accent colour, 0.50.0

A security pass over what 0.50.0 adds since 0.49.0. Scope when it was taken:

- Server, branch `release/0.50.0`, `git diff v0.49.0..HEAD -- crates docker .github web/src`
  (without lockfiles):
  - PR #119: `cargo nextest` in CI, `opt-level = 3` for `libsqlite3-sys` in the dev profile
    (`.config/nextest.toml`, `Cargo.toml`);
  - PR #120: `system_notice` column (migration 0112), `Store::ingest_system_notice` and its callers
    (`notices.rs`, `alerts.rs`, `dsn.rs`, `scheduling.rs` `send_reminder`), JMAP property
    `uwuSystemNotice` (`crates/uwumail-jmap/src/email.rs`);
  - PR #121: `GET /nyu/{name}` (`crates/uwumail-web/src/routes/nyu.rs`), the CI step that clones
    the private Nyu repo with `NYU_TOKEN` (`.github/workflows/ci.yml`, job `image`), `COPY dist/nyu/`
    in `docker/Dockerfile.release`, `--uwu-pink*` → `--uwu-accent*` in
    `crates/uwumail-smtp/src/palette.rs`, the account preference `accent`
    (`crates/uwumail-web/src/routes/account.rs`), the portal's `LogoSymbol` with
    `dangerouslySetInnerHTML` (`web/src/components/ui/Logo.tsx`);
- Webmail 0.43.0 → 0.45.0 (`git diff bc417141..origin/main -- src`): drag and drop of mail onto
  folders and labels, the UwUMail icon for `uwuSystemNotice`, Design 2.1 — only for XSS, raw HTML,
  what a drag carries, and tokens.

For the two helpers from `@uwusuite/design` the source in UwUSuite-Design was read
(`src/nyu/svg.ts` `nyuSvg`, `src/nyu/Nyu.tsx` `loadNyuPoses`, `src/lib/dragDrop.ts`).

Done with Claude, not an independent firm; an honest sweep, not a certificate. Code review only;
nothing was built or run.

The product decision that the painted poses are served to anyone without a login (the login page
shows Nyu) and ship in the public image is taken as given; see DS-4.

## Summary

| Severity | Found | Fixed | Open |
| --- | --- | --- | --- |
| High | 0 | 0 | 0 |
| Medium | 0 | 0 | 0 |
| Low | 3 (DS-1 … DS-3) | 2 (DS-2, DS-3) | 1 (DS-1) |
| Informational | 1 (DS-4) | 0 | 1 (accepted) |

Checked and fine:

- **Forging a system notice from outside.** `system_notice` is written only in `ingest_with`, and
  only `ingest_system_notice` passes `true`. Its four callers build the message themselves. Delivery,
  fetching, IMAP APPEND/COPY, JMAP create/import/copy, moves and restores all go through
  `ingest`/`ingest_marked` with `false`. No header, sender name or `postmaster@` address sets it, and
  `uwuSystemNotice` is read-only (computed from the row in `to_json`, `false` without a record).
  The tests cover a look-alike delivered over SMTP and a re-import of a real notice's blob. The
  webmail marks a thread only when every mail in it carries the mark, and then shows only the
  bundled app icon (`Avatar` `system`), never content from the mail.
- **Path traversal in `/nyu/{name}`.** `content_type` lets through only one plain name of
  `[A-Za-z0-9@._-]` that does not start with `.` and ends in `.webp`, `.png` or `.json`. Axum
  percent-decodes the segment before the check, so `%2F`, `%5C` and NUL are refused as well. A route
  with one segment never sees `a/b`. The extension list leaves out `svg` and `html`, and responses
  carry `nosniff`, so nothing served from the folder can run script on the portal's origin.
- **Symlinks, size, DoS of `/nyu/`.** The folder is root-owned in a read-only image, and `cp` in CI
  dereferences its arguments, so the image holds no symlinks (but see DS-3 for what they could
  point at). `UWUMAIL_NYU_DIR` is the operator's own choice. Each hit reads one small file into memory,
  the same cost as other public static files (`/branding/logo`). A miss costs one failed `open`. A
  name that is too long ends in `ENAMETOOLONG`, i.e. a 404.
- **Raw HTML in portal and webmail.** `nyuSvg` checks `mood` and `shell` against fixed lists and
  escapes `label` and `className`, and `LogoSymbol` passes only a `mood` typed `NyuMood` and an
  empty label. `loadNyuPoses` takes names from `uwu.json` only if they are known poses, builds
  same-origin URLs from them, and React renders them as attributes. There is no other new
  `dangerouslySetInnerHTML` in either app.
- **Drag and drop (webmail).** `startDrag` keeps the dragged threads in the module's in-memory
  session; the `DataTransfer` carries only the count under `application/x-uwumail-threads`.
  A drop from another tab, window or site has no session, so `useDropTarget` ignores it. Before,
  the webmail put the thread IDs as JSON into the `DataTransfer`. The ghost card sets the sender
  name and subject with `textContent`. `takesThreadDrag` still requires `mayAddItems` and the
  same account; the server checks rights again.
- **Accent preference.** `account.rs` allows only the five names in `PREFERENCES`. The portal's
  `sanitize` checks against `ACCENTS` again, also for what `/boot.js` reads from `localStorage`.
  Only names reach `useAppearance`, never a colour value.
- **CSS injection in `branding.css`.** The change only renames the tokens. Values still come from
  `Rgb::hex()`/`rgb_triplet()` of a parsed colour (`parse_hex`, the preview test still refuses
  `pink`), so no admin-typed text reaches the stylesheet.
- **`NYU_TOKEN` in logs.** Actions masks the secret in all output, `--quiet` keeps git from
  printing the remote, and current git removes credentials from URLs in its error messages. The
  secret is in the `env` of the one step only, in job `image`, which does not run for
  `pull_request`, and on GitHub-hosted, ephemeral runners.
- **PR #119.** The `opt-level` change applies only to the dev profile (tests), not to the release
  build. `taiki-e/install-action` is pinned by SHA and runs in job `test` with `contents: read`.

## Threat model

1. **Anyone who can make a remote server answer.** The operator of a domain a local user writes
   to decides the text of the refusal that comes back in the bounce.
2. **An outside sender** who can get mail through a local forwarding rule to a target that refuses
   it, or who can put an event with an e-mail alert into a local calendar (invitation).
3. **Whoever can write to the private Nyu repository** (or a stolen `NYU_TOKEN`), against the
   public image and the CI runner.

## Findings

### DS-1 — Notices marked as the server's own carry text from outside *(Low, open)*

| Field | Content |
| --- | --- |
| ID | DS-1 |
| Severity | Low |
| Component | `crates/uwumail-smtp/src/dsn.rs` `notify` (line 78, `ingest_system_notice` for every local bounce and delay notice); `crates/uwumail-smtp/src/scheduling.rs` `send_reminder` (line 218) via `crates/uwumail-jmap/src/calendar_alerts.rs` `fire_alert` |
| Attacker & preconditions | Threat 1: any remote server a local user writes to. Threat 2: a forwarding rule whose target refuses a mail with an SRS-wrapped local return path (the original MAIL FROM was a local address), or an invitation accepted into a calendar with an e-mail alert. |
| Cause | The mark means "this server wrote it". A bounce also holds the remote server's reply (`single_line(&recipient.error)`, any length) and the original's header block, and an SRS-reversed bounce goes to the local address the outside sender used. A reminder holds the event's title and location, which an invitation's organiser chose. Until 0.50.0 these looked like any mail from `postmaster@`; now the apps show them with the UwUMail icon in place of a sender picture. |
| Impact | Text chosen from outside (for example "your mailbox is locked, sign in at …") appears under the server's own icon, which the apps now present as a mark of trust. It has no effect beyond appearance: links in those mails are still plain text in a `text/plain` part. |
| Recommended fix | In `dsn.rs` `notify`, use plain `ingest` when the return path came from `srs::reverse` (`unwrapped.is_some()`), since then no local user caused the bounce. Cap the quoted reply (e.g. 300 characters in `single_line`) and label it as the receiving server's answer. Use `ingest` for reminders of events whose organiser is not the account itself (`itip` organiser ≠ own addresses), or leave `title`/`place` out of the subject. Test: an SRS bounce for a forwarded mail is not marked. |
| Status | open. |

### DS-2 — The CI step keeps the token on the command line and in the clone *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | DS-2 |
| Severity | Low |
| Component | `.github/workflows/ci.yml`, job `image`, step "Nyu's poses" (lines 305–307) |
| Attacker & preconditions | Threat 3: code that runs later in the same job (the pinned `docker/*` actions, the Trivy binary) or on the same runner, if the step fails halfway. |
| Cause | The token is part of the clone URL, so it is in the process arguments and in `$RUNNER_TEMP/nyu/.git/config`. The clone is removed only by the last line. The step runs with `bash -e`, so any failure in between (for example `assets/*.webp` no longer matching after a change in the Nyu repo, which makes `cp` fail) skips the `rm -rf` and leaves the token on disk. The scope of `NYU_TOKEN` is not recorded. |
| Impact | Small: the runner is ephemeral and the job stops on the failure. A token with more than read access to one repository would be worth more than the pictures it guards. |
| Recommended fix | Replace the clone with `actions/checkout` (pinned) using `repository: MinifyX/Nyu`, `token: ${{ secrets.NYU_TOKEN }}`, `path: nyu-src`, `persist-credentials: false` and `sparse-checkout: assets`, then copy (see DS-3) and remove the folder. Alternatively keep `git clone` with `trap 'rm -rf "$RUNNER_TEMP/nyu"' EXIT` and pass the token through `git -c http.extraHeader=…` instead of the URL. Make `NYU_TOKEN` a fine-grained token with Contents: read on MinifyX/Nyu only, with an expiry, and write that down in docs/branding.md. |
| Status | fixed in 0.50.0: `actions/checkout` with `persist-credentials: false` and `sparse-checkout: assets` into `nyu-src`, removed after the copy; the step only runs when the secret exists. `NYU_TOKEN` is fine-grained, Contents read-only on MinifyX/Nyu (comment in ci.yml). |

### DS-3 — Symlinks or stray files from the Nyu repo end up in the public image *(Low, fixed)*

| Field | Content |
| --- | --- |
| ID | DS-3 |
| Severity | Low |
| Component | `.github/workflows/ci.yml` line 306 (`cp … uwu.json … *.webp dist/nyu/`); `docker/Dockerfile.release` `COPY dist/nyu/` |
| Attacker & preconditions | Threat 3: write access to MinifyX/Nyu (a stolen token from DS-2 is read-only if scoped as recommended). |
| Cause | `cp` dereferences symlinks given as arguments, so `assets/x.webp` pointing at a file on the runner (for example under `$HOME` or `$RUNNER_TEMP`) copies that file's content into `dist/nyu`, and from there into the image, which is public and served by `/nyu/x.webp` on every installation. |
| Impact | Content of files on the CI runner published in the image and on every server. The image job holds `packages: write` and `id-token: write`, but no long-lived files with secrets at that point; the risk is small but the image is public. |
| Recommended fix | Copy only regular files: `find "$SRC/assets" -maxdepth 1 -type f \( -name '*.webp' -o -name uwu.json \) -exec cp -- {} dist/nyu/ \;`, or `cp -P` plus a `find dist/nyu ! -type f` check that fails the step. Optionally cap the total size (`du`) to catch an unexpected large file. |
| Status | fixed in 0.50.0: only regular files (`find -maxdepth 1 -type f`, `*.webp` and `uwu.json`) are copied, and the step fails without `uwu.json`. |

### DS-4 — The "private" poses are public on every server and in the image *(Informational, accepted)*

| Field | Content |
| --- | --- |
| ID | DS-4 |
| Severity | Informational |
| Component | `crates/uwumail-web/src/lib.rs` route `/nyu/{name}` (public part of the router); `docker/Dockerfile.release` |
| Cause | By decision the login page shows Nyu, so the route needs no login; the image on ghcr.io is public and holds the files in a layer. |
| Impact | Anyone can download every pose and `uwu.json` without an account, from any installation or the image. "Private" applies to the source repository only, not to the pictures. No server data is exposed. |
| Recommended fix | None for security. If the pictures need protection beyond that (licence, reuse), state the licence in `uwu.json`/docs/branding.md; serving them only after login would leave the login page without Nyu. |
| Status | accepted: bewusst im öffentlichen Image. |

## Fixes

None applied in this pass; DS-1 to DS-3 are open and none blocks the release.
