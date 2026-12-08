- **A lease can last as long as its session works (sc-11423).** A kind with `ttl: session` (a mail filter while a
  coordinator watches CI) gives a session's lease no time limit and no idle limit: it ends when the session releases
  it, stops running or loses its node, or after it has been blocked on the person for `stalled_after` (6h unless set),
  with the new end reason `stalled`. A script's lease of such a kind keeps a TTL, and so does a session's that passes
  `--ttl`. Before, every lease ran into its kind's `max_ttl` (24h at most by default), so a months-long watch had to
  take its filter again each day ([Leases](plugins/leases.md)).
