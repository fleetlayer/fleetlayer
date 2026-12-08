## Rules for single sessions are part of the signed policy, not a second signature

- **What it is:** with sealed session names, the receiving node checks the rules for single sessions itself. Before,
  an admin signed those rules separately from the policy (`fleetlayer plane root sign-rules`). That meant two
  signatures to keep in step: rules could be signed without the policy they came from, or the other way round.
- **How it was solved** (sc-9495): the rules come from the tenant's signed policy. Every message carries the
  tenant's newest signed policy, and the node reads the rules out of the policy's own text. A node keeps one signed
  policy per tenant (`policy.json`) and takes only a version that follows the one it holds; an older version or a fork
  is refused. A gap isn't skipped: a control plane that hid a version from one admin could have them sign a fork on an
  older one, so the node asks for the versions between and replays them (sc-10962). `sign-rules`,
  `/v1/session-rules` and their table are gone. A control plane whose names are sealed but whose policy isn't signed starts,
  holds the rules fail-closed, and health names `fleetlayer plane root sign-policy`. Health also flags a policy
  signed by an admin the fleet key has since dropped.
- **Where it lives now:** `crates/fleetlayer-protocol` (`session_rules::extract`), the node's policy store,
  docs/envelopes.md and docs/plane-root.md; it belongs in the guide on signing your access policy.
