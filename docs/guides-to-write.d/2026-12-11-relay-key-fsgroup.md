## A control plane on Kubernetes stops starting after a restart: "relay-key can be read by others (mode 660)"

- **What it is:** a control plane on the relay running in a pod with `fsGroup` starts fine the first time, then refuses
  to start after the pod is rescheduled. On each mount, the kubelet gives the volume's files to the `fsGroup` group and
  makes them group-readable, and the control plane won't use a relay key that others can read.
- **How it was solved:** set `fsGroupChangePolicy: OnRootMismatch` on the pod (or leave `fsGroup` out), and run
  `chmod 600` on the key once. The control plane still refuses a key that others can read, rather than tightening it
  quietly, because a loose key may already have been read. The error message now names the Kubernetes cause.
- **Where it lives now:** docs/relay.md ("From a control plane"), and the message in `fleetlayer-relay`'s client.rs.
  It belongs in a guide to running a control plane on Kubernetes.
- **The same mount, HTTPS's files** (sc-12349): fleetlayer-tls ignored a TLS key or ACME account file that others
  could read and ordered a new certificate at every restart. The public relay did that from its first deploy until it
  was found: Let's Encrypt's weekly limit used up one restart at a time, a few seconds of refused handshakes each
  time, and on a control plane a new pin for its phones. Now those files are kept and `/healthz` names them. The
  guide should say to set `fsGroupChangePolicy: OnRootMismatch` before the first start, not after.
