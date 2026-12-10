- **A TLS key that others can read no longer gets quietly replaced** (sc-12349). On Kubernetes, a pod's `fsGroup` makes
  every file on the volume group-readable at each mount. HTTPS (the control plane's own, and the relay's) then ignored
  its key and ACME account, and ordered a new certificate at every restart. Each one counted against Let's Encrypt's
  weekly limit and refused handshakes for a few seconds, and on a control plane the new key changed the pin that
  paired phones check. Now a file only its group can also read is still used, so the pin stays, and `/healthz`
  reports the control plane degraded (the relay, a problem) naming the file and the fix (`fsGroupChangePolicy:
  OnRootMismatch`, `chmod 600`) until it's private again. A file any user can read or change, which may have been
  copied, or a link where a key belongs, stops the start: neither served nor written over.
- **Hosted cells' pods keep their files private across restarts** (sc-12349): the control, signer, dashboard and
  provisioner pods set `fsGroupChangePolicy: OnRootMismatch` beside `fsGroup`, so kubelet no longer makes the
  volume's keys group-readable at each mount. The container guide's example does the same.
