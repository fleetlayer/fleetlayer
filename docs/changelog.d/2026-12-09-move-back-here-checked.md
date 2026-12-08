- **A move that's undone checks the component came back.** When `fleetlayer move` fails and starts the component on
  this machine again (or `--rollback` does), it now waits until it's healthy here before saying it runs here again. One
  that can't start (its port taken while it was stopped, say) is reported with the end of its log, instead of
  "It's running here again" over a component that had exited.
