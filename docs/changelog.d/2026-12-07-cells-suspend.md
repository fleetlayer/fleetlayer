- **The cell provisioner suspends and resumes cells.** Two new signed requests, `POST /v1/cells/<name>/suspend` and
  `/resume`, each take a reason (`unpaid`, `owner`, `support` or `deleted`). A cell stays stopped while any reason is
  left, and its volume, replica and plane keys are kept. `GET /v1/cells/<name>` lists the reasons and when the
  earliest began. The provisioner's admission policy lets it change nothing else on a Cell. Past
  `max_suspensions_per_hour` (5) it refuses suspensions, and its new heartbeat (`heartbeat.provisioner_url`, also
  failing when credential renewal fails) alerts ([Many control planes on one cluster](cells.md#requests)).
