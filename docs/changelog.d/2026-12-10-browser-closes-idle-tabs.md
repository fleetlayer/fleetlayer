- **The shared browser closes tabs agents have stopped using.** A tab an agent hasn't used for 30 minutes closes, even
  while its session keeps running, and the agent hears so at its next call. A tab the agent showed you with
  `browser_focus`, one you're using, one you hold from your phone and your own tabs you gave an agent stay open, and
  they also stay when a session ends and its other tabs close. `FLEETLAYER_BROWSER_CLOSE_IDLE_TABS` in the browser
  tool's `env:` sets the minutes (`0` turns it off).
