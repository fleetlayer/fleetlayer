## Approvals a plane's operator can't make

- **What it is:** on a plane someone else runs for you, every supported way to approve a request used to be open to
  the operator. The admin token approved any ordinary request, and the operator's command line made sign-in tokens.
  With one of those, it could enrol an approver key for the owner, which then approved anything. Scripts that approved
  with the admin token, or with an approve token handed to an agent, worked only because of that.
- **How it was solved:** `chain_approvals: true` in control.yaml (hosted planes set it, and it needs `device_chains`).
  On such a plane only a decision signed by a device on the deciding person's own chain approves:
  `fleetlayer plane chain approve <id> --url <plane>` today, the phone and Mac apps later. Tokens, approver keys, the
  dashboard, `fleetlayer-control approvals approve` and `role activate` only refuse, and the access policy changes only
  by signed versions, so the operator can't drop an `ask:` rule either. Sign-in tokens stop working. An admin can't approve for another
  member. The setting is kept in the database once on, so editing control.yaml can't turn it off. A script that used
  to approve with a token gets a refusal that names the policy rule to write instead (`allow:` for that agent, or no
  `ask:` rule for its role). A test or a walk-through that approves needs a chain device: the owner's root-admin
  command line runs `fleetlayer plane chain start`, then `fleetlayer plane chain approve`. Approving always asks for
  the passphrase at a terminal, so a script drives it through a pseudo-terminal.
- **Footguns:** the plane checks the signatures, and the nodes that act on an approval don't yet, so a provider running
  other code could still act as if a request were approved. The protection is detection: every approval's audit entry
  carries its signature and the chain head it was checked against, for the owner's devices to check. Don't describe
  it as protection from the provider.
- **Where it lives now:** `crates/fleetlayer-control/src/chain_approvals.rs`, `crates/fleetlayer-plane/src/approval.rs`,
  `crates/fleetlayer-cli/src/plane_approve.rs`, `docs/device-chains.md` ("Approve from a device on your chain"). The
  guide: running a hosted plane you can trust, and moving scripts off approve tokens.
