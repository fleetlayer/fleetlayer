- **`fleetlayer up` ends with a QR code for your phone.** Scanning it with the phone's camera opens a page that walks
  through connecting the Fleetlayer app; the code in it pairs the phone once, within 10 minutes, for an app that pairs
  by code. `fleetlayer phone` prints a new one. With Tailscale running, the control plane is served on the computer's
  tailnet name. Where Tailscale isn't installed, `up` gets the computer an address through [the relay](relay.md),
  which passes connections on without opening them; `--no-relay` leaves it out, and `up` remembers that, as it
  remembers a relay block you removed. A computer with Tailscale stopped or signed out is told to start it instead.
  The addresses and login keys `up` used to end with are in `fleetlayer status`.
  [Answer your agents from your phone](guides/your-phone.md) is the page for it.
- **`fleetlayer phone --token`** prints the address and a device token to paste into the phone app (its first screen,
  then Device token), which is how today's App Store app connects, and names who the token signs in as.
  `fleetlayer admin device add` without a handle adds the device for the fleet's first admin, as `device pair` does.
