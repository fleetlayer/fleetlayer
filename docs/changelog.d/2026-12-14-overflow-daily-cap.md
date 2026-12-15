- **A daily cap on the overflow account** (sc-12809): the most it may spend in any 24 hours. It always applies.
  Admins set it on the Usage page or with `fleetlayer usage cap`, and `usage.overflow.daily_cap` gives a starting
  value. Once it's reached, the account closes to every session and Needs you asks whether to allow another
  cap's worth. It opens again by itself once the last 24 hours fall under the cap. An agent can lower the cap; raising it or
  turning it off asks you. An account in use whose spending hasn't been read for 30 minutes closes too. The overflow
  account starting to spend, and every change to the cap, now reach your phone.
