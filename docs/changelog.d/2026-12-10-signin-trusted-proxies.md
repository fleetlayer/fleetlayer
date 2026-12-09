- **The sign-in service believes X-Forwarded-For only when told a proxy is in front** (sc-11826). `workload:
  trusted_proxies` used to default to 1, so a sign-in service with nothing in front took the last address a client
  wrote in its own header, and a client could choose a new address for every request to get past the limit of ten
  enrolments a minute from one address. It now defaults to 0, the connection's own address. **Behind a reverse proxy,
  set `trusted_proxies: 1`** under `workload:`, or every enrolment counts against the proxy's one address.
