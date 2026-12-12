- **A Codex session stays one session.** The node joins a Codex thread to its terminal by folder when nothing else
  says which terminal it runs in, as after a restart of the node. That join lasted only until the Codex plugin listed
  again. herdr's next list then split the terminal off as a second session of the same name, and messages to it were
  refused as ambiguous. The join now holds while the thread is listed.
- **`fleetlayer session resume <id>` finds a closed session's machine.** A session closed moments before, with no
  summary yet, needed `--on`, because no machine lists a closed session. The resume now asks the control plane's index
  of every session, ended ones too, as `fleetlayer find` does.
- **A reused terminal never takes over an old session** (security). herdr numbers its panes again, so a new tab at
  the address of a session's closed pane could pick up that session's name and messages. Now a session leaves its
  pane when herdr stops listing it, and a pane joins a session only while it shows the same agent and tab name.
