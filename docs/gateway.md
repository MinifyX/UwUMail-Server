# UwUMail Gateway

Running a mail server at home is fun until other mail servers refuse to talk to
it: home connections have changing addresses that sit on blocklists (Spamhaus
PBL lists them on purpose), providers block port 25, reverse DNS can't be set,
and behind carrier-grade NAT nothing reaches you at all.

The UwUMail Gateway fixes that with a tiny rented server (a VPS) that has a
fixed public address. It takes all mail, mail app and web connections and
carries them through a tunnel to your UwUMail server at home, and it sends your
outgoing mail from its own address. Other servers, DNS records and mail headers
only ever show the gateway, never your home address.

> Early and just for fun, like the rest of UwUMail. I run it for my own test
> instance.

## How it works

```
                                   VPS                                  at home
 other mail servers ──▶ ┌──────────────────────┐              ┌──────────────────────┐
 mail apps          ──▶ │   UwUMail Gateway    │  QUIC tunnel │    UwUMail Server    │
 browsers           ──▶ │ :25 :465 :587 :993   ◀════════════════ dials out (UDP 443) │
                        │ :80 :443             │              │                      │
                        │                      │              │                      │
 other mail servers ◀── │ outgoing mail leaves │ ◀─ "connect" │ queue, DKIM, TLS     │
                        │ from the VPS address │              │ and all data         │
                        └──────────────────────┘              └──────────────────────┘
```

- **The server dials out.** No port forwarding on your router, and it works
  behind carrier-grade NAT or DS-Lite. The connection is QUIC with a certificate
  on each side; each side pins the other's fingerprint. Anyone else who knocks
  gets little: 16 handshakes at once in all, 2 at once and 20 a minute per
  network, one stream and 256 KB in flight until it has shown to be the paired
  server. Your server's own address never waits behind them.
- **TLS ends at home.** The gateway passes bytes along. It never sees passwords
  or the content of TLS connections (ports 465, 993 and 443, and port 25 and 587
  after STARTTLS); the certificate and its key stay on your server. One thing
  it could do if someone took it over: it answers for your host name, so it
  could get a certificate of its own from a public CA and read along. A CAA
  record bound to your server's account closes that — see
  [DNS records](#dns-records).
- **Real client addresses.** Each carried connection starts with the client's
  address, so SPF checks, login limits and logs work as if the server stood on
  the internet itself.
- **No mail on the VPS.** While your server is away (power cut, update, the
  daily reconnect of the home connection), the gateway answers other mail
  servers with `421 try again later`. They retry for days, as SMTP intends.
- **Outgoing mail stays yours.** Queue, retries and DKIM signing run at home.
  The gateway only opens the connection to the other server, and only to mail
  ports (25, 465, 587) of public addresses, so nobody can use it for anything
  else.

## What you need

- **A small VPS, and it is the gateway's alone.** The gateway is a single
  program that needs a few megabytes of memory; the smallest plan of most
  providers is plenty. Linux with systemd (Debian 12 or newer, Ubuntu 24.04 or
  newer), no other mail or web server on it (pick an image without Plesk or
  similar). It wants ports 25, 80, 443, 465, 587 and 993 for itself, and
  whatever else you put there shares its fate: a restart for an update takes
  that along, and your mail is only as reachable as the busiest thing on the
  machine. `install.sh` says so when it finds company, and installs anyway —
  it is your machine.
- **A fixed IPv4 address** (IPv6 as well is better) with **reverse DNS you can
  set**. Set it before you send the first mail: a gateway whose address has no
  matching reverse entry is turned away by big mail providers outright, with
  answers like `554 Invalid DNS PTR resource record`.
- **Outgoing port 25.** Many providers block it for new servers and open it
  when you ask, so check before you rent — but check for real rather than
  trusting a table: on the STRATO VPS I tried in September 2026 (its network
  belongs to IONOS, AS8560) port 25 was open from the first minute. The setup
  assistant tests the port itself and only points at the provider when the
  port really is closed.

  One provider is worth avoiding for this job: Hetzner Cloud blocks ports 25
  and 465, and you can ask to unblock them only after a month as a customer
  and a paid first invoice, decided case by case
  ([Hetzner FAQ](https://docs.hetzner.com/cloud/servers/faq/)).

  Until port 25 is open, the server can send through a relay on port 587; that
  connection goes through the gateway too.
- **Open ports on the VPS:** TCP 25, 80, 443, 465, 587 and 993 from everywhere, and
  UDP 443 for the tunnel. ManageSieve (4190, [mail rules](sieve.md)) does not go
  through the gateway yet; the webmail and the apps manage rules over 443.
- **At home:** your UwUMail server may send UDP to the VPS.

## Install the gateway

Every release carries a ready gateway for amd64. On the VPS:

```bash
cd /tmp
curl -fsSLO https://github.com/MinifyX/UwUMail-Server/releases/latest/download/uwumail-gateway-linux-amd64.tar.gz
curl -fsSLO https://github.com/MinifyX/UwUMail-Server/releases/latest/download/uwumail-gateway-linux-amd64.tar.gz.sha256
sha256sum -c uwumail-gateway-linux-amd64.tar.gz.sha256
tar -xzf uwumail-gateway-linux-amd64.tar.gz
sudo bash uwumail-gateway/install.sh uwumail-gateway/uwumail-gateway
```

The same commands update it; when a new release is out, the portal shows them
with the exact version.

To follow `main` instead, from a clone of this repository, with the GitHub CLI
(`gh`, logged in, because CI artifacts need a login) and SSH access to the VPS:

```bash
UWUMAIL_GATEWAY_HOST=root@203.0.113.10 scripts/deploy-gateway.sh
```

It takes the gateway that CI built from the newest successful commit on `main`
and checks its SHA-256 sum (`UWUMAIL_GATEWAY_RUN=<run id>` picks another run).
Only a CI run for a push to `main` of this repository is taken, and only while
its commit is still part of `main`: CI also builds pull requests from forks,
and their branch is often called `main` too.
CI builds for amd64 only; for an arm64 VPS, or to try a change before pushing
it, `UWUMAIL_GATEWAY_BUILD=local` builds it with Docker on your machine. The
script then copies it over and runs
[`deploy/gateway/install.sh`](../deploy/gateway/install.sh).

Either way, `install.sh`

- creates the system user `uwumail-gateway`,
- installs the program to `/usr/local/bin/uwumail-gateway`,
- puts the configuration to `/etc/uwumail-gateway/gateway.toml` (an existing one
  is kept), see [`deploy/gateway/gateway.toml`](../deploy/gateway/gateway.toml),
- installs and starts the systemd service, which runs as that user with nothing
  but the permission to use the low ports,
- looks after the machine itself (below),
- shows the pairing code.

The same command updates an installed gateway. The key and the pairing live in
`/var/lib/uwumail-gateway`.

## What it does to the machine

A gateway is a VPS with six ports open to the internet that nobody logs into for
weeks. `install.sh` sets up what such a machine should not be without, and says
what it found. `--no-harden` leaves all of it alone; `--check` changes nothing
and only reports.

- **ufw** with the ports the gateway needs, and the port SSH really listens on —
  asked of `sshd`, not guessed. If a gateway before this one left the handwritten
  nftables rules from this page behind, they are stood down and kept as
  `/etc/nftables.conf.before-uwumail-ufw`; any other rule set is left alone and
  reported instead.
- **fail2ban** against SSH guessing, and as the place the UwUMail server's bans
  land.
- **unattended-upgrades** for security updates only, and never a restart of its
  own accord.
- **sysctl and sshd settings** for a machine on the open internet. Password
  logins over SSH are *reported*, not switched off: it is the best thing you can
  do for this machine, and the worst thing to do behind your back on a VPS with
  no console. The summary prints the two lines that do it once your key works.

Files it writes are remembered by their checksum. Change one and the next run
leaves it alone, putting the new version beside it as `.new`.

### No ban may reach your server

Your server dials in from a home connection. Its address changes every night,
and behind carrier-grade NAT the neighbours share it — so the address a stranger
brute-forces SSH from today can be the one your server connects from tomorrow.
A ban that catches it would take your mail off the internet, and you would find
out from the queue.

Three things keep that from happening:

1. **Every ban is `proto tcp`.** The tunnel is QUIC over UDP 443, so a ban cannot
   reach it at all. Your server gets back in even from an address that is banned.
2. **The gateway knows where the tunnel comes from.** It sees the address on
   every connection — nothing to configure, nothing to look up — and fail2ban
   asks before each ban. IPv6 counts as the whole /64, which is what one
   connection is handed; IPv4 stays the single address, because a range there
   would mean the neighbours too.
3. **A timer frees an address** that was banned before your server moved onto it,
   and takes the trust back when your server moves off it again — last night's
   address belongs to the next customer by morning.

Port 25 has no jail on purpose. The gateway carries TLS it cannot read and never
sees a login, so a jail there could only count connections — and banning a mail
server for connecting often means losing its mail. The gateway's own per-network
limit holds that line instead: at most 1,000 connections at once, 50 from one
IPv4 address or IPv6 /64, and 100 from one IPv6 /48 however many /64s they come
from (`[limits]` in `gateway.toml`: `max_connections`, `max_connections_per_ip`,
`max_connections_per_ipv6_site`).

What the gateway *can* do is act on what your server sees. Your server reads the
failed logins, and hands the addresses worth keeping out to the gateway over the
tunnel, where they stop before they reach the house at all: after too many
failed logins, and after a login nobody there could have meant — but that one
only once the network has come back ten more times while your server keeps it
out (24 hours, then 7 days). One bad login and then silence is dealt with at
home and never becomes a firewall rule. A ban at the gateway lasts an hour;
a network that is still coming after that is handed over again. An admin who
lets an address back in under *Server → Security → Blocks* lifts the ban at the
gateway as well.

These bans cover the ports somebody logs in on — 80, 443, 465, 587 and 993 —
and **never port 25**. Whoever fails to log in is very often a machine that
also carries real mail: a provider's shared address, a hacked account on an
honest server. Mail from there keeps arriving and is judged like any other
mail. For the same reason these bans do not count towards the week fail2ban
gives to addresses that keep getting banned (`recidive`), which would close
every port.

### What it says, and where

The portal shows it under *Server → Delivery → DNS & reachability*: updates waiting on the gateway,
whether security updates install themselves, whether a restart is due, the
firewall and jails, and the address the gateway keeps safe from bans. Logging in
over SSH says the same thing, and `sudo bash install.sh --check` prints it on
demand.

What the gateway logs goes to the server as well, through the tunnel: the
portal's *Logs* page shows those lines marked *Gateway*, and when the server sends
its log to Grafana Loki, they go along with the label `source=gateway` (see
[configuration.md](configuration.md#sending-the-log-to-grafana-loki)). While the
server is away the gateway keeps its last 1000 lines and hands them over when it
is back. `journalctl -u uwumail-gateway` still has all of it.

The buttons for the VPS itself — install its updates, fetch a newer gateway,
restart it — are under *Server → Maintenance → Updates*, where *Update everything* takes the
VPS and the gateway first and the server last (see
[deployment.md](deployment.md#updates)). They are there when `install.sh`
hardened the machine, because that is what puts the privileged helper beside
the gateway; without one that page shows the SSH command to copy once.

What crosses the tunnel for one of those is a single word — `os-update`,
`reboot` or `gateway-update` — and, for the last one, a version number that has
to look like one. Never a command, never a path, never an address: the helper
builds the address it downloads from out of its own constants and checks the
archive against the checksum published beside it. A UwUMail server somebody
broke into must not become root on the VPS.

A gateway update runs the same `install.sh` you ran by hand, so it also
re-applies the hardening. If the new gateway does not come up, the binary from
before goes back and the portal says so.

On the VPS:

| Command | |
| --- | --- |
| `sudo uwumail-gateway code` | Shows the pairing code (also in `journalctl -u uwumail-gateway`) |
| `sudo uwumail-gateway unpair` | Forgets the paired server; the gateway disconnects it and makes a new code |
| `uwumail-gateway --config /etc/uwumail-gateway/gateway.toml check-config` | Checks the configuration |

From 0.1.2 the commands read `/etc/uwumail-gateway/gateway.toml` by themselves
when it exists, like the service does, and `--config` names another file. A
gateway before that only reads it with
`--config /etc/uwumail-gateway/gateway.toml`: `check-config` without it checks
the defaults and not your file, and once you set `public_addresses`, `tunnel`
or `state_dir` there, `code` and `unpair` need it too, or the code carries the
wrong addresses or port.

The firewall is `install.sh`'s job, so there is nothing to write by hand any
more. If you set it up yourself instead, it needs TCP 22, 25, 80, 443, 465, 587
and 993 in, and UDP 443 for the tunnel — and on a VPS that gets its addresses by
DHCP, UDP 68 and 546 as well. Do not leave those two out: a DHCPv6 answer
arrives from a different address than the multicast one it was asked for, so
connection tracking cannot pair it with the request, and without the rule the
IPv6 address quietly expires a few hours later and the machine loses IPv6
altogether. (It cost me exactly that.)

## Pair your server

A pairing code looks like `uwugw1…` and contains the gateway's addresses, the
fingerprint of its certificate and a one-time token.

**In the configuration:** the way for a fresh install, before the first start.
The host name already points to the gateway, so the setup assistant can only be
reached through it once the server is paired; an unpaired gateway closes port
443 and answers 503 on port 80. With the stock `compose.yaml`, the code goes
into `.env`:

```bash
UWUMAIL_GATEWAY_CODE=uwugw1…
```

`compose.yaml` hands it to the server as `UWUMAIL_GATEWAY__CODE`. With your own
compose file, set that variable yourself; in a TOML configuration it is

```toml
[gateway]
code = "uwugw1…"
```

The stock `compose.yaml` always sets `UWUMAIL_GATEWAY__CODE`, empty when `.env`
has no code, and the environment wins over a config file. With that file the
code belongs in `.env`; a `[gateway] code` in a mounted TOML file is ignored.

Then start the server. When it already runs, `sudo docker compose up -d` picks
up the changed `.env`; `restart` does not. The server pairs without an admin
account. The log shows `paired with the UwUMail Gateway` and then
`connected to the UwUMail Gateway`, and as soon as the tunnel is connected the
server asks Let's Encrypt for its certificate (`got a fresh certificate`).

**From the command line** (from 0.1.2), for when you cannot reach the portal
and do not want to put the code into the configuration:

```bash
sudo docker compose exec uwumail uwumail-server gateway pair uwugw1…
sudo docker compose restart uwumail
```

It refuses a code that differs from `gateway.code` in the configuration,
because that one wins on every start. After the restart,
`uwumail-server gateway show` tells whether the gateway accepted the code.

**In the portal:** another way, for a portal you can reach without the
gateway: a server whose name still points to it, or the server's address in
your network. The setup assistant has a step *Reachability* right after
the admin account. It checks whether your connection is a home connection
(Spamhaus PBL), whether its reverse DNS was made up by the provider, which
network it belongs to and whether port 25 works, and recommends a gateway or
sending directly. Choose *Through a gateway*, paste the code and pair; the
panel shows when the tunnel is up and where the host name has to point. After a
pairing from the configuration it shows the gateway as already paired. The
same checks and the pairing stay under *Server → Delivery → DNS & reachability*. Pairing and
forgetting ask for your password again.

The token only works once: the gateway now knows your server by its
certificate, and the server keeps its key and the pairing in its database, so
the code may stay in the configuration. A code there that differs from a
pairing made in the portal replaces it at the next restart, so keep the two the
same or take the code out. `uwumail-server gateway show` shows the pairing.

From then on, mail to other servers **only** leaves through the gateway, also
while it is unreachable (it waits in the queue instead of leaking your home
address). Servers in your own network, like fixed routes to private
addresses, are still reached directly. The health overview has a *Gateway* area
that turns yellow when the tunnel is down and red after five minutes.

`uwumail-server gateway forget`, or *Forget gateway* in the portal, removes the
pairing together with this server's tunnel key, and a new data volume has
neither. The server then pairs with a new key, and the gateway, which still
knows the old one, refuses it: run `sudo uwumail-gateway unpair` on the VPS and
use the new code. The same goes for pairing another server with the gateway.

## DNS records

Everything that pointed to your server now points to the gateway:

| Record | Value |
| --- | --- |
| `mail.example.com A` / `AAAA` | the gateway's addresses (shown in its log and in the pairing) |
| `example.com MX` | `10 mail.example.com.`, as before |
| `example.com TXT` | `v=spf1 mx -all` covers the gateway, because the MX host points to it |
| Reverse DNS of the gateway's addresses | `mail.example.com`, set at the VPS provider |
| `mail.example.com CAA` (recommended) | `0 issue "letsencrypt.org; accounturi=…; validationmethods=http-01"` |

If the domain is at Cloudflare, the portal can set the A and AAAA records for
you: *Point host names here via Cloudflare* under the gateway, in the setup
assistant and under *Server → Delivery → DNS & reachability*. It needs an API token with
"Zone → DNS → Edit", used only for that and never stored. It first shows what
would change, then writes the records, never proxied (Cloudflare's proxy does
not pass mail). Besides the host name it keeps `mta-sts.<domain>`,
`autoconfig.<domain>`, `autodiscover.<domain>`, `imap.<domain>`,
`smtp.<domain>` and `mail.<domain>` in step, but only where they already are
A or AAAA records; a CNAME follows the host name by itself. Records that point
somewhere else, such as your home connection, are only replaced after you tick
that, and an AAAA record goes when the gateway has no IPv6 address.

### A CAA record, so only your server gets certificates

Let's Encrypt checks that whoever asks for a certificate answers on port 80 of
the name, and with a gateway that is the VPS. Someone who took over the VPS
could therefore get a certificate for `mail.example.com` from any public CA,
end TLS there, and read passwords and mail on their way home. A CAA record with
`accounturi` (RFC 8657) allows certificates for the name only from Let's
Encrypt and only for your server's own ACME account; the VPS has no way to use
that account.

The DNS check shows the exact record under the domain the host name belongs to,
with your server's account in it, once the server has a certificate from Let's
Encrypt: *Domains → the domain → DNS*, as a recommended record. With
Cloudflare, tick it under *Add at Cloudflare*; it is never set
without being asked for. Things to know before you publish it:

- It binds the name to **this account**. The account lives in the data
  directory (`tls/acme/account.json`) and comes back with a backup. On a new
  server without it, or when you move to another CA, change or remove the
  record first, or the certificate cannot be renewed. The DNS check says so when
  the record names another account.
- It covers `mail.example.com` and names below it. Other names of yours that
  point to the gateway and are on the certificate, such as `mta-sts.example.com`
  or `imap.example.com`, need the same record if you want them covered too — or
  publish it on `example.com` itself, if nothing else in the domain gets its
  certificates elsewhere.
- Certificate Transparency makes every public certificate visible. A monitoring
  service that watches your domain there (several are free) tells you about a
  certificate you did not ask for, with or without the record.

In your home network, a local DNS entry for `mail.example.com` can keep pointing
straight to your server, so mail apps at home don't take the detour. The entry
moves the whole name, so the home machine then has to answer on ports 443, 993,
465 and 587 itself. When another web server holds port 443 there, the simplest
is to skip the entry and use the gateway from home too; see
[deployment.md](deployment.md#behind-a-reverse-proxy).

## Good to know

- **Only one server per gateway.**
- **Not everything goes through the gateway.** DNS lookups (SPF, DKIM, MX),
  certificate renewals, MTA-STS policy fetches, and mail fetched from other
  providers all leave from home, not through the tunnel. None of it ends up in
  your DNS records or mail headers — but the web server behind an `_mta-sts`
  domain you send to, and a provider you fetch mail from, do see your home
  address in their own logs. If hiding it from them matters, front those with a
  VPN or expect them to know it.
- **Public ports follow the gateway's own config, not your server's.** A
  listener you switch off at home (an empty `listen.*`) is still carried on the
  gateway's public port unless you also turn it off in the gateway's
  `gateway.toml`. Every service keeps its own TLS/AUTH gate, so nothing opens up
  by itself.
- **Dual-stack households:** the tunnel is dialled over one address family, and
  only that one is spared from bans. A wrong password from a household device
  reaching the gateway over the other family can ban that address for an hour
  (the tunnel itself stays up).
- **Trust the VPS like the server.** Someone who breaks into it cannot read TLS
  connections as long as the [CAA record](#a-caa-record-so-only-your-server-gets-certificates)
  is in place; without it they can get a certificate for your host name and read
  everything, passwords included. They could also strip STARTTLS on port 25 like
  any network on the way (MTA-STS protects against that), and hand connections
  to your server with made-up client addresses. Keep it updated and locked down.
- **The tunnel waits a moment.** A new home address after a reconnect means a
  new tunnel after a few seconds; mail senders in that moment get a 421 and try
  again.
