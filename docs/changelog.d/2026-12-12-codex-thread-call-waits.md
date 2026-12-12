- **A Codex thread's call to a shared tool never goes out as another thread (sc-12631).** When two threads share one
  MCP server, a call from one while the other's call was still running reached the tool under the first thread's
  name, in its browser tab group. Now it waits for that call to finish, then goes as its own thread.
