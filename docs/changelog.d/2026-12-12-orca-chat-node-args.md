- **`fleetlayer session start --chat` works on nodes that set a permission mode.** A chat in Orca runs in the mode
  Orca's chat settings pick, like one you open in Orca. The arguments `node.yaml` gives Claude Code (such as
  `--dangerously-skip-permissions`) are for terminals, and a chat start no longer passes them on. Before, the start
  was refused.
