- **Codex's MCP prompts are answered from anywhere.** When Codex asks before an MCP tool runs, Needs You and the phone
  show the tool and its arguments, with Allow, Allow for this session, Always allow and Deny. An MCP server's form or
  link is answered there too. A prompt that can still only be answered in Codex says so and offers no box to write in.
- **Codex's bypass flag now works for sessions Fleetlayer starts.** `--dangerously-bypass-approvals-and-sandbox` in
  node.yaml's Codex `args` reaches the thread through Codex's daemon. Before, the thread got the daemon's default and
  still asked, MCP tool approvals included. `-a` and `-s` reach it the same way.
