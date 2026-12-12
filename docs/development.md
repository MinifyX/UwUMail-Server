# Development

## Tests

```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

On Windows, add `-- --test-threads=1`. aws-lc's key generation takes the whole
test process down with `0xc0000409` when several tests make a key at the same
time; one at a time they all pass. Linux, and with it CI, is not affected.

Faster, and what CI runs: [cargo-nextest](https://nexte.st) runs the test
binaries side by side, each test in a process of its own. It skips doc tests,
so run those as well:

```bash
cargo nextest run --workspace
cargo test --workspace --doc
```

`cargo test --workspace` stays valid and runs the same tests.

`crates/uwumail-smtp/tests/integration/flow.rs` starts two servers in the test process
(`a.test` and `b.test`) with self-signed certificates and pinned DNS answers,
and checks submission, DKIM verification across servers, bounces, relay
protection and forged Authentication-Results.

The virus scanner is tested against a stand-in clamd that speaks INSTREAM and
answers whatever the test wants, in `clamav.rs` and in `flow.rs`; no ClamAV has
to be installed to run the tests.

## Web portal

The React app lives in `web/` (pnpm, Node 24):

```bash
cd web
pnpm install
pnpm dev:mock   # every page with sample data, no server needed
pnpm dev        # against a local server's reverse-proxy port (UWUMAIL_DEV_SERVER, default http://127.0.0.1:18080)
pnpm typecheck && pnpm lint && pnpm test
pnpm build      # web/dist, embedded by the next cargo build
```

After the very first `pnpm build`, run `touch crates/uwumail-web/build.rs` so
Cargo notices the new folder; later builds are picked up automatically. With
`pnpm dev:mock`, add `?loggedOut` to the URL to see the login page.

### Marking a menu entry as new

Give the entry in `web/src/features/shell/PortalShell.tsx` the version that
brings it, e.g. `newSince: "0.28.0"`. The portal then shows a "New" tag beside
it, but only on servers that were installed with an older version and updated
since (the server keeps the version it started with as the setting
`installed_version` and sends it as `server.installedVersion` with the
session; databases from before 0.28 count as `0.0.0`). Fresh installations of
that version or newer never see the tag. Clicking the entry once removes the
tag for that person on all devices: its id (the path with `/` as `-`, e.g.
`account-codes`) goes into the preference `seenFeatures`. Remove `newSince`
again after a few releases.

## Local stack

Two containers built from the working tree that deliver to each other:

```bash
docker compose -f dev/compose.yaml up -d --build
bash dev/seed.sh     # domains a.test / b.test, accounts mini, ami, nyu
node dev/smoke.mjs   # portal login, then a mail: delivery and bounce
```

| | a.test | b.test |
| --- | --- | --- |
| SMTP | 127.0.0.1:2525 | 127.0.0.1:4525 |
| Submission (STARTTLS) | 127.0.0.1:2587 | 127.0.0.1:4587 |
| Submission (TLS) | 127.0.0.1:2465 | 127.0.0.1:4465 |
| IMAP (TLS) | 127.0.0.1:2993 | 127.0.0.1:4993 |
| HTTPS | https://127.0.0.1:8443 | https://127.0.0.1:9443 |

Accounts use the password `katzenpfote-123`. Management commands:

```bash
docker compose -f dev/compose.yaml exec a uwumail-server queue list
docker compose -f dev/compose.yaml logs -f a
```

## Test server and CI

GitHub Actions runs the tests, the web checks and the container image build
(amd64 + arm64) on every push that changes code; `:edge` follows `main`.

To try the current code on a test server before pushing, build the image
locally and copy it over SSH:

```bash
UWUMAIL_DEPLOY_HOST=user@host scripts/deploy-local.sh
UWUMAIL_URL=https://mail.example.com UWUMAIL_LOGIN=… UWUMAIL_PASSWORD_FILE=… node scripts/live-check.mjs
```

## Without Docker

```bash
UWUMAIL_HOSTNAME=localhost UWUMAIL_DATA_DIR=./data UWUMAIL_TLS__MODE=self-signed \
UWUMAIL_LISTEN__SMTP=127.0.0.1:2525 UWUMAIL_LISTEN__SUBMISSION=127.0.0.1:2587 \
UWUMAIL_LISTEN__SUBMISSIONS=127.0.0.1:2465 UWUMAIL_LISTEN__HTTP= UWUMAIL_LISTEN__HTTPS=127.0.0.1:8443 \
cargo run -p uwumail-server -- serve
```

## Conventions

- Code, comments, docs and commit messages in English; user-facing texts in
  German and English with a playful and a neutral tone.
- Conventional commits (`feat(smtp): …`, `fix(store): …`).
- Every protocol feature gets an end-to-end test.
