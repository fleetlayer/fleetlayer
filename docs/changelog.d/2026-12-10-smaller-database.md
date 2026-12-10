- **A smaller control-plane database.** GitHub's per-check updates (`check_run`, `check_suite`, `status`), two
  thirds of a busy fleet's events, are kept seven days like `session.status`; a run's result (`workflow_run`) keeps
  the full `event_days`. Closed tool connections are forgotten after 30 days. `/healthz` reports the database's
  size (`database: {bytes, walBytes}`), for an alert on growth (sc-12069).
