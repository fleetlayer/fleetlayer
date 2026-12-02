# Tools we recommend, and the ones we didn't pick

Running a fleet of agents means choosing tools around Fleetlayer: something to check that services are up, a browser
for agents to use, somewhere to keep secrets. These are the choices behind Fleetlayer's own setup, each fair to the tool
not chosen. What decides most of them: in a fleet that agents run, configuration lives in files in git, where it's
reviewed and deployed with everything else, and an agent can change it in the same change as the thing it configures.

## Uptime checks and heartbeats: Gatus over Uptime Kuma

**[Gatus](https://gatus.io)** keeps every check in configuration files. They live in your infrastructure repository,
go through review, deploy with everything else, and an agent that adds a service adds its check in the same change,
which is what "everything in the background is monitored" needs. Scheduled jobs push to its external endpoints as
heartbeats (Fleetlayer's nodes and plugins report in that style: `success=true|false&error=…`), and a missing
heartbeat alerts too. Alerts can go to a chat room an agent listens to ([Monitoring](monitoring.md)).

**[Uptime Kuma](https://uptime.kuma.pet)** is good, and friendlier to start with: you add checks in its web page and see
them at a glance. But its checks live in its own database behind that page, so automating it means its API or editing
its database directly, both worse than a file in git for an agent to change and a person to review. If it gains a way
for agents to manage it from configuration, that changes. It's a fine choice if you'd rather click than write YAML.

## The browser agents use: Playwright MCP, not Browse or Claude in Chrome

Agents often need your signed-in browser: a dashboard, a form, a sign-in page for you to finish. Fleetlayer's
[shared browser](browser.md) runs Microsoft's **[Playwright MCP](https://github.com/microsoft/playwright-mcp)** in its
extension mode, on your real Chrome profile, behind a small bridge on your laptop's node. What that keeps:

- **Each session reaches only its own tabs:** its own Playwright process, and a tab group named after it.
- **No agent reaches the fleet's own pages** (the control plane, the sign-in service, the dashboard), where it would act
  as you on Fleetlayer itself. The bridge sees every navigation, so it can refuse them.
- **Every connection is under the access policy**, from any machine, over the node's encrypted link, with no port open
  on the laptop.

**[Browse](https://github.com/anomalyco/browse)** (by opencode, MIT) is a strong newer option, and better at some
things:
- **Handoff:** an agent hands you a tab with a card on the page ("sign in here"), and carries on once you click
  **Continue**. You don't tell it in chat.
- **Password managers:** their menus are left alone while the tab is yours.
- **Tab housekeeping:** named tabs that stay the same tab, and idle tabs closing by themselves.
- **Capture:** network capture with credentials redacted, and screen recording.
- **Firefox:** it drives Firefox too.

But all agents share its relay, and any of them can list and drive every agent's tab. Its extension talks to the relay
over its own authenticated link, so nothing like the bridge can sit in between to keep agents off pages they mustn't
use. It also updates itself hourly by default. Use it for one person and one agent; for a fleet, Fleetlayer is
borrowing its handoff instead.

**Claude in Chrome**, Anthropic's extension, is the simplest for one Claude account on one machine, and shows what it's
doing in Chrome's side panel. It only works for Claude, signed in on that machine, so it doesn't reach agents on
other machines or other harnesses.

## Secrets for agents: OpenBao or 1Password, by what you already use

Both work with Fleetlayer, and neither puts a long-lived token in an agent's shell.

**[1Password](https://1password.com)**, through the [1Password plugin](../plugins/1password.md), suits a person or team
already on it. Its usual way for agents (a service-account token in each shell) opens every item in the token's
vaults to every agent holding it. The plugin instead holds the token under a Unix user of its own and grants items to
roles one by one, with "ask each time" items you approve per run with Touch ID or Face ID. It's hosted, so there's
nothing to run.

**[OpenBao](https://openbao.org)**, the open-source fork of HashiCorp Vault, suits a team that self-hosts: one place
for every secret, a policy per path, and an audit log naming who read what. With Fleetlayer an agent's machine reads
from it with no OpenBao token stored on it: each run, the node proves who it is to Fleetlayer's sign-in service and
gets a token that lasts minutes ([OpenBao](openbao.md)). The cost is running it, unsealing it after a restart, and
backing it up.

Choose by what you already have. Running OpenBao only for your agents is more than most people need, and 1Password with
the plugin gets you per-role grants without it.
