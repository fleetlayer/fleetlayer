# The dashboard

The dashboard is Fleetlayer's web page for people: one place to see every machine and what it runs, every agent
session and whether it needs you, what arrived and who it reached, and what's waiting for your approval. It's live: a
question an agent asks you, or a request for your approval, shows on every page you have open the moment it's asked,
and goes when it's answered ([Live updates](#live-updates)); everything else refreshes every five seconds. Choosing
sign-in providers and editing rules from the page aren't built yet.

It shows only what the control plane's API gives it, with a token of its own, and does only what the API does. So
everything on it can also be done with the `fleetlayer` command, the API, or an agent: the dashboard is for having a
look around, not the only way in. The same dashboard works with a control plane you run yourself and with a hosted one.

![The dashboard's overview: what needs you, every machine with its sessions, and the newest events](https://app.visualci.com/g/docspring/fleetlayer/overview-light-1440.png)

## The pages

Seven entries are down the left (on a phone, behind the Menu button), and the rest are tabs inside them, each at its
own address as before:

| Entry | Tabs |
|---|---|
| Overview | |
| Needs you | |
| Sessions | Sessions, Models, Managers |
| Events | |
| Fleet | Machines, Capacity (with Leases, opened from its "Waiting for room"), Services, Sync, Architecture, Readings |
| Usage | (shows up once a second account does) |
| People | People, Teams, Guests, Rules, Access |

- **Overview**: it fits one screen at 1440x900. The first three things that need you come first, with **See all**
  when there are more. They're what the **Needs you** page lists (a question or prompt waiting on you, even from a
  session that has ended, and a request to approve), then an open admin window, an offline machine and a failing
  plugin. The number it gives for what's waiting for an answer is the sidebar's. Below them, each machine gets one line with its state and its sessions: six at most,
  broken ones first. Beside them are the four newest sessions working now, up to two sessions shared with you, and the
  three newest events. On a phone it's one column in that order: what needs you, what's working, the machines, then
  the events. With nothing waiting, the headline says so and there's no list of what needs you. While sessions
  wait for usage, a line says when it's back and how many are waiting ([When every account is
  spent](usage.md#when-every-account-is-spent)). A machine the
  [machines plugin](plugins/machines.md) rented carries a purple **rented** pill (its profile, type and place on
  hover); one it paused to a snapshot shows as paused, not offline, and isn't a problem.
  Before your first computer joins, Overview, Sessions and Machines show only the line that installs Fleetlayer on one,
  with Copy. With a computer and no session yet, Overview shows that computer with **Start a session** on it, and
  leaves out the lists that would all be empty.
- **Machines**: each machine and its nodes (one per Unix user), each node's version, when it was last heard from, its
  plugins (one with a problem says "is failing", with why on hover), its problems, and the tools it shares and with whom. Each machine's swap in use, and each
  node's sessions against its `capacity.max_sessions` ("28 of 30 sessions"), marked "full", with why on hover, while
  its limits refuse new ones ([Keep a machine out of swap](guides/day-to-day.md#keep-a-machine-out-of-swap-a-cap-and-a-memory-floor)).
  **Restart sessions…** under a node restarts its Claude Code and Codex sessions one at a time, all of them or only
  those that need a restart, as you (each decided as your `close` on it), and the row says how far it has got, with
  **Stop** beside it for you who started it (the session under way finishes, no other starts). For a
  signed-in person, a link leads to the sign-in service's form for putting a secret on one of your machines, encrypted
  end to end in your browser and signed with your passkey ([credentials](credentials.md)). A machine short of room
  with two or more sessions working on it and no lease for it offers **Let them take turns**: one tap makes its builds
  take a one-slot lease each, and **Stop** undoes it ([leases](plugins/leases.md#builds-that-take-turns)).
- **Capacity**: how much room the machines have. Each machine's CPU, memory, swap, fullest disk and pressure, in one
  state (room to spare, busy, strained, critical) with the reasons in words, and the VMs, containers and Unix users
  inside it (the `capacity.host` reading from [`fleetlayer-capacity`](plugins/capacity.md)); and, under "Waiting for
  room" (with All leases beside it, which opens Leases), each lease queue now: slots held, who holds them, and how long the oldest has waited. A machine without the capacity plugin is named at the
  bottom; figures older than three minutes show as stale, and a machine silent for over a day goes under "Offline
  for over a day" below the rest, folded until you open it. Each machine also says what the last week predicts (a disk
  that will fill, the week's memory peak), and each queue its last day: how many waited, how long, the agent-hours
  lost, and what one more slot would cost when its kind names `extra_capacity`.
- **Leases** (opened from Capacity, not a tab of its own): every lease the [leases plugin](plugins/leases.md) keeps, a tab per kind. The leases held, waiting in
  turn and waiting for approval: who holds each one (linked to its session), why, since when and when it runs out; for
  a slot kind, how many slots are in use and how many wait. A claim kind's payload fields are columns (a mail filter's
  account and query), and a kind whose claims a service applies says whether each one is in place: **yes**, **not
  yet**, or **not applied** (the service couldn't, and the lease ended with its reason). Below, the leases that ended in
  the last day and how. The tab stays on refresh (`/leases?kind=<kind>`). **Release** ends a held lease and **Cancel**
  one that waits, for the holder's owner and for admins (the leases plugin asks the access policy whether you may
  `close` the holder's session); its holder is told who ended it. What another person's lease claims (its payload,
  reason and how it ended) shows only to someone who may read the holder's session, asked of the leases plugin as you,
  so it needs the dashboard's delegate token.
- **Usage**: what the agents use of each subscription. It joins the sidebar once a second account is seen (Claude, Codex or
  any harness whose node reads its usage); its address works before that. First, the burn rate and forecast for each harness's
  accounts together: how much of the week is left, how fast it's going now and over the last day, when they all run
  dry and for how long, tokens an hour and what they'd cost on the API, with charts over the last week (the rate
  solid, the day's average dashed; hover for the figures) ([Usage and forecasts](usage.md)). Each account's row adds
  a line of its week, when it runs out, and the sessions on it now (`claude.sessions`). The sessions on each model
  are on Sessions' **Models** tab (below). Then each Claude account with
  its plan, its 5-hour window, its week and each model's own week, every one with when it resets, and how many
  accounts' worth of the week is left; how many
  sessions of each harness are running; Codex and any other harness whose node reads its usage (a `<harness>.usage`
  reading, same shape as `claude.usage`). Each figure comes from the newest reading that has it, so the hub's
  per-model weeks stay when a session reports a newer week. **Spend this month** lists each `spend.month` reading
  (below), with its budget and where the month is heading, filtered by purpose (tag); it shows only to
  people allowed to read the node the bills are read on.
- **Services**: every web service the fleet runs (pages, the AI auth hub, sign-in, the dashboard, and everything a
  gateway routes, such as a deck or Executor) with its link, the machine and plugin that run it, and whether it answers
  its health check; the services that sign people in with Fleetlayer are marked, and admins add links to services
  Fleetlayer doesn't run (a wiki, a CI server). Each person sees only the services the access policy lets them use
  (`sign_in` or `use` on `service:<name>`). Nothing is kept by hand: it comes from each node's gateway (the
  `gateway.services` reading, every minute), the services node plugins announce (`node.status`), the sign-in
  service's clients (the `signin.clients` reading, which needs the `reading.publish` grant on the sign-in plugin) and
  the links (`/v1/links`). Behind a proxy that serves TLS, set `public_scheme: https` in `gateway.yaml` so the links say
  https. A service your own proxy routes (not a Fleetlayer gateway) shows the address its plugin's config gives:
  `base_url` for pages and the dashboard, `issuer` for sign-in, `address` for the AI auth hub. For any other, an admin
  adds a link with the service's own name, and its row links that address.
- **Needs you**: everything waiting on you, in one list in the order it was asked, with its number in the sidebar: the
  questions agents asked without stopping and the steps they left for you (`fleetlayer ask`, `--done`,
  [fleetlayer-questions](plugins/questions.md)), sessions stopped on a harness question or permission prompt,
  requests waiting for your approval ([Approvals](approvals.md)), and, for the organisation's admins, the sessions
  stopped at their usage limit that the overflow account's extra usage could pay for, each with a tick
  ([An overflow account](usage.md#an-overflow-account)). Each row is a title, who asked and how long ago ("5m ago", "yesterday", "3 Dec"; the exact time
  when you point at it), kept current by the live updates; the selected one
  opens beside the list (on a phone, on its own) at once, with no wait, with the card that answers it. A bar above the
  list filters it: All, Questions, Tasks (steps for you to do) or Approvals, and Anywhere, Away from desk or At my
  desk, from where each question's agent said it can be done and what it needs (Touch ID, 1Password, a passkey, the
  browser; the item marks it), read from its words when the agent didn't say, as the phone reads it. Approvals and
  stopped sessions can be answered anywhere. 1Password and passkeys don't mean the desk. On
  a phone it starts on Away from desk. The filter is in the page's address, so a link keeps it. Type in the filter box above the list (`/` jumps to it, Esc clears it) to narrow it to what has every word you typed, in its title, who asked, or any of its questions and options; the open item stays open while it still matches. **Done** beside Waiting lists what you've answered, done, decided or dismissed, newest first, kept for good: each shows what was asked, your answer and when, and a box to follow it up with the agent in your own words (a session that has ended picks up where it left off). Where the dashboard can, the follow-up is encrypted end to end to the session's machine. When the session has ended, resuming it sends your note unencrypted, so the fleet's server can read it: the dashboard says so, and resumes only when you press Send again. The filter box looks through Done too. When a machine's questions can't be read (its questions plugin stopped or is restarting, or the machine went quiet), a line above the list names the machine and why, so a missing question is never taken for an answered one; the list then reads "Nothing waiting from your other machines". With nothing waiting, the list's place says "All caught up", how many of your sessions are working (with a link to Sessions) and the last three things you answered, each opening its card to follow up. In the card: pick an option or write your own words
  (Enter sends, Shift+Enter starts a new line), or Approve and Deny. Every item has a box for anything else you want to tell
  its agent: a question's words are its answer, a prompt's go as "what to do instead", and under a request they go to
  the session that asked as a message it reads next. A step for you to do (`fleetlayer ask --done`) shows its steps
  numbered and one **Done** that answers at once, with the box beside it. Only what's for you is listed (a question `--to` someone
  else isn't), and an answer goes as you, checked by the control plane and the asking node like the phone's. Answered
  ones leave the list and the next one below opens. Your place stays put: coming back to the tab, a live update or one
  answered elsewhere never jumps you back to the first, and what you've typed stays in its box. An answer you're typing
  is kept in this browser as you type (for a week since you last typed in it), so it's back after a reload and carries into a new version of the same question.
  While you type, the agent can't withdraw or replace the question unless it insists
  ([questions plugin](plugins/questions.md#what-you-answered)). If it does, the card stays with your words and says so, even after a
  reload: send them to the session as a message, copy them, or discard them. A session's page shows its questions at the end of its conversation
  too, and Sessions marks a session that has one. `/questions` and `/approvals` lead here.

  A question outlives its session: when the session ends, closes or its machine restarts, the question stays on the
  list, its card marked "This session has ended: answering resumes it." Answering it resumes that session with your
  answer as its first message, and what happened (resumed, or kept until the session comes back because it couldn't
  be) shows where the card was. Dismiss, beside Send on every card, ends a question without
  answering it: it leaves every screen and its agent is told who dismissed it. Only an answer, a dismissal or the
  agent taking the question back ends one; a harness prompt goes with its session.

  Every page's tab shows how many things you can answer from the dashboard: these, and the requests waiting for your
  approval. The number is in the title ("(3) Overview · Fleetlayer") and on the tab's icon, as Gmail shows unread mail,
  and goes when nothing waits. It stays current while the tab is in the background (the live updates keep coming),
  so a pinned dashboard tab tells you when an agent needs you. The badge is drawn by
  [`@fleetlayer/tab-badge`](https://github.com/fleetlayer/fleetlayer/tree/main/crates/fleetlayer-tab-badge), a small
  module with no dependencies that any web app can use.
- **What you answered** stays on Needs you after it leaves the list: every question, task, prompt and approval you
  dealt with, newest first, searchable, with a box under each to send that session a follow-up (an ended one is
  resumed with it). See [What you answered](plugins/questions.md#what-you-answered).
- **Sessions**: every running session, grouped by whether it needs you, is working, is out of usage, is idle or has
  finished. A session needs you when it's stopped on a prompt, or when it has finished its turn and waits on a
  question it asked you. One stopped at its account's usage limit is "Out of usage" and never needs you; Overview's
  line on when usage is back shows here too. Each row shows who started it, its model (its harness until it says one) and its latest one-line summary, its usage tier, and "Saving usage" while the tiers hold it back
  ([Pausing](usage.md#pausing-optional-sessions); the tier and why are on hover); filter by node, or by session manager from the Managers page. On machines with `projects:` in their node.yaml,
  sessions show under their project's heading instead, in those machines' order, waiting ones first in each, with
  **By state** for the grouping above ([Group sessions by project](guides/project-groups.md)). **Sessions | Models**
  at the top switches to the **Models** tab: how many running sessions are on each model, with each account's
  allowance for that model beside them. **Change settings** opens a panel above the list that changes several
  sessions at once: tick them in a list that scrolls on its own, narrowed as you type in its filter (by name, machine
  or model) without losing what's ticked; **Select shown**, **Only selected** and **Clear** act on what's listed. Each
  setting starts at **Keep**, and the line by **Apply** says what will change. Today the setting is the model: each
  session moves as its own page's Model control moves it (for that session only, as you; see [Changing a running
  session's model](harnesses.md#changing-a-running-sessions-model)), a few at a time, and the page then says how many
  moved and names any that didn't with why. The panel stays open, ticks and all, while the page updates, and on the
  Models tab **Change settings** opens it with that model's sessions ticked. Someone who can't write to
  sessions sees the Models tab without it. Each session has a **page of its own**, which opens at once and reads
  its conversation from the agent's computer after (an outline stands in for it meanwhile): its
  conversation as a chat that updates while you watch (every second and a half while the agent works), with your
  words and other sessions' as bubbles, the agent's answers in Markdown with the pictures it shows, each run of tool
  calls and reasoning folded into one line ("Ran 3 shell commands · 12s") that opens into each call and its result,
  and Done where a turn ended. Where the account rotation moved the session to another account, a line says so, with
  the time. It stays where you scrolled, with a Latest button back to the bottom, and older
  messages load as you scroll up. Under it, a message box writes to the session as you (Enter sends, Shift+Enter
  starts a new line, and your draft stays in the browser until you send it or sign out), with pictures and files if you
  like: pick, paste or drop them, see them before they go and take any back. While the agent works, the conversation ends
  with "Working", how long its turn has run and the command or tool running now, and each turn's last answer ends with
  Done and its time; a turn that ended with a task still running (a watch on CI, a wait in a queue) says so beside its
  status, the tasks named under Details. Stop ends its turn while it
  works, and what waits in its queue shows above the box with Send now. When the agent waits on you, its prompt
  ends the conversation, a card you scroll to like any message, answered there as on the phone: the command or tool it asks to run with its menu (a refusal
  can say what to do instead), each question of a form with its options, previews and "Type something", or the plan
  to approve or say what to change. The session's name and status stay at the top of the window, the message box at
  the bottom. Its summary, folder, session ID, handoffs, Share, Model, Commands, Name (rename its tab, for a session manager that renames tabs) and Restart are under Details, at the right of its name.
  A Claude Code session's model shows beside its status. Model moves it to another one (Opus, Fable, Sonnet or
  Haiku) for that session only, while it's idle or working, for when one model's limits run low; Commands runs
  `/compact` or `/clear` in it.
  Restart closes a Claude Code or Codex session and resumes it by its ID in the same tab, when its turn ends or at
  once if you tick "Now, even mid-turn"; a session whose node says it needs one (a newer Claude Code installed,
  Fleetlayer's MCP tools changed) is marked **Restart needed** in the lists, and Details names the reasons.
- **Managers**: each session manager in use (herdr, Rex, tmux, any plugin with the session-manager
  role), the nodes that run it with its plugin's version and health on each (from the node's `node.status` reading),
  and how many sessions it holds on each node, linking to those sessions. Sessions no manager holds (a plain terminal)
  get their own list.
- **Events**: the newest hundred events (webhooks, CI results, schedules) and which sessions each reached.
- **Access**: the signed-in person's [Notifications](#notifications) (Slack, email or both for shares and mentions),
  the windowed roles (`docs/access-control.md`, "Windows"): which are open and until when, with Close now, and the
  recent windows, the **Standing approvals** (each approval that holds now and until when, with Revoke for whoever
  decides it: [Taking an approval back](approvals.md#taking-an-approval-back)), and the devices that approve with
  Touch ID or Face ID, a new one removable while its first ten minutes run.
- **Sync**: each folder the [file-sync plugin](guides/sync.md) keeps the same on other nodes, from the node that sends
  it: how many files, the version sent and when, files it left out, and each target's state (up to date, offline and
  waiting, waiting for an approval, refused by the access policy or failing, with what to do), from the `file-sync.set`
  and `sync.status` readings. Other deliveries encrypted end to end the same way (the cookies plugin's sets, the
  1Password plugin's items) follow, by name, never their contents.
- **Architecture**: the fleet as an architecture diagram, to understand it or to put in a report (a SOC 2 audit, a
  security review). It shows each machine with its nodes (one per Unix user) and their plugins, the services that send
  the fleet webhooks with the endpoint each posts to, and the outside services the nodes' plugins call (Claude,
  1Password, Matrix, Slack). Each webhook's line says how it's protected: green with a lock when the control plane
  checks the sender's signature (GitHub's, Sentry's, or any sender's that signs), amber when only the secret in the endpoint's address
  protects it. Seven layouts: **Cloud** (nested boxes by where things run, each machine saying what it is, a VM or a
  container right under the machine it runs on), **Columns** (in the order a delivery
  travels), **Zones** (trust zones with numbered flows and a table of them), **Radial** (the least detail),
  **Access** (who may use what: a row for each node, a column for each kind of reach and each shared tool, command and
  pages space, every cell allowed, asks first, allowed to some of the other nodes, or denied, as the access policy
  decides now; for the dashboard's admins, from `GET /v1/access`) and **Secrets** (where each secret is kept, the node
  that sends it and the nodes that receive it: the 1Password plugin's grants, items delivered ahead or asked for each
  run, the cookies plugin's shared sets, and the AI auth hub's Claude and Codex sign-ins, every delivery encrypted to
  one node's key through the control plane, from the readings those plugins publish) and **Network** (what each machine
  runs on, physical, a VM or a container and on which host or cloud, a line for each network: the internet, the
  tailnet, each VPN and LAN, and on each network a machine is on, the ports it opens there: red to the internet, amber
  to a LAN, green to the tailnet or a VPN only; from each node's `placement`, below); each in a light or dark theme, or Auto to follow your setting. **Export SVG** downloads the diagram with its fonts and
  styles inside, and **Export PNG** a picture of it at twice its size. Logos are from Simple Icons; a sender it doesn't
  recognise from the endpoint's reader or name gets a plain webhook mark. The address `/graph`, the page this replaced,
  opens it.
- **Readings**: the newest of every reading (Claude account usage, token health, `node.status`, `plugin.status`...).
- **People**: everyone in the fleet and their role, inviting someone (a link that works once, for a week, which they
  open to make their passkey), making someone an admin or a member, removing them, and the invites not used yet.
- **Teams**: groups of people the access rules can name (`team:design`), each inside another if you like: making one,
  putting people in it and taking them off. Someone in a team through their sign-in provider's groups is marked so.
- **Rules**: the access policy in force, as sentences (who may never, may only, may do what to what), the agent roles
  and which of them are off until someone starts a timed window, and the policy file itself. Rules are changed in that file, kept
  in git where the agents it limits can't change it, and applied with `fleetlayer admin acl apply`. Once an admin has
  signed a version of the policy ([signed policy](access-control.md#signed-policy)), the page says which version is in force and
  whose key signed it, and only a newer signed version changes it.
- **Guests**: control planes that joined through one of your public join links ([connected fleets](connected-fleets.md)) in the last
  week: each one's join link (its door), when it joined, messages each way, its state (waiting, interviewing, declining or declined,
  with why) and its interviewer's notes. Notes are written from what the guest said, so they're folded away and, once
  opened, shown in a box marked as outside data. **Decline** (with an optional message the guest is told) ends a
  guest's interview; it needs no fresh passkey, since it only takes access away. **Promote** shows the control plane signer's
  command, since only the signer promotes. The name of a guest being interviewed opens its interview session, to
  watch it; `/guests?notes=<guest>` opens with that guest's notes unfolded. Only the fleet's admins see the page.

People, Teams and Rules show to the fleet's admins, and to anyone the policy allows `admin` on `service:dashboard`
(which is for using the dashboard); only the fleet's admins change people. The control plane checks that on every
read and change, and records each change, with a role's old and new value, as the person who made it; refused and
failed attempts are recorded too. Every change grants or takes away rights, so each asks for your passkey again when
you last used it more than ten minutes ago, and the control plane enforces that itself: the sign-in service tells it
each time someone uses their passkey (over its own token), so neither a session left open in a browser nor the
dashboard's token can skip it. An invite's link is shown once, on the page, never in an address. One person makes at
most 20 invites an hour.

## In Chrome's side panel

[Fleetlayer for Chrome](chrome.md) shows a session's page in Chrome's side panel, beside the tabs that agent opened:
its conversation, the message box and the questions waiting for you. Inside the panel the page drops the sidebar and
opens other links in a new tab. On a tab of the person's own it shows the invitation instead: pick one of your running
agents and **Invite** sends it a message from you with the tab's address and title, after which the extension puts the
tab in that agent's group. It uses your dashboard sign-in; signed out, the panel offers **Sign in**, which opens the
sign-in page in a tab and comes back by itself once you've signed in.

Only that extension may frame the dashboard, and only the panel's pages: a session's page with its live updates and
pictures, writing to the session, answering its questions, the invitation, and the sign-in hop (`frame-ancestors` naming the
extension's own origin). Every other page (approvals, sharing, restarts, people, rules, access) keeps
`frame-ancestors 'none'` and `X-Frame-Options: DENY`, and a form sent from the panel to anything else is refused. So
nothing that grants or takes away rights can be clicked inside a frame. In the panel the session page leaves out its
share, model and restart controls, and a permission or plan to approve shows **Open it in a tab** in place of its
buttons. Chrome sends the dashboard's sign-in cookie to frames inside an extension's own pages, so the panel needs
nothing else.

The extension's ID is fixed (it's the Playwright Extension's, which Playwright MCP looks for), so any extension
built with the same public key would get the same origin. That changes nothing: it has that origin only once it's
installed in your own Chrome profile, and an extension there that can reach your dashboard could read its pages
directly anyway, without a frame.

## Live updates

Each open page holds a stream from the dashboard (`GET /_/live`, server-sent events). It says at once when a question
waiting on you is asked, answered or withdrawn (an agent's `fleetlayer ask`, or a session stopped on a permission
prompt) and when a request for an approval is filed or decided; the page then fetches its view straight away. A card
you're typing an answer in stays as it is, cursor and all, while new cards arrive around it. The sidebar's counts of
questions and approvals come from the same stream, and so does the count on the tab: the stream stays open while the
tab is in the background (the page stops fetching its view until you come back), and a session's page, which has no
live view, opens it for the counts alone.

- The stream carries only the counts, never what was asked: the page reads that through its usual fetch, as you.
- Behind it, one watcher per signed-in person, shared by all their open pages, waits on the control plane as them:
  `GET /v1/fleet?forms=true&unless=<etag>&wait=25` answers when their questions change, and
  `GET /v1/events?channel=access&wait=25` when a request is filed or decided (then `GET /v1/approvals` once). Nothing
  polls; the watcher stops when their last page closes.
- After a restart of the dashboard or the control plane, the browser reconnects within a few seconds and the page
  fetches its view once, for whatever it missed. The sidebar's **Live** turns to **Reconnecting** while the stream is
  down, and the page falls back to fetching every five seconds.
- A page left open across a deploy of the dashboard reloads itself at its first quiet moment (no box focused, nothing
  typed and not sent), so the new build's pages never show in the old build's styles. Every answer names its build in
  `x-fleetlayer-assets`.
- A page whose sign-in has lapsed signs in again on its own, keeping what you typed ("Who sees what", below).
- Coming back to the page (showing its tab, focusing the window, going back to it, the network returning) fetches
  its view at once, even with the cursor in an answer box, and after 30 seconds away opens the stream afresh: a
  laptop's sleep can leave a stream that looks open but carries nothing.
- While the dashboard can't read the fleet from the control plane (a restart or a deploy), pages keep showing its last
  good read for 30 seconds, so a routine restart goes unnoticed. After that a refresh keeps what's on screen and the
  page shows Reconnecting: Needs you never says "All caught up" because a read failed.
- A heartbeat comment every 15 seconds keeps proxies from closing a quiet stream, and the answer carries
  `X-Accel-Buffering: no` and `Cache-Control: no-cache`. A proxy in front must not buffer or compress
  `text/event-stream` (Caddy and Traefik don't by default; nginx needs `proxy_buffering off` unless it honours that
  header). Serve the dashboard over HTTP/2: browsers allow only six HTTP/1.1 connections per site, and each open tab
  holds one.
- Whatever else on the page shows the counts (the tab's icon) listens for the `fleetlayer:counts` event on `document`:
  its `detail` is `{questions, approvals}` (numbers: questions waiting on you, and pending requests you may decide
  here), sent whenever either changes.

## Notifications

At the top of the Access page, each signed-in person has a **Notifications** section:
for shares (a page or session shared with them) and for mentions, a box for Slack and one for email. Saving sends their
choice to the control plane as them (`PUT /v1/me/notifications`, with the delegate token and `Fleetlayer-Person`); it
changes nothing but how they're told, so anyone signed in may. Until a person chooses a kind, it says so, and they're
told once: by Slack where the bot reaches them, else by email ([Mail](plugins/mail.md#shares-and-mentions)). **Back to
the default** returns a kind to that. The login key's holder has no settings, and sees no such section.

## Try it

**[demo.fleetlayer.ai](https://demo.fleetlayer.ai/)** is the dashboard with a made-up fleet, live and moving, that
anyone can click around: no sign-in, and nothing you do there is kept or seen by anyone else.

`fleetlayer-dashboard demo` serves a made-up fleet at `http://127.0.0.1:7690/`, with no sign-in (so only on this
machine). Nothing you click changes anything. `--listen 127.0.0.1:<port>` serves it on another port, and `--frozen`
stops its clock (1 December 2026, 12:00 UTC), so every page looks the same on every run: for screenshots compared
between versions. `--view-only` shows it as a [view-only](#set-it-up) dashboard, and `--browser-keys` as a hosted
control plane's owner sees it, signed in with a [browser key](browser-keys.md). `--fleet one` shows the dashboard as you first
see it, with one computer and no sessions yet, and `--fleet none` before any computer has joined.

`--public` serves the same demo to the internet, as demo.fleetlayer.ai does (behind an HTTPS proxy, which it
assumes: its cookies are Secure). It may then listen on any address, and adds:

- a banner on every page saying it's a demo;
- a visitor cookie, so a notice after an action ("Demo: the request would be approved") shows only in the browser
  that caused it. A link with a notice someone else wrote shows nothing. A real dashboard ties its notices to the
  signed-in session the same way;
- a limit of 240 requests a minute per address (the visitor's from Cloudflare's `CF-Connecting-IP`, else the
  connection's), with a polite 429.

Every action is answered with a demo notice and changes nothing, the search answers from made-up hits, and nothing
calls out. The image is `ghcr.io/fleetlayer/fleetlayer-demo` (`deploy/Dockerfile.demo`), built by the Demo workflow
on every push to main that touches the dashboard, tagged with its commit and, once it has passed its checks and been
signed, `:main` (labelled with the commit as `org.opencontainers.image.revision`). A deployment that follows `:main`
runs the newest green build. It runs as uid 65532 on a read-only root filesystem, listening on
7690, with `/healthz` for probes. An uptime check that loads `/machines` and looks for `workers` and "This is a demo"
proves the right mode is running.

## Set it up

On a laptop, `fleetlayer up` already runs it, at `http://dashboard.localhost:7680`, with a login key
(`~/.local/state/fleetlayer/dashboard/login`) and an admin token of its own. It runs where the control plane does, so a
machine that joins a fleet elsewhere doesn't get one.

Anywhere else, it's a plugin of a node, like pages: run it on the machine where your gateway and sign-in service run (or anywhere
that reaches the control plane).

1. **A token for it** on the control plane: `fleetlayer admin token add dashboard --scope delegate`. With it, each
   signed-in person decides requests and closes windows as themselves: the control plane checks they're one of the
   tenant's admins and records the decision as theirs ([Approving from a deck or an inbox](access-control.md#approving-from-a-deck-or-an-inbox)).
   With `--scope read`, people see requests and decide them elsewhere. Save it in a file only the dashboard's Unix user
   reads, and run the dashboard under a Unix user of its own, never one whose node runs agents.
2. **A sign-in client** in the sign-in service's config (`docs/plugins/signin.md`):

   ```yaml
   clients:
     - name: dashboard
       redirect_uris: [https://dashboard.example.com/_/auth/callback]
       post_logout_redirect_uris: [https://dashboard.example.com/_/signed-out]
       backchannel_logout_uri: https://dashboard.example.com/_/auth/backchannel-logout
       secret_file: ~/.config/fleetlayer/signin-clients/dashboard
   ```

3. **The plugin** in `node.yaml`, with the `access.check` grant so it can ask what each person may do, and
   `transcript.read` to read conversations through its node ([Reading sealed
   conversations](#reading-sealed-conversations)):

   ```yaml
   plugins:
     - name: dashboard
       command: fleetlayer-dashboard
       grants: [access.check, transcript.read]
       config:
         listen: 127.0.0.1:0
         base_url: https://dashboard.example.com
         control:
           url: https://control.example.com
           token_file: ~/.config/fleetlayer/dashboard/control-token
         signin:
           issuer: https://signin.example.com
           secret_file: ~/.config/fleetlayer/signin-clients/dashboard
         heartbeat:
           url: https://status.example.com/api/v1/endpoints/dashboard/external
           token_file: ~/.config/fleetlayer/dashboard/heartbeat-token
   ```

   The node tells the gateway where it listens, so it's at `dashboard.<your domain>` with no route to add.

   Also name it in the control plane's `control.yaml`, `dashboard: https://dashboard.example.com`. Agents using your
   shared browser are then kept off it, so none can click Approve as you
   ([browser guide](guides/browser.md#the-fleets-own-pages-are-off-limits)). If it answers to other names too (a LAN
   address, a tailnet name), list them as `other_names: [10.0.0.5, fleet.tail1234.ts.net]`. Until the node has learned
   these names, its shared browser stays off.

4. **Who may use it**, in the policy. Admins may sign in to every service from the start. For anyone else:

   ```yaml
   rules:
     - who: team:engineering
       can: [sign_in]
       to: [service:dashboard]      # look
     - who: person:alex
       can: [admin]
       to: [service:dashboard]      # approve requests and close windows
   ```

Without the sign-in service, `login_file:` (a file with a random key of at least 32 characters) lets in whoever has the
key. Its holder decides through an admin token (`--scope admin`), as `fleetlayer up` sets up on a laptop, and can't open
role windows from the dashboard: that needs a person's passkey. Both can be set while you move from one to the other.

| Setting | What it is |
|---|---|
| `listen` | Where it listens (`127.0.0.1:0` picks a free port and tells the gateway). |
| `base_url` | The address people open. Required with `signin`. Plain `http://` only on `localhost`. |
| `base_url_file` | In place of `base_url`, a file holding it, read at start (a hosted cell's dashboard reads it from its Secret). While the file isn't there, every page says sign-in isn't set up yet. |
| `control` | `url` (the control plane's API) and `token_file`. `serve` with no file reads the settings (JSON) from `FLEETLAYER_DASHBOARD_CONFIG`. |
| `signin` | `issuer`, `client` (default `dashboard`, also `service:<client>` in the policy) and `secret_file`. |
| `login_file` | A login key, for a dashboard without the sign-in service. |
| `trusted_proxies` | Addresses whose `X-Forwarded-For` is believed, for the login key's lockout. |
| `heartbeat` | `url` and `token_file`: pushed every minute (below). |
| `browser_keys` | `true` to sign browsers in with their own keys, paired by the control plane's owner from the Fleetlayer app ([browser keys](browser-keys.md)). Needs `view_only`, `base_url` and a `view` token. Without `signin` or `login_file` it's the only way in. |
| `view_only` | `true` to show everything and change nothing. With neither `signin` nor `login_file`, a view-only dashboard needs no token and says on every page that sign-in isn't set up yet (a [hosted cell's](cells.md), until its control plane's devices can sign in). The dashboard doesn't serve any route that changes something (approvals, message boxes, sharing, people, links, notifications, starting sessions), shows no form for one, and says it's view-only on every page. The control plane still decides what each person sees. |

### Spend readings, for provider plugins

A plugin that reads a bill (AI extra usage, a cloud or hosting account) publishes one `spend.month` reading per
account, keyed `<provider>/<account>`, from a node of its own that only the people who may see money can read:

```json
{"provider": "hetzner", "account": "main", "label": "Hetzner build server", "category": "machines",
 "currency": "EUR", "spent": 168.2, "forecast": 259.0, "budget": 250.0,
 "periodStart": "2026-11-01T00:00:00Z", "periodEnd": "2026-12-01T00:00:00Z"}
```

`category` is `ai` or `machines` (anything else counts as other); `spent` is this period so far, `forecast` where it's
heading (optional), `budget` the period's limit (optional), `tags` its purposes (`agents`, `ci`, `production`...),
`every` how often it's read, in seconds. A `spend.index` reading from the same node (`{accounts: [keys], budgets:
[{tag, monthly, currency}]}`) says which accounts count now and each tag's budget. The Usage page filters spend by
tag (`/usage?tag=ci`), skips
figures from an earlier month, and marks a figure not read for twice its interval as possibly out of date.
[`fleetlayer-spend`](plugins/spend.md) publishes all of it. Sums only: never invoices, card details or tokens.

## Who sees what

- Signing in checks `sign_in` on `service:dashboard`, and every page checks it again (remembered for a minute), so
  taking someone's access away works within a minute rather than when their session ends.
- Approving, denying and closing a window need `admin` on `service:dashboard`, a form token from the same session,
  and, for a signed-in person, the dashboard's delegate token: the control plane checks them and records every
  decision as theirs (`person:sam (via dashboard)`).
- **Starting a role window**, and any request that needs the person's passkey, takes one touch: Approve with passkey
  opens the sign-in service's step-up page for that request, which asks for the passkey at once; the passkey is the
  approval, and the person comes back to Needs you on the next item. The way back carries a key made from their own
  session and that request, so a link to the confirm page from anywhere else approves nothing (it shows the request
  with an Approve button instead). The control plane accepts the step-up within five minutes, once, and only from
  that person. The login key's holder can't open windows from the dashboard.
- When the access check can't be made (the control plane is down), the dashboard shows nothing rather than guessing.
- The **Sessions**, **Managers** and **Events** pages, and every count of sessions, show a signed-in person only the sessions the
  access policy lets them `read` and the events about them (the control plane answers `GET /v1/fleet` and
  `/v1/events` as them, with the delegate token): two people signed in at once each see their own. Events on other
  channels (alerts, CI, `access`) show to admins, and to anyone else only where a rule lets them `subscribe` to the
  channel. People read what they own by default, admins included, so give each node an owner or share it with a rule
  (below). With a `read` token, or for the login key's holder, everyone sees the whole fleet. A session shared with
  them on a machine they can't see shows on the overview under **Shared with you**, with who shared it, and never as
  a machine.
- **New session** on the Sessions page starts a session as the signed-in person, as the phone app's New Session does:
  the machine (the one the control plane suggests, else one of your own or nobody's with room; a full one marked and
  greyed out, since a start there is refused until it has room; a team's or the organisation's marked shared, never chosen for you, and once
  chosen the form says who else can read and message sessions there), a
  name, the folder (a full path or one under `~/`; that machine's recent ones offered: the folders of its sessions
  you may read, then those the control plane remembers), its harness, session manager and model, a first message and a usage tier. The options are what the control plane says this person may start (`GET
  /v1/sessions/start`), and the start goes through its checks as them: their `start` permission (an approval first
  where the policy asks), start limits, room, and the first message checked as anything they say is. A machine of
  yours with no agent installed isn't offered: the page says so, with how to add one. Name and folder
  may be left blank: the placeholders show what the machine uses then, its next name (`claude-3`) and a new folder
  named after the session (`New folder: ~/fleetlayer/claude-3`), following the name as it's typed. It needs the
  delegate token and a signed-in person, not the login key. The first message isn't logged by the dashboard. Once
  started, the dashboard opens the session's page as soon as its machine lists it; a start that waits for an approval
  says so and links Needs you, and one whose usage tier couldn't be set runs without it and says why. On Sessions filtered to one machine, New session starts with that machine chosen.
- **Search** on the Sessions page looks through what every session said (its transcripts), as the signed-in person:
  only the nodes and sessions they may read, best matches first, each with the command that reads it from there, and
  the nodes it couldn't search. It's a form, so the text never goes in an address or an access log. It needs a
  signed-in person, not the login key, and reads [through the dashboard's node](#reading-sealed-conversations) where
  that's set up, else with the delegate token (the control plane searches as the person).
- A **session's page** reads its conversation as the signed-in person, with the same `read` check as `fleetlayer
  transcript` and the phone app: [through the dashboard's node](#reading-sealed-conversations) where that's set up,
  else the control plane's `GET /v1/sessions/timeline` with the delegate token and their `Fleetlayer-Person`. A session that isn't in their view of the fleet has no page (it's "Not here", so the page says
  nothing of it); one they see but may not read shows the control plane's refusal with the rule that refused it. The
  login key's holder isn't a person the policy can judge, so their pages show no conversation and ask them to sign
  in with a passkey. The dashboard keeps nothing of a conversation, and the page is sent with `Cache-Control:
  no-store`. An agent's picture (an `![caption](path)` line) is fetched the same way, through the control plane's
  `GET /v1/sessions/image`, and passed on only as a PNG, JPEG, GIF or WebP, at most 20 MiB. Its handoffs are read the same way: only those with an end the person may read, the other end left
  blank, never a note.
- The **message box** on a session's page writes as the signed-in person, the way the phone app does: the control
  control plane's `POST /v1/sessions/say`, `/interrupt` and `/send-now` with the delegate token and their `Fleetlayer-Person`,
  checked as their `attach` on that session and audited as them with the exact words. A refusal (a prompt waiting, no
  `attach`) shows in the control plane's words under the box. The page works without script too: the form posts and
  comes back with what happened. Pictures need script: the page shrinks each one to a JPEG at most 2048 pixels a side
  (which leaves its metadata, such as where it was taken, behind), and the dashboard sends them only to a session that
  takes them (its node's `capabilities.say.pictures`), as PNG or JPEG by their first bytes, at most 4, 5 MB each and
  8 MB together, or the session's own lower limits. Any other file goes as it is, to a session that takes files
  (`capabilities.say.files`): at most 4, 5 MB each, 8 MB together with the pictures. A picture to a session that takes
  files but not pictures is still shrunk the same way and goes as a JPEG file. The agent finds each as a
  `File: <path>` line after your words, in its session's inbox on its machine, kept 30 days.
- The **prompt card** at the end of the conversation answers the session's blocked prompt as the signed-in person: the control
  control plane's `POST /v1/sessions/answer` with the delegate token and their `Fleetlayer-Person`, checked as their `answer`
  on that session and audited as them. The dashboard sends an answer only for the prompt the session shows now, and
  only the options its menu lists; what the session's node can't answer from elsewhere (its `capabilities`) says to
  answer it in the terminal instead. A refusal's "what to do instead" goes after it as a message, through say.
- **Share** on a session's page shares it with a person or a team, to read or to chat, for an hour, a day, a week or
  until stopped, and lists its current shares, each with **Stop sharing** ([Share a
  session](guides/working-with-your-team.md#share-a-session)). It shows only when the control plane says the
  signed-in person may share that session (`GET /v1/shares?target=` as them answers `may_share`), so never on a
  session shared with them, and never for the login key's holder. Every share and every stop goes through the
  control plane as the person (`POST /v1/shares` and `POST /v1/shares/<id>/end` with the delegate token and their
  `Fleetlayer-Person`), which decides it, records it as theirs and tells whom it's shared with; a refusal shows on the
  page as the control plane words it. Choosing Chat asks for the passkey again first (unless used in the last ten
  minutes), as a change to people does, and the control plane refuses a chat share without it. It's a plain form with the dashboard's form token, so it works without
  JavaScript.
- A node's **shared tools** show only to those who see the node. **Pending requests, role windows and approver keys**
  are read as the signed-in person, and each request is decided only by whoever it goes to
  ([access control](access-control.md)): a request someone sees but doesn't decide (their agent's that goes to an
  admin, someone else's browser takeover for an admin) shows "Someone else decides" in place of the buttons. Admins
  see role windows and approver keys; anyone else sees the roles whose `asked_by` names them and their own approving
  devices. The machines nobody owns show only to the dashboard's
  admins (`admin` on `service:dashboard`) and the login key's holder.
- The **Capacity**, **Leases** and **Readings** pages show a signed-in person only the readings from nodes the access policy lets
  them `read` (asked of the control plane as them, with the delegate token). They don't say how many they left out:
  that would tell a person how many machines there are that they may not read. People read what they own by default, admins included, so give
  each node an owner (`fleetlayer admin node owner <name> <person>`) or share it with a rule for its figures to
  show. Put spend on a node of its own and share it with the admins only:
  `allow: [{who: "role:admin", can: [read], to: ["-@billing"]}]`. With a token that can't act as the person (admin,
  read), those pages leave out every `spend.*` reading instead, and the dashboard's shared view never holds any. The other pages show
  machine health (`node.status`, `plugin.status`) to everyone who may look, as the Machines page always has.
- A session lasts 12 hours after you last used it (any page, including an open page's live view), and 14 days at
  most from when you last used your passkey, which is as long as the sign-in service's own session. It's kept in the
  dashboard's state directory (`state_dir`, by default `~/.local/state/fleetlayer/dashboard`, `sessions.json`), so
  restarting or upgrading the dashboard signs nobody out. The file holds only a SHA-256 of each session's ID, never
  the ID, and is readable by the dashboard's Unix user only; the form tokens are derived from the ID, so they aren't
  in it either. Whether you may still look is asked on every page as before, so taking someone's access away still
  takes effect within a minute. Signing out at the sign-in service ends the session here too (back-channel logout,
  which the sign-in service retries while the dashboard is down). Without a writable state directory, sessions live
  in memory and end with a restart, and the log says so once.
- When your session has lapsed while a page is open, the page keeps what you typed (answers, a message) in this
  browser and goes through sign-in and back. While the sign-in service still has you signed in, that's a bounce of a
  second or two: the text comes back, and an answer you'd pressed Send on is sent again if its question hasn't
  changed (otherwise it's back in its box, saying to press Send). If sign-in wants your passkey, or the session is
  lost again within five minutes, the page says "You're signed out" with a **Sign in again** link that brings you back
  to the same page with your text restored. Kept text is dropped once it's back in its box, after a day, and when you
  sign out.


## Reading sealed conversations

A machine that seals its transcripts (`transcripts: {sealed: true}` in its node.yaml, [Sealed
transcripts](envelopes.md#sealed-transcripts)) shows them only to its owner's own machines and devices, so the control
control plane, and a dashboard reading through it with a delegate token, gets only ciphertext. The dashboard reads them
through its own node instead: the node asks for each page as `plugin:dashboard@<node>`, for the signed-in person, and
the session's machine seals the page to the dashboard's node, which opens it and hands it to the dashboard. Nothing is
kept; every answer is `Cache-Control: no-store`.

Two settings turn it on:

1. **The grant** in the dashboard's node.yaml entry: `grants: [access.check, transcript.read]`.
2. **The policy names it** in `act_for_people` ([access control](access-control.md#plugins-that-read-for-people)):

   ```yaml
   act_for_people: ["plugin:dashboard@gateway"]   # one plugin on one node, never a pattern
   ```

Then each read is decided as the person's own `read`, exactly as on their phone, and audited as the dashboard reading
for them. A machine that seals answers only when the dashboard's machine has the same owner as its own (her
dashboard on one of her machines; a team's on the team's), and on a person's machine only for her. Elsewhere the page
says the conversation is sealed to its owner's devices: on a household control plane where the dashboard is yours, your
partner's sealed machines open on her phone, not on your dashboard. A machine that doesn't seal serves it as the
policy decides.

Every process of the dashboard node's Unix user can claim to be the dashboard, so each of them can read as any person
the dashboard serves. Run the dashboard on a Unix user and node of its own, with no agents beside it. Until both
settings are there the dashboard reads with its delegate token as before, and a machine that seals refuses that.

## Reading sealed summaries

Where summaries are sealed ([sealed summaries](plugins/summaries.md#sealed-summaries)), the control plane holds only
envelopes and the dashboard would show "Sealed" for every session. With the same two settings as for conversations
(above: `transcript.read` in its node.yaml entry, and the policy naming it in `act_for_people`), the dashboard hands the sealed summaries of the fleet it read for the signed-in person to its own node,
which opens the ones sealed to it, as `fleetlayer fleet` does, and shows their sentences. Which sessions are there is the
control plane's answer for that person; the node opens nothing it isn't a reader of. Its machine is a reader of the
machines whose keys it has anchored at the sign-in service, and with `summaries: {same_owner: true}` only of those with
its own owner, so a dashboard on the admins' machine shows the admins' machines' summaries, and a member's own machines'
summaries stay "Sealed" there. The login key's holder sees "Sealed", since nobody signed in to read for. The node asks
the control plane whether the dashboard may still read for that person, keeps a yes for five minutes, and the control
plane audits it as the dashboard reading for them once a day.

## Encrypting what people say end to end

With `say.seal` added to its grants (`grants: [access.check, transcript.read, say.seal]`) and the policy naming it in
`act_for_people`, the dashboard's node encrypts each message a signed-in person sends, with its pictures and files,
end to end to the session's node and signs it, and the control plane passes it on unread ([People's messages](envelopes.md#peoples-messages)). The
node encrypts only for a person the control plane says the dashboard may act for, at most 30 messages a minute each, and
audits each one. Without the grant, messages go in the clear as before. Once the dashboard's node has encrypted a
message to a machine, it never sends that machine one in the clear again: when a message can't be encrypted, nothing
is sent and the page says why. Needs you's follow-ups and "what to do instead" are encrypted the same way.

## What it reads

Its calls to the control plane, made at most once every three seconds however many people are looking (plus, for
each signed-in person on the Capacity or Readings page, `/v1/readings` as them, at most once every three seconds).
An action (an answer, a message, Esc) doesn't wait for them: it goes on what the page showed, up to a minute old,
while that still shows the session and the same question or prompt, and only otherwise reads them first.
A page never waits for them either, once the dashboard has read something for the person: past three seconds it shows
what was last read and reads again in the background, one read at a time. Only a person's first page after the
dashboard starts waits for a read, and the first page after an action waits up to six seconds for the read that
shows it (a request decided there shows decided at once). When the control plane can't be reached (a restart), pages
keep showing the last good read for 30 seconds before they say the control plane can't be reached. Every page answers with a `Server-Timing` header (sign-in, the read and
whether it was `fresh`, `stale` or `read` for this page, the page's own reads, drawing it, and the total), which a browser's developer tools show; a
page slower than half a second is logged with it.

The calls:

| Call | For |
|---|---|
| `GET /v1/fleet` | Nodes (linked or not, version, `versionProblem` when it's older than the control plane supports, last seen, and for a node linked since the control plane started, `link`: the version and capabilities its link settled on, `{name, version, capabilities}`, so an app shows a feature only where its capability is agreed, such as `send-left` for Send anyway, see [Versions and compatibility](compatibility.md)) and sessions with their summaries, and the handoffs that link them (`handoffFrom`, `handoffTo`). A session whose node is reconnecting is still listed, with `reconnecting: true` and `lastSeen` (when the node last answered, or linked, in milliseconds): the sessions of a node that isn't linked, for `reconnect_minutes:` in `control.yaml` (5 by default) after it was last seen (after that they're listed unmarked under a node that's offline, as before), and those a node that linked within the last minute hasn't listed again yet. Treat such a session as still there, not gone. |
| `POST /v1/search` | `{q, limit?, perSession?}`: every node's transcripts searched as the person named in `Fleetlayer-Person` (or a device's, or a scoped read token's), best first, with the nodes that couldn't answer in `missing` ([Transcript search](protocol.md#transcript-search)). |
| `GET /v1/sessions/timeline` | A page of a session's conversation, read as the person named in `Fleetlayer-Person` (the phone app's timeline, in the [protocol](protocol.md)), for a session's page and its live updates (`after=`). |
| `GET /v1/sessions/image` | A picture an agent showed in its conversation, a piece at a time, read as the person named in `Fleetlayer-Person`, for a session's page. |
| `POST /v1/sessions/say`, `/interrupt`, `/send-now` | A session's message box (words, pictures and files), Stop and Send now, as the person named in `Fleetlayer-Person`. |
| `POST /v1/sessions/restart` | Restart in a session's Details, as the person named in `Fleetlayer-Person` (their `close`). |
| `POST /v1/nodes/restart` | Restart sessions on a node in Machines, as the person named in `Fleetlayer-Person` (each session decided as their `close`). |
| `DELETE /v1/nodes/restart` | Stop beside a node's Restart sessions progress, as the person who started it. |
| `POST /v1/sessions/answer` | A session's prompt card: its blocked prompt answered as the person named in `Fleetlayer-Person`. |
| `GET /v1/sessions/start`, `POST /v1/sessions/start` | New session: the machines, folders, harnesses and models the person may start with, and the start itself, as the person named in `Fleetlayer-Person`. |
| `POST /v1/plugins/call` | Leases: each lease's payload and reason, and Release or Cancel, asked of the leases plugin as the person named in `Fleetlayer-Person` (`call` on `plugin:leases@<node>`). |
| `GET /v1/shares?target=session:<id>@<node>` | A session's shares and whether the person may share it (`may_share`), as the person named in `Fleetlayer-Person`, for a session's Share pane. `GET /v1/shares/people?to=` whom it may go to (people and teams); `POST /v1/shares` and `POST /v1/shares/<id>/end` share it and stop a share, as them. |
| `GET /v1/handoffs` | The newest 200 handoffs (with `Fleetlayer-Person`, only those with an end that person may read); `?since=<cursor>` the feed after it, oldest first, with `nextCursor` (`?since=` from the start). `/v1/handoffs/<id>`: one; its note only with the admin token. Handoffs are kept 30 days (`handoff_days:`). |
| `GET /v1/events` | The newest hundred events and their deliveries. `?after=<id>` is the cursor feed services read events with ([Events](events.md)). |
| `GET /v1/approvals` | Requests waiting for a person; `?held=1` the approvals that hold now, for the Access page. `POST /v1/approvals/<id>/revoke` takes one back, as the person named in `Fleetlayer-Person`. |
| `GET /v1/fleet?forms=true&unless=&wait=` | For [live updates](#live-updates), as each person with a page open: only the sessions with something waiting on them, answered when that changes (at most 25 seconds). |
| `GET /v1/events?channel=access&wait=` | For live updates: wakes the watcher when a request is filed or decided. |
| `GET /v1/windows` | Windowed roles and recent windows. |
| `GET /v1/readings` | Every reading's newest value; `?kind=a,b` for some kinds only. With a delegate token and `Fleetlayer-Person`, only readings from nodes that person may `read`, and nothing for someone who isn't a member. |
| `GET /v1/usage/trend` | Each account's burn rate and forecast and the pool's, with their series ([Usage](usage.md)), for the Usage page, under the same rules as `/v1/readings`. |
| `GET /v1/tools` | The tools each node shares (names, descriptions, `allow:` patterns, folder names; never paths). |
| `GET /v1/token` | What its token is (scope) and which tenant it shows. |
| `GET /v1/me/notifications` | The signed-in person's notification settings, as them, for Access (`PUT` saves them). |
| `GET /v1/links` | Links to services Fleetlayer doesn't run, for Services (`POST /v1/links {name, url, description?}` and `DELETE /v1/links/<name>` for the tenant's admins). |
| `GET /v1/endpoints` | The webhook endpoints (label, channel, whether each delivery's signature is checked), for Architecture, and `unheard`: the subjects whose events reached no subscriber in the last day ([Events nobody hears](events.md#events-nobody-hears)). |
| `GET /v1/access` | The access map, for Architecture's Access layout: each node's reach, decided as `fleetlayer me` decides it (no approval request, no audit entry). The tenant's admins only. |

And for the People, Teams and Rules pages, as the signed-in person (`Fleetlayer-Person`, with the delegate token):
`GET /v1/people`, `POST /v1/people/<action>` (`invite`, `invite_revoke`, `member_role`, `member_remove`, `team_add`,
`team_remove`, `team_member`) and `GET /v1/policy`. They answer only for the tenant's admins, people the policy allows
`admin` on `service:dashboard` (read only), or the admin token. The Guests page reads `GET /v1/guests` and declines with
`POST /v1/guests/<name>/decline {message?}`, for the tenant's admins only.

Each node publishes a **`node.status`** reading every minute while it's linked: its health (the same judgement as its
heartbeat) and each plugin's name, state, version, roles, restarts and problem, never a plugin's output, command line or
settings. It also says where the node runs (`placement`), for Architecture:

- **kind**: `machine`, `vm` or `container`, with the hypervisor or container engine (`kvm`, `lxc`, `docker`) or the
  cloud (`hetzner`, `aws`, `azure`) when the node can tell, from its firmware's vendor and product and the marks a
  container leaves;
- **networks**: each IPv4 network it's on, as `tailnet` (Tailscale's 100.64.0.0/10), `vpn` (WireGuard, ZeroTier and
  other tunnels), `lan` (a private range, with its prefix) or `public` (with its address). Containers' and VMs' bridges
  inside the machine are left out. IPv6 isn't reported: whether a global IPv6 address takes connections from outside
  depends on a router the node can't see;
- **listening**: each TCP port it listens on beyond its own loopback, on every address (`all`) or on one network's
  (`lan`, `tailnet`), at most 64. Only ports, never the program behind them.

A node can't see what it runs on, so a VM or container names its host in node.yaml, and the same section corrects a
wrong guess or leaves the ports out:

```yaml
placement:
  host: rack-1        # the machine it runs on, as the fleet names it
  kind: vm            # machine, vm or container
  provider: hetzner   # the cloud or hosting company
  ports: false        # don't report listening ports (default true)
```

## Monitoring

- `/healthz` answers 200 while the fleet can be read with the dashboard's token, and 503 with the reason when it
  can't (the control plane is down, or the token was removed). A `view` token reads only as a person, so for one it
  answers 200 while the control plane answers and takes the token.
- The heartbeat pushes the same result every minute, so a monitor alerts when the dashboard stops (no push) and when it
  runs but shows nothing (a failed push).
- The node shows the same problem in `fleetlayer status` and its own health, through the plugin's status report.
- The live stream's watchers wait on the same control plane, so a control plane they can't read is the `/healthz`
  failure above; in the browser, the sidebar says **Reconnecting**.

## Moving it

Its settings are its section of `node.yaml` and its two secret files (the control plane token and the sign-in client
secret); its only state is who's signed in, in `state_dir`. `fleetlayer move dashboard <machine>` copies all three,
or do it by hand: stop it, copy the section, the files and `state_dir`, start it on the new node, and repoint the
gateway if its address changed. Without `state_dir`, each open page signs its person in again on its own (a bounce
through the sign-in service), and people signed in with the login key or a browser key sign in again.
