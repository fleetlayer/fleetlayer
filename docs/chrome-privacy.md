# Privacy: Fleetlayer for Chrome

Fleetlayer for Chrome lets the AI agents you run use your own Chrome, and you can watch every tab they open. It
only talks to programs on your own computer and to the Fleetlayer dashboard you point it at. It doesn't send us
anything: there are no analytics, crash reports or tracking, and you don't need an account with us.

## What it reads

Through Chrome's debugger, an agent connected to the extension can read and control the tabs it works in: the pages it
opens, and any tab you give it. It sees what's on those pages and can click, type and navigate there, as you could.
Each agent's tabs are in a tab group named after it, so you can see which tabs it has. It can't use the tabs you
haven't given it, Chrome's own pages (`chrome://`), other extensions' pages, or this extension's own pages.

## Where your data goes

- **To programs on this computer.** The extension connects only to a relay on this computer (`127.0.0.1` or `[::1]`),
  which Playwright MCP opens when an agent asks for your browser, through Fleetlayer's node. What the agent reads in
  its tabs goes to that agent. Where the agent sends it (for example, the AI model it uses) is up to how you set the
  agent up: Fleetlayer for Chrome sends it nowhere else.
- **To your dashboard.** The side panel shows the agent's chat from the Fleetlayer dashboard address you type in. The
  dashboard is yours, or whoever runs your fleet, and the panel talks to it as your browser does to any site.
- **To us: nothing.** DocSpring, Inc., which makes Fleetlayer and publishes the extension, receives nothing from the extension. Everything the
  extension runs comes inside it; the side panel shows your dashboard's page in a frame, as a tab would.

## What it keeps

- The browser tool token, in the extension's own storage. With it, agents connect without asking you each time.
  **Rotate token** in the side panel replaces it.
- The dashboard's address, in the extension's storage.
- While Chrome is open: which tabs belong to which agent, and which you gave an agent. Chrome clears this when it
  closes.

Removing the extension deletes all of it.

## Permissions

- **Debugger:** to let an agent read and control the tabs it works in.
- **Tabs and tab groups:** to open an agent's tabs and put them in its named group.
- **All sites:** an agent may need to work on any site you ask it to.
- **Side panel:** to show the agent's chat beside its tabs.
- **Storage:** for the token and the dashboard's address above.

## Contact

Fleetlayer for Chrome is published by DocSpring, Inc. Write to hello@fleetlayer.ai.

Last changed: 11 December 2026.
