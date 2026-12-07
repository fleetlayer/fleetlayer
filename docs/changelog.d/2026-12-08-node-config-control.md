- **`fleetlayer-node config` shows the control block** (sc-10924): the control plane's address, the token file's path
  (never the token), and whether the node trusts its plane (`untrusted`), noting when that follows the address rather
  than node.yaml. Before, it left `control:` out although the node links with it.
