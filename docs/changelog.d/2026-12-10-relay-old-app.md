- **Today's phone app no longer connects through the relay unchecked.** `fleetlayer phone --token` refuses on a
  computer reached through fleetlayer.link, and fleetlayer.ai/connect, opened from that computer's QR code, points to
  Tailscale instead of the address-and-token steps: today's App Store app can't check the control plane's pin
  (sc-11359), so through the relay it would trust any certificate for the name. The app's next update scans the code
  and checks the pin.
