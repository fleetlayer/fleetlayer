# Privacy: Fleetlayer for Chrome

Fleetlayer for Chrome lets your AI agents use your own Chrome. You can watch every tab they open. The extension
only talks to programs on your own computer and to the Fleetlayer dashboard you connect it to. It doesn't send us
anything. There are no analytics, crash reports or tracking, and you don't need an account with us.

## What it reads

An agent connected to the extension reads and controls its tabs through Chrome's debugger. Those are the tabs the
agent opened, plus any tab you give the agent. The agent sees what's on those pages. It can click, type and go to other
pages there, as you could. Each agent's tabs are in a tab group with the agent's name, so you can see which tabs each
agent has.

Agents can't use tabs you haven't given them. They also can't use Chrome's own pages (`chrome://`), other extensions'
pages or this extension's pages.

## Where your data goes

- **To programs on this computer.** The extension only connects to a relay on this computer (`127.0.0.1` or `[::1]`).
  Playwright MCP opens that relay through Fleetlayer's node when an agent asks for your browser. What an agent reads
  in its tabs goes to that agent. Where the agent sends it next depends on how you set the agent up (the AI model it
  uses, for example). Fleetlayer for Chrome doesn't send it anywhere else.
- **To your dashboard.** The side panel loads the agent's chat from the Fleetlayer dashboard address you enter. That
  dashboard belongs to you, or to whoever runs your fleet. The panel talks to it the way your browser talks to any
  site.
- **To us: nothing.** DocSpring, Inc. makes Fleetlayer and publishes the extension. DocSpring receives nothing from
  the extension. All the code the extension runs ships inside the extension. The side panel shows your dashboard's
  page in a frame. It's the same page you'd see in a tab.

## What it keeps

- The browser tool token, in the extension's own storage. Agents use the token to connect without asking you each
  time. **Rotate token** in the side panel replaces it.
- Your dashboard's address, also in the extension's storage.
- While Chrome is open, which tabs belong to which agent and which tabs you gave an agent. Chrome clears this when it
  closes.

Removing the extension deletes all of it.

## Permissions

- **Debugger:** lets an agent read and control the tabs it works in.
- **Tabs and tab groups:** let the extension open an agent's tabs and put them in the agent's group.
- **Your dashboard's site:** Chrome asks you for this when you click **Connect**. It lets the side panel show your
  chat, signed in as you. The extension asks for no other site, because agents reach their tabs through the debugger.
- **Side panel:** shows the agent's chat next to the agent's tabs.
- **Storage:** keeps the token and your dashboard's address.

## Contact

DocSpring, Inc. publishes Fleetlayer for Chrome. Write to hello@fleetlayer.ai.

Last changed: 11 December 2026.
