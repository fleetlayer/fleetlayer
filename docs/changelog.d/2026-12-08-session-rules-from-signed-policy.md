- **Rules for single sessions come from the signed policy.** With names sealed, the plane passes a tenant's newest
  signed policy on with each message it decides, and the receiving node keeps the newest version per tenant in
  `policy.json`, refuses older and forked versions, never skips one (it asks for the versions between, and the plane
  sends the message again with them), and checks the tabs against the policy's rules. `fleetlayer plane
  root sign-rules` and `POST /v1/session-rules` are gone.
