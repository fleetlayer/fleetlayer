- **An Orca chat goes by the name it was started with.** `fleetlayer session start --manager orca --chat --tab <name>`
  names the chat in Orca's chat list and in the fleet, so messages to `<name>@<node>` reach it. Before, the chat was
  listed under the first words of its prompt and then under Claude Code's title for it. The name survives a restart
  of the plugin.
