- **A closed session resumed by its ID comes back under its old tab name** (sc-10739): the node forgot a session's tab
  within an hour of it closing, so `fleetlayer session resume <id>` named it "resumed <id>", and messages to its old
  name went nowhere. The node now keeps each session's last tab name in its state folder (`last-tabs.json`, the newest
  5,000), and resume uses it unless another session runs under that name.
