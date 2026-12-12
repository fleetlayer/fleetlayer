- **`fleetlayer transcript --types user,assistant` reads a Codex session's conversation.** Codex writes its turns as
  `response_item` lines, so the filter found nothing in a Codex session's transcript. A Codex message now counts as
  its role's kind, a tool call as `assistant` and a tool's output as `tool_result`, as for Claude Code.
