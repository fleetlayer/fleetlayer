- **`fleetlayer plane chain show` says whether each phone and Mac is confirmed,** worked out on your own machine with
  the apps you list in `attestation.json` in its config folder and its own copy of Google's revocation list (fetched
  when a day old, refused by the control plane's rules, trusted for seven days). `--json` adds `confirmations`
  (sc-11235).
