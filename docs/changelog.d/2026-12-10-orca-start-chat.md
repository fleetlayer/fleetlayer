- **`fleetlayer session start --manager orca --chat` opens Claude Code in Orca's chat panel.** The first prompt is
  sent once the chat is ready. A chat takes its permission mode and account from Orca's chat settings and only a model
  and an effort from Fleetlayer, so a start whose node.yaml arguments set a permission mode is refused, naming the
  argument, rather than opened running differently. The MCP tool takes `chat: true`; other managers refuse it.
