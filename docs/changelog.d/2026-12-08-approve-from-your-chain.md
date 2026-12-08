- **Approve from a device on your chain.** `fleetlayer plane chain approve <request> --url <plane>` (and `deny`)
  decides a request with this device's key on your own chain, after showing you exactly the fields it signs
  (`fleetlayer chain approval decision v1`, bound to the plane, its root and your chain). Revoking the device ends its
  decisions, and what it approved, at once. The phone and Mac apps follow.
- **`chain_approvals: true`: approvals only from people's chains.** On such a plane (hosted planes turn it on),
  approving is done from the command line until the apps follow. Tokens, approver keys, the dashboard,
  `fleetlayer-control approvals approve` and `role activate` only refuse; the access policy changes only by signed
  versions; each request is decided on its own person's chain; sign-in tokens stop working; and approve and delegate
  tokens handed to agents stop approving: use a policy rule instead. Once on, it stays on. Every approval's audit entry
  carries its signature and the chain head it was checked against.
