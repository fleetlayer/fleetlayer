- **Bundles can be signed by the node that publishes them (sc-10787).** A node whose control plane is `untrusted`
  seals `{body, sig}`: its signature over its name, the bundle, its version and its items. Every node reads both that
  and the bare items other nodes still send, and refuses a body naming another sender or version than the delivery.
- **An untrusted control plane can't vouch for keys (sc-10787).** A node whose node.yaml marks its plane `untrusted`
  seals bundles, put secrets and reveals only to nodes anchored at the sign-in service, takes bundles only signed by
  an anchored node with its own owner (unsigned ones are refused), and no longer pins a put sender's key on first use from the plane's
  list. Planes you run yourself work as before ([What an untrusted control plane can't make a node
  do](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)).
