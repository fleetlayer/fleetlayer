- **`sign-policy` checks the fleet key against the key log.** Before signing, it checks that the fleet key version the
  control plane served is the key log's newest, against the log this device's monitor checked
  (`fleetlayer plane root key-log check`, which it asks you to run once first). A control plane can no longer keep a
  device on an older fleet key, in which a removed admin still is one, without the log showing it. A control plane that
  serves no key log needs `--unlogged-root`, for one run.
