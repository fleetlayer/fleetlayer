## Confirming a fleet's node keys took one link per node, and the links lapsed

- **What it is:** each node's key had its own confirm link at the sign-in service, valid for 15 minutes, with a
  fingerprint to compare by hand. Bringing up a fleet of 25 machines meant two rounds of links: the first round lapsed
  while the person couldn't get to them, and 15 nodes were left unconfirmed. Nobody compares fifteen fingerprints by
  eye, so per-node links didn't protect much either.
- **How it was solved:** nodes ask by themselves every ten minutes while their key isn't confirmed, so a request
  never lapses while the node runs. The sign-in service's `/workload/confirm` lists every node waiting, and checks
  each request's key against the key that node proved it holds on its link to the control plane. The ones that match
  come ticked, and one passkey sign-in confirms them all. The rule is to confirm every node that has a sign-in service:
  the features that need it (sealed names, owners, secrets on an untrusted plane) are switches for the whole fleet, and
  a node left out fails quietly later.
- **Where it lives now:** `plugins/signin/src/workload/waiting.rs`, `crates/fleetlayer-node/src/anchoring.rs`;
  docs/plugins/signin.md ("Tokens for nodes", "Which nodes to confirm") and the sign-in skill. It belongs in the guide
  on bringing up many machines, beside recreated machines.
