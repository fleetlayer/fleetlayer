- **`fleetlayer up` adds nothing to a machine that's already set up.** On a node whose node.yaml existed (one written
  by configuration management, say), `up` appended a `gateway:` line, wrote gateway.yaml and started a gateway nobody
  asked for, and on a node.yaml without a `control:` section it started a control plane too. Now it runs only what the
  machine's files name: the gateway when node.yaml names it (or gateway.yaml is there), the control plane when node.yaml
  links to one here (or its settings are here). `fleetlayer up --gateway` adds the gateway when you want one. A fresh
  setup still gets everything.
