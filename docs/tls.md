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
- Its **private key stays on the machine**, in `tls.dir`. It never goes into the database, so a database copy,
  backup or replica can't serve your names. The ACME account and the certificate chain are kept in the database and
  move with it. A copy that moved (the database without the key) makes a new key and orders a certificate that
  replaces the old one, which the CA counts as a renewal.
- It answers only for its own names, compared whole and case-insensitively. A connection for any other name, or with
  no name at all, gets no certificate and fails.
- When the CA refuses or can't be reached, it retries after 1, 2, 4… minutes, up to six hours apart. Until the first
  certificate arrives, HTTPS handshakes fail and the plain listeners keep working.

## Set it up

Point your names' DNS at the machine (or at the ingress in front of it), make sure port 443 of each name reaches
`tls.listen`, and add to `control.yaml`:

```yaml
tls:
  names: [fleet.example.com]               # the API, node links and pages
  listen: 0.0.0.0:7443
  hooks_names: [hooks.fleet.example.com]   # optional: webhooks (GitHub's, Sentry's) on a listener of their own
  hooks_listen: 0.0.0.0:7444
  dir: ~/.local/state/fleetlayer/control/tls   # optional: the key's directory (default: tls/ beside the database)
  acme_directory: https://acme-v02.api.letsencrypt.org/directory   # optional
```

- One certificate covers `names` and `hooks_names`. The ingress sends each name to its listener.
- `names_file`, `hooks_names_file` and `acme_directory_file` read the same values from files at start, one per line,
  for settings shared by many control planes (a hosted cell reads its names from its Secret). When `names_file`
  isn't there, the control plane starts without its HTTPS listeners and says so in its log.
- The plain listeners (`listen`, `hooks_listen` at the top level) keep working beside the TLS ones. Keep them for the
  machine or the cluster's own traffic (health checks, a plane signer in the same cell), and don't route outside
  traffic to them.
- To try it without using up Let's Encrypt's limits, set `acme_directory` to its staging directory,
  `https://acme-staging-v02.api.letsencrypt.org/directory`. Browsers don't trust its certificates.

## Let's Encrypt's limits

Let's Encrypt allows 50 new certificates per registered domain every 7 days, and 10 new accounts per IPv4 address every
3 hours (500 per IPv6 /48). Each control plane makes one account the first time it starts, and one certificate per set
of names. Renewals through ARI are exempt from every limit. If you run many control planes under one domain, ask Let's
Encrypt for a higher limit for that domain, or spread new ones out: a control plane that hits a limit waits and tries
again by itself.
