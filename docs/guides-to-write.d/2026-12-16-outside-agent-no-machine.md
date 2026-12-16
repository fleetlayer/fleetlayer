## An assistant that can't run anything in the background

- **What it is:** a hosted assistant (an agent in a messaging app) may run on a machine where a long-running process
  isn't allowed, so it can't run a Fleetlayer node. Without one it couldn't wake its person's agents, since a message
  to a session that isn't running only waits. It also couldn't use the fleet's shared tools, such as a media library's.
- **How it was solved:** the door does it all over MCP. `session_start` starts a session on its person's machine and
  sends it the request as a message. `tools` and `tool_call` reach shared tools through a stream the control plane
  opens as the agent. `inbox` with `wait` lets an assistant that can run a short loop wait for answers without
  calling it over and over. The footgun: the tool's node must name the agent itself (`kiwi@muse`) in the tool's
  `allow:` list. A pattern for its person's machines doesn't cover it.
- **Where it lives now:** `docs/outside-agents.md` ("Open the door"), and the door's manual.
