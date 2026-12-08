- **The phone app pairs from a QR code** (sc-11018). Scanning the code `fleetlayer up` prints opens the app on
  "Connect to laptop.tail1234.ts.net?", the whole address as it will be used, since any page can open such a link. Connect trades the code's one-time pairing
  code for this phone's place in the fleet, with no sign-in service. The app reads both
  `https://fleetlayer.ai/connect#fleet=<host>&pair=<code>` and `ai.fleetlayer.mobile:/connect?…&pair=<code>`. A link
  never connects by itself, and one that names `fleet` or `pair` twice is refused.
