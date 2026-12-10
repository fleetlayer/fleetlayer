- **A question someone is answering isn't withdrawn under them.** While a person types an answer on Needs you, the
  card tells the asking session's questions plugin (no words, every 20 seconds or so), and `fleetlayer ask cancel` or
  `--replaces` on that question is refused for two minutes after the last keystroke, saying who's typing; `--force`
  (`force: true` in the MCP `ask` tool) does it anyway. New: `POST /v1/sessions/form-typing`, `link/form_typing` and
  the plugin notification `_fleetlayer.dev/form/typing` (sc-12196).
