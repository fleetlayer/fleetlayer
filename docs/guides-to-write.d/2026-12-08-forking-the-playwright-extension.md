## Forking Playwright MCP's Chrome extension without forking Playwright

**What it is:** Playwright MCP's extension mode opens `chrome-extension://<id>/connect.html` with an ID written into
Playwright itself (`playwrightExtensionId`, in playwright-core's `crExtensionProfile.ts` and `tools/utils/extension.ts`),
with no setting to change it. A fork of the extension with its own key gets another ID, and Playwright MCP never finds
it ("Playwright extension did not connect within …s after opening the connect page"). The extension's source also
moved: it's no longer in microsoft/playwright-mcp but in microsoft/playwright, `packages/extension`.

**How it was solved:** the fork keeps the manifest's `key` from Microsoft's source, so Chrome gives it the same ID and
Playwright MCP connects to it unchanged. The cost: it's loaded unpacked (Developer mode, Load unpacked), it can't sit
beside Microsoft's extension, and it can't go in the Chrome Web Store under that ID. Removing Microsoft's extension
deletes its storage, so the fork makes a new token, and the browser tool's token file needs it. Other gotchas met on
the way: the upstream build expects a CommonJS package, so `"type": "module"` in package.json makes Vite write
`background.js` while the manifest names `background.mjs`; and `@playwright/mcp`'s package exports don't include
`cli.js`, so a script that starts it needs the file's path, not `require.resolve`. Testing it end to end needs a
headed Chromium (Xvfb) with `--load-extension`, since branded Chrome no longer takes that switch, and an opener script
as `PLAYWRIGHT_MCP_EXECUTABLE_PATH` that hands the connect page to the running Chromium.

**Where it lives now:** `apps/chrome` (the fork, its `tests/run.sh` end-to-end check), `docs/chrome.md`. A guide:
"Ship your own build of a browser extension your agents already use".
