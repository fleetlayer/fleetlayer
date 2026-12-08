- **A step for the person to do is a Done checkbox, not a yes or no** (sc-10984; Nathan, 8 Dec 2026: "why is the agent
  asking me a yes or no radio button … just provide a single checkbox for \"Done\""). `fleetlayer ask --done "Create
  the deploy key and paste it into …"` (the MCP `ask` tool's `done`, a form's `kind: "done"`) asks with one Done
  checkbox and the usual box for the person's own words. Send goes once Done is ticked or they've written something,
  and the agent reads `→ Done`, `→ Done; in their own words: …`, or `→ not ticked Done; in their own words: …`. The
  dashboard, the phone app and Claude Code's terminal band show it; a phone app from before shows it as a choice of
  Done, or words instead. A step question's lines after the first are its steps, numbered on the dashboard. The skills now tell agents to ask for a step this way, never with a yes-or-no question.
