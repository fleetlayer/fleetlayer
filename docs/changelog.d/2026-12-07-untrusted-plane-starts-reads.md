- **A node's own `capacity:` holds for starts through the control plane.** A session another machine starts on a full
  node is now refused by that node too, not only when the plane says it's full.
- **More that a node refuses from an untrusted control plane (sc-10787).** With `control.untrusted`, a session the
  plane starts opens only in a folder its agent already trusts and only the node's user can write (the node never marks
  one trusted on the plane's word, and refuses OpenCode and harnesses no plugin speaks for)
  and within the node's own `capacity:` whatever the plane says, the node always seals its transcripts, terminals
  on its sessions aren't opened through the plane, and a granted own instructions file isn't read. Harness plugins answer a check-only `harness/prepare` (`check:
  true`) for this ([What an untrusted control plane can't make a node
  do](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)).
