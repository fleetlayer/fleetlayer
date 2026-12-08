## The control plane's trust endpoints aren't in the protocol reference

- **What it is:** someone writing a client of their own (another phone app, a script that checks a control plane) reads
  docs/protocol.md and finds no device-chain, key transparency log or support-window endpoints, though all three
  shipped in December 2026. The node-to-plugin methods for summaries (summary/catchup, summary/import), pages/chat and
  plane/* are missing too (carried over from the 8 Dec sweep).
- **How it was solved:** not yet. Each feature's own page describes its HTTP side: docs/device-chains.md, the key
  transparency log section of docs/access-control.md, and docs/cells.md#support-access-windows.
- **Where it lives now:** crates/fleetlayer-control (the device chain, key log and support window handlers). Should
  become rows in docs/protocol.md's endpoint tables, each linking to the page that explains it.
