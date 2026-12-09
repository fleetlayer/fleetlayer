- **A move that's undone checks the component came back.** When `fleetlayer move` fails and starts the component on
  this machine again (or `--rollback` does), it now waits until it's healthy here before saying it runs here again. One
  that can't start (its port taken while it was stopped, say) is reported, with where its log is, instead of
  "It's running here again" over a component that had exited. The gateway's health check also works for a gateway
  with a `domain:` of its own, which it used to answer "not a host this gateway serves".
