## Reaching a control plane on a laptop from a phone, with no Tailscale and no domain

- **What it is:** a phone needs an https address it trusts. A laptop behind NAT has no public address, no domain and
  no certificate, and tunnel services that hand out names (ngrok, Cloudflare Tunnel, sish) end TLS on their own
  servers, so they could read everything, sign-ins and device tokens included.
- **How it was solved:** a relay that routes by the ClientHello's SNI and passes the bytes through untouched. The
  control plane gets its own Let's Encrypt certificate with TLS-ALPN-01, which works through an SNI passthrough
  because the CA's check is itself a TLS handshake for the name. The relay holds no key for anyone's name. The
  gotchas: the DNS records must be DNS-only (a proxied Cloudflare record ends TLS); the relay needs raw TCP on 443, so
  it sits behind a TCP load balancer, never an HTTP ingress or a Cloudflare tunnel; Let's Encrypt allows 50 new
  certificates per registered domain a week, so a relay domain needs a limit increase, or the Public Suffix List
  once it's big enough; and a relay domain should never share a registered domain with your own sites (cookies,
  phishing reputation). frp's `vhost_https` does the same passthrough, but binding names to keys needed a plugin
  service and a Go client beside a Rust one.
- **Where it lives now:** `crates/fleetlayer-relay`, docs/relay.md, docs/tls.md. Guide: "Your agents on your phone,
  without Tailscale".
