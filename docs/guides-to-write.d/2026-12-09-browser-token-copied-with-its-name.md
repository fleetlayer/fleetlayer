## Every browser connection asks for approval although the token is saved

- **What it is:** Microsoft's Playwright extension, and Fleetlayer for Chrome before 9 Dec 2026, copied the token as
  `PLAYWRIGHT_MCP_EXTENSION_TOKEN=<token>`. The guide's `pbpaste > <token file>` then saved the variable's name with
  it, Playwright MCP sent the whole line as the token, and the extension, finding it didn't match, asked the person
  to approve every connection. The token was also on a separate page that people only reached through a link named
  after the agents list, so a first install had no clear place to get it.
- **How it was solved:** the extension shows and copies the bare token, leading the side panel's first run with it
  (Set up Fleetlayer for Chrome, step 1). The node's browser tool reads it from `token_file:` and hands it to
  Playwright MCP under Playwright's own variable name, so nobody sees that name. Both the node and the cookies plugin
  drop a leading `PLAYWRIGHT_MCP_EXTENSION_TOKEN=` from a token file, so files saved the old way keep working.
- **Where it lives now:** `apps/chrome/src/ui/authToken.tsx` and `panel.tsx`, `token_file` in
  `crates/fleetlayer-node/src/tools.rs`, `plugins/cookies/src/browser.rs`; docs/chrome.md ("Install it") and
  docs/guides/browser.md step 1. A guide on setting up the shared browser should show the panel's first run.
