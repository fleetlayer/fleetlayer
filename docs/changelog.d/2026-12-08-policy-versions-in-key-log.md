- **Every signed policy version is in the key transparency log.** The plane appends a `policy` leaf (the tenant, the
  version and its hash) in the transaction that takes the version, so a version is taken only once it's logged.
- **Versions between are checked against the root's history.** When a node catches up on a tenant's policy, each
  version between must be signed by an admin of the root version it names, and name no older root version than the
  one before it: a plane can no longer put a key that was never an admin into a policy's history.
