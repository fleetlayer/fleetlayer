- **One usage forecast, and it no longer jumps after a reset.** The control plane now sends a single `outlook` per
  pool, at the pace of the last 3 days, and the dashboard, the phone apps and the `usage.forecast` warning all show it.
  Before, the phones went by the last two hours and the dashboard by the last day, so they could name different days.
  The pool's pace now counts what each account used before its reset. Replayed against 10 days of real history, the
  new forecast's median error is about 9 hours, against 18 to 19 before. `atRate` and `atAvg` are gone from
  `GET /v1/usage/trend`; read `outlook`, `pacePerHour` and `basis` instead.
