- **A control plane can say which phones and Macs on a chain are confirmed.** Pin the apps in control.yaml
  (`attestation:` with `apple_apps` and `android_apps`), and the chains it serves carry `confirmations`, its own view
  of each device (every device still works it out for itself). With an Android app pinned, it fetches Google's
  revocation list every 6 hours, keeps the last good one across restarts, refuses a list that's empty, older or less
  than half the size, audits any key that leaves it, reports on `/healthz` after 30 hours without a fresh list, and
  confirms no Android phone after 72, saying why. See "Confirmed phones and Macs" in the device chains docs (sc-11235).
