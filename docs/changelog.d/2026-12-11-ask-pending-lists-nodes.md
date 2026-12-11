- **`fleetlayer ask pending` lists the nodes again, and questions survive a session manager's restart** (sc-12414). Read through
  a node, the control plane's questions view left out its node list, so `nodes` was always `[]` and a machine with no
  questions open looked the same as one whose questions had gone missing. It now lists each node the reader may see,
  as `{name, online}`, as the dashboard's view does. A view with no node list is an error (an `{error}` line, or a
  non-zero exit without `--follow`), never an empty list. A session manager (herdr) restarting alone no longer drops
  the sessions only it reported along with their questions, and after the node starts, the questions plugin shows
  the questions again after 2, 4, 8 and 16 seconds, not after a minute, so they return within seconds of a deploy
  ([terminal](plugins/claude-code-terminal.md#the-commands)).
