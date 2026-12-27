#!/usr/bin/env bash
# Installs, updates and hardens the UwUMail Gateway on a Linux machine with systemd
# (Ubuntu 24.04+ or Debian 12+; built and run on Ubuntu 26.04).
#
#   sudo bash install.sh ./uwumail-gateway
#
# The same command does all of it, every time: a first install, an update to a newer gateway, and
# a check that everything around it is still in place. It is written to be run again and again.
#
# It installs the gateway itself — the system user, the binary, the configuration, the service —
# and then looks after the machine it runs on:
#
#   ufw                  only the ports the gateway needs, and SSH
#   fail2ban             against SSH guessing, and as the place the UwUMail server's bans go
#   unattended-upgrades  security updates install themselves; everything else is reported
#   sysctl, sshd         the settings a machine on the open internet should not be without
#
# One rule runs through all of it: nothing here may ever lock out the UwUMail server. Its tunnel
# comes from a home connection whose address changes nightly, and behind carrier-grade NAT the
# neighbours share it — so today's brute-forcer can be tomorrow's server. Bans are therefore always
# `proto tcp` (the tunnel is UDP and out of reach), fail2ban asks the helper before every ban, and
# a timer frees an address the server turns out to be using.
#
#   --no-harden   only the gateway itself, nothing about the machine
#   --check       change nothing, just say how things stand
set -uo pipefail

config=/etc/uwumail-gateway/gateway.toml
state=/var/lib/uwumail-gateway
helper_dir=/usr/local/lib/uwumail-gateway
# What this script wrote last time, so a file you changed since is never overwritten. It lies where
# only root can write, beside the helper's own list: in the gateway's directory the gateway could
# swap it, or the temporary file beside it, for a symlink (security-audit-0.8.0 INF-3).
private=/var/lib/uwumail-gateway-helper
written="$private/written.sha256"
# Where versions before 0.8.0 kept it.
old_written="$state/written.sha256"

binary=""
harden=true
check=false
for argument in "$@"; do
  case "$argument" in
    --no-harden) harden=false ;;
    --check) check=true ;;
    -h | --help)
      awk 'NR > 1 { if (!/^#/) exit; sub(/^# ?/, ""); print }' "$0"
      exit 0
      ;;
    -*)
      echo "unknown option: $argument" >&2
      exit 2
      ;;
    *) binary="$argument" ;;
  esac
done

# deploy/tests/helpers.sh sources this file for its functions; only a real run needs root.
if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  if [ "$(id -u)" -ne 0 ]; then
    echo "please run this as root (sudo bash install.sh ...)" >&2
    exit 1
  fi
  if ! $check && [ -z "$binary" ]; then
    echo "usage: sudo bash install.sh ./uwumail-gateway [--no-harden] [--check]" >&2
    exit 2
  fi
fi

here="$(cd "$(dirname "$0")" && pwd)"
hardening="$here/hardening"

# What the report at the end is made of.
notes=()
warnings=()
note() { notes+=("$1"); }
warn() {
  warnings+=("$1")
  printf '  (>_<) %s\n' "$1" >&2
}
step() { printf '  %s\n' "$1"; }

# ── files this script owns ────────────────────────────────────────────────────────────────────
# Put a file in place unless someone changed it since we wrote it. Then the new version lands
# beside it as .new and is reported, the way a package manager treats a config file you edited.
place() {
  local source="$1" target="$2" mode="${3:-0644}"
  local now before
  now=$(sha256sum "$source" | cut -d' ' -f1)
  if [ -f "$target" ]; then
    local current
    current=$(sha256sum "$target" | cut -d' ' -f1)
    if [ "$current" = "$now" ]; then
      # Already what we would write. Noted all the same, so a later version of this file knows it
      # may replace it — a file that matches ours is ours, however it got there.
      remember "$target" "$now"
      return 0
    fi
    move_written
    before=$(grep -F " $target" "$written" 2>/dev/null | cut -d' ' -f1)
    if [ -n "$before" ] && [ "$current" != "$before" ]; then
      install -m "$mode" "$source" "$target.new"
      warn "you changed $target; the new version is next to it as $target.new"
      return 1
    fi
  fi
  install -D -m "$mode" "$source" "$target"
  remember "$target" "$now"
  return 0
}

remember() {
  local target="$1" sum="$2"
  move_written
  touch "$written"
  grep -vF " $1" "$written" >"$written.tmp" 2>/dev/null || true
  printf '%s %s\n' "$sum" "$target" >>"$written.tmp"
  mv -f "$written.tmp" "$written"
}

# Takes the list over from where an older version kept it, once: only a regular file is read, and
# the old name goes either way.
move_written() {
  install -d -m 0700 "$private"
  if [ ! -e "$written" ] && [ -f "$old_written" ] && [ ! -L "$old_written" ]; then
    cat -- "$old_written" >"$written.tmp" 2>/dev/null && mv -f "$written.tmp" "$written"
  fi
  rm -f -- "$old_written" "$old_written.tmp"
}

# ── the gateway itself ────────────────────────────────────────────────────────────────────────
install_gateway() {
  local before=""
  command -v uwumail-gateway >/dev/null 2>&1 && before=$(uwumail-gateway --version 2>/dev/null | awk '{print $2}')

  if ! id uwumail-gateway >/dev/null 2>&1; then
    useradd --system --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin uwumail-gateway
  fi
  # Installed first: the file may arrive without the executable bit (from a machine that has no
  # such bit at all), and running it from where it landed would fail for that reason alone.
  install -m 0755 "$binary" /usr/local/bin/uwumail-gateway.new
  trap 'rm -f /usr/local/bin/uwumail-gateway.new' EXIT
  # Fails early when the binary does not fit this machine, before it replaces a working one. The
  # script runs without `set -e`, so the guard needs its own `|| exit` -- otherwise a binary that
  # cannot run here was moved into place anyway and the service restarted into failure (G-8).
  /usr/local/bin/uwumail-gateway.new --version >/dev/null || {
    echo "the new gateway binary does not run on this machine; keeping the current one" >&2
    exit 1
  }
  mv /usr/local/bin/uwumail-gateway.new /usr/local/bin/uwumail-gateway
  trap - EXIT

  install -d -m 0755 /etc/uwumail-gateway
  if [ ! -f "$config" ]; then
    install -m 0644 "$here/gateway.toml" "$config"
  fi
  /usr/local/bin/uwumail-gateway --config "$config" check-config >/dev/null || {
    echo "the gateway does not accept its configuration; not starting it" >&2
    exit 1
  }

  place "$here/uwumail-gateway.service" /etc/systemd/system/uwumail-gateway.service
  systemctl daemon-reload
  systemctl enable uwumail-gateway >/dev/null 2>&1
  systemctl restart uwumail-gateway

  local after
  after=$(uwumail-gateway --version 2>/dev/null | awk '{print $2}')
  if [ -z "$before" ]; then
    note "Gateway|installed|$after"
  elif [ "$before" = "$after" ]; then
    note "Gateway|unchanged|$after"
  else
    note "Gateway|updated|$before → $after"
  fi
}

wait_for_gateway() {
  local _
  for _ in $(seq 1 10); do
    if systemctl is-active --quiet uwumail-gateway && [ -e "$state/identity.json" ]; then
      return 0
    fi
    sleep 1
  done
  systemctl is-active --quiet uwumail-gateway && return 0
  journalctl -u uwumail-gateway --no-pager --lines 30
  echo "the gateway did not start" >&2
  exit 1
}

# ── the machine around it ─────────────────────────────────────────────────────────────────────
# The port SSH really listens on, asked of sshd rather than guessed: locking yourself out of a VPS
# that has no console is the one mistake this script must not make.
# sshd may listen on several; closing any of them could cut the connection this runs over.
ssh_ports() {
  local ports
  ports=$(sshd -T 2>/dev/null | awk '/^port [0-9]+$/ { print $2 }' | sort -un)
  printf '%s\n' "${ports:-22}"
}

# The tunnel's UDP port from the configuration, so a gateway that moved it still gets let through.
tunnel_port() {
  local port
  port=$(sed -n 's/^[[:space:]]*tunnel[[:space:]]*=[[:space:]]*"\(.*\)".*/\1/p' "$config" 2>/dev/null | sed 's/.*://')
  [[ "$port" =~ ^[0-9]+$ ]] || port=443
  printf '%s' "$port"
}

# Whether ufw is actually on.
#
# Asked for the whole word, and this is not fussiness: `ufw status` answers "Status: inactive" when
# it is off, and a plain `grep active` matches that happily — "in-active" contains "active". That
# one missing anchor meant the installer believed the firewall was already up, never switched it
# on, and then reported it as running. Two gateways spent an evening with no firewall because of it.
firewall_is_on() {
  ufw status 2>/dev/null | head -1 | grep -q '^Status: active$'
}

set_up_firewall() {
  if ! command -v ufw >/dev/null 2>&1; then
    DEBIAN_FRONTEND=noninteractive apt-get install -y ufw >/dev/null 2>&1 || {
      warn "could not install ufw; the firewall is still up to you"
      note "Firewall|missing|ufw could not be installed"
      return 1
    }
  fi

  local ssh tunnel port
  ssh=$(ssh_ports | xargs)
  tunnel=$(tunnel_port)

  # SSH first and always, before anything is switched on.
  for port in $ssh; do ufw allow "$port/tcp" comment "ssh" >/dev/null; done
  ufw allow 25/tcp comment "mail from other servers" >/dev/null
  ufw allow 80/tcp comment "certificate challenges" >/dev/null
  ufw allow 443/tcp comment "portal, web mail, JMAP" >/dev/null
  ufw allow 465/tcp comment "mail apps over TLS" >/dev/null
  ufw allow 587/tcp comment "mail apps with STARTTLS" >/dev/null
  ufw allow 993/tcp comment "mail apps reading mail" >/dev/null
  ufw allow "$tunnel/udp" comment "the tunnel to the UwUMail server" >/dev/null
  ufw default deny incoming >/dev/null 2>&1
  ufw default allow outgoing >/dev/null 2>&1

  # Checked rather than trusted: if the rule is not there, switching the firewall on cuts the cable
  # this script is running over.
  #
  # Asked of `show added`, not of `status`: while ufw is off — which is exactly when this matters,
  # because that is when it is about to be switched on — `status` prints "Status: inactive" and no
  # rules at all, so looking there would find nothing and give up on every first install.
  for port in $ssh; do
    if ! ufw show added 2>/dev/null | grep -E "allow $port/tcp( |$)" >/dev/null; then
      warn "ufw has no rule for SSH on port $port; leaving the firewall off"
      note "Firewall|off|no SSH rule, not switched on"
      return 1
    fi
  done

  # ufw goes on first, so there is never a moment with no firewall at all: for the few seconds that
  # both are up they allow the same ports, which is harmless.
  if ! firewall_is_on; then
    ufw --force enable >/dev/null
  fi

  # Then the old rule set goes. Stopping nftables.service runs `nft flush ruleset`, which empties
  # the table for everyone, and systemd does not always finish that before the next command runs.
  # So instead of guessing when it is done, ufw is simply told to load its rules again afterwards —
  # `reload` is cheap and says nothing about timing.
  retire_old_nftables
  ufw reload >/dev/null 2>&1

  # Said only once it is true. "The firewall is on" is not a claim to make from the exit code of
  # the command that was supposed to switch it on.
  if firewall_is_on; then
    note "Firewall|ufw|$ssh 25 80 443 465 587 993/tcp · $tunnel/udp"
  else
    warn "ufw did not come up; this machine has no firewall right now. Try: ufw --force enable"
    note "Firewall|NOT ON|ufw refused to start"
    return 1
  fi
}

# The gateway's documentation used to hand out an nftables rule set to write by hand. With ufw in
# charge, two firewalls would each have their own idea of what is open. Ours is recognised by the
# comment it was published with and stood down; anything else is left alone and only reported.
retire_old_nftables() {
  systemctl is-enabled nftables >/dev/null 2>&1 || return 0
  local rules=/etc/nftables.conf
  [ -f "$rules" ] || return 0
  # Our own rule set went out in more than one wording: the one from docs/gateway.md, which names
  # the tunnel on the UDP line, and the one machines ended up with, which says whose it is in the
  # first line. Both are ours; anything that says neither is someone else's and is left alone.
  if grep -qE "UwUMail Gateway|tunnel to the UwUMail server" "$rules" 2>/dev/null; then
    cp -a "$rules" "$rules.before-uwumail-ufw"
    # Stopping the service runs `nft flush ruleset`, which empties the table for everyone — so this
    # has to be finished before ufw puts anything there. `disable --now` comes back before the stop
    # job has run, and the flush then arrived after ufw was up and carried its rules off with it,
    # leaving the machine with no firewall at all. Hence: stop, wait for it, then disable.
    systemctl stop nftables >/dev/null 2>&1
    local _
    for _ in $(seq 1 20); do
      systemctl is-active --quiet nftables || break
      sleep 0.5
    done
    systemctl disable nftables >/dev/null 2>&1
    nft delete table inet filter >/dev/null 2>&1
    note "nftables|stood down|ufw took over, old rules kept as $rules.before-uwumail-ufw"
  else
    warn "nftables is enabled next to ufw with rules that are not the gateway's; check $rules"
    note "nftables|still on|rules that are not ours, left alone"
  fi
}

set_up_fail2ban() {
  if ! command -v fail2ban-client >/dev/null 2>&1; then
    DEBIAN_FRONTEND=noninteractive apt-get install -y fail2ban >/dev/null 2>&1 || {
      warn "could not install fail2ban"
      note "fail2ban|missing|could not be installed"
      return 1
    }
  fi
  # jq reads what the gateway writes; without it the helper cannot do its work.
  command -v jq >/dev/null 2>&1 || DEBIAN_FRONTEND=noninteractive apt-get install -y jq >/dev/null 2>&1

  place "$hardening/jail.local" /etc/fail2ban/jail.d/uwumail-gateway.local
  place "$hardening/filter-uwumail-server.conf" /etc/fail2ban/filter.d/uwumail-server.conf

  systemctl enable fail2ban >/dev/null 2>&1
  if ! systemctl restart fail2ban; then
    warn "fail2ban did not start; run: fail2ban-client -d"
    note "fail2ban|broken|did not start"
    return 1
  fi

  local jails=""
  local _
  for _ in $(seq 1 10); do
    jails=$(fail2ban-client status 2>/dev/null | sed -n 's/.*Jail list:[[:space:]]*//p')
    [ -n "$jails" ] && break
    sleep 1
  done
  if [ -z "$jails" ]; then
    warn "fail2ban is running but has no jails; run: fail2ban-client -d"
    note "fail2ban|no jails|check the configuration"
    return 1
  fi
  note "fail2ban|watching|$jails"
}

install_helper() {
  install -D -m 0755 "$hardening/helper" "$helper_dir/helper"
  remember "$helper_dir/helper" "$(sha256sum "$hardening/helper" | cut -d' ' -f1)"

  for unit in "$hardening"/units/*; do
    place "$unit" "/etc/systemd/system/$(basename "$unit")"
  done
  systemctl daemon-reload
  systemctl enable --now uwumail-gateway-helper.path uwumail-gateway-helper.timer >/dev/null 2>&1
  # What the portal asks this machine for lands in a file; this is what notices.
  systemctl enable --now uwumail-gateway-task.path >/dev/null 2>&1
  systemctl enable uwumail-gateway-machine.timer >/dev/null 2>&1
  systemctl start uwumail-gateway-machine.timer >/dev/null 2>&1

  # The login message, where Ubuntu shows it.
  if [ -d /etc/update-motd.d ]; then
    place "$hardening/motd" /etc/update-motd.d/98-uwumail-gateway 0755
  fi
}

set_up_updates() {
  if ! dpkg -s unattended-upgrades >/dev/null 2>&1; then
    DEBIAN_FRONTEND=noninteractive apt-get install -y unattended-upgrades >/dev/null 2>&1 || {
      warn "could not install unattended-upgrades; security updates will not install themselves"
      note "Updates|manual|unattended-upgrades is missing"
      return 1
    }
  fi
  place "$hardening/unattended-upgrades.conf" /etc/apt/apt.conf.d/52uwumail-gateway-upgrades
  systemctl enable --now unattended-upgrades >/dev/null 2>&1
}

set_up_kernel() {
  place "$hardening/sysctl.conf" /etc/sysctl.d/80-uwumail-gateway.conf &&
    sysctl --system >/dev/null 2>&1
}

set_up_ssh() {
  [ -d /etc/ssh/sshd_config.d ] || return 0
  local target=/etc/ssh/sshd_config.d/60-uwumail-gateway.conf
  if place "$hardening/sshd.conf" "$target"; then
    # Checked before it is loaded: a config file sshd refuses would leave this machine unreachable.
    if sshd -t 2>/dev/null; then
      systemctl reload ssh >/dev/null 2>&1 || systemctl reload sshd >/dev/null 2>&1
    else
      rm -f "$target"
      warn "the SSH settings were refused by sshd and were taken back out"
    fi
  fi

  # Not changed, only said: turning password logins off is the biggest single thing you can do for
  # this machine, and doing it behind your back could lock you out of a VPS with no console.
  if sshd -T 2>/dev/null | grep -q "^passwordauthentication yes"; then
    note "SSH|passwords on|see the advice below"
  else
    note "SSH|keys only|password logins are off"
  fi
}

# ── the report ────────────────────────────────────────────────────────────────────────────────
# The addresses the gateway says the server's tunnel comes from, for the report. `trusted` lies in
# the gateway's own directory and this runs as root, so the name may be a symlink to a file only
# root may read, and whatever is printed here ends up in a job log the gateway can read. So it is
# never read through a symlink, never more than a few kilobytes of it, and nothing but an address
# comes out of it (security-audit-0.16.0 GW-2).
trusted_for_report() {
  local file="$state/trusted" address
  [ -f "$file" ] && [ ! -L "$file" ] || return 0
  head -c 4096 -- "$file" 2>/dev/null | awk '{ print $1 }' | while read -r address; do
    if [[ "$address" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] || [[ "$address" =~ ^[0-9a-fA-F:.]{2,45}$ && "$address" == *:* ]]; then
      printf '%s\n' "$address"
    fi
  done | head -3 | paste -sd' '
}

report() {
  local version
  version=$(uwumail-gateway --version 2>/dev/null | awk '{ print $2 }')
  printf '\n  UwUMail Gateway %s (=^-w-^=)\n\n' "${version:-?}"

  local line what how detail
  for line in "${notes[@]}"; do
    IFS='|' read -r what how detail <<<"$line"
    printf '  %-16s %-14s %s\n' "$what" "$how" "$detail"
  done

  # What the gateway sees of the server, and of the machine.
  local trusted
  trusted=$(trusted_for_report)
  if [ -n "$trusted" ]; then
    printf '  %-16s %-14s %s\n' "UwUMail server" "protected" "$trusted"
  else
    printf '  %-16s %-14s %s\n' "UwUMail server" "waiting" "no tunnel yet; it is protected once it connects"
  fi
  printf '\n'

  if $harden && [ -x "$helper_dir/helper" ]; then
    "$helper_dir/helper" report || true
  fi

  if [ ${#warnings[@]} -gt 0 ]; then
    printf '  Worth a look:\n'
    local warning
    for warning in "${warnings[@]}"; do
      printf '    · %s\n' "$warning"
    done
    printf '\n'
  fi

  if printf '%s\n' "${notes[@]}" | grep -q "^SSH|passwords on"; then
    cat <<'ADVICE'
  Password logins over SSH are still on. fail2ban slows guessing down; keys end it. Once your key
  works, this turns them off:

    echo 'PasswordAuthentication no' > /etc/ssh/sshd_config.d/61-no-passwords.conf
    sshd -t && systemctl reload ssh

  Keep the session you have open until a second one works.

ADVICE
  fi
}

# ── is this machine the gateway's alone? ──────────────────────────────────────────────────────
# The gateway wants 25, 80, 443, 465, 587 and 993 for itself, and anything else here shares its
# fate: a reboot for an update takes that along, and a web server already on 443 keeps the gateway
# from ever answering there. This only ever warns. It is your machine, and a check that refuses to
# run is a check people learn to work around.
look_for_company() {
  local listening="" busy="" others="" port owner service
  command -v ss >/dev/null 2>&1 && listening=$(ss -Hlntp 2>/dev/null)
  for port in 25 80 443 465 587 993; do
    owner=$(printf '%s\n' "$listening" | awk -v want=":$port\$" '$4 ~ want' |
      sed -n 's/.*users:(("\([^"]*\)".*/\1/p' | head -1)
    [ -z "$owner" ] && continue
    # Our own gateway, which is listening there on every run but the first. `ss` cuts the name at
    # fifteen characters, so match the beginning.
    case "$owner" in uwumail-gatew*) continue ;; esac
    busy="$busy $port($owner)"
  done
  # Plesk is `sw-engine`; the mail and web servers are the ones people put on a VPS by habit.
  for service in postfix exim4 sendmail dovecot nginx apache2 httpd caddy lighttpd sw-engine; do
    systemctl is-active --quiet "$service" 2>/dev/null && others="$others $service"
  done
  if [ -n "$busy" ]; then
    warn "something else already listens on:$busy. The gateway needs 25, 80, 443, 465, 587 and 993 for itself."
  fi
  if [ -n "$others" ]; then
    warn "this machine also runs:$others. A gateway VPS should belong to the gateway alone."
  fi
  return 0
}

# ── what actually runs ────────────────────────────────────────────────────────────────────────
[ "${BASH_SOURCE[0]}" = "$0" ] || return 0

if $check; then
  command -v uwumail-gateway >/dev/null 2>&1 || {
    echo "no gateway is installed here" >&2
    exit 1
  }
  version=$(uwumail-gateway --version 2>/dev/null | awk '{ print $2 }')
  if systemctl is-active --quiet uwumail-gateway; then
    note "Gateway|running|$version"
  else
    note "Gateway|stopped|$version"
  fi
  if firewall_is_on; then
    note "Firewall|ufw|active"
  else
    note "Firewall|ufw|not active"
  fi
  if command -v fail2ban-client >/dev/null 2>&1 && fail2ban-client ping >/dev/null 2>&1; then
    note "fail2ban|watching|$(fail2ban-client status 2>/dev/null | sed -n 's/.*Jail list:[[:space:]]*//p')"
  else
    note "fail2ban|not running|"
  fi
  look_for_company
  report
  exit 0
fi

# Before anything is installed, so it is read while there is still a choice.
look_for_company
step "installing the gateway"
install_gateway
wait_for_gateway

if $harden; then
  if [ ! -d "$hardening" ]; then
    warn "this package has no hardening/ folder; only the gateway was installed"
  else
    step "looking after the machine"
    install_helper
    set_up_firewall
    set_up_fail2ban
    set_up_updates
    set_up_kernel
    set_up_ssh
    # Writes the first report, so the summary below has something to say.
    "$helper_dir/helper" machine >/dev/null 2>&1 || warn "could not look at the machine's updates"
    "$helper_dir/helper" tick >/dev/null 2>&1

    # The last word on the firewall, after everything else has had its turn. Switching it on and
    # checking right away was not enough once: a stop job still running in the background emptied
    # the table afterwards, and the run ended with a reassuring summary and an open machine.
    if command -v ufw >/dev/null 2>&1 && ! firewall_is_on; then
      ufw --force enable >/dev/null 2>&1
      if firewall_is_on; then
        warn "the firewall had gone down again during the run and was switched back on"
      else
        warn "this machine has NO firewall right now. Switch it on with: ufw --force enable"
      fi
    fi
  fi
fi

report
# Last, so it is the thing left on screen when a gateway is waiting to be paired.
sleep 1
/usr/local/bin/uwumail-gateway --config "$config" code || true
