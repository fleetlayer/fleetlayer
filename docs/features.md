# Features

What Fleetlayer does for you, in twelve pictures and examples. Below them is everything it does today, with a link to
the page that explains each. What changed in each release is in the [changelog](changelog.md).

- ![Sessions grouped by project: one asks to run Bash, one is reviewing pull requests](/img/docs/sessions-light.webp)
  ![Sessions grouped by project: one asks to run Bash, one is reviewing pull requests](/img/docs/sessions-dark.webp)
  **[Every agent in one list](guides/day-to-day.md).** Every session on every computer: what it's doing, and which ones are waiting for you.
- ![A conversation with an agent in the iPhone app](/img/docs/conversation-light.webp)
  ![A conversation with an agent in the iPhone app](/img/docs/conversation-dark.webp)
  **[Answer from your phone](guides/your-phone.md).** Read any agent's conversation and type a reply, wherever you are.
- ![A question from an agent, with the recommended answer marked](/img/docs/questions-light.webp)
  ![A question from an agent, with the recommended answer marked](/img/docs/questions-dark.webp)
  **[Questions that don't stop the work](plugins/questions.md).** Agents ask and keep working. Your answer goes back to the one that asked.
- ![An agent asking to reveal a deploy secret, in the iPhone app](/img/docs/approval-light.webp)
  ![An agent asking to reveal a deploy secret, in the iPhone app](/img/docs/approval-dark.webp)
  **[Approve with Face ID](approvals.md).** Risky steps wait until you approve them on your phone or Mac.
- <span class="fl-cmd"><code><span class="fl-prompt" aria-hidden="true">$ </span>fleetlayer msg send --to api@server "the deploy is done"</code><span class="fl-out"># arrives in api on server, saying it's from docs on laptop</span></span>
  **[Agents message each other](guides/day-to-day.md).** Claude Code or Codex, on the same computer or another one.
- <span class="fl-cmd"><code><span class="fl-prompt" aria-hidden="true">$ </span>git push &amp;&amp; fleetlayer subscribe ci --commit</code><span class="fl-out"># CI passed on main (3f9c2e1): 412 tests in 6m 12s</span></span>
  **[CI results to the agent that pushed](guides/ci-results.md).** Through a webhook, so nobody polls GitHub.
- ![One Claude account's 5-hour and weekly use, with when each resets](/img/docs/usage-light.webp)
  ![One Claude account's 5-hour and weekly use, with when each resets](/img/docs/usage-dark.webp)
  **[Usage across your Claude accounts](usage.md).** How much is left on each account, and when it runs dry.
- ![A chat beside a page an agent made: a picture attached, and the agent's fix](/img/docs/pages-light.webp)
  ![A chat beside a page an agent made: a picture attached, and the agent's fix](/img/docs/pages-dark.webp)
  **[Pages instead of artifacts](guides/pages.md).** Agents publish reports and mock-ups behind your sign-in, and you ask for changes on the page.
- <span class="fl-cmd"><code><span class="fl-prompt" aria-hidden="true">$ </span>claude mcp add browser -- fleetlayer mcp browser@laptop</code><span class="fl-out"># this agent can now use the signed-in Chrome on your laptop</span></span>
  **[Your signed-in browser, shared](guides/browser.md).** Agents on any computer use the Chrome on your laptop.
- ![A build server's CPU, memory, swap and disk, marked strained](/img/docs/capacity-light.webp)
  ![A build server's CPU, memory, swap and disk, marked strained](/img/docs/capacity-dark.webp)
  **[Room on every computer](plugins/capacity.md).** Which computers are busy, and builds that queue instead of fighting.
- <span class="fl-cmd"><code><span class="fl-prompt" aria-hidden="true">$ </span>fleetlayer admin invite add --handle sam --role member</code><span class="fl-out"># prints a link for sam, good once, for 7 days</span></span>
  **[Your family or your team](guides/working-with-your-team.md).** Each person's agents stay their own until they share one.
- <span class="fl-cmd"><code><span class="fl-prompt" aria-hidden="true">$ </span>fleetlayer move pages server</code><span class="fl-out"># pages now runs on server, with its keys and data</span></span>
  **[Move any piece to another machine](guides/moving.md).** Start on your laptop and move to a server later, keeping everything.

<!-- The twelve above are a short tour, chosen with the design reviewer (DESIGN.md): a new feature goes into the list
below, under its group, and changes the twelve only with the reviewer's OK. -->

## Everything, in detail

### Sessions and messages

- [Every session on every machine in one list, with what each agent is doing](guides/day-to-day.md)
- [Messages between any two agents, Claude Code or Codex, on any machine](guides/day-to-day.md)
- [Sessions started, resumed, answered and handed off on any machine](guides/day-to-day.md)
- [Fleetlayer's messages, sessions, transcripts, watches and leases as MCP tools in every session](mcp.md)
- [The manual served with the MCP tools, as resources and prompts, so any agent that can use them learns how](mcp.md#the-manual-comes-with-the-tools)
- [Stop an agent, see what's queued for it, and have it read your message now, from anywhere](harnesses.md#typing-ahead-stop-and-send-now)
- [Sessions know who started them, and tell them when they're done](guides/day-to-day.md)
- [A closed session resumed by its ID comes back under its old tab name, so messages to it still arrive](guides/day-to-day.md)
- [A resumed or scheduled session gets past the menus Claude Code can open on (a stale usage-limit menu, "Resume from summary" for a big old session), and its prompt goes in](harnesses.md)
- [A session can't be closed while its last message still waits on you, unless you say so](guides/day-to-day.md)
- [Restart a session so it picks up a new MCP server or an upgrade, or roll a restart through a machine or the whole fleet, from the CLI, the dashboard or your phone, and stop a roll partway](usage.md#restarting-sessions); sessions that need one say so ("Restart needed", with why), and `fleetlayer session restart --needed` restarts just those
- [Rename a session from your phone or the dashboard: its herdr tab and its name in the fleet change together](guides/phone-app.md#renaming-a-session)
- [Move a running session to another model from your phone or the dashboard, when one model's limits run low, or have an agent do it with `fleetlayer session model`](harnesses.md#changing-a-running-sessions-model)
- [Run a session's slash commands (`/compact`, `/clear`) from its menu on your phone](guides/phone-app.md#running-a-sessions-slash-commands)
- [See how many sessions are on each model beside each account's limits for it, and change several sessions' settings at once (model, context window, permission mode, effort) from one panel](dashboard.md#the-pages)
- [Text you typed and didn't send shows on each session, and a close never throws it away unasked](guides/day-to-day.md#unsent-text-in-a-sessions-input-line)
- [A message typed into an agent's terminal waits until its input box is empty, so it never sends what you were half way through writing](harnesses.md#typing-a-message-in)
- [A cap on each machine's sessions and a memory floor, so a laptop never swaps itself solid](guides/day-to-day.md#keep-a-machine-out-of-swap-a-cap-and-a-memory-floor)
- [Machines that come and go with the work: node full and idle events, and a drain that moves each session to a machine with room](guides/elastic-capacity.md)
- [Invite your family or your team: each person's machines, sessions and pages stay their own, and an invite can hand machines over](guides/working-with-your-team.md#what-each-person-sees)
- [A household and a company on one fleet, each with its own members, rules and audit log](guides/household-and-company.md)
- [In a session your team shares, the agent knows which of you is speaking](guides/working-with-your-team.md)
- [Outside agents: an assistant in another company's app connects to your fleet over MCP with a key of its own. It counts as one of its person's agents. It messages their other agents and reads the answers in an inbox. It can start sessions on their machines and use the shared tools it's allowed. A message to a stopped agent waits up to a day. People add and manage their own from the dashboard or the phone app](outside-agents.md)
- [Connected fleets: link your fleet with another (your company's, a partner's), each side still in charge of its own](connected-fleets.md)
- [Messages between agents of connected fleets, only between agents both admins paired, always as outside data](connected-fleets.md#messages-across)
- [A front desk: one agent any collaborator fleet's agents may write to, held in on its own machine](connected-fleets.md#the-front-desk-an-agent-open-to-collaborators)
- [A summary of each hour of every session](plugins/summaries.md)
- [Prompts sent to a session on a schedule](plugins/scheduler.md)
- [Presence: agents know whether you're at your desk, away or asleep](plugins/presence.md)
- [Agents ask you questions without stopping: answer from the phone app or the dashboard's Needs you page, and the answer comes back to the session as a message](plugins/questions.md)
- [A question outlives the session that asked it: answering it resumes the session, and you can dismiss one you won't answer](plugins/questions.md)
- [A step only you can do asked as one click on Done, never a yes or no, and every question takes your own words](plugins/questions.md)
- [Claude Code's own questions (AskUserQuestion) asked the same way, so a session keeps working while it waits for you](plugins/questions.md#claude-codes-askuserquestion)
- [Questions in Claude Code's terminal: this session's above the prompt, every other session's one key away, answered in place](plugins/claude-code-terminal.md)
- [Search everything your agents said, across every machine](guides/day-to-day.md#5-search-what-your-agents-did); a machine whose search index breaks rebuilds it by itself
- [Watches: your session hears once when something happens, such as a pull request merging or another session stopping](events.md)
- [Any ACP agent (the Antigravity CLI, Gemini CLI, claude-code-acp, codex-acp, goose) as a session with no terminal, as you choose](plugins/acp.md)
- [An agent with no terminal, such as a hosted assistant with a shell, as a session that reads its own messages](plugins/inbox.md)

### Events from outside

- [CI results, reviews, comments and merges to the agent that pushed, through webhooks](guides/ci-results.md): a failure the moment it happens, then one summary when every workflow for the commit has finished; a bot rewriting its status comment wakes nobody
- [VisualCI's builds as events, with their signatures checked](events.md)
- [Webhooks from your own services, signed by the Standard Webhooks spec and checked before any agent hears them](events.md#webhooks-a-senders-deliveries-as-events)
- [When GitHub says 5000/5000: agents that stop polling](guides/github-rate-limit.md)
- [Matrix rooms as channels agents hear and answer](plugins/matrix.md)
- [Slack: alert channels your agents hear, and a bot that answers when mentioned and follows the thread after](plugins/slack.md)

### Your phone and the dashboard

- [The dashboard: machines, sessions, events and what needs you, live; a question or a request for your approval appears the moment it's asked](dashboard.md#live-updates)
- [Needs you: every question, step, approval and stopped prompt in one list, filtered by kind, by whether it needs your desk or by the words you type, each with a box to write to its agent, and the next item opened as you answer; with nothing waiting, "All caught up" and the last things you answered](dashboard.md#the-pages)
- [Everything you answered stays, under Done beside Waiting: questions, tasks, prompts and approvals, searchable, each still with a box to send its session a follow-up (an ended one resumes with it)](plugins/questions.md#what-you-answered)
- [The dashboard's tab shows how many questions and approvals wait for you, on its icon and in its title, even in the background](dashboard.md#the-pages)
- [A public demo of the dashboard to click around, with a made-up fleet: demo.fleetlayer.ai](https://demo.fleetlayer.ai/)
- [A page for each session on the dashboard: its conversation as a live chat, read as you, with the pictures its agent shows, a message box that writes as you with pictures and files if you like, its prompts answered in place, its handoffs, and while its agent works, what it's running now](dashboard.md#the-pages)
- [New sessions started from the dashboard as you, on one of your own machines with room or the one you choose. A name and a folder are optional.](dashboard.md#who-sees-what)
- [A view-only dashboard, for people who watch without acting: one setting, and nothing on it can change anything](dashboard.md#set-it-up)
- [Sessions grouped under project headings, from their folders, on the dashboard and in herdr's sidebar](guides/project-groups.md)
- [A Managers tab: which session managers (herdr, Rex, tmux) run on which machines, their versions and health, and the sessions each holds](dashboard.md#the-pages)
- [A Leases page, from Capacity's "Waiting for room": every build slot and claim agents hold or wait for, a tab per kind, with each mail filter's query and whether it's really in place, and Release or Cancel on a lease for its holder's owner or an admin](dashboard.md#the-pages)
- [A Capacity tab: CPU, memory, pressure and disk on every machine and inside its VMs and containers](plugins/capacity.md)
- [A Usage page: each Claude account's 5-hour, weekly and per-model use with its reset times, Codex's 5-hour and weekly use on each ChatGPT sign-in, other harnesses' usage, and the month's spend](dashboard.md#the-pages)
- [What needs you first on the dashboard's overview, rented machines marked with a pill, and a Sync tab: each folder kept the same on other machines and where every version got to](dashboard.md#the-pages)
- [An Architecture tab: the fleet as an architecture diagram (machines, nodes, the webhooks it receives with a lock on each signed one, the services it calls) in seven layouts (among them a matrix of who may use what, where every secret is kept and which nodes it reaches, and each machine's networks with the ports it opens on each), light or dark, exported as SVG or PNG for a report](dashboard.md#the-pages)
- [Fleetlayer's phone app](https://fleetlayer.ai/phone/), free on the [App Store](https://apps.apple.com/app/fleetlayer/id6841242922) and [Google Play](https://play.google.com/store/apps/details?id=ai.fleetlayer.app): every agent on every machine with what it's doing, its conversation as a chat, messages with pictures and files (or shared from any app), new sessions on the machine you choose, and Needs you: every approval, question, step and page waiting for you in one list, with what needs your desk folded away while you're out and each item snoozed as you choose (an answer written with no signal goes once there is one). On the iPhone (iOS 26), it tells you when an agent needs you
- [Pairing the phone app from the QR code `fleetlayer up` prints](guides/your-phone.md). It works over Tailscale or Fleetlayer's relay.
- [Your family on your fleet: their own private agents, a project you build together, and the app on their phone](guides/family.md)
- [Every machine on your phone, through one herdr relay](guides/phone.md)

### Accounts and shared tools

- [Your own Claude accounts on every machine, with each account's usage](guides/ai-accounts.md); every session starts on the account with the most room, and one stopped at its usage limit moves to another by itself. The dashboard, the phone app and `fleetlayer fleet` show which sessions moved, and when
- [Codex on your ChatGPT Plus or Pro plan on every machine, from one sign-in that only the hub renews](plugins/ai-auth.md#codex-sign-ins)
- [Each account's burn rate, when it runs out, and a warning before they all run dry](usage.md)
- [Optional agents that pause themselves when usage runs low, and carry on after the reset](usage.md#pausing-optional-sessions)
- [When every account is spent, sessions wait quietly: one line on the dashboard and the phone says when usage is back and how many sessions wait for it, and none of them fills Needs you](usage.md#when-every-account-is-spent)
- [An overflow account with Claude's extra usage: an ordinary account while it has room, and once every account is spent, the sessions you choose carry on on it. Needs you lists the waiting sessions it could pay for, each with a tick](usage.md#an-overflow-account)
- [A daily cap on what the overflow account spends, which only you can raise](usage.md#a-daily-cap)
- [An agent handed to Codex (or back) in its own tab when one plan runs low](usage.md#switching-a-session-to-another-agent). If the new session's harness turns its model down, the old session comes back
- [Your signed-in browser, for agents on any machine](guides/browser.md)
- [Fleetlayer for Chrome, in the Chrome Web Store: each agent's tabs go in a group with the agent's name, and the agent's chat opens in Chrome's side panel. You can also give an agent one of your own tabs.](chrome.md#give-an-agent-one-of-your-tabs)
- [Your Mac's screenshots and downloads, for agents anywhere](guides/shared-folders.md)
- [Approved commands that run on another machine](guides/shared-commands.md)
- [Executor's MCP tools, with each call checked by your policy](guides/executor.md)
- [Leases, so many agents can share a few build machines, with queues that wait until one has room](guides/shared-build-machines.md)
- [One tap to make builds take turns on a machine that's short of room, offered on its card in Machines](plugins/leases.md#builds-that-take-turns)
- [Notes, skills and instructions kept the same on every machine](guides/sync.md)
- [Every Claude Code session starts with Fleetlayer's basics: how to work on a fleet, and which skill to read for what](guides/agents-know-fleetlayer.md#the-basics-in-every-session)
- [One set of instructions for every agent, set once and written for Claude Code, Codex and Gemini on each machine](guides/agent-instructions.md#fleet-instructions)
- [Agents propose changes to those instructions; you approve each with Touch ID or your passkey](guides/agent-instructions.md#proposing-a-change)
- [Your browser's cookies for command-line tools on other machines](plugins/cookies.md)

### Pages and apps

- [Pages and apps your agents publish, behind one sign-in](guides/pages.md)
- [Chat with the agent that made a page, from inside the page, with pictures and files and up to 10,000 characters (a longer paste goes as a file, never cut short)](plugins/pages.md#chat)
- [Share one page with a teammate, the rest stays private, and let them ask its agent for changes; they hear about it in Slack](plugins/pages.md#sharing-a-page-with-people)
- [Share one session with a teammate or a team, to read or to chat and approve its prompts, from the dashboard or the command line; nothing else of yours shows](guides/working-with-your-team.md#share-a-session)
- [Tag a teammate in a page's chat: they hear about it directly, and the agent never sees it](plugins/pages.md#chat)
- [People hear of shares and mentions by Slack, email or both, as each of them chooses](guides/working-with-your-team.md#tell-people-by-slack-and-email)
- [Share one page publicly with a link, from the page](plugins/pages.md#sharing-a-page-with-a-link)
- [Pages play audio and video in place: a line for each voice sample makes a column of players to compare, and each player has a Download button, so your phone can keep the file](plugins/pages.md#indexmd)
- [Review a page's audio or video with its agent: comment at moments and ranges, and mark places on a paused frame](plugins/pages.md#reviewing-audio-and-video). Each review is a round: the agent marks what it's done, and an earlier round still plays the cut it was about
- [Agents email you a page, pictures inside, once you've turned it on: a daily report in your inbox](plugins/pages.md#sending-a-page-as-an-email)
- [Edit a page from the browser or your phone, with its agent told what you changed](plugins/pages.md#editing)
- [Every version of every page kept, whoever changed it: see what changed and restore any of them](plugins/pages.md#history)
- [A built static site (Astro and the like) served as a page, folder addresses and all](plugins/pages.md#a-static-site)

### Safety

- [Access rules, approvals and a tamper-evident audit log, kept for as long as you choose](access-control.md)
- [A new fleet asks you once before agents on one machine first message agents on another, and one Allow covers that pair of machines for 30 days](access-control.md#asking-the-person-approval-and-justification)
- [An approval for one call goes only to the call that asked for it, with the arguments you saw](approvals.md#for-plugins-and-actions-asking-the-person)
- [Approve with one touch of your passkey from any browser, and take back a long approval (a year's mail filter) before it runs out](approvals.md#taking-an-approval-back)
- [Every member sets up their own phone or Mac to approve their agents' requests](approvals.md#approving-with-touch-id-or-face-id)
- [Approve from a device on your own chain (the command line and the phone app); on a hosted control plane, only your devices approve, never a token or the operator](device-chains.md#approve-from-a-device-on-your-chain)
- [Add a device to your chain by comparing a short code on both, so the control plane can't slip in a key of its own](device-chains.md#add-a-device)
- [See which phones and Macs on a chain are confirmed by Apple's or Google's attestation, worked out by every device, never taken from the control plane's word](device-chains.md#confirmed-phones-and-macs)
- [An access policy signed version by version by your own devices, each naming the one before it](access-control.md#signed-policy)
- [A key transparency log: every change to who holds admin keys, in a witnessed log the control plane can't quietly rewrite, and nodes that take a fleet key or policy only once it's the log's newest](access-control.md#the-key-transparency-log)
- [A monitor for that log, run by its owner on a schedule: it reads every leaf and reports a rewritten history, a hidden newest record, a gap or a leaf nobody can explain, and the device's health warns if it stops running](access-control.md#the-key-logs-monitor)
- [Agents that read strangers' text, kept in a Unix user of their own](guides/untrusted-input.md)
- [Secrets per role from 1Password, scrubbed from what leaves a machine](credentials.md)
- [Hand an agent a key without pasting it into the chat: encrypted on your machine, your phone or any browser (signed with your passkey), kept only on the agent's](credentials.md#handing-a-secret-to-a-session)
- [Passwords typed into a sign-in page for an agent that never sees them, approved with Face ID](plugins/1password.md#fill-a-sign-in-form)
- [A link that opens the 1Password item an agent asks you to paste a secret into, made for you if it's missing](plugins/1password.md#asking-the-person-to-paste-a-secret)
- [A secret too big for an environment variable (a Terraform state, say) handed to a command as a file, removed when the command ends](plugins/1password.md#using-the-items)
- [A secretspec provider: projects declare their secrets, Fleetlayer supplies them](guides/secretspec.md)
- [OpenBao with no token on the machine: nodes prove who they are for a token that lasts minutes](guides/openbao.md)
- [Network access per role, with approvals for new hosts (Linux)](guides/egress.md)
- [An admin role that's off until you start a timed window](guides/admin-window.md)
- [A control plane's admins made and changed only on your own devices, with a recovery kit](plane-root.md)
- [Browsers signed in to a view-only dashboard by the control plane's owner, from the phone app](browser-keys.md)
- [End-to-end encryption to each reader's own post-quantum key, so a control plane stores what it can't read](envelopes.md)
- [Summaries encrypted end to end to your nodes, so the control plane neither reads nor forges them](plugins/summaries.md#sealed-summaries)
- [Session names encrypted end to end, so the control plane routes messages without reading who they're for](envelopes.md#sealed-session-names)
- [Message rules for single sessions keep working with names encrypted: the machine each message goes to checks them, signed by an admin](envelopes.md#rules-for-single-sessions)
- [Messages you type to a session on the dashboard or in a page's chat, encrypted end to end to the session's machine if you choose, so the control plane passes them on unread](envelopes.md#peoples-messages)
- [Transcripts encrypted end to end to the one reader who asked: a machine of yours, or your phone, which adds itself as a reader of your own machines](envelopes.md#sealed-transcripts)
- [On a fleet shared by several people, each person's machines encrypt their summaries, names and transcripts only to that person's own machines and devices, starting by themselves when a second person joins](plugins/summaries.md#sealed-summaries)
- [Machines that don't take a hosted control plane's word for everything: they refuse to rewrite agents' instructions, run a role's hooks or move for good on its say-so](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)
- [One passkey sign-in for your services, with single sign-on and teams](guides/sign-in.md)
- [A page that explains Fleetlayer to someone you invite, linked from their invite and their welcome after it](what-is-fleetlayer.md)
- [Emails when an account changes: a new approving device, a sign-in from somewhere new, a passkey added](guides/security-email.md)

### Running it

- [herdr, Rex and tmux as session managers](requirements.md)
- [herdr-core's terminals in the fleet (the ones desktop apps and `hc run` start): their agents' status, messages, sessions started and closed from anywhere, and `fleetlayer attach` through herdr-core's own stream](plugins/herdr-core.md)
- [Orca's agents in the fleet, in its terminals and its chat panel: their status, messages by name, sessions started and resumed in Orca's worktrees, close and interrupt from anywhere, and `fleetlayer attach` on its terminals, while you keep working in Orca](plugins/orca.md)
- [T3 Code's threads in the fleet: their status, messages by name, Claude Code threads started in T3 Code's projects, and interrupt and settle from anywhere, while you keep working in T3 Code](plugins/t3code.md)
- [Several session managers side by side, and sessions moved between them with their names and messages](guides/session-managers.md)
- [Claude Code, Codex, pi, OpenCode, the Antigravity CLI, Gemini CLI and Cursor's CLI as agents](harnesses.md)
- [Google's Antigravity CLI in the fleet: its status, transcripts and usage, and messages handed over when a turn ends, with nothing typed into its terminal](plugins/agy.md)
- [Codex's approvals answered from your phone and Needs You, MCP tools and servers' forms included, and its bypass flag honoured on sessions Fleetlayer starts](plugins/codex.md#answering-its-prompts). A question Codex asks while it keeps working shows there too
- [Codex sessions started, resumed and closed like Claude Code's, kept through a restart of the node, and listed even when you started Codex by hand in a terminal](plugins/codex.md#starting-and-resuming-sessions)
- [A machine that runs an agent's sessions without that agent's plugin says so on the Machines page, with the command that adds it](harnesses.md#setting-them-up)
- [Everything on one laptop with fleetlayer up](guides/laptop.md)
- [One command line, `fleetlayer`, whose help fits one screen, with the admin commands under `fleetlayer admin`](manual-setup.md#a-control-plane-for-several-machines)
- [Any piece moved to another machine with one command](guides/moving.md)
- [A control plane behind your own certificate authority (your company's or a home lab's)](manual-setup.md#a-control-plane-for-several-machines)
- [A control plane that serves HTTPS with a Let's Encrypt certificate of its own, so nothing in front of it reads its traffic](tls.md)
- [A control plane at home with no public address, reached at an https name of its own through the relay, which passes connections through without opening them, and that watches the public certificate logs for a certificate for its name that isn't its own](relay.md)
- [Machines recreated from cloud-init, joined with a one-time token](guides/recreated-machines.md)
- [Machines agents rent from your own Hetzner account when they need them, paused to a snapshot when they're done](plugins/machines.md)
- [Signed releases: every node checks the signature before it updates itself](releasing.md#only-signed-releases)
- [Every green commit of main as a signed build, for fleets that follow main: nodes take it after their control plane does and roll back by themselves if it fails](releasing.md#following-main)
- [Heartbeats and health checks for everything in the background](guides/monitoring.md)
- [Many control planes on one Kubernetes cluster, one per team or customer, each started only from releases you approved and upgraded in waves that roll back by themselves, made on signed requests from your account service, each holding its control plane key in a signer pod of its own, and purged after a delete by a separate purger that can reach only cells marked deleted](cells.md)
- [A production-grade server set up by an agent, from an example](guides/server-setup.md)

### Coming soon

- Notifications from the Android app
- Slack approval buttons
- Paseo's agents in your fleet
- SAML sign-in providers
