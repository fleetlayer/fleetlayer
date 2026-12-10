- **The relay counts its refusals in `/healthz`** (sc-12237): `newNameRefusalsLastHour` gives refused new-name claims
  over the last hour by reason (an address's daily limit, the weekly cap, a blocked key, a blocked address), so an
  uptime check can alert on them without log alerting or metrics.
