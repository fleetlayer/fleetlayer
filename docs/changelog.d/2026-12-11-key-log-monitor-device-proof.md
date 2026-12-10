- **The key log monitor no longer needs the admin token.** `fleetlayer plane root key-log check` reads the list of
  subjects as the fleet key's admin: it asks for the device's passphrase and signs a fresh proof for each request,
  good for that one read, on that control plane, for a minute. The owner of a hosted control plane, who never holds
  its admin token, can now run it, and then sign their first policy. `--admin-token-file` is optional and still works
  for unattended runs. A run that couldn't read the list leaves `sign-policy` refusing.
