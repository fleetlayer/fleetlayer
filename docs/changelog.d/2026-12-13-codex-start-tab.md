- **A Codex thread started for a tab keeps to that tab.** The Codex plugin records which tab each thread it made or
  resumed is for, in its state folder. After a node restart the node joins such a thread only to that tab's pane, even
  when the tab has closed since. Before, a thread whose tab had closed could join the one other Codex tab in its folder.
