- **Approve from a device on your chain.** `fleetlayer plane chain approve <request> --url <plane>` (and `deny`) decides
  a request with this device's key on your own chain, after showing you exactly the fields it signs; the phone and Mac
  apps sign the same bytes (`fleetlayer chain approval decision v1`, bound to the plane, its root and your chain).
  Revoking the device ends its decisions at once.
- **`chain_approvals: true`: approvals only from people's chains.** On such a plane (hosted planes turn it on), tokens,
  approver keys, the dashboard and `fleetlayer-control approvals approve` only refuse, nobody approves for someone else,
  sign-in tokens stop working, and approve and delegate tokens handed to agents stop approving: use a policy rule
  instead. Once on, it stays on. Every approval's audit entry carries its signature and the chain head it was checked
  against.
