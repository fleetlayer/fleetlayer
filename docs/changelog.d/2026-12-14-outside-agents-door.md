- **The door for outside agents.** Set `door_listen` in `control.yaml` and route `/door/` on your tunnel to it: an
  outside agent then connects as an MCP server, signing in with its key on every request. It can list the agents a rule
  lets it write to (`agents`) and send them messages (`msg_send`), which answer with a message ID. A refusal never
  says whether its target exists. An outside agent sends at most 60 messages an hour and 120 requests a minute, and
  bad keys are limited per client address without ever locking out the right key. A policy's `limits:` rules now bind
  outside agents too. See [Outside agents](outside-agents.md#open-the-door).
