- **The MCP gate checks both spellings of an Executor path as one** (security, sc-10696). Executor calls
  `tools.google.gmail.send` whether a call writes it with the `tools.` prefix or without, so a `deny:` or `ask:` rule
  naming one spelling let the other through (an `only:` list was never affected: it refuses what it doesn't name). A
  shared tool's new `target_prefix:` setting adds a prefix to each of its values where it's missing, before the policy
  sees them. **Add `target_prefix: {call: "tools."}`** beside `call_targets` on an Executor tool behind the gate.
