## An admission policy denies every plain request with "no such key: subResource"

- **What it is:** a ValidatingAdmissionPolicy expression like `request.subResource == ''`, meant to tell a change to
  an object apart from one to its `/status`, errors on any request that isn't for a subresource: the API server leaves
  `subResource` unset rather than empty, and CEL fails on a missing field ("resulted in error: no such key:
  subResource"). With the policy's failure policy at `Fail`, that denies the very requests it was written to allow.
  Unit tests that only check the expression's text never see it.
- **How it was solved:** test for presence first: `(!has(request.subResource) || request.subResource == '')`, and the
  same for any optional field of `request`. Run every policy against a real API server (k3s in Docker) with a case for
  each allowed and denied change: that run found it.
- **Where it lives now:** the purger's policy in `crates/fleetlayer-cells/src/policy.rs`, checked by
  `scripts/cells-policy-test`. Belongs in a guide on narrowing a Kubernetes controller's rights with admission
  policies.
