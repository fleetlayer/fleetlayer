- **A resumed session comes back under its last tab name even when its node kept none (sc-13035).** The node looks
  in its own registry first, then in its `last-tabs.json`. When neither has the name, it now asks the control plane's
  index of every session, which keeps ended sessions with their tab. A session resumed with
  `fleetlayer session resume <id>` used to open as "resumed <id>" in that case. `--tab` still wins, and a name that
  another running session has falls back to "resumed <id>", as before.
