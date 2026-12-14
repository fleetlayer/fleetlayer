- **The browser bridge gets a stuck tab back.** Sometimes another extension's frame stays in a tab after the bridge
  attaches it again (a password manager filling a sign-in). The bridge then lets go of the tab and attaches it again a
  second later. Fleetlayer for Chrome refused that let-go, so every retry found the same stuck tab, and after a minute
  the agent lost it. The extension now detaches the tab and keeps it for the agent, and the next attach is a real
  one. A let-go the extension refuses is written to the bridge's log.
