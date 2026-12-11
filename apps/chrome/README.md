# Fleetlayer for Chrome

Fleetlayer's Chrome extension lets your AI agents use your own Chrome. Each session's tabs go in a tab group with the
session's name. It's a fork of Microsoft's [Playwright Extension](https://github.com/microsoft/playwright/tree/main/packages/extension), taken from
microsoft/playwright at `5c5b53596461a77ffcd50de8bd50e61eb3202afe`. Installing and using it: [docs/chrome.md](../../docs/chrome.md).

- **The same ID as Microsoft's.** Playwright MCP opens the extension by an ID written into Playwright, so the manifest
  keeps Microsoft's `key`. Don't change it: Playwright MCP would stop finding the extension.
- **Changed files say so** at the top ("Modified by Fleetlayer"). Keep upstream's code as it is where we can, so new
  upstream versions merge in easily; `design.md` is upstream's description of how it works (tab ownership, groups,
  the CDP checks).
- **Its look is Fleetlayer's:** `src/ui/common.css` takes the tokens from `web/fleetlayer.css` and the fonts from
  `web/fonts/`, copied in at build time.

```sh
npm ci
npm run build          # dist/, the folder to load unpacked
npm run package        # and fleetlayer-chrome-<version>.zip
tests/run.sh           # end to end, in Playwright's Docker image: a machine with Docker, never a laptop
```
