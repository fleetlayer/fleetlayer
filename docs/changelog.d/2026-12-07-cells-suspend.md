- **The cell provisioner suspends and resumes cells.** Two new signed requests, `POST /v1/cells/<name>/suspend` and
  `/resume`, each take a reason. A cell stays stopped while any reason is left, and its volume, replica and plane
  keys are kept. `GET /v1/cells/<name>` lists the reasons and when the earliest began. The provisioner's admission
  policy lets it change nothing else on a Cell ([Many control planes on one cluster](cells.md#requests)).
