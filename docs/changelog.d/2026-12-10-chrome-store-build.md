- **Fleetlayer for Chrome is ready for the Chrome Web Store.** Each release also attaches
  `fleetlayer-chrome-store-<version>.zip`, built for the store (no manifest key), and the extension carries
  Fleetlayer's version number. Set `FLEETLAYER_CHROME_EXTENSION` in the browser tool's `env:` to the store build's ID,
  and the browser tool connects to it. The dashboard's side panel works with either build. The extension is named
  "Fleetlayer for Chrome", no longer asks for `activeTab`, and has a [privacy page](chrome-privacy.md).
