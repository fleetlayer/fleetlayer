- **`fleetlayer session start --chat` works on nodes that set a permission mode.** A chat in Orca runs in the mode
  Orca's chat settings pick, like one you open in Orca. A permission mode in node.yaml's arguments for Claude Code
  (such as `--dangerously-skip-permissions`) is for terminals, and a chat start no longer passes it on. Before, the
  start was refused. Any other argument a chat can't take still refuses it.
