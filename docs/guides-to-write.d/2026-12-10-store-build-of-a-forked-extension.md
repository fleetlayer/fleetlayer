## Putting a forked extension in the Chrome Web Store when a tool expects the original's ID

**What it is:** a fork of an extension can keep the original's ID by keeping its manifest's `key`, which matters when
another tool has that ID built in (Playwright MCP opens `chrome-extension://<Microsoft's ID>/connect.html`). The
Chrome Web Store takes no `key` in an uploaded manifest and gives the item an ID of its own, which exists only once
the item is created in the developer dashboard. Then the tool opens a page that isn't there, and every page that
names the extension (a `frame-ancestors` header, a `postMessage` target origin) refuses the store's build.

**How it was solved:**
- One build, two zips: the same files, one manifest with the `key` (loaded unpacked), one without (for the store).
  Both are zipped with sorted names and fixed times, so a tag always gives the same bytes.
- The program that opens the connect page for the tool (Fleetlayer's opener) rewrites the page's extension ID to the
  store's ID, or to the one set in `FLEETLAYER_CHROME_EXTENSION` for a build loaded unpacked.
- The dashboard lists every ID the extension has. `frame-ancestors` names them all. Its script sends `postMessage` to
  `location.ancestorOrigins[0]` only when that's one of them, since a target origin names one origin. A test keeps the
  Rust and JavaScript lists the same.
- The order: create the item with a first draft upload to learn the store's ID, add that ID to the code and deploy
  it, then submit.

**Where it lives now:** `apps/chrome/scripts/package.mjs`, `crates/fleetlayer-node/src/browser_bridge.rs`
(`EXTENSION_ENV`), `plugins/dashboard/src/panel.rs` (`EXTENSION_IDS`), `docs/chrome.md`. A guide: "Ship your own
build of a browser extension your agents already use", with the store's part.
