## An agent can't click through the Chrome Web Store for you

**What it is:** Browser tools that drive the person's own Chrome through an extension (Fleetlayer's browser tool,
Playwright MCP's extension mode, Claude in Chrome) can't open any Chrome Web Store page, the developer dashboard
included. Navigating there fails with the DevTools protocol error `Page.navigate: Not allowed` (`-32000`), and an
extension can't attach its debugger to a tab already showing one. Chrome refuses every extension there, so that
nobody can install, review or publish extensions by script. It means an agent can't publish or update an extension
for the person through their signed-in browser.

**How it was solved:** Two routes:

- **The person does the dashboard steps,** from one list an agent writes with every field ready to paste, in the
  order the dashboard shows them (store listing, privacy practices with one justification per permission, distribution).
  For a first submission this is the shortest path. The dashboard is the only place to set the listing, the privacy
  answers, the visibility and the contact email.
- **The Chrome Web Store API** for later uploads: an OAuth client and a refresh token with the `chromewebstore` scope
  let a release build upload a new version and submit it for review without the dashboard.

**Where it lives now:** the `fleetlayer-browser` skill's limits; the listing fields in `apps/chrome/store/listing.md`.
It belongs in the guide to publishing a browser extension your agents use.
