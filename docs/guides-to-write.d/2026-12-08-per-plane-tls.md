## Giving each of many hosted control planes its own certificate, with nothing in front able to read it

- **What it is:** a control plane behind an ingress that ends TLS lets the ingress read node tokens and every link.
  Wanted: each control plane holds its own key, and the ingress only routes by name (SNI passthrough).
- **How it was solved:** `fleetlayer-control` gets its certificate itself with TLS-ALPN-01 (`tls:` in control.yaml,
  `crates/fleetlayer-tls`, sc-10767). Footguns found choosing it, each handled there:
  - DNS-01 needs a DNS token, and Cloudflare's can't be narrowed below a zone: every control plane holding one could rewrite
    every record. HTTP-01 needs port 80 routed too. TLS-ALPN-01 rides the same passthrough route as the traffic.
  - Let's Encrypt allows 50 new certificates per registered domain per week; ARI renewals are exempt from every
    limit, so renew through ARI, and a moved control plane that lost its key orders with `replaces` (counted as a renewal).
  - Let's Encrypt allows 10 new accounts per IPv4 address per 3 hours with no overrides: one account per control plane, all
    leaving through a few node addresses, stalls a burst of sign-ups. A shared account key would let any control plane revoke
    every other control plane's certificate, so it's one account each, with IPv6 egress (500 per /48) or accounts made ahead.
  - rustls-acme (0.15) has neither ARI nor external account binding (needed for a second CA such as Google Trust
    Services or ZeroSSL), so it's instant-acme plus a small resolver of our own.
  - Keep the private key out of anything replicated: a database replica or backup holding it could serve the names
    without a trace in certificate transparency. The ACME account key too: Let's Encrypt reuses an account's valid
    authorizations for up to 30 days, so a copied account can get certificates for the names without the route.
  - Write the account key to disk before creating the account (instant-acme's `create_from_key`): a retry after a
    failed save then finds the same account instead of spending another of the 10 per address.
  - The resolver must answer only the control plane's own names, compared whole: no default certificate for an unknown or
    missing SNI, and a connection that negotiated `acme-tls/1` is closed after the handshake.
- **Where it lives now:** `docs/tls.md`. To write: running Fleetlayer's control plane behind Traefik's TCP
  passthrough on k3s.
