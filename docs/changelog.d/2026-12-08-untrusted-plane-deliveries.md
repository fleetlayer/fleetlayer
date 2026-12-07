- **What an untrusted control plane says itself is marked as such (sc-10787).** On a node whose node.yaml marks its
  plane `untrusted`, an event or a message no other node's session vouched for in a sealed address is framed as outside data with the
  node's own marker, isn't queued past a session waiting on its person, and meets every rule for single sessions as if
  from anyone. A person's words typed in through the plane start with "(via the control plane, not signed by the
  person)", and a child's notice comes without its last message.
- **Revealed secrets are signed by the node that reveals them on untrusted planes (sc-10787).** The asking node opens
  one only if it's signed by the node it asked, names the plugin asked, and was read after the ask began
  (`node/secrets_open` takes `source` and `plugin`, and answers `untrusted`). Planes you run yourself work as
  before.
