- **The control plane can serve HTTPS itself.** With `tls:` in control.yaml it gets its own certificate from Let's
  Encrypt (or another ACME CA) with TLS-ALPN-01, renews it when the CA's renewal information says, and serves the API
  and webhooks on HTTPS listeners of their own, so an ingress in front of it only passes connections through by name.
  The private key stays on the machine, never in the database or its backups. See [HTTPS from the control
  plane](../tls.md).
- **Cell names can't hold two dashes in a row.** `fleetlayer-cells` refuses a name like `xn--80ak6aa92e`, which a
  browser would show as a lookalike in another script once the name is a public host name.
