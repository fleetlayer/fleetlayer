- **Resuming and closing Codex sessions** (sc-12601).
  - A resumed Codex session no longer sits on Codex's status panel. Resuming a long thread, the codex plugin can take
    longer than the node's 15 seconds to list it, and the start then skipped the panel check. The check, and the one
    for start-up screens, now read the screen through the session's pane until its ID is listed.
  - A session listed late shows as one row once its plugin lists it. Its pane used to stay a second row with no
    history.
  - A closed Codex session no longer stays listed. The codex plugin's own subscription kept the thread loaded in
    Codex's daemon after its TUI quit. Closing it now lets go of the thread, so the daemon unloads it, and a session
    listed only by its harness plugin can be closed.
  - A resume goes through the harness's plugin even on a node that turns Fleetlayer's MCP tools off, so a resumed
    Codex thread still joins the plugin.
