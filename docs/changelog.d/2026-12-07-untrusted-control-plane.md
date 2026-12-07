- **A node can refuse what an untrusted control plane asks (sc-10787, first part).** `untrusted: true` in node.yaml's
  `control:` block (written by `fleetlayer up --join … --untrusted`, and the default for addresses under
  `fleetlayer.cloud`) marks a plane someone else runs. Such a node doesn't write or remove fleet instructions, doesn't
  run a role window's `on_start` hook (closes are still taken and audited as unsigned), and follows a move only until
  it restarts, never writing the plane's new address into node.yaml. `fleetlayer status` names the mode, and each refusal shows there for a
  day. Planes you run yourself work as before ([What an untrusted control plane can't make a node
  do](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)).
