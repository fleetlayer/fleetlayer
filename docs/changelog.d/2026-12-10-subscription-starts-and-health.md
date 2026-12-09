- **A subscription that can't start its session no longer fails the control plane's strict health check** (sc-10725):
  `/healthz` lists it among its warnings, since it's one session's setup, not the plane's health. A closed session's
  removed folder had turned `/healthz?strict` red for ten minutes. And a start that finds the session's folder gone
  now turns that subscription's starting off, rather than failing at every event: the subscription stays, `/healthz`
  warns for a day, and `fleetlayer subscribe … --start` turns it back on.
