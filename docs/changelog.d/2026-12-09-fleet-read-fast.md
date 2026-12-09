- **A person's fleet read is three times faster.** `GET /v1/fleet` as a person (the dashboard, the phone) and a node's
  fleet made a few hundred access decisions and re-read the policy and the directory before each: 5,400 SQL
  statements and 140-180 ms on a quiet copy of a 90-session fleet, and seconds on a busy control plane. A request now
  decides on one view of them, read once: about 500 statements and 45 ms, with the same answer.
