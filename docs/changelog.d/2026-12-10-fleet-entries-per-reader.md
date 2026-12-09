- **What changed.** A node gets only the sealed session-name entries it can open. Each entry carries about 1.6 KB per
  reader, and `link/fleet` used to send every one, whole, on every fleet change, to every node that may see the
  session. Now a node names its sealing key when it lists the fleet (`reader`), and the control plane sends only the
  entries sealed to that key. Fleet reads that don't open names (a session's start, a drain) get none (sc-10475).
