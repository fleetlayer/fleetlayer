# Fleetlayer and Paseo

[Paseo](https://paseo.sh/docs) is an agentic development environment: one app to run many coding agents at once, edit
files, review changes and test your work. A daemon on each machine runs the agents, and you reach it from a desktop
app, a web UI, a command line, or a native iOS and Android app with "agents, files, terminals, and diffs on your
phone" ([Why Paseo](https://paseo.sh/docs/why)). It's open source under Apache 2.0, with no account or telemetry. It
also offers Hub, a service that starts agents from GitHub, Slack, Discord and other events, hosted or self-hosted
([Hub](https://paseo.sh/docs/hub)).

Fleetlayer connects the agent sessions you already run, in herdr, Rex, tmux or Orca, on your laptop, a home server or a VPS,
into one fleet. Any session can message any other by name, events reach the agent that owns the work, and each agent
works under access rules you set, with approvals and an audit log ([How Fleetlayer fits together](concepts.md)). It's
open source under the Apache License 2.0, and you run every piece yourself.

The short version: Paseo is where you sit to do coding work with agents, on one machine or a few. Fleetlayer is the
layer between the agent sessions on all your machines, coding or not, and the rules they work under.

Everything this page says about Paseo comes from its public documentation, linked beside each claim, as of November
2026. Fleetlayer's side is checked against its own docs.

## You might want Paseo if

- **You want a polished app for coding with agents.** Paseo gives you an editor, terminals, a built-in browser, diffs
  and pull requests in one window, and it "replaces your IDE" for agent-driven work
  ([Why Paseo](https://paseo.sh/docs/why)). Fleetlayer has none of that: it leaves the work itself to your agents and
  tools.
- **You want each task in its own worktree.** Paseo makes a worktree and branch per task, with setup and teardown
  scripts and per-worktree services ([Worktrees](https://paseo.sh/docs/worktrees)).
- **You want a native phone app.** Paseo's iOS and Android app pairs with a QR code, and its relay is end-to-end
  encrypted, so the relay sees only IP addresses, timing, sizes and session IDs
  ([Connectivity](https://paseo.sh/docs/connectivity), [Security](https://paseo.sh/docs/security)).
- **You want many agents behind one interface.** Paseo has native support for ten providers, Claude Code, Codex,
  OpenCode and Pi among them, and runs any agent that speaks the Agent Client Protocol, with dozens listed
  ([Supported providers](https://paseo.sh/docs/supported-providers)).
- **You want plugins with their own screens.** A Paseo plugin can add screens, sidebar views and panels that run on
  every client, the phone included, from a reviewed registry ([Plugins](https://paseo.sh/docs/plugins)).
- **You want one thing to download.** The desktop app starts its own daemon. Fleetlayer is a node, a control plane and
  plugins, plus the session manager and harness you bring.

## You might want Fleetlayer if

- **Your agents run on several machines and you want them to work as one fleet.** One control plane knows every
  session by a name that stays put (`api@laptop`), and any session can message any other on any machine
  ([Watch, steer and message](guides/day-to-day.md)).
- **You want to keep your session manager.** Fleetlayer works with herdr, Rex, tmux or Orca, so the
  agent runs in its usual terminal and your own terminals and apps keep working beside it
  ([Requirements](requirements.md)).
- **You want rules over what agents may do.** One access policy across every machine decides whom each agent may
  message, which sessions it may start or type into and which tools it may call, with approvals for sensitive actions
  and an audit log ([Access control](access-control.md)).
- **Some agents read untrusted text.** An agent that reads strangers' email runs as its own Unix user with its own
  node, and what it sends arrives marked as outside data ([An agent that reads strangers'
  text](guides/untrusted-input.md)).
- **You want secrets per role.** 1Password items, setup tokens and cookies are delivered encrypted end to end to the
  roles you grant them to, and scrubbed from what leaves a machine ([Credentials](credentials.md)).
- **You use several Claude accounts.** Setup tokens on every machine, each account's usage visible across the fleet
  ([AI accounts](guides/ai-accounts.md)).
- **You want tools shared across machines.** Your signed-in Chrome on your laptop used by an agent on a server, your
  laptop's screenshots and downloads, approved commands that must run on one machine ([Share your
  browser](guides/browser.md), [Shared folders](guides/shared-folders.md), [Run approved commands on another
  machine](guides/shared-commands.md)).

## Messages between agents

**Paseo:** an agent can launch other agents and "send prompts to other agents by ID", and the launching agent gets a
notification when a worker finishes ([Orchestration](https://paseo.sh/docs/orchestration)). The MCP tools are
`create_agent`, `send_agent_prompt` and `get_agent_status`, with finish, error and permission notifications on by
default ([MCP](https://paseo.sh/docs/mcp)). Across machines, one daemon can save another as a connected host, and
the same tools then take the other host's ID. That works one hop only: a routed call can't pick a second host, and
saving a host gives no access back the other way
([Connected hosts](https://github.com/getpaseo/paseo/blob/main/docs/connected-hosts.md)). The tools reach agents that
Paseo runs.

**Fleetlayer:** `fleetlayer msg send --to infra@home "the migration is done"` reaches any session by name, on any
machine in the fleet, through one control plane. Each message is checked against the access policy and written to the
audit log, arrives labelled with who sent it, and is marked as outside data when the sender reads
untrusted input. A session may answer one that wrote to it in the last 24 hours ([How a message
travels](concepts.md#how-a-message-travels)). The receiving session can be Claude Code, Codex, pi, OpenCode and others
in your session manager ([Harnesses](harnesses.md)). Fleetlayer records which session (or plugin) started each
session, and tells that parent once when its child finishes or closes, with its last message quoted as outside data
(`--notify blocked` adds its prompts, `--no-notify` turns it off; [Parents](protocol.md#parents-who-started-a-session)).
To hear when any other session finishes, use `fleetlayer watch`.

## Feature by feature

| | Paseo | Fleetlayer |
|---|---|---|
| What it is | An app for coding with agents: daemon per machine, desktop, web, mobile and CLI clients ([Docs](https://paseo.sh/docs)) | A node per machine or Unix user, one control plane for the fleet, plugins as separate programs ([How it fits together](concepts.md)) |
| Running the agent | The daemon runs the agent itself, through each provider's own interface or ACP ([Providers](https://paseo.sh/docs/providers)) | The agent runs in your session manager (herdr, Rex, tmux, Orca) and Fleetlayer attaches to it ([Harnesses](harnesses.md)), or the node runs an ACP agent with no terminal ([ACP agents](plugins/acp.md)) |
| Agents | Ten native providers, plus agents that speak ACP ([Supported providers](https://paseo.sh/docs/supported-providers)) | Claude Code, Codex, pi, OpenCode, the Antigravity CLI, Gemini CLI, Cursor's CLI and oh-my-pi, at different depths ([Harnesses](harnesses.md)) |
| Several machines | Each client keeps a list of hosts; a daemon can route agent calls to a connected host, one hop ([Connected hosts](https://github.com/getpaseo/paseo/blob/main/docs/connected-hosts.md)) | Every session in one fleet under a stable `tab@node` name, each node keeping one outbound connection ([Add a machine](guides/node-services.md)) |
| Agent-to-agent messages | By agent ID, on the same or a connected host, with finish notifications to the parent ([MCP](https://paseo.sh/docs/mcp)) | Any session by name on any machine, checked by the policy, audited, outside data marked; a session that starts another is its parent and hears once when it's done ([Watch, steer and message](guides/day-to-day.md)) |
| Worktrees, diffs, pull requests | Built in ([Worktrees](https://paseo.sh/docs/worktrees), [Why Paseo](https://paseo.sh/docs/why)) | Not Fleetlayer's job: your agents and tools handle them |
| Editor and browser pane | Built in ([Browser](https://paseo.sh/docs/browser)) | None. Your signed-in Chrome on your laptop can be shared with agents on other machines ([Share your browser](guides/browser.md)) |
| Phone | Native iOS and Android app, paired by QR, E2EE relay or Tailscale ([Connectivity](https://paseo.sh/docs/connectivity)) | Fleetlayer's phone app, free on the [App Store](https://apps.apple.com/app/fleetlayer/id6841242922) and [Google Play](https://play.google.com/store/apps/details?id=ai.fleetlayer.app): every session on every machine, their conversations, answering them and approving requests with your face or fingerprint. herdr's phone app can also show every machine's sessions through one relay ([Every machine on your phone](guides/phone.md)) |
| Watching a terminal | Terminals in the app | `fleetlayer attach api@laptop`, or your session manager's own app |
| Schedules and events | Schedules in the daemon ([Schedules](https://paseo.sh/docs/schedules)); Hub triggers from GitHub, Linear, Slack, Discord and webhooks ([Hub](https://paseo.sh/docs/hub)) | The scheduler plugin ([Scheduler](plugins/scheduler.md)); CI results, webhooks, Matrix rooms and Slack channels routed to the session that owns the work ([Events](events.md)) |
| Plugins | TypeScript, a client part on every client and a server part in a daemon subprocess; "trusted, unsandboxed code" ([Plugins](https://paseo.sh/docs/plugins)) | Separate programs in any language over JSON-RPC on stdio; no screens in clients ([Plugin protocol](protocol.md)) |
| Access control | Per-daemon permission grants for each paired device or service, allows only, daemon-wide ([Daemon permissions](https://github.com/getpaseo/paseo/blob/main/docs/permissions.md)) | One policy across the fleet for messages, starts, takeovers, tools and secrets, with approvals ([Access control](access-control.md)) |
| Audit log | Hub shows each run's activity ([Activity](https://paseo.sh/docs/hub/activity)) | Every decision recorded before it takes effect, in a log you can check hasn't been altered ([The audit log](access-control.md#the-audit-log)) |
| Isolation | Agents run as the daemon's user; the Docker image runs them as a non-root user ([Security](https://paseo.sh/docs/security)) | A Unix user and node per role you trust differently ([Untrusted text](guides/untrusted-input.md)) |
| Secrets | Agents use the credentials on their host ([Docs](https://paseo.sh/docs)); Hub keeps Slack and Discord tokens off your daemon ([Hub security](https://paseo.sh/docs/hub/security)) | Encrypted end to end to each node's key, granted per role, scrubbed; the control plane holds no credentials ([Credentials](credentials.md)) |
| Network egress | Not covered in its docs | A host list per role through a proxy, Linux only for now ([Network access per role](egress.md)) |
| Claude accounts | Your own `claude` login on each host | Several accounts, setup tokens on every machine, usage across the fleet ([AI accounts](guides/ai-accounts.md)) |
| Self-hosting | The app runs locally; the relay and Hub can be self-hosted ([Hub self-hosting](https://paseo.sh/docs/hub/self-hosting)) | Every piece self-hosted, and each can move to another machine ([Move a piece](guides/moving.md)) |
| Licence | Apache 2.0 ([Why Paseo](https://paseo.sh/docs/why)) | Apache 2.0 |

## Using them together

Any agent that can run a shell command can use Fleetlayer's command line, so an agent Paseo runs on a machine with a
Fleetlayer node can send a message to a session in your fleet, or use a shared tool, under that machine's rules
([Requirements](requirements.md)). Fleetlayer doesn't see Paseo's own agents as sessions: it lists, messages and starts
sessions in herdr, Rex, tmux and Orca, so a Paseo agent can't be messaged by name from the fleet.

To start with Fleetlayer, see [Start here](getting-started.md).
