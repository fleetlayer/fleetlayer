# The relay

A phone can reach a control plane only at an https address. A control plane on a laptop or a home machine often has
none: no Tailscale, no domain, behind NAT. The relay, `fleetlayer-relay`, gives it one, such as
`k7m2qx4fpa.fleetlayer.link`, and passes each connection through to it without opening it:

- **The relay doesn't open the traffic.** It reads only the name a connection asks for (the ClientHello's SNI) and
  copies every byte on to the control plane. The control plane ends TLS with a certificate of its own, which it gets
  from Let's Encrypt with the TLS-ALPN-01 check ([HTTPS from the control plane itself](tls.md)). The check passes
  through the relay like any other connection, so the relay holds no key for anyone's name.
- **Your phone checks it's talking to your own computer.** The relay's operator controls its domain, so a dishonest
  one could get a valid certificate for your name and try to sit in the middle. The QR code `fleetlayer up` prints
  carries a pin of your control plane's own key, and the app sends its pairing code, and later every request, only to
  a server holding that key ([Pairing from a QR code](guides/phone-app.md#pairing-from-a-qr-code)). A phone that
  added the fleet by typing its address has no pin, so for it you trust whoever runs the relay. Run your own relay, or
  use Tailscale, to depend on nobody else. Today's apps can't check the pin yet: they will once the pairing link
  reaches them. Until then, `fleetlayer phone --token` refuses on a computer reached through the relay, and
  fleetlayer.ai/connect, opened from that computer's QR code, points to Tailscale.
- **A name belongs to a key.** A control plane claims its name with an Ed25519 key it keeps, and only a tunnel signed
  by that key carries the name's connections. There are no accounts. Names are 10 random letters and digits, so they
  never pass for anyone's brand.
- **The control plane dials out.** It keeps one WebSocket open to the relay (the tunnel). For each connection the
  relay announces on it, the control plane opens one more WebSocket to carry that connection. Nothing listens on the
  control plane's machine.

Fleetlayer runs the public relay at fleetlayer.link. Run your own to use a domain of your own.

## From a control plane

`fleetlayer up` sets this up by itself on a computer where Tailscale isn't installed (one with Tailscale stopped or
signed out is told to start it, so a control plane meant for the tailnet never lands on the internet): it claims a name, adds
the `tls:` block below to `control.yaml` (unless that file has TLS settings of its own), waits until the certificate
has arrived and prints the QR code for the phone with the new address. It writes its choice to `relay-choice` beside
`control.yaml` and never claims again, so removing the block stops the relay for good; `fleetlayer up --no-relay`
leaves the relay out from the start. Delete `relay-choice` to have `up` offer it again. By hand:

1. `fleetlayer admin relay claim` makes the control plane's key (`relay-key` in its TLS keys' directory) and prints
   its address, `https://k7m2qx4fpa.fleetlayer.link`. Run it again any time: it prints the same address. Pass `--url`
   for another relay.
2. Add the name and the relay to `tls:` in `control.yaml`, and restart the control plane:

   ```yaml
   tls:
     names: [k7m2qx4fpa.fleetlayer.link]
     listen: 127.0.0.1:7443          # only the tunnel reaches it
     relay: https://fleetlayer.link
   ```

The control plane opens its tunnel, gets its certificate through it within a minute or two, and serves the address.
Its `/healthz` shows the tunnel under `relay` (`connected`, since when, the last error). It warns after a minute
without the tunnel and reports itself degraded after ten, since phones can't reach it then. The key moves with the TLS
keys' directory ([Moving](guides/moving.md)): a control plane that lost it claims a new name.

The key file must stay readable only by the control plane's user (mode 600): a control plane whose key others can read
refuses to start, since the key is the name. On Kubernetes, a pod's `fsGroup` makes files on the volume readable by
the group each time it's mounted: set `fsGroupChangePolicy: OnRootMismatch` (or no `fsGroup`) and `chmod 600` the key
once. The TLS keys beside it are kept and reported instead ([HTTPS](tls.md)), since a new certificate key would change
the pin phones check.

## Running it

`fleetlayer-relay --config relay.yaml` reads one settings file:

```yaml
listen: 0.0.0.0:8443            # where port 443 of every name arrives
name: relay.example.com         # the relay's own name; control planes get <label>.relay.example.com
dir: /var/lib/fleetlayer-relay  # the names' database and the relay's own TLS key and ACME account
proxy_protocol: true            # a TCP load balancer in front sends PROXY headers (v1 or v2)
acme_directory: https://acme-v02.api.letsencrypt.org/directory   # optional
limits:                         # optional; these are the defaults
  names_per_address_per_day: 5
  names_per_week: 45            # new names the whole relay gives out in any 7 days (Let's Encrypt's limit, below)
  idle_days: 90                 # a name nobody connected for this long is released (at least 7)
  streams_per_name: 1024        # connections open at once through one name
  connections_per_second: 100   # new connections a second through one name
  bytes_per_month: 107374182400 # 100 GiB a calendar month: past it the name is listed in /healthz, not refused
  open_timeout_secs: 10         # how long a control plane has to open its side of a new connection
  client_streams_per_name: 32   # one client's share of a name (an IPv4 address or an IPv6 /56)...
  client_connections_per_second: 5
  client_bytes_per_month: 10737418240   # ...10 GiB a month
  handshakes_per_client: 16     # connections one client may have mid-handshake at once
  api_idle_secs: 300            # a connection to the relay's own API that passes nothing this long is closed
```

A name's address is public once its certificate is in the certificate transparency logs, so anyone can open
connections to it. Each client (an IPv4 address, or an IPv6 /56, since a home or a server gets that much of its own)
has its own share of a name's limits, checked before the name's own: a stranger who floods a name runs out of their
share, and its owner's phone still gets through. The name's own limits are many shares wide, and its monthly bytes
only raise a flag (`namesPastMonthlyBytes` in `/healthz`, and a warning in the log), so it takes many addresses to
reach them, and even then they never cut the owner off for the month. For those, `block-client` (below). The
handshakes shared by every name (4,096 at once) are limited per client too. All of this needs the clients' real
addresses: behind a load balancer that rewrites them (SNAT) without `proxy_protocol`, every client counts as one.

- **DNS:** the relay's own name and a wildcard under it (`*.relay.example.com`) both point at the relay (or the
  load balancer in front of it). Nothing in front of it may end TLS: a proxied Cloudflare record or an HTTP ingress
  breaks it. A TCP load balancer, or an ingress that passes connections through by name, works.
- **Its own certificate** covers only its own name, from Let's Encrypt with TLS-ALPN-01, kept in `dir/tls`
  (private to the relay's user) and `dir/certificates`. Until it arrives, the API doesn't answer.
- **PROXY protocol:** turn `proxy_protocol` on only when nothing but the load balancer reaches `listen`: the header
  carries the client's address, which every limit counts by. The daily limit on new names counts an IPv6 /48 (a
  tunnel broker hands out whole /48s; an IPv4-mapped address counts as its IPv4 one) as one address, and keeps it only as a salted hash. The relay tells the control
  control plane each connection's client, so the control plane's own limits per address (joins and the like) and its audit log see
  the real client rather than the tunnel.
- **Certificates and cookies share one domain.** Every control plane's name is under the relay's, so Let's Encrypt
  counts them all against one limit (50 new certificates a week for a registered domain) and browsers treat them all
  as one site, until the relay's domain is on the [Public Suffix List](https://publicsuffix.org). Before you open a
  relay to the public, list the domain there, or ask Let's Encrypt for a higher limit.
- The image is `ghcr.io/fleetlayer/fleetlayer-relay` (deploy/Dockerfile.relay), built and signed by the Relay image
  workflow. It runs with a read-only root filesystem and writes only to `dir`.

## The API

On the relay's own name:

| Request | Answer |
|---|---|
| `POST /v1/names` with `{"key": "<Ed25519 public key, base64>"}` | 201 `{"label", "address"}` for a new name, 200 with the same for a key that has one already, 429 past the address's names for the day, 403 when the key's name is blocked. |
| `GET /v1/tunnel` (WebSocket) | The relay sends `{"type":"hello","nonce"}`. The control plane answers `{"type":"auth","name":"<label>","sig"}`, its Ed25519 signature over `fleetlayer-relay tunnel v1\n<label>\n<nonce>`, in base64. Then `{"type":"ready","address"}`, and `{"type":"open","id"}` for each connection. A refusal closes with code 4003 and the reason ("unknown name", "bad signature", "this name is blocked"). A newer tunnel for the same name replaces the older one. |
| `GET /v1/accept/<id>` (WebSocket) | Carries the connection announced as `id`: the client's bytes arrive as binary messages, the ClientHello first, and the control plane's go back the same way. The relay's first message is text, `{"client":"<address>"}`: who the connection is from. An id works once, for `open_timeout_secs`. |
| `GET /healthz` | 200 when healthy, otherwise 503 with the `problems` (see below). |

## Abuse

`fleetlayer-relay block <name> --why "..."` ends the name's tunnel within a minute and refuses it until
`fleetlayer-relay unblock <name>`. Connections already open through the old tunnel run until they end.

`fleetlayer-relay block-client <address or prefix> --why "..."` (`198.51.100.7`, `2001:db8:5::/48`) refuses new
connections from those clients to every name, and their claims, within a minute; `unblock-client` lets them in
again. Use it for clients flooding someone's name, so its owner isn't the one blocked. Its key can't claim another name while it's blocked, and a blocked name is never
released for being idle. The relay's page names the address abuse reports go to.

## Knowing it works

- **`GET /healthz` on the relay's own name** reports the relay's own certificate and how many tunnels are open. It
  answers 503 when there's still no certificate a day after starting, when the certificate ends within a week
  (renewal starts a month before), or when its TLS key or ACME account files can be read by their group. Those are
  still used, so a pod's `fsGroup` doesn't make it order a new certificate at every restart: set
  `fsGroupChangePolicy: OnRootMismatch` and `chmod 600` them once. A file any user can read stops the start instead.
  It also answers 503 when more than two new certificates were issued for the relay's own name in the last 30 days.
  Renewals come about every 60 days, so a third means something orders one when none is due, such as a restart that
  lost the key or the stored certificate. Each one counts against Let's Encrypt's weekly limit. The count is kept with
  the certificate, so restarts don't reset it.
  It's served on the relay's own name over TLS, so a relay that can't get its certificate doesn't answer at all: the
  uptime check fails either way.
- **An end-to-end check through a control plane.** A control plane that uses the relay serves its own `/healthz` at
  its relay address. An uptime check on that address fails when the relay runs but routes nothing: a broken
  wildcard record, a load balancer that lost its backend, tunnels that stopped opening.
- **`newNamesFullThisWeek` in `/healthz`** is true while the relay has given out `names_per_week` new names in the
  last 7 days (checked every minute), and a warning goes to the log when it turns true. Each new name gets its own
  certificate, and Let's Encrypt issues 50 a week under one registered domain, the relay's own certificate among them
  (renewals don't count), so the default stays under that. A refused control plane is told the day a name frees up,
  and that Tailscale needs no relay. Alert on it: it means people can't set up their phones through the relay. Ask
  Let's Encrypt to raise the limit (their rate limit adjustment form) and raise `names_per_week` to match once they
  have.
- **`newNameRefusalsLastHour` in `/healthz`** counts refused `POST /v1/names` over the last hour, by reason:
  `dailyLimit` (an address past its names for the day), `weekFull`, `blockedKey` and `blockedClient`. Alert when one
  climbs past what your relay normally sees: someone is hammering it, or the limits are too tight for real use.
- A container check that only opens a TCP connection to `listen` shows the process is up, not that it routes.

## Browsers and the relay's operator

The phone app checks the control plane's key, from the pin in the QR code, so whoever runs the relay can't stand in
for your control plane there (once the pairing link reaches the apps: until then, phones reach a control plane on the
relay through Tailscale). Browsers can't: through the relay, your dashboard and sign-in pages trust any publicly
valid certificate for the name, and the relay's operator controls the name. So each control plane on a relay watches
Certificate Transparency for its own name:

- **What it catches:** every logged certificate covering the name, wildcards (`*.fleetlayer.link`) and
  precertificates included, whose key isn't the control plane's. Chrome and Safari accept only logged certificates,
  so that's every certificate they'd accept.
- **Who's told:** the control plane's owner. Its `/healthz` goes degraded, naming the certificate, until that
  certificate expires. The relay isn't told.
- **How:** every four hours it asks Cert Spotter's free API (SSLMate) about its name, with no account. It starts
  from when its relay key was made, so nothing issued since the name was claimed is missed, and it keeps that
  starting point and its place in `ct-watch.json` in the TLS keys' directory, so a move doesn't shift either. No answer for a day shows as a warning.
- **What it tells SSLMate:** that your control plane's address goes with its name. The name is public in the logs
  anyway, but the address isn't. `ct_watch: false` under `tls:` turns the watch off. crt.sh answers the same question,
  should Cert Spotter's free use change.
