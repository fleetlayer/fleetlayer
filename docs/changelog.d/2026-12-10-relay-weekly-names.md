- **The relay gives out at most 45 new names a week.** Each new name gets its own certificate, and Let's Encrypt
  issues 50 a week under one registered domain, so past that every new name's certificate would fail. Now the relay
  refuses a claim once it has given out `names_per_week` (45) in the last 7 days. It answers 503 with the day a name
  frees up and Tailscale as the way round it, warns in its log, and shows `newNamesFullThisWeek` in `/healthz`. A
  control plane that already has a name keeps it (sc-11356).
