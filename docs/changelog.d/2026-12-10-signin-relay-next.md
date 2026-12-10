- **The sign-in service's invite page no longer sends today's app through the relay unchecked** (sc-12233). After
  someone accepts an invite, the page used to give the fleet's address, an Open in the Fleetlayer app link and a QR
  code; through the relay, today's App Store app can't check the control plane's pin, and the passkey would sign in
  through whoever held a certificate for the name. The page now asks the control plane how phones reach it, and on the
  relay points to the dashboard and to Tailscale instead. The link carries the pin once the app checks it.
