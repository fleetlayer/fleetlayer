- **A tenant's access policy can be signed, version by version, by an admin of the plane root** (`fleetlayer plane root
  sign-policy`). Each version names the one before it by hash, and the plane takes only the next one, from a current
  admin. From the first signed version on, the newest signed version decides and `acl apply`, `acl unapply` and policy
  files are refused for that tenant. `signed_policy: true` in `control.yaml` makes every tenant work that way from the
  start. `sign-policy --out` writes the signed version to a file, for a policy kept in git: the plane takes it from
  its policy file. `GET /v1/policy` and the dashboard's Access rules page show who signed the version in force, and `GET /v1/policy/head` gives its number and hash.
