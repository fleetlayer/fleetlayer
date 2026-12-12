- **A Codex session is recognised as itself** (sc-12618). Codex runs commands and MCP servers from its daemon, so
  they had no trace of their tab: `fleetlayer me` answered `-`, messages came from "a shell" and the shared browser
  named the tab group "session". The CLI now names its session by `CODEX_THREAD_ID`. The node's MCP tools name a call
  by the thread Codex puts in it (`_meta.threadId`), but only for a Codex session its codex plugin follows. A bridge
  to a shared tool opens its link again as the thread a call names.
