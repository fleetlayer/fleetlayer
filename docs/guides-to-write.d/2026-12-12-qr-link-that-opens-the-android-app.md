## A QR code's https link that should open your Android app opens the browser instead

**What it is:** a QR code holds an `https://` link (a pairing link, say) and the site behind it serves
`/.well-known/assetlinks.json`, yet scanning it on Android always opens the web page, never the app. The app's manifest
only has an intent filter for its own custom scheme. Android opens an https link in an app only when the manifest
declares that host in an `android:autoVerify="true"` filter, and the Digital Asset Links file matches the app's signing
certificate. With Play App Signing, that's Google's key, not your upload key.

**How it was solved:** not yet. Fleetlayer's site serves `assetlinks.json`, but the Android app's manifest has no https
filter for the connect page. So the page stays in the browser and hides "Open in Fleetlayer" (`appPairs` in
`site/src/pages/connect.astro`). Check the setup with `adb shell pm get-app-links <package>`, and add the filter in the
same release that turns the page's button on.

**Where it lives now:** `apps/mobile/androidApp/src/main/AndroidManifest.xml`, `site/src/pages/connect.astro`,
docs/guides/phone-app.md. It belongs in the guide on pairing a phone app from a QR code.
