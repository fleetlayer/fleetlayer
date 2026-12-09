- **The sign-in service believes X-Forwarded-For only when told a proxy is in front** (security, sc-11826).
  `trusted_proxies` is now a top-level setting, defaulting to 0: each connection's own address, for the per-address
  limit on enrolments and the address security events and emails name. Before, it sat under `workload:` and
  defaulted to 1, so with nothing in front a client wrote its own address: it could get past the limit of ten
  enrolments a minute from one address, and choose what its security events recorded. **To upgrade:** behind a
  reverse proxy, set `trusted_proxies: 1` at the top of the sign-in config. Without it, every client shares the
  proxy's address, and ten enrolments a minute between them. A `trusted_proxies` under `workload:` stops the service
  at start, as an unknown setting, so move it.
