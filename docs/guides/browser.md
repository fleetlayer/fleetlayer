# Share your signed-in browser with agents on other machines

If you use Claude Code, you may already use Claude in Chrome: Anthropic's Chrome extension that lets a Claude Code
session drive your own Chrome, signed in to your own sites. It works very well. An agent can check a deploy in your
real admin panel, fill in a form you'd otherwise fill in by hand, or click through the page it just changed, and you
can watch it happen.

It breaks down in two places, and both come with running more than one agent:

- **More than one Claude account.** The extension is signed in to one claude.ai account and answers only that account.
  A session on a second account (or one an account rotator moved there mid-task) gets "signed in to a different
  account", and `/login` doesn't fix it. Year-long setup tokens, the practical way to sign many machines in, don't get
  claude.ai features like Claude in Chrome at all.
- **A session on another machine.** The extension talks to Claude Code on the same computer. An agent on your home
  server or a VPS can't use the browser on your laptop, which is the one that's signed in to everything.

This guide sets up the replacement the author uses every day: your own Chrome on your laptop, shared through
Fleetlayer with the agents you choose, on any machine, whatever account or model they run on.

## How it works

- **[Playwright MCP](https://github.com/microsoft/playwright-mcp)**, Microsoft's browser MCP server, in its extension
  mode: [Fleetlayer for Chrome](../chrome.md), a fork of its Chrome extension, connects it to your real Chrome profile,
  with your sign-ins, instead of a fresh browser.
- **The laptop's Fleetlayer node shares it as a tool.** Each session that connects gets its own Playwright MCP
  process and its own tab group, named after the session.
- **Agents' tabs open and work in the background.** The tab you're in stays in front and Chrome stays behind the app
  you're using. An agent brings a tab to the front only on purpose, with the `browser_focus` tool the node adds, when
  you asked to see or use it ([below](#in-the-background-and-in-front-on-purpose)).
- **A session anywhere uses it** with `fleetlayer mcp browser@laptop` as its MCP server command. The control plane
  checks it may, joins the two nodes and logs the connection, and never reads what passes through.

The laptop has to be awake and online. While it's asleep, sessions elsewhere are refused.

## 1. Playwright MCP on the laptop

Install a pinned version in a folder of its own (the version here is the one this guide was tested with):

```sh
mkdir -p ~/.local/share/browser-mcp && cd ~/.local/share/browser-mcp
npm install @playwright/mcp@0.0.86
```

Install [Fleetlayer for Chrome](../chrome.md#install-it), Fleetlayer's fork of Playwright MCP's extension, which
takes the place of Microsoft's (it shows each agent by its session's name, and puts the agent's chat in Chrome's side
panel beside its tabs). Click its icon in Chrome's toolbar (pin it from the puzzle-piece menu): the side panel opens on **Set up
Fleetlayer for Chrome**, and its first step is your browser tool token, which lets agents connect without asking you
each time. Click **Copy**, then save it where only you can read it:

```sh
mkdir -p ~/.config/fleetlayer
(umask 077; pbpaste > ~/.config/fleetlayer/browser-token)
```

Once an agent has connected with it, the panel stops leading with the token; **Browser tool token**, at the bottom of
the panel, shows it again, with **Rotate token**.

## 2. Share it from the laptop's node

Add a `tools:` section to the laptop's `~/.config/fleetlayer/node.yaml`:

```yaml
tools:
  - name: browser
    # Run node directly: a launchd or systemd service may not have npx on its PATH.
    command: /opt/homebrew/bin/node
    args: ["/Users/you/.local/share/browser-mcp/node_modules/@playwright/mcp/cli.js",
           "--extension", "--background", "--profile-dir-name", "Default", "--session-name", "{session}",
           "--ignore-roots"]
    cwd: ~/.local/state/fleetlayer/tools/browser      # an empty folder: uploads are confined to it
    env:
      PLAYWRIGHT_MCP_EXECUTABLE_PATH: ~/.local/state/fleetlayer/open-chrome   # the node writes it
      # FLEETLAYER_CHROME_EXTENSION: mmlmfjhmonkocbjadbfplnigmagldckm   # only for a copy loaded from a folder
      PATH: /opt/homebrew/bin:/usr/bin:/bin
    token_file: ~/.config/fleetlayer/browser-token   # the token from step 1
    allow: ["*@server"]                 # which sessions may connect: <tab>@<node> patterns
    networks: ["192.168.1.0/24"]        # optional: offer it only while the laptop is on your home network
    tools:
      deny: [browser_run_code_unsafe]   # always on in Playwright MCP: arbitrary code in the server's process
    on_close: [{ name: browser_tabs, arguments: { action: close, index: 0 }, repeat: 50 }]
    close_with: [browser_close]   # browser_close only disconnects in extension mode, so it runs the cleanup instead
```

Restart the node (`fleetlayer-node install` again, or restart its service) and check `fleetlayer status`.

What each line is for:

- **`PLAYWRIGHT_MCP_EXECUTABLE_PATH` and `--profile-dir-name`:** macOS doesn't let a process started by launchd read
  Chrome's profile folders, so without them the server fails with "Playwright Extension not found". Playwright MCP
  opens its connect page by starting Chrome's binary, and macOS counts that Chrome as the node's: it shows "would like
  to access data from other apps" at every connection. Pointed at `~/.local/state/fleetlayer/open-chrome` (the node
  writes it the first time), the page goes to the Chrome that's running through Launch Services (`open`) instead, and
  macOS asks nothing. The opener is also what puts Fleetlayer's browser bridge on the connection, which the
  background tabs and `browser_focus` need, and that tells [Fleetlayer for Chrome](../chrome.md) which
  session the connection is for, so its side panel opens that session's chat. It opens Google Chrome; for another browser set `FLEETLAYER_CHROME` in
  `env:` to its app (`/Applications/Google Chrome Beta.app`). On Linux set both: the opener as
  `PLAYWRIGHT_MCP_EXECUTABLE_PATH` and the browser's program as `FLEETLAYER_CHROME` (`/usr/bin/google-chrome`).
  The opener sends the connect page to the copy of Fleetlayer for Chrome from the
  [Chrome Web Store](https://chromewebstore.google.com/detail/lamdjhdobhfnkjjnodkjlibipgeeafig). If you loaded a
  release from a folder instead, set `FLEETLAYER_CHROME_EXTENSION` in `env:` to its ID,
  `mmlmfjhmonkocbjadbfplnigmagldckm` (on its card on `chrome://extensions`).
  Tested on Linux under X (Chrome 132): agents' tabs work in the background (they render, take clicks and keys, and
  screenshot while your tab stays in front) and `browser_focus` shows one. One difference from macOS: Chrome on Linux
  ignores `--open-in-background` when the page is handed to the Chrome that's running, so each new connection's
  connect page opens as the active tab in front of yours, once per connection; switch back to your tab.
- **`--background`:** Playwright MCP's own switch (0.0.86 or later, with version 0.5.0 or later of its extension and
  Chrome 158 or later): tabs are created without being activated, and nothing focuses Chrome's window. By itself it
  isn't enough, which is what the bridge is for (see [below](#in-the-background-and-in-front-on-purpose)).
- **`{session}`:** replaced by the calling session's name, so each session gets its own tab group in Chrome.
- **`--ignore-roots` and `cwd`:** Playwright MCP lets file arguments (uploads) reach anything under its working
  directory and the caller's MCP roots. An empty folder, and no roots from the caller, keep your home out of reach.
  Agents' uploads don't go through it anyway: Chrome refuses Playwright's way of setting a file input from an
  extension ("DOM.setFileInputFiles: Not allowed"), so `fleetlayer mcp` on the agent's machine answers
  `browser_file_upload` itself. It reads the files there (50 MB at most a call) and has the page build them from
  their bytes on the input the agent names, firing its change event, as a drop would. Files over about 750 KB go in
  pieces of 1 MB of base64, each its own small evaluation, and a last one puts them together: a 9.7 MB video sent as
  one call ended the connection. Nothing on your laptop is read,
  and only that input (or one inside it, or a label's) gets the files. Take `browser_file_upload` out of the shared
  tools (`deny: [browser_file_upload]`) and agents can't attach files at all.
- **`deny: [browser_run_code_unsafe]`:** that tool runs any code in the server's process, and Playwright MCP can't
  turn it off. The node refuses it and leaves it out of the tool list even when you don't write this (since the
  release with approvals), so the line is a reminder rather than the only guard.
- **`on_close`:** in extension mode, closing the browser only disconnects and leaves the tabs open in a grey group.
  This closes the session's tabs one at a time once it has gone for good (below). A node that stops (an upgrade, a
  restart) leaves them alone: the tool keeper keeps the browser's server for the next node (below).
- **`reattach_secs`** (default 600): a session's connection that ends because a link dropped (either machine's node
  or the control plane restarting, a rollout, the laptop's own node restarting) gets its server back if it reconnects
  within that time: the same tabs,
  in the same tab group, with whatever it was doing in them. Only after that does `on_close` run. `0` cleans up the
  moment a connection ends, as before. It runs only for a session that made a tool call: Playwright MCP
  connects to Chrome, and opens a tab, at its first call of any kind, so a cleanup call for a session that never used
  the browser would open the very tab it meant to close.
- **Tabs nobody uses close by themselves:** a tab an agent hasn't used for 30 minutes closes, even while its session
  is still running, and the agent hears so at its next call. These stay open: a tab the agent showed you with
  `browser_focus` and hasn't touched since, one you clicked or typed in since it last did, one you hold from your
  phone, and one the agent is recording. A tab of yours that you gave an agent leaves its group instead of closing.
  The same tabs stay when a session ends and `on_close` closes the rest, for you to finish. A tab left open that way
  leaves the agent's group and is no longer the agent's, so it stays yours after the node restarts. The agent can
  use it again only if you give it back.
  `FLEETLAYER_BROWSER_CLOSE_IDLE_TABS: "60"` in the browser tool's `env:` sets the minutes, and `"0"` turns it off.
- **Nothing runs until it's used:** a session connects at launch whether or not it will use the browser. The
  node answers a new connection from what Playwright MCP answered last time (kept in
  `~/.local/state/fleetlayer/tools/browser.mcp-cache.json`) and starts the process only at the session's first browser
  call, so twenty idle sessions cost nothing on the laptop. When Playwright MCP is upgraded, the first call after it
  notices the new tools, rewrites that file and tells the session. `lazy: false` starts it at every connection
  instead.
- **`networks`:** away from home, the browser is refused unless you opt in on purpose with
  `fleetlayer tools enable browser --for 2h` (at most a day; `fleetlayer tools disable browser` ends it early).

## 3. Let the agents use it

The node's `allow:` list is one half. The control plane's access policy is the other, and both must agree.

A fleet with no policy of its own uses a built-in default: each session's first use of the browser is
refused until you approve it once (`fleetlayer admin approvals list`, then `approvals approve <id>`), and the
approval holds for 30 days, renewed each time the browser is used. The default `ask:` rules are listed in
[access control](../access-control.md#asking-the-person-approval-and-justification). A policy you apply that leaves
`ask:` out asks the same way. To decide up front which agents have it, say so in your policy file:

```yaml
version: 2
default: allow

deny:
  - who: "*"
    can: [use_tool]
    to: ["tool:browser@laptop"]
    except: ["planning@server", "infra@server"]
    why: Only the sessions named here may use the signed-in browser.

ask:                    # replaces the default, which also asked before every first use of a tool
  - who: "*"
    can: [start, attach]
    to: ["*"]
    for: 10m
```

`fleetlayer admin acl apply policy.yaml` applies it, and `fleetlayer admin acl explain --from planning@server
--can use_tool --to tool:browser@laptop` shows the decision and the rule behind it. Leave out the `ask:` block if you
want to keep approving each session's first use.

The browser is a [sensitive tool](../access-control.md#sensitive-tools): it acts as you. Your own agents see no
difference. Someone else's agents (on another person's node, a team's or the fleet's own) get it only from a rule that
says `confirm_sensitive: true`, or from a strong approval: you (or an admin, which the audit log notes) approve it with
Touch ID, Face ID or your passkey, after reading "browser@laptop acts as you…", and it holds for that one connection,
or for at most a day if your `ask:` rule says so, after which their connection is closed. Write `sensitive: false` on
the tool to turn that off, or `warning:` to say something of your own.

Never let an agent that reads strangers' text use it: an email that says "log in to the bank and…" shouldn't reach
your signed-in browser. [Run an agent that reads strangers' text](untrusted-input.md) denies shared tools and shared
commands to that group outright, and a `deny` always wins.

## 4. Use it from a session on another machine

Register it as an MCP server in Claude Code on that machine:

```sh
claude mcp add browser -- fleetlayer mcp browser@laptop
```

Or, in any other harness's MCP settings, the command `fleetlayer mcp` with the argument `browser@laptop`. The session
sees Playwright MCP's tools, minus the denied ones. Its tabs open in a tab group with the session's name.

A call that gets no answer within 120 seconds is answered with an error ("browser@laptop didn't answer within 120s (the
machine may be asleep, or its node restarting)"), and the next call works as usual; a stream that has heard nothing for
90 seconds closes. For slow work (a page that takes minutes to load), raise the limit after the target:
`claude mcp add browser -- fleetlayer mcp browser@laptop --call-timeout 300`.

**When the laptop sleeps or its node restarts**, a session keeps the browser's tools: the call in flight
gets an error at once, later calls get "browser@laptop can't be reached now" until the laptop is back, and the first
call after that reconnects by itself. Claude Code never restarts an MCP server that exited, so `fleetlayer mcp` stays
running while the laptop is away instead of exiting. It keeps the tool's list (in `~/.local/state/fleetlayer/mcp/`)
so a session that starts while the laptop sleeps still loads it. An MCP server you add with `claude mcp add` reaches only
sessions that start after it: restart the ones already running.

`fleetlayer admin tools` on the control plane lists every connection: who used which tool, and when.

## In the background, and in front on purpose

Without `--background`, every tab an agent opens becomes the tab in front, and Chrome's window is focused each time a
session connects: with a few agents working, the tab you're typing in keeps being taken away. With it, nothing is
activated, but that alone breaks the agents: Chrome gives a hidden tab no animation frames and drops its mouse and
key input, so a click waits for the page to "be stable" until it times out, and typed keys are lost without an
error.

Fleetlayer closes both gaps without changing Playwright MCP or its extension. The Chrome opener starts a small bridge
(part of `fleetlayer-node`) for each connection, which sits between Playwright MCP and the extension on the laptop
and passes their messages through unchanged, adding a few of its own:

- **Focus emulation for every tab the session attaches** (Chrome's `Emulation.setFocusEmulationEnabled`). The hidden
  tab then renders and takes clicks and keys like the one in front: clicking, typing, hovering, the clipboard,
  snapshots and screenshots all work while you stay in your own tab.
- **`Page.bringToFront` when the agent calls `browser_focus`.** The node adds that tool to the browser's list. It
  makes the session's current tab the one showing in its Chrome window, and that window Chrome's front one (after
  the session's earlier calls are answered, so a navigation sent with it has picked its tab). Chrome
  itself stays where it is: behind the app you're using, if it was, with your keyboard still there. (If you're in
  another Chrome window at that moment, the tab's window does come in front of it: Chrome has no call the extension
  offers that switches a tab without that.) With `window: true` the bridge also brings Chrome in front of your other
  apps (`open -b com.google.Chrome`, on a Mac), for when you asked to see the tab right now. Agents are told (in the tool's description and
  the `fleetlayer-browser` skill) to call it only when you asked to see or use the tab (to fill in a form, sign in,
  create a credential) or are at your desk waiting for it. To take it away from agents altogether, add it to
  `tools: deny:`; if you list the tools agents may use (`tools: allow:`), add it there to offer it. On a tool with
  `check_calls: true` it's checked with the access policy like every other call.

- **Password managers stay out of agents' tabs, except where you sign in.** Chrome takes the debugger away from a tab
  the moment another extension puts a frame in it, and a password manager's menu is one: 1Password offers to fill a
  name, an email, even a year field, and the agent loses the tab. So every form field in a session's tabs gets the
  attributes 1Password, LastPass and Bitwarden read as "don't offer to fill here" (below). When an agent opens a
  sign-in or credential form for you, it calls `browser_focus` with `password_manager: true`: that tab, and only it,
  lets your password manager fill, on that page and the pages it goes on to, until the agent types or clicks in it
  again. Clicking or typing in a tab yourself does the same. If a frame takes a tab away all the same, the bridge
  gets the tab back: it hides that detach from Playwright, attaches the tab again as soon as
  Chrome lets it (once the menu's frame has gone), and sends the commands Playwright had set the tab up with again,
  so the agent carries on in the same tab without noticing. A command the agent sends meanwhile waits, for up to 20
  seconds, and is then answered with "Chrome took this tab away from you for a moment" and to try the same step again.
  Chrome sometimes lets the attach through while the frame is still there and then fails every command, or refuses a
  command ("Cannot access a chrome-extension:// URL of different extension") without taking the tab away at all: either
  way the bridge counts the tab as still taken, lets go and tries again a second later, and writes Chrome's reason
  in its log once each time it changes. A tab that can't be got back within ten minutes while you're at it (you
  clicked or typed in it since the agent last did, or the agent showed it to you to sign in), or within one minute
  when you aren't, or that you moved out of the session's group, is reported gone (see below), and the agent goes on in
  a new tab. A frame in a tab nobody is looking at has nobody to close it: a password manager's offer to save what
  the agent copied with a page's "copy" button can stay there for good. The busy answer says so too: if it lasts a
  minute and you aren't signing in there, open a new tab.

  How the menus are kept out: the bridge has Chrome run a small script in every page of a session's tabs, in a world of its own that the page's scripts can't see, which
  gives each form field the attributes 1Password, LastPass and Bitwarden read as "don't offer to fill here"
  (`data-1p-ignore`, `data-lpignore`, `data-bwignore`), on the fields there at the start and on each one added
  later. Windows and tabs a session's page opens (a popup, an OAuth window) get it too, since the session attaches
  them the same way. Only the session's tabs get it; your own tabs keep their menus.

  You can still fill a session's tab yourself: when a session shows you a sign-in form (`browser_focus` with
  `password_manager: true`), or you click or type in its tab, the attributes come off that tab and the page's own are back, on
  that page and the pages it goes on to. The script tells your input from the agent's because the bridge tells it
  just before each of the agent's clicks, keys and fills, and the attributes go back on then. A tab of yours that a
  session used (one you picked on the connect page, or dragged into its group) keeps them until it reloads or you
  click in it.

  Two limits: fields inside a frame from another site, or inside a page's shadow DOM, aren't marked; and the
  attributes stop only the menu in a field, not a password manager's other frames (a "save this login?" prompt after
  a form is sent, a passkey dialog), which take the tab away the same way. Pages can see the attributes, so a site
  can tell that a Fleetlayer agent's tab is filling in its form. To let password managers fill every agent's tab
  (and accept that tabs get taken away), set `FLEETLAYER_BROWSER_HIDE_PASSWORD_MANAGERS: "0"` in the browser tool's
  `env:`.

The connect page that starts each connection opens in the background too (the opener passes Chrome's
`--open-in-background` on), and becomes the session's first tab.

What stays true of background tabs:

- **A page a session's tab opens in a window of its own** (`window.open` with a size) comes up in front for a moment:
  Chrome focuses new windows itself.
- **Pages see themselves as focused and visible** while a session is connected to them, including a tab of your own
  that you drag into a session's group. A chat or mail site in such a tab may hold back its notifications.
- **Timers in a hidden tab run slower** in Chrome (about once a second), which only matters to pages that animate or
  poll on a timer.
- **With the Mac locked,** agents' tabs keep working in the background, and nothing can come in front of the lock
  screen: a `browser_focus` then shows once you unlock.
- **If Chrome isn't running,** the first connection starts it, with a new window.

The bridge writes what it did (never a page's content, the token or a message) to
`~/.local/state/fleetlayer/tools/browser.bridge.log`. If a connection reaches the browser without going through the
bridge (the opener couldn't run it), the node's health turns red and says so, for an hour or until a connection goes
through, and the tool's `tool.connections` reading has `unbridged: true`.

The bridge also notes each tab Chrome takes the debugger away from, with Chrome's reason, and each tab that closes,
in a file the node reads (`browser.bridge-….events`, beside the log). When Playwright tells an agent its page has
gone ("Target page, context or browser has been closed", "No open pages available"), the node looks there:

- **Chrome took the tab away** (`target_closed`, and the tab is still open): the bridge first tries to get it back,
  once a second for ten minutes while you're at the tab (one minute when you aren't), and Playwright hears nothing
  while it does. From version 0.7 the Playwright Extension drops such a tab and hands it back to the session a moment
  later, once Chrome lets it attach (so not while the frame is there); the bridge waits for that within the same windows,
  and the agent carries on in the same page. A tab you drag out of the session's group looks the same to the bridge
  now, so the agent hears it went only when the window runs out. Only when it can't (another extension's
  frame stayed in the tab, or you moved the tab out of the session's group, which ends the session's hold on it) does
  Playwright report the page gone, and the node adds to the answer that the tab was taken away rather than closed,
  and that the agent should open the page again. Each one counts in the reading's
  `lostTabs` (the last hour), and three in an hour turn the node's health red. The bridge's log has a line for each
  (`Chrome detached the debugger from tab …`); another extension on those pages (a translation or writing helper) is
  the usual cause. Those tabs stay in the session's group: nothing closes them, since you may have taken one over
  (see Leftover tabs).
- **You cancelled the debugging** (the bar Chrome shows across a debugged tab): the agent is told you stopped it, and
  to ask you before it goes on. The tab stays open for you, and it doesn't count as a problem.
- **The tab was closed,** or the bridge saw nothing (a page's own script threw those words): the answer passes as
  Playwright gave it.

### Typing a password for an agent

With `fill_secret: {via: 1password@<source node>}` in the browser's settings, agents get `browser_fill_secret`: they
name a password field and a 1Password item, you approve with Face ID, Touch ID or a passkey, and the bridge types the
password into the field without the agent ever seeing it, only on a site the item is saved for. The setup on both
nodes, and what it does and doesn't protect, are in
[Fill a sign-in form](../plugins/1password.md#fill-a-sign-in-form).

### Tokens a page shows stay on the laptop

A page can show a secret: a Slack app's OAuth page puts its bot token in a text box, an API keys page its keys, and a
snapshot or a broad `browser_find` of it would carry the value into the agent's transcript and the model's API. So the
laptop's node redacts text shaped like a credential from everything it sends the agent, as `[REDACTED <kind>]`:

- prefixed tokens and keys: Slack (`xoxb-`, `xoxp-`, `xapp-` and the rest), GitHub (`ghp_`, `github_pat_`…), GitLab,
  AWS access key IDs, Anthropic, OpenAI, Stripe, Google, npm, PyPI, SendGrid, Shopify, DigitalOcean, Hugging Face,
  Sentry, Linear, Notion, Telegram and Discord, 1Password service accounts and Fleetlayer's own tokens;
- Slack webhook URLs, JWTs and PEM private keys;
- by where it is, whatever it looks like: the values of `Cookie`, `Set-Cookie`, `Authorization` and
  `X-…-Token`, `-Key`, `-Secret`, `-Auth` or `-Session` headers (`browser_network_request`), of a field whose label
  names a token, key, secret, password or credential (beside it, or on the line before it; not "Token name" or
  "Search tokens"), and a password written into a link;
- long random-looking strings (40 characters or more of base64, mixing upper case, lower case and digits), except in
  a link's path or a file path, so document and file IDs in links keep working. SSH public keys, key fingerprints and
  integrity hashes pass too.

It works on text: snapshots, `browser_find`, `browser_evaluate` results, console and network output, and the node's
own replies. A screenshot still shows the page as it is, so agents are told not to take one of such a page; and a
result Playwright saves to a file (`filename:`) is written on the laptop as it is, so don't share Playwright's output
folder with agents. It goes by shape and layout, so it can miss a value no rule describes (a short secret in a field
whose label is further away or says nothing about it): treat it as a safety net, not a reason to show agents secret
pages. With an access policy, the node publishes its events as `-@<node>`, so a rule must let it `publish` to
`channel:browser`, as for any other event it publishes.

Each redaction is logged on the laptop. Every one but a long random string alone also publishes a
`browser.secret_redacted` event on the `browser` channel ([Events](../events.md)) naming the page (its host and first
path segment), the agent and the kinds, at most once in ten minutes for the same page and agent. A redacted value
never reached the agent. A false positive costs only a redacted string; if an agent really must read such values from
this browser, `redact_tokens: false` in the tool's settings turns it off, and `redact_tokens: true` turns it on for a
shared tool that isn't a browser.

The same mechanism shares other things on the laptop: [your screenshots and downloads](shared-folders.md), for example.

## The fleet's own pages are off limits

An agent in your browser acts as you. On Fleetlayer's own pages, that would mean acting as you on Fleetlayer itself:
approving its own request in the dashboard, confirming a passkey step-up, adding a device. So the shared browser
refuses them, by default, for every agent:

- **the control plane** (its address comes from the node's own settings);
- **the sign-in service**, all of it (`/stepup`, device sign-in);
- **the dashboard**, all of it.

The addresses come from the control plane's `/.well-known/fleetlayer`, which lists every name of each service
(`hosts`). That list is built from `signin:`, `dashboard:` and `other_names:` in `control.yaml`. Set the first two, and
list in `other_names` every other name those services answer to: a LAN address, a tailnet name, the control plane's
public name if nodes link to it by another. A name is refused whatever the scheme or port, so `http://10.0.0.5:7680`
counts the same as `https://dash.example`.

That includes an agent's own dev server on the same machine: `http://10.0.0.5:4330` is refused when `10.0.0.5` is one
of the dashboard's names. A browser keeps cookies by name, not by port, so a page on another port would get your
dashboard sign-in, and an agent controls whatever runs on that port. Agents open their own servers under a name the
dashboard never uses, which has a cookie store of its own: `http://10-0-0-5.nip.io:4330`, or a name in your DNS for
that machine. A dev server that checks the Host header (Vite and Astro do) needs that name in `server.allowedHosts`.

If the node can't reach the control plane when a connection starts, it uses the list it learned last time. If it has
never learned one, the shared browser doesn't start at all: the agent is told it isn't available, and the node logs
why. It never runs with only part of the list.

Fleetlayer's browser bridge enforces it, in the path between Playwright and its extension:
- Each tab, and each frame in its own process, gets request interception for those origins, and every request to them
  fails: a navigation, a redirect, a clicked link, a form posted, a script's fetch. If Playwright turns on interception
  for its own routes, the guard's patterns stay in, and a refused request never reaches Playwright.
- When the tab itself goes there (a link clicked, a redirect, an address you typed into a tab in the agent's group),
  it shows a Fleetlayer page saying why, with the address to open in a tab of your own, in place of Chrome's bare
  "This page has been blocked by Chrome" (`ERR_BLOCKED_BY_CLIENT`). The bridge writes that page itself: nothing
  reaches the service, and the page runs no script. The agent can read that page, so it hears why at once. The usual
  cause is a site whose sign-in in your browser has expired, which sends the tab to the sign-in service.
- A tab that's already on one of those pages (one you gave the agent, or one restored by Back) takes no clicks or
  typing, runs no script, and gives no snapshot or screenshot until it's somewhere else.
- A request to go there (`browser_navigate`, a new tab) is refused at once. The agent is told why: those pages are
  yours, it should ask you, and it mustn't look for another way in.
- Their cookies never reach an agent. Asking the browser for cookies (Playwright's `context.cookies()`, in any tab)
  answers with everyone's but theirs, and setting, deleting or clearing their cookies, or reading or changing their
  storage, is refused. The sign-in service's forward-auth cookie, which the browser sends to every host under its
  domain, is taken out of what an agent sees of any request or response (headers, cookie lists), and an agent can't
  set it.
- Playwright MCP's `browser_run_code_unsafe`, which runs any code inside the MCP server, is refused on every shared
  tool, whatever its `tools:` rules say. Code there could read the dashboard's cookies through the browser's debugger,
  where no request check sees it. Only `allow_fleet_pages: true` lifts it.
- Playwright's own request interception (`page.route` and the like) can't be used to get there either. Letting a
  request go on to one of those addresses is refused, and so is answering one with a redirect that points there. A
  rewritten request isn't intercepted again, so these are checked on the way in.

**It isn't a defence against agents running as you on the Mac with the browser.** Those can drive Chrome without the
bridge: AppleScript, or Chrome's own cookie store, where the Keychain asks you once. On your own Unix user, what
protects Fleetlayer is your passkey, Touch ID and Face ID: the requests that matter need them ([Approvals](../approvals.md)).
The guard protects against agents on other machines and other Unix users, which reach your browser only through the
shared tool.

It works only through the bridge. A connection that reached Chrome without it (an opener that couldn't start it) is
already reported as a problem in `fleetlayer status`. The guard is in the agents' path only: you
use those pages in the same Chrome as always, in any tab outside an agent's tab group. A tab inside one (one the agent
opened, or one you opened from it) is the agent's, and refuses them for you too.

Two settings on the tool, in `node.yaml`:

```yaml
tools:
  - name: browser
    # ...
    refuse_origins: ["https://signin.other-fleet.example"]   # more origins to refuse
    # allow_fleet_pages: true      # let agents use the fleet's own pages here: only if you mean it
```

`allow_fleet_pages: true` turns the guard off for the fleet's own pages on that tool (pages off the web stay refused).
No default does, and an agent can't: it's in the sharing node's own settings.

**Previewing a site on one of the fleet's machines.** The guard matches the fleet's hosts by address, on any port. So
a dev server or a site build an agent serves on the machine that also runs the dashboard, the control plane or the
sign-in service (`http://<that machine>:4399/`) counts as one of Fleetlayer's pages, and the shared browser refuses
it. For screenshots, use a headless browser on that machine against `localhost` (Playwright's Chromium, at each width
and in light and dark; [Agents that build software](agents-building-software.md#screenshots-of-a-web-ui-from-a-small-headless-vm)
has the setup), or serve the preview under a name that isn't one of the fleet's hosts.

### Pages that aren't on the web

The guard also refuses pages that aren't web pages: Fleetlayer for Chrome's own pages (`chrome-extension://…`), Chrome's
(`chrome://settings`, `chrome://extensions`), DevTools, `view-source:` and local files (`file://`). On the extension's
own page a script runs with the extension's privileges (debugging any tab, reading every cookie), so an agent there
would get past everything above. Going or opening there is refused at once, and a tab that's on one takes no clicks or
typing, runs no script, gives no snapshot or screenshot, and can't read cookies or storage until it's back on a web
page. A tab with Fleetlayer for Chrome's page or one of Chrome's in a frame counts the same; other extensions' frames
(a password manager's menu) don't. Web pages, `about:blank`, `data:` URLs and a web page's `blob:` URLs are fine. `allow_fleet_pages: true` doesn't
lift this, and the extension refuses its own pages to agents as well.

## Leftover tabs

Each session's tabs live in a tab group with the session's name. They close when the session calls `browser_close`,
ten minutes (`reattach_secs`) after its connection ended for good, or when the laptop's node stops while the session
is idle. A
rollout or a restart of the control plane or of either node doesn't close them: the session comes back to the same
tabs when its link does.

**The tool keeper.** The browser's server (Playwright MCP, and the bridge it starts) runs in the tool keeper, a small
service of the laptop's own (`fleetlayer-node keeper`, a LaunchAgent or a systemd user service, set up by
`fleetlayer-node install` and by the node for any tool with `reattach_secs`). A node restart (every update) leaves it
running, and the restarted node takes each server back for the session it was started for, with the same tabs and
the same focus key. The call that was running when the node went gets an error ("went away during this call"); the
next one works in the same tabs. The keeper is only a pipe, run as the node's own user: the node still decides who may
use the browser and checks every call. It holds a server's environment, the `env_files` and `token_file` contents included, in
memory only, writes nothing to disk, and drops what a server prints while no node has it. A server whose program an
update replaced isn't taken back or kept after its caller leaves: the next connection starts the new one (in new
tabs). It moves to a new version by itself once it holds no server, and the node's health turns red while it can't be reached
(`FLEETLAYER_KEEPER=off` in the node's environment runs servers in the node again, as before).

A session that comes back within the time is matched by its name
(`<tab>@<node>`), like its tab group, so a new session in the same tab takes the old one's tabs over. A grey group is one whose session left without closing it: the
extension greys a group when its connection ends and never closes tabs itself. You can close grey groups by
hand (right-click the group, **Close group**); no session can reach them any more. A tab that Chrome took away from
a session (see above) stays in its group too, even after the session closes its other tabs: no session can reach it,
and Fleetlayer never closes it, because you may be using it. Close it when you're done with it.

The laptop's node publishes a `tool.connections` reading for each shared tool: open connections, how many have used
the tool, and `unfinishedCleanups`, the connections whose cleanup didn't finish (the server didn't answer in time) and
may have left a tab behind. `fleetlayer readings tool.connections` shows it from any machine allowed to read it; alert
on `unfinishedCleanups` going up.

## What you give up

Claude in Chrome is built by Anthropic for Claude and shows what it's doing in Chrome's side panel. Playwright MCP is a
general browser MCP server: any agent and any model can use it, and you watch it in the session's tab group instead.
If you only ever run one Claude account on one machine, Claude in Chrome is the simpler choice.

## When it doesn't work

- **"Playwright Extension not found"** on macOS: `PLAYWRIGHT_MCP_EXECUTABLE_PATH` and `--profile-dir-name` are
  missing (see above).
- **macOS asks "would like to access data from other apps" at every connection:** `PLAYWRIGHT_MCP_EXECUTABLE_PATH`
  names Chrome's own binary. Point it at `~/.local/state/fleetlayer/open-chrome` (see above).
- **The connection drops after a few idle minutes:** a proxy in front of the control plane is closing idle WebSockets.
  Fleetlayer pings every 30 seconds, so any proxy idle timeout above that works. Traefik's default (180 seconds) is
  fine.
- **Agents' tabs still take the tab you're in:** `--background` is missing from the tool's `args:`, or Playwright
  MCP, its extension or Chrome is older than the versions above.
- **Clicks time out ("waiting for element to be visible, enabled and stable") or typed text goes missing:** the tab is
  hidden and the bridge isn't on the connection. `PLAYWRIGHT_MCP_EXECUTABLE_PATH` must name
  `~/.local/state/fleetlayer/open-chrome`; the bridge's log says whether the extension connected through it.
- **`browser_focus` answers that the connection "didn't go through Fleetlayer's browser bridge":** the same cause.
- **An agent's tab "has been closed" a few seconds after it typed into a form,** and the tab is still there in your
  browser: another extension put a frame in the tab, and Chrome detached the debugger (see above). The bridge
  gets such a tab back once the frame goes, and the agent carries on; only one whose frame
  stays (an extension that keeps a panel in the page) is lost. For such an extension, turn it off on that site, or
  set its site access to "On click".
- **An agent's navigations all time out ("Timeout 60000ms exceeded … navigating to"), and its tab stays on the old
  page:** a page on that site keeps its main thread busy (a heavy web app, a script that never stops), and Chrome
  holds up every page of the same site in the same process. When Chrome is short of memory, a new tab for that site
  joins the same process, so a new tab hangs too. The agent is told to close the stuck tab and try again, and to ask
  you if that fails. You can end the busy tab in Chrome's Task Manager (**Window**, **Task Manager**). Three such
  timeouts in a row with none finishing between them turn the node's health red, so a browser stuck this way
  doesn't go unnoticed.
- **Your password manager offers nothing in an agent's tab:** that's the default. Click in the page once (or have
  the agent call `browser_focus` with `password_manager: true`), then fill.
- **Refused, with a reason:** the laptop is asleep, off the networks you listed, or the session isn't allowed. The
  refusal says which.
