- **A typed message never sends what someone is writing.** A message that has to be typed into a session's terminal
  goes in only when the input box reads empty. When the person has text there, or a menu covers the box, the message
  is held and goes in once the box is empty. After typing, Fleetlayer reads the box back and presses Enter only when
  it holds exactly the message. Before, a typed message's Enter also sent whatever the person had half written.
- **Messages are typed only into input boxes Fleetlayer can read:** Claude Code's and the Antigravity CLI's. Gemini
  CLI, Cursor's CLI, oh-my-pi, OpenCode's first message and Codex without its daemon get no typed messages until
  Fleetlayer can read their boxes, and the sender is told so.
