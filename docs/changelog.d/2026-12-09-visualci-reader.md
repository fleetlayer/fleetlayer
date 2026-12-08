- **VisualCI's webhooks have a built-in reader:** a project's `build.waiting` and `build.completed` deliveries become
  `visualci.build.*` events about `<project>@<branch>`, and an endpoint with a signing secret checks VisualCI's
  `X-VisualCI-Signature-256`, refusing unsigned or mismatched deliveries ([Events](../events.md)).
