- **`/healthz` says whether the control plane has rules of its own.** `planePolicy` is true once the default tenant's
  policy is its owner's (signed, or from a policy file) rather than the built-in rules. A hosted cell's manager reports it
  as `plane_policy`, so the account service can ask the owner to sign their first policy.
