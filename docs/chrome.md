# Fleetlayer for Chrome

Fleetlayer's Chrome extension lets your agents work in your own Chrome, signed in to your own sites. Each session
works in a tab group named after it, so you can see at a glance which agent opened which tab. It's what
[Share your browser](guides/browser.md) installs on the laptop whose Chrome your agents use.

It's a fork of Microsoft's [Playwright Extension](https://github.com/microsoft/playwright/tree/main/packages/extension)
(Apache 2.0), the extension Playwright MCP's extension mode connects to. It does everything that extension does, under
Fleetlayer's name and look, with each agent shown by its session's name, and adds two things: a chat beside each
agent's tabs, and a way to give one of your own tabs to an agent.

## Install it

The extension isn't in the Chrome Web Store, so Chrome loads it from a folder:

1. Download `fleetlayer-chrome-<version>.zip` from the
   [latest release](https://github.com/fleetlayer/fleetlayer/releases/latest) and unzip it into a folder that will
   stay where it is, such as `~/.local/share/fleetlayer/chrome`.
2. In Chrome, open `chrome://extensions`, turn on **Developer mode** (top right), and remove **Playwright Extension**
   if you had it.
3. Click **Load unpacked** and pick the folder.

Then click the extension's icon in the toolbar (pin it from the puzzle-piece menu). Chrome's side panel opens on
**Set up Fleetlayer for Chrome**, in two steps:

1. **Give your browser tool this token.** Click **Copy** and paste it to the agent setting up your browser tool,
   which saves it in `~/.config/fleetlayer/browser-token`, or save it there yourself (step 1 of
   [Share your browser](guides/browser.md#1-playwright-mcp-on-the-laptop)). With it, agents connect without asking
   you each time. A new install has a new token, so save it again after
   switching from Microsoft's extension.
2. **Connect your dashboard.** Paste the address you open your Fleetlayer dashboard at.

Once an agent has connected with the token, the panel stops leading with it. **Browser tool token**, at the bottom of
the panel, shows it again, with **Rotate token**; **Agents using this browser** lists the agents connected now.

**To update,** unzip the new release over the same folder and click the extension's reload button on
`chrome://extensions` (or restart Chrome). The token stays.

## Chat with the agent beside its page

Click the Fleetlayer button on a tab in one of your agents' groups, and Chrome's side panel opens with that session:
its recent conversation, the box to write to it ("I added the payment method"), and its questions waiting for you,
answered right there. When the agent hands you the tab for a step only you can do (signing in, a form, a 2FA code),
that step shows in the panel with its **Done** button: do it in the page, click Done, and the agent carries on.

The panel shows the agent's name and an outline of its chat while the conversation loads from the agent's computer
(a second or two), and says so with **Retry** if your dashboard doesn't answer.

The panel follows the tab you're on.

## Give an agent one of your tabs

On a tab of your own (a page you've signed in to, a form half filled, a bug you're looking at), click the Fleetlayer
button: the panel shows **Invite an agent to this tab**. Pick the agent (open the list and type any part of its name or
computer to narrow it) and click **Invite**. The tab joins that agent's tab group, the agent gets a message from you with the tab's address and
title, and the panel switches to its chat so you can say what you want done there.

An agent that isn't using the browser right now gets the tab in a grey group under its name, and takes it with its
next browser call. The tab stays yours: when the agent closes it, or its session ends, it leaves the agent's group and
stays open. Chrome's own pages (settings, new tab) and other extensions' pages can't be given to an agent.

**The first time,** the panel asks for your Fleetlayer dashboard's address: copy it from your dashboard's tab
(`https://fleetlayer.example.com`, say) and click Connect. If you aren't signed in to the dashboard, the panel shows
**Sign in** and opens the dashboard's sign-in in a tab; once you've signed in there, the panel picks it up by itself.
**Change dashboard** at the bottom of the "not an agent's tab" view takes you back to that first step.

## Why it takes the Playwright Extension's place

Playwright MCP finds its extension by a fixed ID, written into Playwright, and Chrome gives an extension its ID from
the key in its manifest. Fleetlayer's extension keeps Microsoft's key, so it has that same ID and Playwright MCP
connects to it with no change and no patched Playwright. The same ID is also why the two can't be installed side by
side, and why the Chrome Web Store can't carry this one: its ID belongs to Microsoft's listing there.

Chrome turns off unpacked extensions only when you remove them yourself; it warns about Developer mode now and then,
and that warning is safe to close.

## How the chat works

The panel is your Fleetlayer [dashboard](dashboard.md)'s own session page, shown inside the panel, so everything you
do there is what you'd do on the dashboard, as you.

- **Signing in is the dashboard's.** The extension keeps no sign-in token or key of its own (only the browser tool
  token above, which lets agents connect), and your fleet keeps nothing new for it: it stores only the dashboard's
  address. The panel uses your dashboard sign-in (your passkey, as always), and signing out of the dashboard signs the
  panel out too.
- **Who's writing comes from that sign-in,** checked by the dashboard and your fleet, never from anything the page or
  the extension says. A message from the panel is your `attach` on that session, checked and recorded as you, exactly
  like one from the dashboard's message box.
- **Which session a tab belongs to comes from your computer.** The Fleetlayer node that starts each agent's browser
  connection knows which session asked for it, and tells the extension with the connection, so the panel opens the
  right session even when two machines each have a session with the same name. A tab group's title alone never
  decides it. The extension remembers each group's session until Chrome closes, so the chat stays after the agent
  disconnects.
- **Only this extension can show the dashboard in a frame, and only the chat.** No website can put your dashboard's
  forms inside its page, and approvals, sharing, restarts and the rest of the dashboard never show in the panel: a
  permission to approve opens in a tab of its own ([details](dashboard.md#in-chromes-side-panel)).
- **An invitation is a message from you** to the session you picked, saying it has a tab, sent by the dashboard as
  you, like any other message. The tab's address and title are the page's own words, so they travel in it as outside
  data (marked with a random token the page can't know), never as yours. Only then does the dashboard's page tell the
  panel which agent it was, for which tab and page; the extension, hearing it from that page alone, checks the tab is
  still on that page and puts it in that session's group: straight away when the session is connected, or in a grey group with its name
  that it takes at its next connection.
- **Agents get only web pages.** An agent can open web pages (http, https), data and about:blank, never the
  extension's own pages, Chrome's or another extension's, whose script would have the extension's rights over every tab.
  A tab that reaches one of those any other way stops being the agent's and leaves its group.

## Build it from source

The source is in [`apps/chrome`](https://github.com/fleetlayer/fleetlayer/tree/main/apps/chrome), with a note at the
top of each file Fleetlayer changed:

```sh
cd apps/chrome
npm ci
npm run package        # builds dist/, and zips it twice (below)
```

`dist/` is the folder to load unpacked. `npm run package` zips it as `fleetlayer-chrome-<version>.zip`, to load
unpacked, and as `fleetlayer-chrome-store-<version>.zip` for the Chrome Web Store: the same files, but the store takes
no `key` in the manifest and gives the extension an ID of its own (`FLEETLAYER_CHROME_EXTENSION` in the [browser
guide](guides/browser.md) points agents at it). Both carry Fleetlayer's version, and the same source always zips to
the same bytes. Every release attaches both. What the extension does with your data: [its privacy
page](chrome-privacy.md). `tests/run.sh` checks it end to end in Playwright's Docker image: Chromium
with the extension, the Playwright MCP version the browser guide pins opening and reading a page through it, the
session's tab group named after it, the side panel against the dashboard's demo (signed-out frames included),
inviting the agent to a tab while it's connected and while it isn't (and its next connection taking that tab), and
screenshots of the extension's pages in light and dark. Run it on a machine with Docker, never on a laptop.
