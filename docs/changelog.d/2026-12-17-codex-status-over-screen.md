- **Fixed:** a session that started a Codex session could be told the child was done just after its first message,
  while it was still working (sc-13257). The node took a Codex session's status from herdr's reading of the screen,
  which can show done between the first message and the tools that follow. Codex's own app-server now has the last
  word on whether it's working. A prompt on the screen still shows as blocked.
