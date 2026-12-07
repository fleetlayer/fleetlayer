- **The phone runs a session's slash commands from its menu.** A session's menu has Commands when its node lists them
  (`capabilities.commandList`: Claude Code's `/compact` and `/clear`); choosing one types it in through
  `POST /v1/sessions/command`. `/clear` asks first, and a refusal (the session is working, waiting on a prompt, or
  someone is typing) says why in the fleet's words.
