- **A cap on the overflow account while you're away** (sc-12809). `usage.overflow.away_cap` sets the most the overflow
  account may spend an hour while nobody's at their desk. `usage.overflow.presence_from` names the machine whose
  presence readings say you're there. Past the cap, the account closes to every session, and Needs you asks whether
  to carry on. Back at your desk, it opens again. The overflow account starting to spend now reaches your phone too.
