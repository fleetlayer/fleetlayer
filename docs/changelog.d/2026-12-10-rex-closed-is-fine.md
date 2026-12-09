- **Quitting Rex isn't a problem any more.** A Rex that isn't open (the plugin never starts one) means no Rex
  sessions, and the node stays healthy instead of reporting that its sessions can't be read, which turned a laptop's
  health check red each time its person quit Rex.app. The plugin's status says so ("Rex isn't open; its sessions will
  be listed when it opens"), and its sessions come back when Rex opens. A Rex that's open but doesn't answer still
  fails, and so does a missing Rex server on another machine (`server:`), whose sessions stay as last known. ([Rex](plugins/rex.md))
