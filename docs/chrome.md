# Fleetlayer for Chrome

Fleetlayer for Chrome lets your AI agents use your own Chrome. They're signed in to the same sites you are. Each
agent's tabs go in a tab group with the agent's name, so you can see which agent opened which tab.
[Share your browser](guides/browser.md) installs it on the computer whose Chrome your agents use.

The extension started as a fork of Microsoft's
[Playwright Extension](https://github.com/microsoft/playwright/tree/main/packages/extension) (Apache 2.0). That's the
extension Playwright MCP connects to in its extension mode. Fleetlayer for Chrome does everything Microsoft's extension
does, and shows each agent by its session's name. It adds two things: a chat with each agent in Chrome's side panel,
and a way to give an agent one of your own tabs.

## Install it

Add [Fleetlayer for Chrome](https://chromewebstore.google.com/detail/lamdjhdobhfnkjjnodkjlibipgeeafig) from the
Chrome Web Store. If you have **Playwright Extension** installed, remove it. Chrome updates the store's copy by
itself.

The store's copy can be a release or two behind. For the newest build, load a release into Chrome from a folder
instead:

1. Download `fleetlayer-chrome-<version>.zip` from the
   [latest release](https://github.com/fleetlayer/fleetlayer/releases/latest). Unzip it into a folder you'll keep,
   such as `~/.local/share/fleetlayer/chrome`.
2. In Chrome, open `chrome://extensions` and turn on **Developer mode** (top right). If you have **Playwright
   Extension** installed, remove it.
3. Click **Load unpacked** and pick the folder.
4. Tell your browser tool which copy you use: set `FLEETLAYER_CHROME_EXTENSION` to `mmlmfjhmonkocbjadbfplnigmagldckm`
   in the tool's `env:` ([Share your browser](guides/browser.md#1-playwright-mcp-on-the-laptop)). Without it, agents
   connect to the store's copy. If the [cookies plugin](plugins/cookies.md) reads this Chrome, set the same ID as
   `extension:` under its `playwright:` settings too.

Then click the extension's icon in the toolbar. You can pin it from the puzzle-piece menu. Chrome's side panel opens
on **Set up Fleetlayer for Chrome**, which has two steps:

1. **Give your browser tool this token.** Click **Copy** and paste the token to the agent that's setting up your
   browser tool. The agent saves it in `~/.config/fleetlayer/browser-token`. You can also save it there yourself
   (step 1 of [Share your browser](guides/browser.md#1-playwright-mcp-on-the-laptop)). With the token, agents connect
   without asking you each time. A new install has a new token, so save it again if you switched from Microsoft's
   extension.
2. **Connect your dashboard.** Paste the address you open your Fleetlayer dashboard at and click **Connect**. Chrome
   asks you to let the extension reach that site. That's the only site it asks for, so the side panel can show your
   chats signed in as you.

Once an agent has connected with the token, the panel stops showing the token first. You can still find it under
**Browser tool token** at the bottom of the panel, next to **Rotate token**. **Agents using this browser** lists the
agents that are connected now.

**To update a copy you loaded from a folder,** unzip the new release over the same folder. Then click the extension's reload button on
`chrome://extensions`, or restart Chrome. The token stays the same.

## Chat with an agent in the side panel

Go to a tab in one of your agents' groups and click the Fleetlayer button. Chrome's side panel opens on that agent's
session. It shows the recent conversation and a box to write to the agent ("I added the payment method"). Questions
the agent is waiting on show there too, and you can answer them in the panel.

Sometimes an agent hands you its tab for a step only you can do, such as signing in, filling in a form or typing a
2FA code. That step shows in the panel with a **Done** button. Do the step in the page and click **Done**, and the
agent carries on.

While the conversation loads from the agent's computer, the panel shows the agent's name and an outline of the chat.
That takes a second or two. If your dashboard doesn't answer, the panel says so and offers **Retry**.

The panel follows the tab you're on.

## Give an agent one of your tabs

You can hand an agent a tab you're already using: a page you're signed in to, a half-filled form, or a bug you're
looking at. Click the Fleetlayer button on that tab, and the panel shows **Invite an agent to this tab**. Open the list
and pick the agent. You can type any part of the agent's name or computer to narrow the list. Then click **Invite**.

The tab moves into the agent's tab group. The agent gets a message from you with the tab's address and title. The
panel then switches to the agent's chat, so you can say what you want done.

If the agent isn't using the browser right now, the tab goes into a grey group with the agent's name. The agent takes
the tab with its next browser call. The tab is still yours. When the agent closes the tab, or its session ends, the
tab leaves the agent's group and stays open. You can't give an agent Chrome's own pages (settings, a new tab) or
another extension's pages.

**The first time,** the panel asks for your Fleetlayer dashboard's address. Copy it from your dashboard's tab
(`https://fleetlayer.example.com`, for example), click **Connect** and allow Chrome's prompt. If you aren't signed in to the dashboard, the
panel shows **Sign in** and opens the dashboard's sign-in page in a new tab. Once you've signed in there, the panel
notices by itself. To go back to this step later, click **Change Fleetlayer URL** at the bottom of the panel on any tab
that doesn't belong to an agent.

## Why it takes the Playwright Extension's place

Playwright MCP finds its extension by a fixed ID that's written into Playwright. Chrome works out an extension's ID
from the key in the extension's manifest. The build you load from a folder keeps Microsoft's key, so it gets the same ID, and
Playwright MCP connects to it without any patches. That shared ID is also why you can't install both extensions at
once. The Chrome Web Store's copy can't have that ID, because it belongs to Microsoft's listing there. So the store's
copy has an ID of its own. The browser tool sends its connect page to the store's copy, unless
`FLEETLAYER_CHROME_EXTENSION` names the build you loaded from a folder. The cookies plugin does the same, unless its
`extension:` setting names that build.

Chrome only turns off an unpacked extension if you remove it yourself. Now and then Chrome warns you about Developer
mode. It's safe to close that warning.

## How the chat works

The panel shows your Fleetlayer [dashboard](dashboard.md)'s own session page. Anything you do in the panel is what you
would do on the dashboard, signed in as you.

- **Signing in is the dashboard's job.** The extension keeps no sign-in token or key of its own. The only token it
  keeps is the browser tool token above, which lets agents connect. Your fleet stores nothing new for the extension
  either. It only keeps the dashboard's address. The panel uses your dashboard sign-in (your passkey, as always).
  Signing out of the dashboard signs the panel out too.
- **Who's writing comes from that sign-in.** The dashboard and your fleet check it. Nothing the page or the extension
  says can change it. A message from the panel is your `attach` on that session. It's checked and recorded as you,
  just like a message from the dashboard's own message box.
- **Your computer decides which session a tab belongs to.** The Fleetlayer node that starts each agent's browser
  connection knows which session asked for it. It tells the extension along with the connection. So the panel opens
  the right session even when two computers each have a session with the same name. A tab group's title never decides
  it. The extension remembers each group's session until Chrome closes, so the chat is still there after the agent
  disconnects.
- **Only this extension can show the dashboard in a frame, and only the chat.** No website can put your dashboard's
  forms inside its own page. Approvals, sharing, restarts and the rest of the dashboard never show in the panel. When
  there's a permission to approve, it opens in a tab of its own ([details](dashboard.md#in-chromes-side-panel)).
- **An invitation is a message from you.** The dashboard sends it as you to the session you picked, like any other
  message, saying the session has a new tab. The tab's address and title are the page's own words. So they travel
  as outside data, marked with a random token the page can't know, and never as your words. After sending the
  message, the dashboard's page tells the panel which agent got the tab. The extension only accepts that from the
  dashboard's page. It checks that the tab is still on the same page, then puts the tab in that session's group. If
  the session is connected, that happens straight away. If not, the tab waits in a grey group with the session's name
  until the session's next connection.
- **The extension can reach one site: your dashboard's.** It asks for no site at install. Clicking **Connect** asks
  Chrome for the dashboard's site only, and changing the dashboard gives the old site's access back. Chrome sends the
  dashboard's sign-in cookie to the panel's frame only with that access. Agents reach their tabs through the debugger,
  which needs no site access.
- **Agents only get web pages.** An agent can open web pages (http and https), data pages and about:blank. It can
  never open the extension's own pages, Chrome's pages or another extension's pages. A script on any of those would
  have the extension's rights over every tab. If a tab reaches one of those pages some other way, it stops being the
  agent's tab and leaves the agent's group.

## Build it from source

The source is in [`apps/chrome`](https://github.com/fleetlayer/fleetlayer/tree/main/apps/chrome). Each file
Fleetlayer changed has a note at the top.

```sh
cd apps/chrome
npm ci
npm run package        # builds dist/, and zips it twice (below)
```

`dist/` is the folder to load unpacked. `npm run package` makes two zips of it:

- `fleetlayer-chrome-<version>.zip` to load unpacked.
- `fleetlayer-chrome-store-<version>.zip` for the Chrome Web Store. It has the same files, minus the `key` in the
  manifest, because the store doesn't accept one. The store gives that build an ID of its own, and the browser tool
  connects to that ID unless `FLEETLAYER_CHROME_EXTENSION` in the [browser guide](guides/browser.md) says otherwise.

Both zips carry Fleetlayer's version number, and the same source always produces the same bytes. Every release
attaches both. What the extension does with your data is on [its privacy page](chrome-privacy.md).

### Publishing to the Chrome Web Store

A release uploads its store zip to the Chrome Web Store and submits it for review. The store publishes it once the
review passes. `apps/chrome/scripts/store-publish.mjs` does the upload, and the release workflow's `chrome-store` job
runs it. Without `--submit` it's a dry run: it checks the zip and says what it would do.

The job signs in as the store publisher's service account through workload identity federation. Google trusts the
job's GitHub token directly, so there's no key or refresh token to keep. To set it up for your own copy:

1. Use a Chrome Web Store publisher that holds only your Fleetlayer items. The service account can replace any item
   of its publisher.
2. In a Google Cloud project, turn on the Chrome Web Store API and create a service account. Give it no project roles.
   Add its email in the developer dashboard, under **Account**. A publisher can have one.
3. Create a workload identity pool with a GitHub provider (issuer `https://token.actions.githubusercontent.com`). Map
   `attribute.repository_id`, `attribute.repository_owner_id` and `attribute.job_workflow_ref` from the token's
   claims. Make its condition accept only the release workflow, run for a version tag, in the `chrome-web-store`
   environment:

   ```
   assertion.repository_id == '<repository ID>' && assertion.repository_owner_id == '<owner ID>' &&
   assertion.environment == 'chrome-web-store' && assertion.ref_type == 'tag' &&
   assertion.job_workflow_ref.startsWith('OWNER/REPO/.github/workflows/release.yml@refs/tags/v')
   ```

   Use the numeric IDs (`gh api repos/OWNER/REPO --jq '.id, .owner.id'`). A renamed repository, or one deleted and
   created again under the old name, then doesn't inherit the trust. Google checks only these claims: GitHub's rule
   for the environment is a repository setting that Google never sees.
4. Let that provider's identities act as the service account: grant `roles/iam.workloadIdentityUser` on the service
   account to `principalSet://iam.googleapis.com/<pool>/attribute.repository_id/<repository ID>`.
5. In the GitHub repository, create the `chrome-web-store` environment and allow only `v*` tags to deploy to it. Set
   three repository variables: `CWS_PUBLISHER_ID` (from the developer dashboard's address),
   `CWS_WORKLOAD_IDENTITY_PROVIDER` (the provider's full name) and `CWS_SERVICE_ACCOUNT` (its email).

Until `CWS_PUBLISHER_ID` is set, the job doesn't run. Prereleases (a tag with a `-`) never go to the store. The API
changes only the package: the listing's text, screenshots and privacy answers still change in the developer dashboard.

`tests/run.sh` tests the extension end to end in Playwright's Docker image. It loads the extension into Chromium and
checks that:

- the Playwright MCP version the browser guide pins can open and read a page through it;
- the session's tab group has the session's name;
- the side panel works against the dashboard's demo, including when the frame is signed out;
- inviting an agent to a tab works while the agent is connected and while it isn't, and the agent's next connection
  takes the tab.

It also takes screenshots of the extension's pages in light and dark. Run it on a machine with Docker, never on a
laptop.
