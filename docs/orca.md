# Fleetlayer and Orca

[Orca](https://orca.dev) is an agent IDE: one desktop app where you pick a repository, give each task its own
worktree, run coding agents there in a terminal or a chat view, review their diffs and open the pull request. It runs
[more than forty coding CLIs](https://orca.dev/docs/agents/supported), Claude Code and Codex among them, works on
SSH hosts and remote Orca servers, has an iOS and Android app, and adds bots you can ask from Slack, GitHub or Linear
([README](https://github.com/stablyai/orca#readme)). It's open source under the MIT licence; sign-in, the phone relay
and the bots' connectors are Orca's hosted service, Orca Cloud.

Fleetlayer connects the agent sessions you already run, in Orca, herdr, Rex or tmux, on your laptop, a home server or a VPS,
into one fleet. Any session can message any other by name, events reach the agent that owns the work, and each agent
works under access rules you set, with approvals and an audit log ([How Fleetlayer fits together](concepts.md)). It's
open source under the Apache License 2.0, and you run every piece yourself.

The short version: Orca is where you drive your coding agents. Fleetlayer runs all your agents (coding, email,
infrastructure, your team's, your family's) as one fleet across machines and accounts, with rules you can trust. It
works with Orca instead of replacing it.

Everything this page says about Orca comes from its public documentation and its source on GitHub, linked beside each
claim, as of 8 December 2026. Fleetlayer's side is checked against its own docs.

## You might want Orca if

- **You want one app for coding with agents.** Worktrees, an editor, a browser with a design mode, diffs with notes on
  exact lines sent back to the agent, and commit and pull request drafting, in one window
  ([Review AI output](https://orca.dev/docs/review/annotate-ai-diff),
  [Commit and push](https://orca.dev/docs/review/commit-push)). Fleetlayer has none of that: it leaves the work itself
  to your agents and tools.
- **You want to be working in minutes.** Download the app, pick an agent it found on your computer, add a repository.
  Sign-in is optional ([First session](https://orca.dev/docs/first-session),
  [Managed configuration](https://orca.dev/docs/managed-configuration)). Fleetlayer takes two commands to start
  on one computer ([Start here](getting-started.md)), and it gets your phone an address that works away from home,
  through Tailscale or Fleetlayer's relay ([Answer your agents from your phone](guides/your-phone.md)).
- **You want your phone paired in a few taps.** Orca's app pairs with a code, through Orca's relay or your local
  network, and shows every worktree on every computer you've paired, with chat, files and source control
  ([Mobile](https://orca.dev/docs/mobile)).
- **You use agents Fleetlayer doesn't support.** Orca has a terminal or chat view for more than forty coding CLIs
  ([Supported agents](https://orca.dev/docs/agents/supported)); Fleetlayer works with seven, at different depths
  ([Harnesses](harnesses.md)).
- **You're on Windows.** Orca has macOS, Windows and Linux builds ([Install](https://orca.dev/docs/install)).
  Fleetlayer runs on macOS and Linux ([Requirements](requirements.md)).
- **You want a bot your team asks in Slack.** "@bot, checkout breaks on Safari" in a channel, and the bot comes back with
  a tested pull request, running on your own Claude Code or Codex ([Bots](https://orca.dev/docs/bots)). Fleetlayer has
  the pieces (Slack and GitHub events routed to a session, sessions started on demand) but no packaged bot.

## You might want Fleetlayer if

- **Your agents do more than code.** An agent that reads your email, one that runs your servers, one that keeps your
  books: each is a session in your session manager, on whichever machine suits it, and they can all reach each other
  by name ([Watch, steer and message](guides/day-to-day.md)).
- **You want to keep your session manager.** Fleetlayer works with herdr, Rex, tmux and Orca itself, so the agent runs
  in its usual terminal and your own terminals and apps keep working beside it ([Requirements](requirements.md)). Orca
  runs its own terminals and worktrees.
- **You want agents to ask before they act.** Fleetlayer leaves your agents in their harness's normal modes, so
  Claude Code asks before it runs a command, and you answer from your phone, the dashboard or any terminal
  ([Approvals](approvals.md)). Orca starts every agent with its permission-bypass flag
  (`--dangerously-skip-permissions` for Claude Code) unless you switch it to Manual, and its chat and bots default to
  Full access ([Agents and sessions](https://orca.dev/docs/model/agents-sessions),
  [Bot security](https://orca.dev/docs/bots/security)).
- **You want rules over what agents may do.** One access policy across every machine decides whom each agent may
  message, which sessions it may start or type into, which tools and secrets it may use and which hosts it may reach,
  and an audit log records each decision ([Access control](access-control.md), [Network access per role](egress.md)).
- **Some agents read untrusted text.** An agent that reads strangers' email runs as its own Unix user with its own
  node, and what it sends arrives marked as outside data ([An agent that reads strangers'
  text](guides/untrusted-input.md)).
- **Several people share the fleet.** Teammates or family each sign in, with their own sessions, a share of one session
  or one page, and roles ([Working with your team](guides/working-with-your-team.md),
  [Family](guides/family.md)). In Orca, a paired phone "can read workspace files, send terminal input, and control
  agents" on its computer ([Mobile](https://orca.dev/docs/mobile)), and team settings are organisation-wide switches
  ([Managed configuration](https://orca.dev/docs/managed-configuration)).
- **You want no vendor in the middle.** Fleetlayer's control plane is yours and holds no credentials; phone
  notifications are encrypted to each phone, so the push relay, Apple and Google see only that something arrived
  ([The push relay](push-relay.md)). Orca's relay and its Slack, GitHub and Linear connectors run through Orca Cloud
  and need an Orca sign-in, and its phone pushes carry notification titles and bodies by default
  ([Mobile](https://orca.dev/docs/mobile), [Bot connectors](https://orca.dev/docs/bots/connectors),
  [Notifications](https://orca.dev/docs/notifications)).
- **You want machines and secrets handled for the fleet.** Leases on shared build machines, secrets delivered encrypted
  to the roles you grant them to, several Claude accounts with each one's usage visible, and your signed-in browser
  shared with agents on other machines ([Shared build machines](guides/shared-build-machines.md),
  [Credentials](credentials.md), [AI accounts](guides/ai-accounts.md), [Share your browser](guides/browser.md)).

## Messages between agents

**Orca:** a coordinator agent splits a task and starts worker agents in their own worktrees, which can start helpers
of their own, four levels deep by default; `orca orchestration send` sends another agent a one-way message by its
terminal handle. Orchestration is marked experimental ([Orchestration](https://orca.dev/docs/cli/orchestration)). It
reaches agents that Orca runs.

**Fleetlayer:** `fleetlayer msg send --to infra@home "the migration is done"` reaches any session by name, on any
machine in the fleet, through one control plane. Each message is checked against the access policy and written to the
audit log, arrives labelled with who sent it, and is marked as outside data when the sender reads untrusted input
([How a message travels](concepts.md#how-a-message-travels)). A session that starts another is its parent and hears
once when it's done, and CI results, webhooks and chat rooms reach the session that owns the work
([Events](events.md)).

## Feature by feature

| | Orca | Fleetlayer |
|---|---|---|
| What it is | A desktop app (Electron), a headless runtime for servers (`orca serve`), a CLI and a phone app ([Ways to run](https://orca.dev/docs/ways-to-run)) | A node per machine or Unix user, one control plane for the fleet, plugins as separate programs ([How it fits together](concepts.md)) |
| Running the agent | Orca runs each agent in its own terminal or chat view ([Agents and sessions](https://orca.dev/docs/model/agents-sessions)) | The agent runs in your session manager (herdr, Rex, tmux, or Orca) and Fleetlayer attaches to it ([Harnesses](harnesses.md)) |
| Agents | More than forty coding CLIs ([Supported agents](https://orca.dev/docs/agents/supported)) | Claude Code, Codex, pi, OpenCode, Gemini CLI, Cursor's CLI and oh-my-pi, at different depths ([Harnesses](harnesses.md)) |
| Several machines | SSH hosts, paired Orca servers, or a cloud VM per worktree ([Ways to run](https://orca.dev/docs/ways-to-run)) | Every session in one fleet under a stable `tab@node` name, each node keeping one outbound connection ([Add a machine](guides/node-services.md)) |
| Worktrees, diffs, pull requests | Built in ([Worktrees](https://orca.dev/docs/model/worktrees), [Review AI output](https://orca.dev/docs/review/annotate-ai-diff)) | Not Fleetlayer's job: your agents and tools handle them |
| Permissions | Manual, Auto or Yolo per agent; bypass flags on new launches by default ([Supported agents](https://orca.dev/docs/agents/supported)) | Your harness's own modes, approvals answered from anywhere ([Approvals](approvals.md)) |
| Access control | A paired device controls its computer; organisation switches and sign-in rules through MDM ([Mobile](https://orca.dev/docs/mobile), [Managed configuration](https://orca.dev/docs/managed-configuration)) | One policy across the fleet for messages, starts, takeovers, tools, secrets and network hosts ([Access control](access-control.md)) |
| Audit log | Not covered in its docs | Every decision recorded before it takes effect, in a log you can check hasn't been altered ([The audit log](access-control.md#the-audit-log)) |
| People | No roles per person: several paired clients can share an Orca server, each with full control; bots take requests from people you add ([Remote servers](https://orca.dev/docs/remote-servers), [Bot security](https://orca.dev/docs/bots/security)) | People, teams, roles, shares of one session or page ([Working with your team](guides/working-with-your-team.md)) |
| Phone | iOS and Android, paired by code through Orca's relay or your network ([Mobile](https://orca.dev/docs/mobile)) | Fleetlayer's app on the [App Store](https://apps.apple.com/app/fleetlayer/id6841242922) and [Google Play](https://play.google.com/store/apps/details?id=ai.fleetlayer.app). Today's apps connect through Tailscale with the address and token `fleetlayer phone --token` prints; pairing from the QR code `fleetlayer up` prints, through Fleetlayer's relay too, comes once the pairing link reaches them ([Answer your agents from your phone](guides/your-phone.md)) |
| Phone notifications | Titles and bodies sent through Orca's push gateway by default ([Notifications](https://orca.dev/docs/notifications)) | Encrypted to each phone ([The push relay](push-relay.md)) |
| Bots and events | Bots asked from Slack, GitHub and Linear through Orca Cloud; automations on a schedule ([Bots](https://orca.dev/docs/bots), [Automations](https://orca.dev/docs/cli/automations)) | CI results, webhooks, Matrix rooms and Slack channels routed to the session that owns the work; a scheduler ([Events](events.md), [Scheduler](plugins/scheduler.md)) |
| Plugins | Themes, editors, languages and panels from a catalog ([Plugins](https://orca.dev/plugins)) | Separate programs in any language over JSON-RPC on stdio; no screens in clients ([Plugin protocol](protocol.md)) |
| Secrets | Per-host secrets from the keychain, AWS Secrets Manager or 1Password, put into each agent's environment when it starts ([Secrets and environment](https://orca.dev/docs/model/secrets-and-environment)) | Encrypted end to end to each node's key, granted per role; the control plane holds none ([Credentials](credentials.md)) |
| Network egress | Not covered in its docs | A host list per role through a proxy, Linux only for now ([Network access per role](egress.md)) |
| Telemetry | Product usage telemetry on by default, with an opt-out ([Privacy and telemetry](https://orca.dev/docs/telemetry)) | None |
| Platforms | macOS, Windows, Linux ([Install](https://orca.dev/docs/install)) | macOS, Linux ([Requirements](requirements.md)) |
| Hosting | The apps run on your computers; sign-in, relay, push and bot connectors are Orca Cloud | Every piece runs on your machines, and each can move to another ([Move a piece](guides/moving.md)) |
| Licence | MIT ([GitHub](https://github.com/stablyai/orca)) | Apache 2.0 |

## Using them together

Keep working in Orca, and add Fleetlayer on the same computer: `fleetlayer up` finds Orca and adds [the Orca
add-on](plugins/orca.md). Each agent in an Orca terminal or chat becomes a session in your fleet, named after its worktree
(`fix-login@laptop`), with its status from Orca. Any session on any machine can then message it by name, and you can
see it, interrupt it or close it from the dashboard, your phone or the command line. Sessions you start from the fleet
in a folder Orca knows open in Orca, as a new tab in that worktree.

Agents in Orca can use Fleetlayer's command line too: message a session elsewhere in your fleet, hear CI results for
their branch, or use a shared tool, under that computer's rules ([Requirements](requirements.md)).

Orca's own settings stay in charge of the agents you start in Orca, including **Agent permissions**, which defaults
to bypassing permission prompts. Sessions you start from the fleet follow your Fleetlayer settings instead. [The Orca
add-on](plugins/orca.md#approvals-and-orcas-permission-settings) explains what that means for approvals.

To start with Fleetlayer, see [Start here](getting-started.md).
