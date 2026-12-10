- **An agent keeps a tab Chrome takes away for a moment.** When Chrome detaches an agent's tab for a moment (another
  extension's frame in it, such as a password manager filling a sign-in), Fleetlayer for Chrome keeps the tab the
  agent's. When the browser tool asks, it attaches the same tab again, so the agent keeps its page; until then it
  answers with Chrome's own error. The browser tool also hears why a tab went: Chrome's reason, or `released` when
  the tab left the agent's group.
