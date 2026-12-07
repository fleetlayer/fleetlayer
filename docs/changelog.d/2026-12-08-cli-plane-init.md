- **`fleetlayer plane root init` sets up a plane that waits for its owner,** as the phone app does. A hosted cell's
  plane no longer needs the app: `init` sends the plane signer's recovery key (derived from this run's kit) with the
  setup code, checks the card, and makes the root with the same code and kit. A run that stops midway finishes with
  the same key when you run it again.
