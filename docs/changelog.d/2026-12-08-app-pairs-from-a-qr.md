- **The phone app pairs from a QR code** (sc-11018). Scanning the code `fleetlayer up` prints opens the app on
  "Connect to laptop.tail1234.ts.net?". The headline is the whole address as it will be used, since any page can open
  such a link. Connect trades the link's one-time pairing code for this phone's place in the fleet, with no sign-in
  service. The app reads the code from fleetlayer.ai's connect link and from its own `ai.fleetlayer.mobile:` link. A
  link never connects by itself, and one that names the fleet or the code twice is refused.
