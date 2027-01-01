- **herdr-core's terminals are in the fleet** (`fleetlayer-herdr-core`, sc-9473). Several desktop apps start their
  terminals in herdr-core (`hc`), and until now the agents in them were invisible to Fleetlayer. The new plugin lists
  the agents in this machine's herdr-core terminals, with their status from program status reports and changes from
  herdr-core's event stream. It sends messages with `terminal.send`, which waits for a person's unsent draft. It starts
  sessions in new terminals labelled with their tab, closes and interrupts them, and streams terminals for `fleetlayer
  attach` through herdr-core's own attach stream. A machine where no core is running has no sessions to list and stays
  healthy. `fleetlayer up` adds the plugin when it finds herdr-core
  ([the plugin's page](plugins/herdr-core.md)).
