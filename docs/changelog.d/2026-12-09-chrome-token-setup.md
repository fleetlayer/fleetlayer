- **Fleetlayer for Chrome's side panel starts with setup.** On a new install, clicking the extension's icon opens
  **Set up Fleetlayer for Chrome**. Step 1 is your browser tool token, with a **Copy** button; step 2 is your
  dashboard's address. Once an agent has connected with the token, the panel stops leading with it, and **Browser
  tool token** at the bottom of the panel shows it again, with **Rotate token**. The token used to be only on the
  "Agents using this browser" page.
- **Copy gives the bare token.** It used to copy `PLAYWRIGHT_MCP_EXTENSION_TOKEN=<token>`, which the guide's paste
  step saved into the token file as it was, so every agent connection asked for approval. The node and the cookies
  plugin now accept either form.
- **`token_file:` on the browser tool.** In node.yaml, `token_file: ~/.config/fleetlayer/browser-token` names the
  token file. It replaces `env_files: { PLAYWRIGHT_MCP_EXTENSION_TOKEN: … }`, which still works. The cookies plugin
  looks for `~/.config/fleetlayer/browser-token` first.
- **The extension no longer says Playwright.** Its pages, its messages and what it copies say Fleetlayer.
