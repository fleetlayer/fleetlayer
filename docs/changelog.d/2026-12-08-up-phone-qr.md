- **`fleetlayer up` ends with a QR code for your phone.** Scanning it with the phone's camera opens the Fleetlayer app
  on "Connect to <computer>?" and signs it in, with a one-time code that works for 10 minutes; `fleetlayer phone`
  prints a new one. The App Store app does this from its next update. With Tailscale running, the control plane is served on the computer's tailnet name; without it,
  `up` gets the computer an address through [the relay](relay.md), which can't read what passes through
  (`--no-relay` leaves it out). The addresses and login keys `up` used to end with are in `fleetlayer status`.
- **`fleetlayer phone --token`** prints the address and a device token to paste into the phone app (its first screen,
  then Device token), for today's App Store app, which pairs by code from its next update.
  `fleetlayer-control device add` without a handle adds the device for the fleet's first admin, as `device pair` does.
