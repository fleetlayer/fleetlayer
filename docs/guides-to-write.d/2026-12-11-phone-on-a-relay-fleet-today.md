## Connecting today's phone app to a fleet reached through the relay

- **What it is:** a computer set up without Tailscale gets an address from Fleetlayer's relay. The App Store's
  iPhone app (0.2.0) can't check the control plane's pinned key, so through the relay it would trust any certificate
  for the name. `fleetlayer phone --token` refuses there, fleetlayer.ai/connect points to Tailscale, and the sign-in
  service's invite page sends a new person to the dashboard instead of the app.
- **How it was solved:** the QR code `fleetlayer up` and `fleetlayer phone` print carries the key's pin (`pin=`); the
  app's next update checks it. Until then, connect that computer with Tailscale.
- **Where it lives now:** spread across docs/relay.md, docs/guides/your-phone.md, docs/plugins/signin.md and
  docs/what-is-fleetlayer.md. One short guide ("Your phone and a fleet on the relay") should hold the steps, and
  shrink to a note once the app checks the pin.
