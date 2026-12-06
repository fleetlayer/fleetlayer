# fleetlayer-node

Rules for the node's code, on top of the repository's root `AGENTS.md`.

## Session names and sealing

A node may have its session names sealed: the control plane must then never read a session's tab, and every name the
node sends it goes as a session ID or a sealed address. A node can begin sealing at any moment (its control plane's
welcome says so, or node.yaml's `names: {sealed: true}`), and a request may already have worked out a name in the clear
by then. So (sc-10036, sc-10145):

- **Work out a name you send through the link with the sealing-aware helpers:** `Session::wire_name` or `caller_on`
  for a calling session, `sealed_names::address_of` or `sealing` for a session on another node, and
  `sealed_names::on_for_request` when you choose between a clear name and a sealed one yourself. They record when the
  request named a session in the clear.
- **Do it inside a request:** the local socket's handler, the MCP server, plugin requests and the tool, command, page
  and terminal opens already run in one (`crate::link::one_request`). Work that starts elsewhere (a background task, a
  timer) and sends a name wraps itself in `one_request`; a task spawned from a request that hands it a name is spawned
  with `crate::link::carry`.
- **Send through `Link`** (`peer`, `peer_or_wait`, `peer_within`, `ask_again`, `ask_through_restart`, `send_or_hold`):
  they refuse what was named before the node began sealing. Don't keep a name from one request to send in another.
- `sealed_names::on` alone doesn't hold anything: a test (`sealed_names_uses_tests.rs`) lists the places that may use
  it and why, and fails on a new one.

Requests the control plane sends the node (`FromControl` in `link.rs`) answer on that plane's own connection, so they
need no scope.
