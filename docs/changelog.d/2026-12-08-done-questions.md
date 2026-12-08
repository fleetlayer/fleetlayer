- **A step for the person to do is one click on Done, not a yes or no** (sc-10984; Nathan, 8 Dec 2026: "why is the
  agent asking me a yes or no radio button"). `fleetlayer ask --done "Create the deploy key and paste it into …"` (the
  MCP `ask` tool's `done`, a form's `kind: "done"`) asks with one Done button that answers at once, and "Can't do it
  yet", which opens a box for a note. The agent reads `→ Done`, or `→ not done yet; in their own words: …`. In a form
  of several questions, a step's Done is a box to tick, sent with the rest. The dashboard, the phone app and Claude
  Code's terminal band (`d` for Done, `n` for a note) show it; a phone app from before shows it as a choice of Done, or
  words instead. A step question's lines after the first are its steps, numbered on the dashboard. The skills now tell
  agents to ask for a step this way, never with a yes-or-no question.
