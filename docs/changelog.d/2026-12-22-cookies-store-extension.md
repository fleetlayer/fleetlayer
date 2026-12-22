- **Cookie reads from Chrome use Fleetlayer for Chrome.** The cookies plugin's `browser` source started Playwright MCP
  with Playwright's own connect page. That page names an extension ID that the Chrome Web Store's copy of Fleetlayer
  for Chrome doesn't have, so Chrome showed a blocked page. Reads now go through the node's browser bridge to the
  store's copy, as the shared browser does. Set `extension:` under the share's `playwright:` for a copy loaded from a
  folder. A failed read now waits before trying again: 5 minutes, then 15, then an hour, and hourly after that. Before,
  it opened a new tab in Chrome every few minutes. [Cookies](plugins/cookies.md#how-a-browser-read-works)
