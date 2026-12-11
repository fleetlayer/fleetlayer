- **`fleetlayer-scheduler add` refuses an entry nothing would send** (sc-12333). Where no scheduler plugin runs for
  that user (none has ever run, or it stopped saving its state), `add` used to write the entry and say the scheduler
  would read it, and one-off reminders never fired. It now refuses, saying how to enable the plugin in `node.yaml`;
  `--force` writes the entry anyway. `list` says no scheduler has run (in place of a raw "No such file") and lists
  the entries nothing has picked up, and a node with scheduler entries but no scheduler plugin reports that as a
  health problem ([scheduler](plugins/scheduler.md#watching-it)).
