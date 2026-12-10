- **`acl apply` warns about an Executor rule written without the `tools.` prefix** (sc-11935). Behind a gate with
  `target_prefix: {call: "tools."}`, every Executor path is checked as `tools.<app>.<tool>`, so a `deny:`, `only:`,
  `allow:` or `ask:` naming `tool:executor/call/google.gmail.send@…` never matches. The warning names the rule and the
  spelling to use.
