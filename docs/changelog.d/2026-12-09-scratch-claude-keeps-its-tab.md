- **A `claude` an agent starts from its own shell no longer takes over the agent's tab** (sc-11054). The new process
  inherited the pane's `HERDR_PANE_ID`, so herdr named it as the tab's agent: the node took the agent's session as
  renamed to it, sends to the agent failed, and once a coordinator closed the real session because of it. The herdr
  plugin now goes by the Claude Code session in the pane's foreground for every session herdr reports, as it already
  did for background sessions, asking each pane once per reported session. Such a session's reports and its exit
  leave the tab's session alone.
