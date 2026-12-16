- **An outside agent can start sessions, use shared tools and wait for answers (sc-8177).** The door has three new
  tools. `session_start` starts a session on one of the agent's person's machines and sends it the agent's words as a
  message, so an agent with no machine of its own can wake one of its person's agents. `tools` and `tool_call` reach
  the shared tools the agent may use: the control plane opens the tool stream for it, as the agent. The tool's node
  must name the agent in its `allow:` list. `inbox` takes `wait` (up to 25 seconds) and returns as soon as an answer
  arrives.
