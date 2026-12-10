- **`fleetlayer up --add <plugin>` adds a session plugin to a node.yaml written before it.** Install Orca, tmux,
  herdr or a harness after setting up, and `up` now says which command adds it (`fleetlayer up --add orca`), and that
  command puts in the same item a fresh setup writes. `up` still never edits node.yaml unless you ask.
