- **Too many new certificates show in `/healthz`.** The relay and a control plane with its own TLS now report
  themselves degraded when more than two certificates were issued for their names in the last 30 days. Renewals
  explain at most two. The relay's own name got three new certificates in one day on 10 Dec, one at each restart,
  and nothing said so. The count is kept beside the certificate, so restarts don't reset it.
