- **fleetlayer.ai/connect** (sc-11018). The QR code `fleetlayer up` prints leads here. On a phone with the app, iOS
  opens the app on it (the site now serves `apple-app-site-association` for `/connect`, made at build from the
  `APPLE_TEAM_ID` repository variable). On one without the app, the page offers the App Store, then "Open in
  Fleetlayer". The pairing code stays in the address's fragment, which never leaves the phone, and the page carries no
  analytics.
