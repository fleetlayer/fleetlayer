## A control plane on Kubernetes stops starting after a restart: "relay-key can be read by others (mode 660)"

- **What it is:** a control plane on the relay running in a pod with `fsGroup` starts fine the first time, then refuses
  to start after the pod is rescheduled. On each mount, the kubelet gives the volume's files to the `fsGroup` group and
  makes them group-readable, and the control plane won't use a relay key that others can read.
- **How it was solved:** set `fsGroupChangePolicy: OnRootMismatch` on the pod (or leave `fsGroup` out), and run
  `chmod 600` on the key once. The control plane still refuses a key that others can read, rather than tightening it
  quietly, because a loose key may already have been read. The error message now names the Kubernetes cause.
- **Where it lives now:** docs/relay.md ("From a control plane"), and the message in `fleetlayer-relay`'s client.rs.
  It belongs in a guide to running a control plane on Kubernetes.
