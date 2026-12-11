- **Any sender can sign its webhooks** (sc-12456). An endpoint with a signing secret now takes deliveries signed by the
  [Standard Webhooks](https://www.standardwebhooks.com) spec, so your own services can send signed events too. Before,
  only GitHub, Sentry, CircleCI, VisualCI and Postmark could deliver to a signed endpoint. A delivery whose timestamp
  is more than five minutes off is refused as a replay.
