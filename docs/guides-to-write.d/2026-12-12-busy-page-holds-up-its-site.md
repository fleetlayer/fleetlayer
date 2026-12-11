## An agent's navigations all time out on one site, even in a new tab

**What it is:** An agent using the person's Chrome gets "Timeout 60000ms exceeded … navigating to" on every page of
one site, such as a heavy web app's dashboard. The tab never leaves the old page, and a new tab for the same site
hangs too. The person's own tab on that site works, and other sites work.

**How it was solved:** A page whose main thread stays busy holds up every page of the same site in its renderer
process. Chrome puts a new tab for that site in the same process when it's short of memory, so the new tab waits on
the busy page as well. Plain Playwright shows the same: `page.goto` from a busy page to its own site times out, and
to another site it doesn't. Two Fleetlayer fixes:

- Fleetlayer for Chrome asked the page for its frame tree before every command. The page's own process answers that
  request, so a busy page held up even a navigation to another site. It now waits one second at most (fail open, as
  before).
- The node tells the agent what to do in the timeout's answer: close the stuck tab, which frees the process if no
  other tab uses it, then try again, then ask the person. Three timeouts in a row turn the node's health red.

A separate puzzle on the way: a "beforeunload" dialog shows up in Playwright MCP's modal state, then
`browser_handle_dialog` says "No dialog is showing". Chrome cancels that dialog in a background tab by itself and
keeps the page. Navigating again works.

**Where it lives now:** `apps/chrome/src/ownedTab.ts` (`FRAME_TREE_WAIT_MS`), the e2e's busy page in
`apps/chrome/tests/e2e.mjs`, `crates/fleetlayer-node/src/tools.rs` (`STALLED_HINT`, `STALLED_PROBLEM`), the browser
guide's "When it doesn't work", and the fleetlayer-browser skill. It belongs in a guide on running agents in your own
browser.
