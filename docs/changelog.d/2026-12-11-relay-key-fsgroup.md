- **A relay key that others can read names the likely cause on Kubernetes.** The control plane still refuses to start
  with it. The message, and docs/relay.md, now say that a pod's `fsGroup` loosens the key's mode on each mount, and
  that `fsGroupChangePolicy: OnRootMismatch` keeps it at 600. Found while running a canary control plane on the public
  relay.
