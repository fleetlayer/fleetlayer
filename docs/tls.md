# HTTPS from the control plane itself

`fleetlayer-control` can serve HTTPS with a certificate of its own, so nothing in front of it ever reads its traffic.
Use it when the control plane sits behind an ingress that passes connections through by name without opening them
(a hosted cell, a Kubernetes cluster, a home router forwarding port 443). If a reverse proxy you trust already ends
TLS for it (Caddy, Traefik, a Cloudflare tunnel), you don't need this.

## What it does

- It gets its certificate from an ACME CA (Let's Encrypt by default) with the **TLS-ALPN-01** check: the CA connects
  to port 443 of each name, and the control plane answers on that same connection. It needs no DNS credentials and
  no port 80, and works through any ingress that routes by name (SNI).
- It renews when the CA's renewal information (ARI, RFC 9773) says to, so renewals don't count against Let's
  Encrypt's limits. With a CA that gives no renewal information, it renews two thirds of the way through the
  certificate's life.
- Its **private key and its ACME account stay on the machine**, in `tls.dir`, readable only by the control plane's
  user. They never go into the database, so a database copy, backup or replica can't serve your names or order a
  certificate for them (a CA trusts an account's recent checks for up to 30 days). Only the certificate chain, which
  is public, is kept in the database. A copy that moved without `tls.dir` makes a new account and key, passes the
  check again, and orders a certificate that replaces the old one, which the CA counts as a renewal. To move a
  control plane and keep its account, move `tls.dir` the way you'd move any secret: encrypted, never in the clear.
- **Its certificate key stays the same across renewals**, so its pin does too: the SHA-256 of the certificate's public
  key, shown as `tls.pin` in `/healthz`. The QR code `fleetlayer up` and `fleetlayer phone` print through the relay
  carries it, so the phone app can refuse any other server answering for the name, even one with a valid certificate.
  A control plane that
  moved without `tls.dir`, or whose key file was lost, has a new key and pin: phones paired by QR code then need a new
  code. Changing the key on purpose works the same way for now (delete the key file in `tls.dir`, restart, scan again).
- **A key file its group can read is still used, and reported.** On Kubernetes, a pod's `fsGroup` makes every file on
  the volume readable by the group each time it's mounted. Making a new key then would change the pin and break every
  paired phone, so the control plane keeps serving with that key and reports itself degraded in `/healthz`, naming the
  file, until it's private again. Set `fsGroupChangePolicy: OnRootMismatch` on the pod (or leave `fsGroup` out) and
  `chmod 600` the files in `tls.dir` once. If someone else could have read the certificate's key, change it as above.
- **More than two new certificates in 30 days is reported.** Renewals come about every 60 days, so a third within 30
  days means something orders one when none is due, such as a restart that lost the key or the stored certificate.
  `/healthz` reports the control plane degraded until the count drops back. Each one counts against the CA's weekly
  limit. The times are kept in the store beside the certificate, so a restart doesn't forget them.
- **A key file any user can read or change stops the control plane from starting** (mode 644, say): it may have been
  copied, so it's neither served nor replaced. `chmod 600` it to keep it, or remove it to start over with a new key.
  A link, or anything that isn't a plain file, where a key or the ACME account should be stops it too, so nothing is
  ever written over it.
- It answers only for its own names, compared whole and case-insensitively. A connection for any other name, or with
  no name at all, gets no certificate and fails.
- When the CA refuses or can't be reached, it retries after 1, 2, 4… minutes, up to six hours apart. Until the first
  certificate arrives, HTTPS handshakes fail and the plain listeners keep working.
- Proxy headers (`X-Forwarded-For`, `X-Real-IP`, `Forwarded`) are dropped on the HTTPS listeners: nothing can proxy
  inside a passthrough connection, so `trusted_proxies` never applies there.
- A client gets five seconds to finish its handshake, and at most 4,096 handshakes run at once. Beyond that, new
  connections are closed straight away, so a flood of half-open connections can't stop the CA's check or renewals.

## Watching it

`/healthz` shows the certificate's state under `tls` (`waiting`, or `ready` with when it ends and the last error). It
reports the control plane degraded when the certificate ends within a week (renewal starts about a month before), an
HTTPS listener stopped, or a file in `tls.dir` can be read by its group (above), and warns when a renewal failed or the first certificate has taken over a day. Waiting for
the first certificate becomes degraded only after three days, well past any rollout, so a new control plane whose DNS is slow
doesn't fail its rollout but one that never gets a certificate still alerts.

That's the full answer on the plain listener (`listen`). On the HTTPS listener, which faces the internet, `/healthz`
answers only `{"ok": true}` or `false`, with the same status code (`?strict` still turns degraded into 503), so an
uptime check works there without telling strangers your nodes' names or the build you run.

## Set it up

Point your names' DNS at the machine (or at the ingress in front of it), make sure port 443 of each name reaches
`tls.listen`, and add to `control.yaml`:

```yaml
tls:
  names: [fleet.example.com]               # the API, node links and pages
  listen: 0.0.0.0:7443
  hooks_names: [hooks.fleet.example.com]   # optional: webhooks (GitHub's, Sentry's) on a listener of their own
  hooks_listen: 0.0.0.0:7444
  dir: ~/.local/state/fleetlayer/control/tls   # optional: the keys' directory (default: tls/ beside the database)
  acme_directory: https://acme-v02.api.letsencrypt.org/directory   # optional
  relay: https://fleetlayer.link           # optional: a name under it reaches this control plane through the relay
  ct_watch: true                           # with a relay: watch Certificate Transparency for its name (default true)
```

- One certificate covers `names` and `hooks_names`. The ingress sends each name to its listener.
- `tls.dir` holds only the TLS keys: the control plane makes it private to its user (mode 700) on every write, so
  never point it at the state directory itself or anything shared.
- `names_file`, `hooks_names_file` and `acme_directory_file` read the same values from files at start, one per line,
  for settings shared by many control planes (a hosted cell reads its names from its Secret). When `names_file`
  isn't there, the control plane starts without its HTTPS listeners and says so in its log; a missing
  `hooks_names_file` or `acme_directory_file` counts as empty.
- The plain listeners (`listen`, `hooks_listen` at the top level) keep working beside the TLS ones. Keep them for the
  machine or the cluster's own traffic (health checks, a control plane signer in the same cell), and don't route outside
  traffic to them.
- The door for [outside agents](outside-agents.md#open-the-door) (`door_listen`) has no HTTPS listener here. Put it
  behind a tunnel or a proxy that serves HTTPS.
- `relay` makes the name under the relay's (`k7m2qx4fpa.fleetlayer.link`, from `fleetlayer admin relay claim`)
  reach the control plane through [the relay](relay.md), for a control plane with no public address: `listen` can
  then stay on `127.0.0.1`.
- To try it without using up Let's Encrypt's limits, set `acme_directory` to its staging directory,
  `https://acme-staging-v02.api.letsencrypt.org/directory`. Browsers don't trust its certificates.

## Let's Encrypt's limits

Let's Encrypt allows 50 new certificates per registered domain every 7 days, and 10 new accounts per IPv4 address every
3 hours (500 per IPv6 /48). Each control plane makes one account the first time it starts, and one certificate per set
of names. Renewals through ARI are exempt from every limit. If you run many control planes under one domain, ask Let's
Encrypt for a higher limit for that domain, or spread new ones out: a control plane that hits a limit waits and tries
again by itself.
