- **Fleetlayer's MCP server comes with its manual.** An agent whose harness Fleetlayer doesn't install skills into
  learns how to use the tools from the server itself. The skills a release ships are served as MCP resources
  (`fleetlayer://skill/fleetlayer/SKILL.md` first) and as prompts named after each skill. The server's instructions
  name the manual, and a call with a wrong tool name or argument points back to the part about the tools.
