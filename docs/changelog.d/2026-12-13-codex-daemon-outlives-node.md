- **Codex sessions survive a restart of the node.** The Codex plugin started Codex's daemon inside the node's systemd
  service, so every restart or update of the node ended it. Each Codex terminal attached to it then stopped on
  "Automatic reconnect failed", and its session dropped out of Fleetlayer until someone started or resumed one. The
  daemon now starts in a systemd user scope of its own, as tmux's server does.
- **A new Codex session never takes over another tab.** After a restart of the node, a Codex session started in the
  same folder as one whose thread wasn't listed could be joined to that other session's terminal. It then acted, and
  sent messages, under the other tab's name. A Codex thread named after its tab now joins only a terminal of that tab,
  and a start counts its session as joined only when it runs in the start's own terminal.
- **A Codex session's row names its model** (`GPT-6.3-Astra`), as a Claude Code session's does.
