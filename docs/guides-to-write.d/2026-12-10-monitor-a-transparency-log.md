## Monitoring a transparency log you own

- **What it is:** a transparency log protects you only if someone reads all of it. Clients check the records they're
  given against a witnessed checkpoint, but a control plane could log a record nobody asks about (a device key added
  to someone's chain, a policy version shown to nobody), or keep a newer record out of what it serves. Only the log's
  owner knows every record that should be there.
- **How it was solved:** `fleetlayer plane root key-log check` on a fleet-key admin's device, on a schedule. It reads
  every leaf and checks the tree only grows from the last checkpoint it kept. It finds each subject's records by
  computing their tags itself and searching every leaf, never by asking the plane whether a leaf exists, and it
  treats any leaf it can't match as a finding. Leaves the plane says it logged late are printed every run, and
  explanations are pinned, so one added after the fact shows. The guide covers setting it up under cron, launchd or a
  systemd timer, choosing witnesses and `--every`, and what to do with each finding.
- **Footguns:** the first run trusts the checkpoint it sees, so seed it with `--checkpoint` from a copy saved elsewhere
  when you can. A cron job that dies quietly looks like a clean log, which is why the node's health warns when no clean
  run is twice `--every` old. Explanations of backfilled leaves are still the plane's word (story sc-11949 makes them
  log leaves), and a tenant who doesn't hold the fleet key can't run it yet (sc-11950).
- **Where it lives:** docs/access-control.md, "The key log's monitor".
