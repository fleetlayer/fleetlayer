- **`sign-policy` checks the history before signing on top.** On a version this device didn't sign, `fleetlayer plane
  root sign-policy` replays every version since the one it checked, lists who signed each and in which root version
  with the lines each changed, and warns and asks before signing on top of a version whose signer isn't an admin now
  (`--accept-removed-signers` for scripts). The history is served at `GET /v1/policy/versions` to the root's admin
  devices only, with a proof their device signs.
