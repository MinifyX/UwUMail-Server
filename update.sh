#!/usr/bin/env bash
# Brings UwUMail Server to the newest version, where it runs.
#
#   cd /opt/uwumail && sudo bash update.sh
#
# It updates itself first, then looks at compose.yaml, makes a backup, fetches the new images and
# watches the server come back. If it does not come back, the old version does.
#
#   --dir DIR          where UwUMail lives (default: this directory, then /opt/uwumail)
#   --version TAG      switch to another tag: latest, beta, edge, or an exact version like 0.4.0
#   --no-backup        do not back up first
#   --no-antivirus     do not offer the virus scanner
#   --force            take the new compose.yaml even when this one was changed by hand
#   --keep-compose     leave compose.yaml alone, now and from now on
#   --no-self-update   do not fetch a newer update.sh first
#   --yes              ask nothing; every answer takes its default
#   --help
#
# It ends with 3 when the new version did not come up and the old one runs again, and with 4 when
# compose.yaml was changed by hand and nobody said what to do about it.
#
# What it never touches: your data, and a compose.yaml you edited yourself unless you say --force.
# Of the .env it only ever changes what it says it changes. The whole story: docs/deployment.md.
set -uo pipefail

repo=MinifyX/UwUMail-Server
releases="https://github.com/$repo/releases"
image=ghcr.io/minifyx/uwumail-server
service=uwumail
here="$(cd "$(dirname "$0")" && pwd)"

# What we were called with, for the copy that takes over after a self-update.
called_with=("$@")

dir=""
version=""
backup=true
backed_up=false
antivirus=true
force=false
keep_compose=false
self_update=true
ask=true

die() {
  printf '\n  (>_<) %s\n' "$1" >&2
  exit 1
}
step() { printf '  %s\n' "$1"; }
warn() { printf '  (>_<) %s\n' "$1" >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --dir) dir="${2:?--dir needs a directory}"; shift 2 ;;
    --version) version="${2:?--version needs a tag}"; shift 2 ;;
    --no-backup) backup=false; shift ;;
    --no-antivirus) antivirus=false; shift ;;
    --force) force=true; shift ;;
    --keep-compose) keep_compose=true; shift ;;
    --no-self-update) self_update=false; shift ;;
    --yes | -y) ask=false; shift ;;
    -h | --help)
      awk 'NR > 1 { if (!/^#/) exit; sub(/^# ?/, ""); print }' "$0"
      exit 0
      ;;
    *) die "unknown option: $1" ;;
  esac
done

[ "$(id -u)" -eq 0 ] || die "please run this as root: sudo bash update.sh"
command -v docker >/dev/null 2>&1 || die "Docker is missing"
docker compose version >/dev/null 2>&1 || die "Docker Compose v2 is missing"

# ── where UwUMail lives ───────────────────────────────────────────────────────────────────────
if [ -z "$dir" ]; then
  for candidate in "$PWD" "$here" /opt/uwumail; do
    if [ -f "$candidate/compose.yaml" ] && [ -f "$candidate/.env" ]; then
      dir="$candidate"
      break
    fi
  done
fi
[ -n "$dir" ] || die "no compose.yaml with an .env next to it. Pass --dir with the directory UwUMail runs from."
cd "$dir" || die "cannot go into $dir"
dir="$PWD"
state="$dir/.uwumail-update"

# compose.yaml and .env as they were. Until the new version is about to start, a run that stops for
# whatever reason puts them back, so "nothing was changed" is true.
before=""
settled=false
cleanup() {
  rm -f "$dir/.env.tmp"
  [ -n "$before" ] || return 0
  if ! $settled; then
    cmp -s "$before/compose.yaml" "$dir/compose.yaml" || cat "$before/compose.yaml" >"$dir/compose.yaml"
    cmp -s "$before/.env" "$dir/.env" || cat "$before/.env" >"$dir/.env"
  fi
  rm -rf "$before"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# ── small helpers ─────────────────────────────────────────────────────────────────────────────
yesno() {
  local prompt="$1" fallback="$2" answer=""
  if ! $ask || ! have_tty; then
    [ "$fallback" = y ] && return 0 || return 1
  fi
  read -r -p "  $prompt [$([ "$fallback" = y ] && echo 'Y/n' || echo 'y/N')]: " answer </dev/tty
  answer="${answer:-$fallback}"
  case "$answer" in [yYjJ]*) return 0 ;; *) return 1 ;; esac
}

fetch() {
  local url="$1" target="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsL --proto '=https' --tlsv1.2 -o "$target" "$url"
  elif command -v wget >/dev/null 2>&1; then
    wget -q --https-only -O "$target" "$url"
  else
    return 1
  fi
}

# Provenance: CI signs every release file and image with the workflow run that built it
# (GitHub's attestations). Where gh is installed and logged in, what we take has to carry that
# signature from this repository, next to the checksum; a file somebody put into a release by
# hand has none and stops us. Without gh this is skipped with a notice and the checksums stand
# alone. Releases before 0.21.0 were never signed, so a pinned older version is not checked.
provenance=""
provenance_on() {
  if [ -z "$provenance" ]; then
    if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
      provenance=yes
    else
      provenance=no
      step "gh is not here or not logged in, so signatures are not checked (the checksums are)"
    fi
  fi
  [ "$provenance" = yes ]
}
signed_version() {
  case "${1:-}" in
    [0-9]*) [ "$(printf '%s\n' 0.21.0 "$1" | sort -V | head -1)" = 0.21.0 ] ;;
    *) return 0 ;;
  esac
}
# A file or an image (oci://...@sha256:...) built by this repository's CI.
verify_provenance() {
  provenance_on || return 0
  gh attestation verify "$1" --repo "$repo" >/dev/null 2>&1
}

# A release file and the checksum next to it; nothing is used unless the two agree. Files of the
# newest release are also checked for their signature; an older release's compose.yaml is only
# ever compared against, never installed, so it needs no signature (and may predate them).
fetch_checked() {
  local name="$1" target="$2" base="${3:-$releases/latest/download}" sums want have
  fetch "$base/$name" "$target" || return 1
  sums="$target.sha256"
  fetch "$base/$name.sha256" "$sums" || return 1
  want=$(cut -d' ' -f1 <"$sums")
  have=$(sha256sum "$target" | cut -d' ' -f1)
  rm -f "$sums"
  [ -n "$want" ] && [ "$want" = "$have" ] || return 1
  [ "$base" = "$releases/latest/download" ] || return 0
  verify_provenance "$target" || {
    warn "$name is not signed by the UwUMail-Server release workflow"
    return 1
  }
}

# Whether there is a terminal to ask on: after an exec there may be none, whatever /dev/tty
# looks like in the file system.
have_tty() { { : </dev/tty; } 2>/dev/null; }

hash_of() { sha256sum "$1" | cut -d' ' -f1; }
looks_like_version() { case "${1:-}" in [0-9]*) return 0 ;; *) return 1 ;; esac; }

# A value on its way into the .env has to be one line of plain characters, wherever it came from:
# a flag, or a compose.yaml somebody wrote by hand.
plain_value() { case "${1:-}" in "" | *[!a-zA-Z0-9.:_/+-]*) return 1 ;; *) return 0 ;; esac; }

# Reads one value out of the .env, without sourcing a file we did not write.
env_value() {
  local line
  line=$(grep -m1 "^$1=" "$dir/.env" 2>/dev/null) || return 1
  printf '%s' "${line#*=}"
}

# Writes one line of the .env, whether it is in there already, commented out, or missing. The file
# keeps its rights: it holds a gateway code and belongs to root alone.
set_env() {
  local key="$1" value="$2" file="$dir/.env" line found=false tmp="$dir/.env.tmp"
  plain_value "$value" || die "$key would become something odd, so nothing was written: $value"
  # The copy holds everything the .env holds, the gateway code included, so it is made with the
  # rights of the file it replaces rather than whatever the umask happens to be. A run that dies
  # in between leaves nothing readable behind either, cleanup sees to that.
  install -m 0600 /dev/null "$tmp"
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      "$key="* | "#$key="*)
        if $found; then continue; fi
        printf '%s=%s\n' "$key" "$value" >>"$tmp"
        found=true
        ;;
      *) printf '%s\n' "$line" >>"$tmp" ;;
    esac
  done <"$file"
  $found || printf '%s=%s\n' "$key" "$value" >>"$tmp"
  cat "$tmp" >"$file"
  rm -f "$tmp"
}

printf '\n  UwUMail Server, update\n  ~~~~~~~~~~~~~~~~~~~~~~\n\n'

# ── a newer updater first ─────────────────────────────────────────────────────────────────────
# Reading the script and replacing the file are two different things: bash holds the old file
# open, so swapping it out under us is safe, and the new one takes over with exec right after.
if $self_update; then
  fresh=$(mktemp)
  if fetch_checked update.sh "$fresh" && [ "$(hash_of "$fresh")" != "$(hash_of "$0")" ]; then
    step "there is a newer update.sh; taking that one"
    install -m 0755 "$fresh" "$dir/update.sh"
    rm -f "$fresh"
    # Last, because the last one counts: a relative --dir would be looked up from in here.
    exec bash "$dir/update.sh" "${called_with[@]}" --no-self-update --dir "$dir"
  fi
  rm -f "$fresh"
fi

# ── what is running now ───────────────────────────────────────────────────────────────────────
running_version=$(docker inspect "$service" \
  --format '{{index .Config.Labels "org.opencontainers.image.version"}}' 2>/dev/null)
running_image=$(docker inspect "$service" --format '{{.Image}}' 2>/dev/null)
[ -n "$running_version" ] && step "running now: $running_version"

# In a directory only root can look into: the .env holds a gateway code.
before=$(mktemp -d) && cp -p "$dir/compose.yaml" "$dir/.env" "$before/" || {
  rm -rf "$before"
  before=""
  die "could not keep a copy of compose.yaml and .env"
}

# "rollback" is only the image an earlier run went back to. The tag it came from is the one to follow.
if [ -z "$version" ] && [ "$(env_value UWUMAIL_VERSION)" = rollback ]; then
  version=$(sed -n 's/^tag //p' "$state" 2>/dev/null | tail -1)
  version="${version:-latest}"
fi

# Earlier versions shipped the default written out, which locked the setting in the portal.
if [ -z "$(env_value UWUMAIL_EGRESS_PROXY)" ] && [ "$(env_value UWUMAIL_EGRESS_FALLBACK)" = block ]; then
  sed -i 's/^UWUMAIL_EGRESS_FALLBACK=block$/UWUMAIL_EGRESS_FALLBACK=/' "$dir/.env"
  step "UWUMAIL_EGRESS_FALLBACK in .env is empty now, so the portal can change it; block stays the default"
fi

# ── the compose file ──────────────────────────────────────────────────────────────────────────
# What a hand-edited compose.yaml can say that the .env says just as well. Anything else stops us.
# shellcheck disable=SC2016  # the ${...} here are strings to compare against, not expansions
lift_into_env() {
  local file="$1" value
  value=$(grep -oE "image: $image:[^ ]+" "$file" | head -1 | cut -d: -f3)
  case "$value" in
    "" | '${UWUMAIL_VERSION'*) ;;
    *)
      step "moving the image tag $value into .env"
      set_env UWUMAIL_VERSION "$value"
      ;;
  esac
  lift_port "$file" 25 UWUMAIL_SMTP_BIND
  lift_port "$file" 80 UWUMAIL_HTTP_BIND
  lift_port "$file" 443 UWUMAIL_HTTPS_BIND
  lift_port "$file" 465 UWUMAIL_SUBMISSIONS_BIND
  lift_port "$file" 587 UWUMAIL_SUBMISSION_BIND
  lift_port "$file" 993 UWUMAIL_IMAPS_BIND
  lift_port "$file" 4190 UWUMAIL_MANAGESIEVE_BIND
  # A clamav service without its profile means: this machine wants the scanner at every start.
  if grep -q '^  clamav:' "$file" && ! grep -q '^      - antivirus' "$file"; then
    step "moving the virus scanner into .env"
    set_env COMPOSE_PROFILES antivirus
  fi
}

# One published port of that file into the .env, when somebody wrote a number where the stock
# file has the variable. The container side never moves, so it is what we look the port up by.
lift_port() {
  local file="$1" port="$2" key="$3" value
  value=$(grep -oE "^ *- \"[^\"]+:$port\"" "$file" | head -1 | sed -E "s/.*\"(.*):$port\"/\1/")
  case "$value" in
    "" | "\${$key"*) ;;
    *)
      step "moving port $port, which is at $value here, into .env"
      set_env "$key" "$value"
      ;;
  esac
}

# The same file with every value we understand written the way the stock file writes it. What is
# left over after that is a change nobody can translate, and then we stop. The last line takes
# the width of the comment column out of it as well: a port somebody wrote by hand shifts the
# comment behind it, and that is not a change worth stopping for.
# shellcheck disable=SC2016  # sed writes the ${...} out literally, that is the point
normalized() {
  sed -E \
    -e "s#(image: $image:).*#\1\\\$\{UWUMAIL_VERSION:-latest\}#" \
    -e 's#^( *- ")[^"]+(:25".*)#\1${UWUMAIL_SMTP_BIND:-25}\2#' \
    -e 's#^( *- ")[^"]+(:80".*)#\1${UWUMAIL_HTTP_BIND:-80}\2#' \
    -e 's#^( *- ")[^"]+(:443".*)#\1${UWUMAIL_HTTPS_BIND:-443}\2#' \
    -e 's#^( *- ")[^"]+(:465".*)#\1${UWUMAIL_SUBMISSIONS_BIND:-465}\2#' \
    -e 's#^( *- ")[^"]+(:587".*)#\1${UWUMAIL_SUBMISSION_BIND:-587}\2#' \
    -e 's#^( *- ")[^"]+(:993".*)#\1${UWUMAIL_IMAPS_BIND:-993}\2#' \
    -e 's#^( *- ")[^"]+(:4190".*)#\1${UWUMAIL_MANAGESIEVE_BIND:-4190}\2#' \
    -e 's|[[:space:]]+#| #|' \
    "$1" | sha256sum | cut -d' ' -f1
}

# True when this compose.yaml is one we put here: either we wrote down its checksum, or it is
# exactly the file that came with the version running now.
compose_is_ours() {
  local mine
  mine=$(hash_of "$dir/compose.yaml")
  [ -f "$state" ] && grep -qxF "compose $mine" "$state" && return 0
  looks_like_version "$running_version" || return 1
  local theirs
  theirs=$(mktemp)
  if fetch_checked compose.yaml "$theirs" "$releases/download/v$running_version" &&
    [ "$(hash_of "$theirs")" = "$mine" ]; then
    rm -f "$theirs"
    return 0
  fi
  rm -f "$theirs"
  return 1
}

if ! $keep_compose && ! $force && [ -f "$state" ] && grep -qx "compose keep" "$state"; then
  keep_compose=true
  step "compose.yaml is yours; leaving it alone"
fi

stock=$(mktemp)
compose_known=false
if $keep_compose; then
  :
elif fetch_checked compose.yaml "$stock"; then
  if [ "$(hash_of "$stock")" = "$(hash_of "$dir/compose.yaml")" ]; then
    step "compose.yaml is the current one"
    compose_known=true
  elif compose_is_ours; then
    install -m 0644 "$stock" "$dir/compose.yaml"
    step "compose.yaml brought up to date"
    compose_known=true
  elif [ "$(normalized "$dir/compose.yaml")" = "$(normalized "$stock")" ]; then
    lift_into_env "$dir/compose.yaml"
    install -m 0644 "$stock" "$dir/compose.yaml"
    step "compose.yaml brought up to date, your changes live in .env now"
    compose_known=true
  elif $force; then
    cp -p "$dir/compose.yaml" "$dir/compose.yaml.bak"
    lift_into_env "$dir/compose.yaml.bak"
    install -m 0644 "$stock" "$dir/compose.yaml"
    warn "compose.yaml replaced as asked; the old one is next to it as compose.yaml.bak"
    compose_known=true
  else
    printf '\n'
    warn "your compose.yaml is not the one this version ships, and not everything in it fits"
    warn "into .env. Nothing was changed. This is what differs:"
    printf '\n'
    diff -u "$dir/compose.yaml" "$stock" | sed -n '3,40p'
    cat <<-CHOICE

	  Your file on purpose, say so once and it stops asking:  sudo bash update.sh --keep-compose
	  Take the new one, yours stays as compose.yaml.bak:      sudo bash update.sh --force

	CHOICE
    rm -f "$stock"
    # Its own code, so the portal can ask the same question with two buttons.
    exit 4
  fi
else
  warn "could not fetch the current compose.yaml; going on with the one that is here"
fi
rm -f "$stock"
compose_hash=$(hash_of "$dir/compose.yaml")

# ── the ManageSieve port ──────────────────────────────────────────────────────────────────────
# 4190 came later than the other ports. Where something else on this machine holds it already,
# UwUMail takes the next free one rather than failing to start over a port few people need.
if grep -q ':4190"' "$dir/compose.yaml" && ! env_value UWUMAIL_MANAGESIEVE_BIND >/dev/null &&
  command -v ss >/dev/null 2>&1 && ss -Hltn 'sport = :4190' 2>/dev/null | grep -q . &&
  ! docker port "$service" 4190 >/dev/null 2>&1; then
  sieve_port=14190
  while ss -Hltn "sport = :$sieve_port" 2>/dev/null | grep -q .; do sieve_port=$((sieve_port + 1)); done
  set_env UWUMAIL_MANAGESIEVE_BIND "$sieve_port"
  warn "port 4190 is taken on this machine, so ManageSieve (mail rules) listens on $sieve_port instead"
fi

# ── the virus scanner ─────────────────────────────────────────────────────────────────────────
memory_kb=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo 2>/dev/null || echo 0)
profiles=$(env_value COMPOSE_PROFILES || printf '')
add_antivirus=false
case ",$profiles," in
  *,antivirus,*) ;;
  *)
    if $antivirus && [ "${memory_kb:-0}" -ge 2500000 ] && grep -q '^  clamav:' "$dir/compose.yaml"; then
      yesno "This version can scan mail for viruses (ClamAV, about 1 GB of memory). Add it?" y &&
        add_antivirus=true
    fi
    ;;
esac

if [ -n "$version" ]; then
  plain_value "$version" || die "a version is letters, digits, dots, dashes and underscores"
  set_env UWUMAIL_VERSION "$version"
  step "switching to the $version tag"
fi

# ── a backup first ────────────────────────────────────────────────────────────────────────────
if $backup; then
  if docker compose ps --status running --services 2>/dev/null | grep -qx "$service"; then
    step "backing up first"
    # exec does not go through the image entrypoint, so the binary is named here.
    if docker compose exec -T "$service" uwumail-server backup run; then
      backed_up=true
    else
      warn "no backup was made; that needs a backup server set up in the portal"
      yesno "Update anyway?" y || die "stopped, nothing was changed"
    fi
  else
    warn "UwUMail is not running, so nothing was backed up"
  fi
fi

# ── the new version ───────────────────────────────────────────────────────────────────────────
if $add_antivirus; then
  set_env COMPOSE_PROFILES antivirus
fi

step "fetching the images"
docker compose pull --quiet || die "the images could not be fetched; nothing was changed"
image_tag=$(env_value UWUMAIL_VERSION || printf '')
image_tag=${image_tag:-latest}
if signed_version "$image_tag" && [ "$image_tag" != rollback ]; then
  image_ref=$(docker image inspect --format '{{index .RepoDigests 0}}' "$image:$image_tag" 2>/dev/null)
  if [ -n "$image_ref" ] && ! verify_provenance "oci://$image_ref"; then
    die "the image $image_ref is not signed by the UwUMail-Server workflow; nothing was changed"
  fi
fi

if $add_antivirus; then
  step "switching the virus scanner on"
  docker compose exec -T "$service" uwumail-server settings set spam.antivirus.enabled true >/dev/null ||
    warn "could not switch the scanner on; the portal does it too, under Spam filter"
fi

step "starting the new version"
settled=true
docker compose up -d || die "the new version did not start. What it says: cd $dir && docker compose logs"

# Whether the container is still on its way up: running, never restarted, and not "ready" yet.
# Moving a large database on can take minutes, and the health check calls that unhealthy.
starting() {
  [ "$(docker inspect --format '{{.State.Running}} {{.RestartCount}}' "$service" 2>/dev/null)" = "true 0" ] &&
    ! docker logs "$service" 2>&1 | grep -q 'ready ✉'
}

# Waits two minutes for the container to say it is healthy, and up to fifteen while it is starting.
wait_healthy() {
  printf '  waiting for the server'
  for i in $(seq 1 450); do
    printf '.'
    sleep 2
    case "$(docker inspect --format '{{.State.Health.Status}}' "$service" 2>/dev/null)" in
      healthy)
        printf '\n'
        return 0
        ;;
      unhealthy) starting || break ;;
    esac
    if [ "$i" -eq 60 ]; then
      starting || break
      printf '\n  still starting, probably moving the database on; waiting up to 15 minutes'
    elif [ "$i" -gt 60 ] && ! starting; then
      break
    fi
  done
  printf '\n'
  return 1
}

point_at_backup() {
  if $backed_up; then
    warn "Or put back the backup made just before this update: it is the newest snapshot on your backup server"
    warn "(how: https://github.com/$repo/blob/main/docs/backups.md)."
  else
    warn "No backup was made before this update."
  fi
}

# ── back to the old one, when the new one does not come up ────────────────────────────────────
if ! wait_healthy; then
  # Once the database has moved on, the version from before refuses to open it: going back would
  # only swap one server that does not start for another.
  if docker logs "$service" 2>&1 | grep -q 'applied database migration'; then
    warn "the new version did not come up healthy, but it has already updated the database, so it stays"
    warn "Look at its logs and restart it (cd $dir && docker compose up -d) once the cause is fixed."
    point_at_backup
    warn "What went wrong: cd $dir && docker compose logs $service"
    exit 1
  fi
  warn "the new version did not come up healthy; putting the one from before back"
  if looks_like_version "$running_version"; then
    set_env UWUMAIL_VERSION "$running_version"
  elif [ -n "$running_image" ]; then
    docker tag "$running_image" "$image:rollback" >/dev/null 2>&1 && set_env UWUMAIL_VERSION rollback &&
      printf 'tag %s\n' "$image_tag" >>"$state"
  fi
  docker compose up -d >/dev/null 2>&1
  if ! wait_healthy; then
    # The new version may have moved the database on already, and the old one does not open that.
    printf '\n'
    warn "the version from before does not come up either: the new one has probably already updated the database"
    warn "Start the new version again (UWUMAIL_VERSION=$image_tag in $dir/.env, then docker compose up -d) and look at its logs."
    point_at_backup
    warn "What went wrong: cd $dir && docker compose logs $service"
    exit 1
  fi
  printf '\n'
  warn "UwUMail runs on the version from before, and .env now says which one that is."
  warn "What went wrong: cd $dir && docker compose logs $service"
  # Its own number, so the portal's helper can tell "rolled back" from "stopped before starting".
  exit 3
fi

{
  printf '# Written by update.sh: what it put here, so it knows what it may replace.\n'
  if $keep_compose; then
    printf 'compose keep\n'
  elif $compose_known; then
    printf 'compose %s\n' "$compose_hash"
  fi
} >"$state"
chmod 0644 "$state"

# ── the helper beside it ──────────────────────────────────────────────────────────────────────
# Where the portal looks after this machine, its helper comes along, so what the new version asks
# of it is there too. It is replaced under a new name, so a helper that started this run finishes
# as it began.
if [ -x /usr/local/lib/uwumail-host/helper ]; then
  helper_tmp=$(mktemp -d)
  if fetch_checked uwumail-host.tar.gz "$helper_tmp/uwumail-host.tar.gz" &&
    tar -xzf "$helper_tmp/uwumail-host.tar.gz" -C "$helper_tmp" &&
    bash "$helper_tmp/uwumail-host/install.sh" --dir "$dir" --service "$service" >/dev/null; then
    step "the machine's helper is up to date"
  else
    warn "the machine's helper could not be brought up to date; the portal says so under Server"
  fi
  rm -rf "$helper_tmp"
fi

new_version=$(docker inspect "$service" \
  --format '{{index .Config.Labels "org.opencontainers.image.version"}}' 2>/dev/null)
printf '\n'
if [ -n "$new_version" ] && [ "$new_version" != "$running_version" ]; then
  printf '  UwUMail is on %s now (=^･ω･^=)\n\n' "$new_version"
else
  printf '  UwUMail is up to date (=^･ω･^=)\n\n'
fi
printf '  What is new: %s/latest\n\n' "$releases"
