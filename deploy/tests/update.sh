#!/usr/bin/env bash
# update.sh against a stand-in docker: what it leaves behind when it stops, and what it makes of the
# choices an earlier run wrote down. Runs as any user, touches nothing outside a temporary directory.
#
#   bash deploy/tests/update.sh
set -uo pipefail

repo="$(cd "$(dirname "$0")/../.." && pwd)"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failed=0
check() {
  local what="$1"
  shift
  if "$@"; then
    printf 'ok      %s\n' "$what"
  else
    printf 'FAILED  %s\n' "$what"
    failed=1
  fi
}

mkdir -p "$work/bin" "$work/mail"
cat >"$work/bin/docker" <<'EOF'
#!/bin/sh
case "$*" in
  "compose pull"*) [ -z "${PULL_FAILS:-}" ] ;;
  *Health.Status*) echo healthy ;;
esac
EOF
# Only root may run it, and nothing is fetched except the release's compose.yaml.
printf '#!/bin/sh\necho 0\n' >"$work/bin/id"
cat >"$work/bin/curl" <<'EOF'
#!/bin/sh
for last; do :; done
while [ "$1" != -o ]; do shift; done
case "$last" in
  */compose.yaml) cp "$STOCK" "$2" ;;
  */compose.yaml.sha256) sha256sum "$STOCK" >"$2" ;;
  *) exit 1 ;;
esac
EOF
printf '#!/bin/sh\nexit 1\n' >"$work/bin/gh"
chmod 0755 "$work/bin/"*
export PATH="$work/bin:$PATH" STOCK="$repo/compose.yaml"

mail="$work/mail"
fresh() {
  sed 's/:-25}/:-25} /' "$STOCK" >"$mail/compose.yaml"
  printf 'UWUMAIL_VERSION=%s\nUWUMAIL_EGRESS_PROXY=\nUWUMAIL_EGRESS_FALLBACK=block\n' "$1" >"$mail/.env"
  rm -f "$mail/.uwumail-update" "$mail/compose.yaml.bak"
  cp "$mail/compose.yaml" "$work/compose.before"
  cp "$mail/.env" "$work/env.before"
}
update() { (cd "$work" && bash "$repo/update.sh" --dir mail --yes --no-backup --no-antivirus --no-self-update "$@") >"$work/out" 2>&1; }
env_is() { grep -qxF "$1" "$mail/.env"; }

fresh latest
PULL_FAILS=1 update --force --version beta
untouched() { cmp -s "$mail/compose.yaml" "$work/compose.before" && cmp -s "$mail/.env" "$work/env.before"; }
check "a run that cannot fetch the images leaves compose.yaml and .env as they were" untouched

fresh latest
printf 'compose keep\n' >"$mail/.uwumail-update"
update
kept() { cmp -s "$mail/compose.yaml" "$work/compose.before" && grep -qx 'compose keep' "$mail/.uwumail-update"; }
check "a compose.yaml somebody kept stays" kept
check "an untouched picture fallback is left to the portal" env_is UWUMAIL_EGRESS_FALLBACK=
update --force
replaced() { cmp -s "$mail/compose.yaml" "$STOCK" && ! grep -q 'compose keep' "$mail/.uwumail-update"; }
check "--force replaces it anyway and forgets that it was kept" replaced

fresh rollback
update --keep-compose
check "after a rollback the next run goes back to latest" env_is UWUMAIL_VERSION=latest
fresh rollback
printf 'tag beta\n' >"$mail/.uwumail-update"
update --keep-compose
check "or to the tag it came from" env_is UWUMAIL_VERSION=beta

no_such_dir() { ! (cd "$work" && bash "$repo/update.sh" --dir nowhere --yes) >"$work/out" 2>&1 && grep -q 'cannot go into nowhere' "$work/out"; }
check "a directory that is not there stops it" no_such_dir

exit "$failed"
