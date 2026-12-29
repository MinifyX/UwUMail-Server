#!/usr/bin/env bash
# The root helpers on the gateway and on the host share a directory with the side they distrust,
# which can put a symlink wherever a name is. They must never follow one: not when they write, not
# when they set a mode, and not while a job runs (security-audit-0.5.2 G-5 and S-12,
# security-audit-0.8.0 INF-3).
#
# Runs as any user, with jq. A canary file stands for the root-owned file an attack would aim at,
# and every test plants symlinks to it at the worst moment. It has to come out untouched.
#
#   bash deploy/tests/helpers.sh
set -uo pipefail

deploy="$(cd "$(dirname "$0")/.." && pwd)"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failed=0

canary="$work/canary"
new_canary() {
  printf 'canary\n' >"$canary"
  chmod 0600 "$canary"
}
canary_intact() {
  [ "$(cat "$canary")" = canary ] && [ "$(stat -c %a "$canary")" = 600 ]
}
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

# The other side wins every race: right after each file is written, its name is a symlink to the
# canary. Whatever the helper does with the name afterwards reaches the canary.
losing_every_race() {
  eval "real_$(declare -f safe_write)"
  safe_write() {
    real_safe_write "$@"
    local status=$?
    rm -f -- "$1"
    ln -s "$canary" "$1"
    return $status
  }
}

# Nothing these would reach is on a test machine, and nothing may be.
apt-get() { :; }
do-release-upgrade() { :; }
ufw() { :; }
nft() { :; }
logger() { :; }
fail2ban-client() {
  case "${1:-}" in
    status) [ $# -eq 1 ] && printf '%s\n' '`- Jail list:	sshd' ;;
  esac
  return 0
}

# ── the gateway ───────────────────────────────────────────────────────────────────────────────
(
  export UWUMAIL_GATEWAY_STATE="$work/gateway" UWUMAIL_GATEWAY_PRIVATE="$work/gateway-helper"
  mkdir -p "$UWUMAIL_GATEWAY_STATE" "$work/elsewhere"
  # shellcheck source=deploy/gateway/hardening/helper
  . "$deploy/gateway/hardening/helper"

  # What fail2ban was told lives where the gateway cannot write, and the old list is not written to.
  printf '192.0.2.1 0 192.0.2.1/32\n' >"$state/trusted"
  new_canary
  ln -s "$canary" "$state/ignoring"
  keep_the_trusted_out_of_jails
  check "gateway: the old ignoring list is not written through a symlink" canary_intact
  check "gateway: the ignoring list moved to the helper's own directory" \
    grep -qxF 192.0.2.1/32 "$UWUMAIL_GATEWAY_PRIVATE/ignoring"

  # Carrying off the bans must not move them into a directory the name points to.
  printf '{"action":"ban","ip":"198.51.100.7"}\n' >"$bans_file"
  ln -s "$work/elsewhere" "$bans_file.now"
  carry_out_bans
  check "gateway: waiting bans are not moved through a symlink" test -z "$(ls -A "$work/elsewhere")"

  # Steps are chained: a dist-upgrade that failed is not made good by the autoremove after it.
  real_run_apt=$(declare -f run_apt)
  os_kind() { printf 'debian'; }
  run_apt() { [ "$1" != dist-upgrade ]; }
  run_job aptf os-update ""
  check "gateway: an update apt could not finish is not reported as done" \
    test "$(jq -r .state "$state/job-aptf.json")" = failed
  eval "$real_run_apt"

  # A job that reads its input must not eat the ones behind it.
  do_reboot() { cat >/dev/null; job_state "$1" "done"; }
  printf '{"id":"eat1","verb":"reboot","at":%s}\n{"id":"eat2","verb":"reboot","at":%s}\n' \
    "$(date +%s)" "$(date +%s)" >"$jobs_file"
  UWUMAIL_HELPER_COPY=1 cmd_task
  check "gateway: a job cannot swallow the job after it" test "$(jq -r .state "$state/job-eat2.json")" = "done"

  # Of a chatty job the end is kept, and only that.
  do_reboot() { { head -c 200000 /dev/zero | tr '\0' x; printf 'the end\n'; } | job_log "$1"; }
  run_job long reboot ""
  capped() { [ "$(stat -c %s "$1")" -le "$LOG_MAX_BYTES" ] && tail -c 8 "$1" | grep -qx 'the end'; }
  check "gateway: a chatty job's log is cut to its end" capped "$state/job-long.log"

  # A new gateway that does not come up is taken back, also when install.sh is what noticed.
  gateway_binary="$work/uwumail-gateway"
  printf '#!/bin/sh\necho uwumail-gateway 0.1.0\n' >"$gateway_binary"
  chmod 0755 "$gateway_binary"
  dpkg() { printf 'amd64\n'; }
  curl() { :; }
  sha256sum() { :; }
  journalctl() { :; }
  sleep() { :; }
  tar() { mkdir -p "$4/uwumail-gateway" && printf '#!/bin/sh\n' >"$4/uwumail-gateway/uwumail-gateway" && chmod 0755 "$4/uwumail-gateway/uwumail-gateway"; }
  bash() { cp "$2" "$gateway_binary"; return 1; }
  systemctl() { grep -q 0.1.0 "$gateway_binary"; }
  run_job back gateway-update 0.2.0
  taken_back() { grep -q 0.1.0 "$gateway_binary" && jq -r .error "$state/job-back.json" | grep -q 'the one before is running again'; }
  check "gateway: a new gateway that does not come up makes way for the one before" taken_back
  unset -f dpkg curl sha256sum journalctl sleep tar bash systemctl

  losing_every_race
  new_canary
  job_state abcd running
  check "gateway: a job's state is not chmodded through a symlink" canary_intact

  new_canary
  cmd_machine
  check "gateway: machine.json is not chmodded through a symlink" canary_intact

  new_canary
  note_reboot
  check "gateway: the restart's time is not written through a symlink" canary_intact

  # After a boot the report is asked for at once instead of up to two hours later.
  systemctl() { printf '%s\n' "$*" >>"$work/systemctl"; }
  rm -f -- "$report_file"; printf "{}" >"$report_file"; touch -d @1 "$report_file"
  report_after_boot
  check "gateway: a report from before the boot is asked for again" grep -q uwumail-gateway-machine "$work/systemctl"
  rm -f "$work/systemctl"
  touch "$report_file"
  report_after_boot
  check "gateway: a report from this boot is left alone" test ! -e "$work/systemctl"
  unset -f systemctl

  # A job whose log is swapped for a symlink while it runs, and one planted before it starts.
  do_reboot() {
    printf 'first\n' | job_log "$1"
    rm -f -- "$state/job-$1.log"
    ln -s "$canary" "$state/job-$1.log"
    printf 'second\n' | job_log "$1"
  }
  new_canary
  ln -s "$canary" "$state/job-efgh.log"
  run_job efgh reboot ""
  check "gateway: a job's log is never written through a symlink" canary_intact

  # The gateway can replace machine.json, and the report goes to root's terminal (GW-4).
  rm -f -- "$report_file"
  jq -n '{system: {name: "Debian \u001b]0;owned\u0007GNU/Linux\u009b31m 12", updates: "3\u001b[2J",
          securityUpdates: 1, rebootRequired: false, newRelease: "\u009b2J13"}}' >"$report_file"
  plain_report() {
    local shown
    shown=$(cmd_report)
    printf '%s\n' "$shown" | grep -q 'UwUMail Gateway  .  Debian 0owned' &&
      printf '%s\n' "$shown" | grep -q '^  0 updates wait\|Everything is up to date' &&
      ! printf '%s' "$shown" | LC_ALL=C grep -q $'[\x01-\x08\x0b-\x1f\x7f]\|\xc2[\x80-\x9f]'
  }
  check "gateway: the report shows no escape sequences a crafted machine.json carries" plain_report
  exit "$failed"
) || failed=1

# ── the gateway's installer ───────────────────────────────────────────────────────────────────
# install.sh runs as root, also from a job whose log the gateway reads, and ends with a report that
# quotes the gateway's own `trusted` file (security-audit-0.16.0 GW-2).
(
  # shellcheck source=deploy/gateway/install.sh
  . "$deploy/gateway/install.sh"
  state="$work/installer"
  mkdir -p "$state"
  # shellcheck disable=SC2034 # read by report()
  harden=false
  uwumail-gateway() { :; }

  new_canary
  ln -s "$canary" "$state/trusted"
  not_leaked() { ! report | grep -q canary; }
  check "installer: the report does not read the trusted addresses through a symlink" not_leaked

  rm -f -- "$state/trusted"
  printf '192.0.2.1 0 192.0.2.1/32\n\033]0;owned\007 0 x\nroot:$6$salt$hash:19000:0 0 x\n2001:db8::1 0 2001:db8::/64\n' >"$state/trusted"
  only_addresses() {
    local shown
    shown=$(report)
    printf '%s\n' "$shown" | grep -q 'protected *192\.0\.2\.1 2001:db8::1$' &&
      ! printf '%s\n' "$shown" | grep -q -e root: -e owned -e $'\033'
  }
  check "installer: the report shows addresses from the trusted file and nothing else" only_addresses

  sshd() { printf 'port 2222\nport 22\naddressfamily any\n'; }
  check "installer: every port sshd listens on is kept open" test "$(ssh_ports | xargs)" = "22 2222"
  sshd() { return 1; }
  check "installer: without an answer from sshd it is port 22" test "$(ssh_ports)" = 22
  exit "$failed"
) || failed=1

# ── the host ──────────────────────────────────────────────────────────────────────────────────
(
  export UWUMAIL_HOST_STATE="$work/host" UWUMAIL_HOST_CONFIG="$work/no-such-host.conf"
  mkdir -p "$UWUMAIL_HOST_STATE/bridge"
  # shellcheck source=deploy/host/helper
  . "$deploy/host/helper"
  os_kind() { printf 'unknown'; }
  look_around() { :; }
  deployed() { :; }

  cmd_machine
  made_as_before() { [ ! -L "$1" ] && [ "$(stat -c %a "$1")" = 640 ]; }
  check "host: machine.json is a regular file with the mode it always had" made_as_before "$machine_file"

  # The VPN's settings come from the side the helper distrusts.
  new_canary
  ln -s "$canary" "$vpn_request"
  refused_symlink() { ! take_vpn_request >/dev/null 2>&1; }
  check "host: vpn.json is not read through a symlink" refused_symlink
  rm -f -- "$vpn_request"
  printf '{"env":{"VPN_TYPE":"wireguard"}}' >"$vpn_request"
  taken() { [ "$(take_vpn_request)" = '{"env":{"VPN_TYPE":"wireguard"}}' ] && [ ! -e "$vpn_request" ]; }
  check "host: vpn.json is read once and removed, it holds keys" taken

  good='{"env":{"VPN_SERVICE_PROVIDER":"private internet access","VPN_TYPE":"wireguard","WIREGUARD_PRIVATE_KEY":"a+b/c="}}'
  lines_ok() {
    [ "$(vpn_env_lines "$good")" = "$(printf "VPN_SERVICE_PROVIDER='private internet access'\nVPN_TYPE='wireguard'\nWIREGUARD_PRIVATE_KEY='a+b/c='")" ]
  }
  check "host: known VPN settings become quoted .env.vpn lines" lines_ok
  refuses() { ! vpn_env_lines "$1" >/dev/null 2>&1; }
  check "host: a variable that is not on the list is refused" refuses '{"env":{"LD_PRELOAD":"/x"}}'
  check "host: a quote cannot end the value" refuses '{"env":{"OPENVPN_PASSWORD":"x'"'"'\nFOO=1"}}'
  check "host: a backslash cannot escape the closing quote" refuses '{"env":{"OPENVPN_PASSWORD":"x\\"}}'
  check "host: a new line cannot start a variable" refuses '{"env":{"OPENVPN_PASSWORD":"x\nHTTPPROXY_LOG=on"}}'
  check "host: an unknown provider is refused" refuses '{"env":{"VPN_SERVICE_PROVIDER":"evil"}}'
  harmless() { printf '%s\n' "$1" | ovpn_is_harmless; }
  check "host: a plain OpenVPN file passes" harmless $'client\nremote 203.0.113.1 1194\nauth-user-pass\n<ca>\nx\n</ca>'
  not_harmless() { ! printf '%s\n' "$1" | ovpn_is_harmless; }
  check "host: an OpenVPN file that runs a script is refused" not_harmless $'client\n  up /tmp/x.sh'
  check "host: an OpenVPN file that loads a plugin is refused" not_harmless $'client\nplugin /x.so'
  check "host: an OpenVPN file that reads a login from a file is refused" not_harmless $'auth-user-pass /etc/shadow'
  # Only what is known to be a connection gets through, however the rest is spelled (GW-8).
  check "host: a quoted directive is refused" not_harmless $'client\n"up" /tmp/x.sh'
  check "host: a directive in capitals is refused" not_harmless $'client\nUP /tmp/x.sh'
  check "host: a directive the filter does not know is refused" not_harmless $'client\ndns-updown /tmp/x.sh'
  check "host: a certificate read from a file is refused" not_harmless $'client\nca /etc/shadow'
  check "host: a key read from a file is refused" not_harmless $'client\ntls-auth /etc/ta.key 1'
  check "host: an inline block closed by another is refused" not_harmless $'<ca>\nx\n</cert>\nup /tmp/x.sh'
  check "host: an inline block never closed is refused" not_harmless $'client\n<ca>\nx'
  check "host: an unknown inline block is refused" not_harmless $'<script>\nx\n</script>'
  check "host: a provider's file with CRLF, comments and inline keys passes" harmless \
    $'# provider\r\nclient\r\ndev tun\r\nproto udp\r\nremote 203.0.113.1 1194\r\nauth-user-pass ; gluetun\r\ncipher AES-256-GCM\r\n<ca>\r\n-----BEGIN CERTIFICATE-----\r\nMIIB\r\n</ca>\r\nkey-direction 1\r\n<tls-auth>\r\nabc\r\n</tls-auth>\r\n'

  vpn_status() { printf '{"configured":true,"provider":"nordvpn","type":"wireguard","state":"running","health":"healthy","always":true}'; }
  refresh_vpn_status
  vpn_written() { [ "$(jq -r '.vpn.provider + " " + (.verbs | join(","))' "$machine_file")" = "nordvpn os-update,reboot,reboot-cancel,uwumail-update,helper-update,vpn-apply,vpn-stop,vpn-remove" ] && made_as_before "$machine_file"; }
  check "host: the VPN's state is written into machine.json without asking apt" vpn_written

  COMPOSE_DIR="$work/compose"
  mkdir -p "$COMPOSE_DIR"
  printf 'UWUMAIL_HOSTNAME=mail.example.org\nCOMPOSE_PROFILES=antivirus\n' >"$COMPOSE_DIR/.env"
  set_profile add vpn
  profiles_are() { [ "$(compose_profiles)" = "$1" ]; }
  check "host: the VPN joins the profiles already there" profiles_are antivirus,vpn
  set_profile add vpn
  check "host: adding it twice keeps it once" profiles_are antivirus,vpn
  set_profile remove vpn
  set_profile remove antivirus
  no_profiles_line() { ! grep -q COMPOSE_PROFILES "$COMPOSE_DIR/.env" && grep -q UWUMAIL_HOSTNAME "$COMPOSE_DIR/.env"; }
  check "host: without profiles the line goes, the rest stays" no_profiles_line

  # Removing the VPN takes its settings and its OpenVPN file with it, and nothing else.
  set_profile add vpn
  mkdir -p "$COMPOSE_DIR/vpn"
  printf "VPN_TYPE='wireguard'\n" >"$COMPOSE_DIR/.env.vpn"
  printf 'client\n' >"$COMPOSE_DIR/vpn/custom.ovpn"
  compose() { :; }
  (exec 3>/dev/null && do_vpn_remove wxyz)
  vpn_gone() {
    [ ! -e "$COMPOSE_DIR/.env.vpn" ] && [ ! -e "$COMPOSE_DIR/vpn/custom.ovpn" ] && [ -z "$(compose_profiles)" ] &&
      grep -q UWUMAIL_HOSTNAME "$COMPOSE_DIR/.env" && [ "$(jq -r .state "$bridge/job-wxyz.json")" = "done" ]
  }
  check "host: removing the VPN takes its settings, its file and its profile" vpn_gone

  # A new release is only used when it matches its checksum; where it comes from is fixed here.
  fetch() {
    case "$1" in
      "$releases/update.sh") printf 'echo new\n' >"$2" ;;
      "$releases/update.sh.sha256") printf '%s  update.sh\n' "$(printf 'echo new\n' | sha256sum | cut -d' ' -f1)" >"$2" ;;
      "$releases/bad.sh") printf 'echo evil\n' >"$2" ;;
      "$releases/bad.sh.sha256") printf '%s  bad.sh\n' "$(printf 'echo new\n' | sha256sum | cut -d' ' -f1)" >"$2" ;;
      *) return 1 ;;
    esac
  }
  fetched() { fetch_checked update.sh "$work/fetched.sh" && [ "$(cat "$work/fetched.sh")" = "echo new" ]; }
  check "host: a release file that matches its checksum is taken" fetched
  refused_bad() { ! fetch_checked bad.sh "$work/bad.sh" 2>/dev/null; }
  check "host: a release file that does not match its checksum is refused" refused_bad
  update_from_github() { [ "$releases" = "https://github.com/MinifyX/UwUMail-Server/releases/latest/download" ]; }
  check "host: new versions come from the project's releases, nowhere else" update_from_github
  # What the portal sends along with an update is a word from a list, and a flag comes of it. The
  # stand-in update.sh notes what it was called with and stops the way a changed compose.yaml does.
  real_fetch_checked=$(declare -f fetch_checked)
  calls="$work/calls" # the helper's functions have a $work and an $asked of their own
  fetch_checked() { printf 'echo "$*" >>"%s"\nexit 4\n' "$calls" >"$2"; }
  now=$(date +%s)
  printf '{"id":"upd1","verb":"uwumail-update","at":%s,"channel":"beta","compose":"keep"}\n' "$now" >"$jobs_file"
  printf '{"id":"upd2","verb":"uwumail-update","at":%s,"channel":"beta --force"}\n' "$now" >>"$jobs_file"
  printf '{"id":"upd3","verb":"uwumail-update","at":%s,"compose":"delete"}\n' "$now" >>"$jobs_file"
  cmd_task >/dev/null 2>&1
  options_passed() {
    [ "$(wc -l <"$calls")" = 1 ] && grep -q -- '--yes --version beta --keep-compose$' "$calls" &&
      [ "$(jq -r .error "$bridge/job-upd1.json")" = compose ] &&
      [ "$(jq -r .state "$bridge/job-upd2.json")$(jq -r .state "$bridge/job-upd3.json")" = failedfailed ]
  }
  check "host: an update takes its channel and compose choice from a list, and says when compose.yaml is in the way" options_passed
  eval "$real_fetch_checked"
  unset -f compose fetch

  # Steps are chained: a dist-upgrade that failed is not made good by the autoremove after it.
  real_run_apt=$(declare -f run_apt)
  os_kind() { printf 'debian'; }
  run_apt() { [ "$1" != dist-upgrade ]; }
  run_job aptf os-update ""
  check "host: an update apt could not finish is not reported as done" \
    test "$(jq -r .state "$bridge/job-aptf.json")" = failed
  eval "$real_run_apt"

  # A job that reads its input must not eat the ones behind it.
  do_reboot() { cat >/dev/null; job_state "$1" "done"; }
  printf '{"id":"eat1","verb":"reboot","at":%s}\n{"id":"eat2","verb":"reboot","at":%s}\n' \
    "$(date +%s)" "$(date +%s)" >"$jobs_file"
  UWUMAIL_HELPER_COPY=1 cmd_task
  check "host: a job cannot swallow the job after it" test "$(jq -r .state "$bridge/job-eat2.json")" = "done"

  # Of a chatty job the end is kept, and only that.
  do_reboot() { { head -c 200000 /dev/zero | tr '\0' x; printf 'the end\n'; } | job_log "$1"; }
  run_job long reboot ""
  capped() { [ "$(stat -c %s "$1")" -le "$LOG_MAX_BYTES" ] && tail -c 8 "$1" | grep -qx 'the end'; }
  check "host: a chatty job's log is cut to its end" capped "$bridge/job-long.log"
  os_kind() { printf 'unknown'; }

  losing_every_race
  new_canary
  job_state abcd running
  check "host: a job's state is not chmodded through a symlink" canary_intact

  new_canary
  cmd_machine
  check "host: machine.json is not chmodded through a symlink" canary_intact

  new_canary
  refresh_vpn_status
  check "host: the VPN's state is not written through a symlink" canary_intact

  new_canary
  note_reboot
  check "host: the restart's time is not written through a symlink" canary_intact
  shutdown() { :; }
  systemctl() { return 1; }
  rm -f -- "$bridge/reboot.json"; printf '{"at":1}' >"$bridge/reboot.json"
  run_job ijkl reboot-cancel
  check "host: calling the restart off takes its time away" test ! -e "$bridge/reboot.json"
  unset -f shutdown systemctl

  do_reboot() {
    printf 'first\n' | job_log "$1"
    rm -f -- "$bridge/job-$1.log"
    ln -s "$canary" "$bridge/job-$1.log"
    printf 'second\n' | job_log "$1"
  }
  new_canary
  ln -s "$canary" "$bridge/job-efgh.log"
  run_job efgh reboot
  check "host: a job's log is never written through a symlink" canary_intact

  # The container can replace machine.json, and the report goes to root's terminal (GW-4).
  rm -f -- "$machine_file"
  jq -n '{checkedAt: 1790000000, name: "Debian\u001b[2J 12\u009b31m", kind: "vps", updates: 2,
          securityUpdates: 1, rebootRequired: false, alone: false, others: ["nginx\u0007\u001b]0;owned"],
          image: "registry.example/uwumail-server:0.16.0", digest: "sha256:ab"}' >"$machine_file"
  plain_host_report() {
    local shown
    shown=$(cmd_report)
    printf '%s\n' "$shown" | grep -q 'system     Debian2J 1231m (vps)' &&
      printf '%s\n' "$shown" | grep -q 'alone      no: nginx0owned' &&
      ! printf '%s' "$shown" | LC_ALL=C grep -q $'[\x01-\x08\x0b-\x1f\x7f]\|\xc2[\x80-\x9f]'
  }
  check "host: the report shows no escape sequences a crafted machine.json carries" plain_host_report
  exit "$failed"
) || failed=1

# ── phased updates ────────────────────────────────────────────────────────────────────────────
# Ubuntu holds some updates back from a machine for a while (phasing). They are not waiting updates:
# the job could not install them, and counting them left the portal asking forever. Fixtures are what
# `apt full-upgrade` and `apt-get -s dist-upgrade` print on Ubuntu 26.04.
apt_full_upgrade_output='Hit:1 http://security.ubuntu.com/ubuntu resolute-security InRelease
12 packages can be upgraded. Run '"'"'apt list --upgradable'"'"' to see them.
Not upgrading yet due to phasing:
  dirmngr  gnupg  gnupg-l10n  gnupg-utils  gpg  gpg-agent  gpg-wks-client  gpgconf  gpgsm  gpgv  libldap-common  libldap2

Summary:
  Upgrading: 0, Installing: 0, Removing: 0, Not Upgrading: 12'
apt_get_simulation='Reading package lists...
Calculating upgrade...
The following upgrades have been deferred due to phasing:
  gpgv
The following packages will be upgraded:
  apt tar
2 upgraded, 0 newly installed, 0 to remove and 1 not upgraded.
Inst apt [3.2.1ubuntu0.1] (3.2.2ubuntu0.1 Ubuntu:26.04/resolute-updates [amd64])
Inst tar [1.35+dfsg-4ubuntu0.4] (1.35+dfsg-4ubuntu0.5 Ubuntu:26.04/resolute-security [amd64])
Conf apt (3.2.2ubuntu0.1 Ubuntu:26.04/resolute-updates [amd64])
Conf tar (1.35+dfsg-4ubuntu0.5 Ubuntu:26.04/resolute-security [amd64])'
only_phased='The following upgrades have been deferred due to phasing:
  gpgv libldap2
0 upgraded, 0 newly installed, 0 to remove and 2 not upgraded.'
for side in gateway/hardening host; do
  (
    export UWUMAIL_GATEWAY_STATE="$work/phased-gw" UWUMAIL_GATEWAY_PRIVATE="$work/phased-gwp"
    export UWUMAIL_HOST_STATE="$work/phased-host" UWUMAIL_HOST_CONFIG="$work/no-such-host.conf"
    mkdir -p "$UWUMAIL_GATEWAY_STATE" "$UWUMAIL_HOST_STATE/bridge"
    # shellcheck source=/dev/null
    . "$deploy/$side/helper"
    name=${side%%/*}
    names() { phased_packages <<<"$1" | tr '\n' ' '; }
    check "$name: phased packages from apt's summary" \
      test "$(names "$apt_full_upgrade_output")" = "dirmngr gnupg gnupg-l10n gnupg-utils gpg gpg-agent gpg-wks-client gpgconf gpgsm gpgv libldap-common libldap2 "
    check "$name: phased packages from apt-get's simulation" test "$(names "$apt_get_simulation")" = "gpgv "
    check "$name: phased updates are not counted as waiting" test "$(count_updates <<<"$apt_get_simulation" | cut -d' ' -f1)" = 2
    # The security count comes from apt-check where the machine has it, and never exceeds the total.
    check "$name: nothing waits when all of it is phased" test "$(count_updates <<<"$only_phased" | tr -d '\n')" = "0 0"
    exit "$failed"
  ) || failed=1
done
(
  export UWUMAIL_GATEWAY_STATE="$work/phased-gw" UWUMAIL_GATEWAY_PRIVATE="$work/phased-gwp"
  . "$deploy/gateway/hardening/helper"
  jq -n '{writtenAt: 1, system: {name: "Ubuntu 26.04 LTS", updates: 0, securityUpdates: 0, phasedUpdates: ["gpgv", "gpg"]}}' >"$report_file"
  # Read once: grep -q leaving early would kill cmd_report by SIGPIPE under pipefail.
  held_back_reported() {
    local out
    out=$(cmd_report)
    grep -q '2 more Ubuntu holds back for now (phased update)' <<<"$out" && grep -q 'Everything is up to date.' <<<"$out"
  }
  check "gateway: the report names held-back updates and still says up to date" held_back_reported
  exit "$failed"
) || failed=1

exit "$failed"
