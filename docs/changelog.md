# Changelog

What changed in each release of Fleetlayer, newest first. The full release notes are on
[GitHub](https://github.com/fleetlayer/fleetlayer/releases). The rest of these docs describe how things work in the
latest release.

## Upgrading from an older release

Most releases need only the installer or a node's own update. These need more, once:

- **From v0.4.30 or earlier, on a plane whose database is over 256 MiB:** stop the control plane once and run
  `fleetlayer-control vacuum`, so its database file shrinks after pruning from then on (`/healthz` says
  `autoVacuum: "none"` and warns until then). A smaller database is converted at the next start by itself.
- **From v0.4.29 or earlier, on a plane with key log witnesses:** the key log starts again under a new origin
  (`fleetlayer-keys-v2/…`), its old leaves logged again at start. Register the new origin and key
  (`GET /.well-known/fleetlayer-key-log`) with each witness, and have an admin sign the key's binding again
  (`fleetlayer plane root key-log`). Nodes read the new log from the start by themselves.
- **From v0.4.29 or earlier, for scripts that set `FLEETLAYER_DEVICE_PASSPHRASE`:** add `FLEETLAYER_TEST_INSECURE_PASSPHRASE=1`
  beside it, in tests only; without it the variable is ignored. `fleetlayer plane chain start`, `add-device` and `approve`,
  and `fleetlayer plane root sign-policy`, ask at the terminal whatever is set.
- **From v0.4.29 or earlier, on a plane whose policy has rules for single sessions with names sealed:** those rules now come only
  from a signed policy. Until an admin signs it with `fleetlayer plane root sign-policy`, they grant nothing and refuse
  whatever they might, and `/healthz` reports the tenant as degraded. Nodes start a new `policy.json` and forget their
  `session-rules.json`. A plane whose policy has no such rules needn't do anything.
- **From v0.4.29 or earlier, with the questions plugin:** add `session.start` to its `grants:` in node.yaml so an answer to a
  question whose session ended can resume that session, and, if the policy doesn't allow by default, a rule letting
  `plugin:questions@<node>` start and message that node's own sessions. Without them, such an answer is kept and
  the person is told the session couldn't be resumed.
- **From v0.4.29 or earlier, on a plane with several people:** a member's agents stop hearing channels nobody owns (`ci`,
  Matrix rooms) at their next event. Give each channel an owner with `owners:` (a team for shared
  repositories) or a rule, before upgrading if members' agents rely on one.
- **From v0.4.25, with the Slack plugin telling people of mentions:** rename `mentions: true` to `tell_people: true`
  in its config. A config that still says `mentions` is refused at start, and the plugin says why.
- **From v0.4.27 or earlier, with the Claude hub (claude-auth-manager):** the plugin is now `ai-auth` and its hub the
  AI auth hub, since it signs in more than Claude. Nothing keeps the old names, so on every machine, once:
  - in node.yaml, rename the plugin entry to `name: ai-auth`, `command: fleetlayer-ai-auth`;
  - in the access policy, rename `sync:claude-auth-manager/…` to `sync:ai-auth/…` (the bundles are now
    `ai-auth/tokens` and `ai-auth/codex`);
  - on each node, rename `~/.local/state/fleetlayer/claude-auth-manager` to `~/.local/state/fleetlayer/ai-auth` (it
    keeps the pinned hub key and the last bundle version);
  - on the hub, rename `~/.local/state/fleetlayer/claude-hub` to `ai-auth-hub` and `claude-hub-login` to
    `ai-auth-hub-login`, unless node.yaml sets `hub.dir` and `hub.login_file`; its gateway name is now
    `ai-auth-hub` (`http://ai-auth-hub.localhost`) unless `hub.service` sets one;
  - `fleetlayer move hub` still works; `claude-hub` and `claude-accounts-hub` no longer name it (`ai-auth-hub` does).
  The coordinator API's `/hello` now says `fleetlayer-ai-auth`: the Claude account rotator knows it from 0.10.2.
- **Dropping a machine from the AI auth hub's targets** now also takes the hub's Codex sign-in off it. A machine you
  dropped before this version, with Codex signed in by the hub, isn't sent that: run `codex logout` on it by hand.
- **From v0.4.24 or earlier, with the pi or Codex plugin:** add `grants: [reading.publish]` to their entries in
  node.yaml, so their accounts' usage reaches the usage views. Without it nothing breaks; the node drops the readings
  and the plugin's status says why.
- **From v0.3.12 or earlier:** each release used to live in a folder of its own, and nothing moves such an install any
  more. Install afresh with the installer, which puts every binary at one fixed path (`~/.local/lib/fleetlayer/`).
- **Every node, the control plane and the sign-in service upgrade together to the release after v0.4.27**, which
  removes the code that kept older versions working (below). A node still on an older version gets no secrets until
  it's upgraded.
- **Usage holds, the release after v0.4.29:** only a delivery the control plane marks as its own usage notice now
  passes a node's hold. Upgrade the control plane first, as usual. Until a node is upgraded too, it still lets anything
  whose subkind starts with `usage.` past its holds, usage channel events included, though the new control plane
  refuses messages sent with one. A node upgraded before its control plane holds the control plane's notices too, so a
  paused session hears it was paused only when it carries on.
- **From v0.3.8 or earlier:** sync approvals held for 30 days whether used or not, and a refused version waited for
  the folder to change. Upgrade the source, the targets and the control plane together. Targets older than v0.3.9 write
  synced files without their executable bit, so scripts in a synced skill won't run there until the target is upgraded.
- **A node older than v0.3.8** doesn't relink `fleetlayer-control`, `fleetlayer-gateway` and `fleetlayer-pages` when it
  updates itself. Rerun the installer once on a machine that runs those.
- **A node installed before 26 November 2026** wrote its versioned path into its service file, so it kept running the
  old binary after updating. Rerun the installer, then `fleetlayer-node install`.

## Unreleased

## v0.4.33 (15 December 2026)

Contract changes since v0.4.32 (docs/compatibility.md). All are additive, with no version changes. The link gains
the `rename` and `say-messages-key` capabilities. The plugin contract's session metadata gains
`missingPlugin` and `capabilities.rename`, and a session manager's metadata gains `rename`. The app API gains `rename`, and
the push relay gains `badge`.

- **An interrupted Antigravity CLI session takes messages again.** An interrupt ends agy's turn without its Stop
  hook, so the plugin kept waiting for that hook and held every message sent afterwards. The node now tells the plugin
  when the terminal showed the session going idle. A session idle since after its last model call gets the message
  typed in, and the messages held for it go in when that new turn ends (sc-12993).
- **Long messages to the Antigravity CLI are sent.** agy shows a pasted message as one marker that counts its
  characters (`[Pasted text #1 1542 chars]`), where Claude Code counts its lines. The node didn't recognise that
  marker, so it left a long message in agy's input box without pressing Enter. It now checks the marker's count
  against what it pasted, then presses Enter (sc-13053).
- **The browser bridge gets a stuck tab back.** Sometimes another extension's frame stays in a tab after the bridge
  attaches it again (a password manager filling a sign-in). The bridge then lets go of the tab and attaches it again a
  second later. Fleetlayer for Chrome refused that let-go, so every retry found the same stuck tab, and after a minute
  the agent lost it. The extension now detaches the tab and keeps it for the agent, and the next attach is a real
  one. A let-go the extension refuses is written to the bridge's log.
- **A Codex account out of usage no longer fails the AI auth hub's heartbeat.** "You've hit your usage limit … try again at …" means the sign-in still works and the limit ends by itself, so the hub's check leaves it out. A real sign-in failure still counts.
- **Session IDs on the dashboard no longer flash in a fallback font.** The dashboard now fetches its code font
  (JetBrains Mono) with the page. Before, the browser fetched it only once mono text first appeared, so the first
  session ID shown after filtering briefly used another face.
- **A session waiting on your answer says "Needs you".** A session that finished its turn and waits on a question it
  asked you (`fleetlayer ask`) used to read "Idle" on the dashboard, with the question open under it. It now reads
  "Needs you", with the question beside its status. It's grouped and counted with the other sessions that need you. A
  session still working on something else stays "Working".
- **The dashboard shows when the account rotation moved a session.** The session's conversation has a line where the
  move happened: "Moved to another account by the account rotation", with the time. The phone apps show the same line.
- **The fleet listing says when the account rotation last moved a session.** Each session in `GET /v1/fleet` that the
  rotation moved carries `moved: {at, by}`. The apps use it to show the move.
- **Answers to outside agents.** A message from an outside agent shows its ID, and the session it reached answers
  with `fleetlayer msg send --to kiwi@muse --reply-to <id>`, within a day and up to 5 times a message, with no rule
  needed. Answers wait in the agent's inbox, which it reads through the door's new `inbox` tool and its person with
  `fleetlayer admin outside-agent inbox`. An outside agent can give a message its own ID, so a retry is never delivered
  twice. What outside agents send and their inboxes are kept 14 days and deleted with `secure_delete`. See
  [Outside agents](outside-agents.md#answering-it).
- **Outside agents' messages wait for a stopped session.** A message an outside agent may send, to a session that
  isn't running, waits on the plane for up to a day and is delivered when the session runs. The policy decides it
  again then. At most 20 wait for one agent and 5 for one session. One that expires or is refused leaves a note in
  the agent's inbox. Sessions on a fleet with sealed names can answer outside agents too. An outside agent's `untrusted:` and `limits:` now come only from its own tenant's policy. See
  [Outside agents](outside-agents.md#when-the-session-isnt-running).
- **Outside agents from the API.** A person can add their own outside agents from their device or the dashboard, see
  the key once, give one a new key, remove it, and read or empty its inbox, at `/v1/outside-agents`. The tenant's
  admins can manage everyone's. Each agent shows who the policy lets it message. See
  [Outside agents](outside-agents.md#from-the-api).
- **Outside agents in the dashboard and the phone app.** People → Outside agents lists your outside agents (an
  admin's: everyone's) and who each may message. You can add one and copy its key, which shows once. A new key needs a
  recent passkey. You can remove an agent, and read or clear the answers waiting for it. The phone app has the same
  under Settings → Outside agents. See [Outside agents](outside-agents.md#from-the-dashboard).
- **The overflow account is an ordinary account until its own limit.** It was held back from every session until all the others were spent, so the rotator showed it "held back: overflow" and wouldn't let you switch to it. Now sessions use it, stay on it and switch to it like any other account while its subscription has room. Only spending extra usage past its limit is still for the sessions you choose.
- **A session on the overflow account that it isn't open to is paused (sc-13039).** Claude Code spends extra usage without showing its usage-limit menu, so a session already on the overflow account kept spending once every account was spent, whether it was chosen or not and whatever the daily cap said. Now the control plane pauses it, as it pauses a tiered session, until another account has room, the account opens to it, or the account resets (`usage.overflow_parked`).
- **A pages push checks for disk room first.** Before it asks for any file, the node that hosts the space checks that
  the files it's about to receive would leave 1 GB free on its disk, as an upload to a shared folder does. If not, it
  refuses and says how much room is free and how much the push needs. A run of big pushes can no longer fill
  the node's disk.
- **The phone app shows when the account rotation moved a session.** The session's conversation has a line where the
  move happened: "Moved to another account by the account rotation", with the time.
- **Moves by the account rotation now show on the `session.status` channel.** When a session reaches its account's
  usage limit, its node closes it and resumes it on an account with room. A `session.moved` event now records that
  move. The event credits the account rotation, never a session.
- **The Mac approval app's Touch ID mark is smaller.** It's now half the size it was, closer to the Refuse button
  beside it.
- **What changed.** `fleetlayer watch ci --subject owner/repo#924` now fires on that pull request's events. GitHub's events name only the branch (`owner/repo@<branch>`). Subscriptions already heard a pull request by its number, but watches didn't, so a watch on a merged PR ran to its deadline without firing.
- **Google's Antigravity CLI (`agy`) is a harness** (sc-12847). agy replaces Gemini CLI. Its plugin,
  `fleetlayer-harness agy`, lists each conversation with its folder and turns, keeps its transcript in Fleetlayer's
  shape and publishes its quotas as `agy.usage` readings. A start or resume passes `--model` and `--effort`, and
  resumes with `--conversation`. A message that comes while agy works is handed over by agy's Stop hook when the turn
  ends, so nothing is typed into its terminal. A message to an idle agy is typed in where the node allows typing for
  agy. Elsewhere it waits for that session's next turn, and the sender hears that it's held. For agy sessions that must take messages at any time, run `agy acp` through the ACP
  plugin (`agy-acp`).
- **Fleetlayer for Chrome is in the Chrome Web Store.** Add it from
  [its listing](https://chromewebstore.google.com/detail/lamdjhdobhfnkjjnodkjlibipgeeafig), and Chrome keeps it up to
  date. The browser tool connects to the store's copy unless you set `FLEETLAYER_CHROME_EXTENSION`. Loading a release
  from a folder still works, and gets you the newest build first: for that copy, set `FLEETLAYER_CHROME_EXTENSION` to
  `mmlmfjhmonkocbjadbfplnigmagldckm` in the browser tool's `env:`. [Install it](chrome.md#install-it)
- **A tab an agent leaves open for you is yours again in Chrome too.** When an agent closes a tab it showed you, or
  one you were using, the tab stays open as before. Now Fleetlayer for Chrome also lets go of the tab: it leaves the
  agent's group, and the agent can't use it again after the node restarts unless you hand it over.
  Needs the next release of Fleetlayer for Chrome; with an older one, the node alone refuses the agent's commands for
  that tab, as before (sc-12203).
- **Releases send Fleetlayer for Chrome to the Chrome Web Store.** A release uploads its store zip and submits it for
  review, signed in through workload identity federation, so no key or token is kept. It's off until the repository's
  `CWS_*` variables are set. [Set it up](chrome.md#publishing-to-the-chrome-web-store)
- **CI lookups no longer slow the control plane down.** A commit's stored CircleCI job results and GitHub commit
  statuses are now read from a new index, so a lookup reads only the last day's events of that kind. Before, each one
  read every event on the `ci` channel and ran on every CircleCI status. The workflow runs heard on a branch and the
  check for a repository's missing deliveries use the same index.
- A CircleCI status for a commit nobody waits on no longer waits for the commits lock. A burst of statuses for one
  commit runs one check for its approval job, not one per status.
- An endpoint handles at most 64 deliveries at once. The next one gets a 503 that says why, so it isn't held in memory
  ([events](events.md)). The log names the refused delivery's ID and event type. An endpoint with a signing secret
  still takes every CI run's own event, pull request and merge group.
- **`fleetlayer session close` no longer refuses a session whose last message says nothing is waiting.** "Nothing is
  waiting on you" and "no need to take a look" used to count as asking the person, because the check matched the
  phrase alone.
- **A send just after a node restarts or relinks waits for the control plane's welcome.** Before the welcome, a send
  that needed to know whether session names are sealed was refused at once. It now waits up to 10 seconds for the
  link to come back, and is refused only if the control plane still can't be asked.
- **A Codex tab no longer shows up twice for a moment.** The Codex plugin drops a hand-started TUI only after three
  scans in a row miss it. Before, one slow or partial `lsof` dropped it, and its tab appeared for a few seconds as a
  second session that took the tab's messages. The node now logs a warning when a new session entry has a tab that
  another running session holds. The warning names the plugin and the addresses of both entries.
- **A session waiting at Claude Code's first-run setup shows as needing you** (sc-12890). Claude Code registers no
  session while it shows its theme picker, sign-in or folder trust question, so under tmux the session read as idle,
  and the phone showed it with no state. It's now listed as blocked, so it shows under what needs you. A start refused
  at one of those screens also says which kind in `data.screen` (`first-run`, `login` or `trust`), under tmux and herdr
  alike, so an app can put it in its own words.
- **An agent sent to the fleet's sign-in hears why at once.** When a site's sign-in in the shared browser expires, the
  site redirects the agent's tab to the fleet's sign-in service, which the browser guard refuses. The agent used to
  wait out Playwright's 30-second timeout and saw only "Execution context was destroyed". It can now read the guard's
  own page in that tab, which says what happened and what to do. The fleet's pages themselves stay refused. That page
  also no longer asks for fonts it isn't allowed to load.
- **A usage-limit menu drawn for another account no longer marks the session's account full** (sc-11562). Sessions
  stayed on Claude Code's usage-limit menu while one account had almost all its week left. Each session was
  registered on that account, but its menu was another account's. Every 30-minute retry still counted the registered
  account full, so every node saw it as spent. The node now reads when the menu says its limit resets and sends that
  with the question. A menu whose reset time matches none of the account's windows doesn't count the account full,
  and the session moves to the account with the most room. A menu whose reset time has passed is stale. A menu that was
  already up when the node started no longer counts as one shown at the restart.
- **A session moved off a full Claude account is no longer left closed when its resume fails** (sc-12836). A node
  closed a session to move it just after the node restarted. herdr gave up on the resume after 30 seconds, while
  Claude Code was still drawing its first screen. Nothing retried it and nothing told anyone. Now a herdr start waits
  longer while the agent still runs in its tab or the tab shows only an empty frame. It gives up after about two
  minutes in all. A start whose agent exited still fails at once. A move whose resume fails tries once more. If that
  fails too, the node publishes `accounts.resume_failed` on the `accounts` channel as trouble. The event gives the
  command that resumes the session.
- **A usage-limit menu that was up before the node restarted waits for its session's account** (sc-12836). After a
  restart the account plugin doesn't know which account a session is on until the session registers again. Until
  then a stale menu looked fresh, so the session was closed and moved for nothing. The node now waits up to three
  minutes for the account before it moves the session.
- **The phone app asks about notifications after your first session, not before.** On a computer you've just set up,
  the question used to come between pairing and starting your first session, when there was nothing to notify you
  about yet. It now waits until the fleet has a session, so nothing stands between pairing and your first session. A fleet
  that already has sessions is asked right after pairing, as before.
- **The door for outside agents.** Set `door_listen` in `control.yaml` and route `/door/` on your tunnel to it: an
  outside agent then connects as an MCP server, signing in with its key on every request. It can list the agents a rule
  lets it write to (`agents`) and send them messages (`msg_send`), which answer with a message ID. A refusal never
  says whether its target exists. An outside agent sends at most 60 messages an hour and 120 requests a minute, and
  bad keys are limited per client address without ever locking out the right key. A policy's `limits:` rules now bind
  outside agents too. See [Outside agents](outside-agents.md#open-the-door).
- **Outside agents.** An agent that runs on none of your machines, such as an assistant in another company's app, can
  now be added for one of your people with `fleetlayer admin outside-agent add kiwi@muse --owner person:masha`. It gets
  a key of its own, shown once and kept only as a hash, which the API, node links and hooks refuse. Its label shares
  one namespace with your machines' names, and the database refuses a clash either way. The policy takes it in only
  where a rule names it (`kiwi@muse`, `*@muse` or `outside-agent`), never through `*@*`, owner rules or the default.
  Deny rules still bind it, and its messages always arrive as outside data under the title from its record. See
  [Outside agents](outside-agents.md). The door it connects through comes next.
- **A daily cap on the overflow account** (sc-12809): the most it may spend in any 24 hours. It always applies.
  Admins set it on the Usage page or with `fleetlayer usage cap`, and `usage.overflow.daily_cap` gives a starting
  value. Once it's reached, the account closes to every session and Needs you asks whether to allow another
  cap's worth. It opens again by itself once the last 24 hours fall under the cap. An agent can lower the cap; raising it or
  turning it off asks you. An account in use whose spending hasn't been read for 30 minutes closes too. The overflow
  account starting to spend, and every change to the cap, now reach your phone.
- **You choose which sessions may use the overflow account.** None may by default. `fleetlayer session overflow
  <session> on` lets one carry on on it once every other Claude account is spent, and `off` stops it.
  `usage.overflow.sessions: all` in the control plane's settings lets every session. Turning it on is `spend` on the
  session, a new verb that's asked of you each time unless an `ask:` rule of yours covers that agent and session (then
  it sets the hold) or you opened a role window. Sessions in `untrusted:` never get it. Each machine hears its own choice from the control plane (`claude.overflow_sessions`, which
  no node may publish). Its coordinator opens the released overflow account only to those sessions, and the account
  rotator (0.11.0) treats it as having room whatever its own week reads. Before, a released overflow account still
  read as spent, so no session ever moved to it. `usage.pause.overflow_spends` is gone: a chosen session keeps running
  on the overflow account whatever its tier.
- **`fleetlayer pages push` takes pages up to 512 MB.** The limit was 50 MB, so a page with a 190 MB film was refused.
  Now a 250 MB video fits with its notes and files. The bytes stream through every machine on the way, so a big push
  adds no memory to the control plane. A page over the limit is refused before the command reads its files.
- **The pages checker flags `rel="opener"`.** A link in a mock-up that asks for `window.opener` lets the site it opens
  replace the mock-up in its frame. The page's problems box now names it.
- **A search of another node's transcripts says what its count means.** There, `searched` counts only the transcripts
  behind the hits you may read, so a search with no hits read "0 transcripts searched", as if nothing had been
  searched. The CLI now says "0 transcripts you may read had hits", and the answer carries `readableOnly`.
- **A resumed session no longer reads as resumed by the session that started it.** When a session is resumed (by the
  account rotation moving it to another account, say), the session that first started it becomes its parent again if
  it's still running. The fleet list and the dashboard then said "resumed by" that session, though it had done
  nothing. They now say "started by" it, and a resume is never credited to a session.
- **New Session says plainly what a new session waits for at the computer.** When a session you start from the phone
  stops at Claude Code's first-time setup, its sign-in or its question about trusting the folder, the app says which
  and on which computer. It also shows the command to run there (`fleetlayer attach <name>`), with a button that copies
  it. The computer's longer message, written for agents, still shows when the computer doesn't say which screen it is.
- **A session left on Claude Code's usage-limit menu carries on once its account resets** (sc-11562). The node retried
  such sessions every 30 minutes. Each retry counted the session's account full again, even after its week had reset
  and the hub read it at 0%, so no session ever moved or resumed. Now a menu from before the reset doesn't count the
  account full. The node takes the menu down with "Stop and wait" and tells the session to carry on where it is. A limit
  met since the reset still counts the account full, and sessions still never move to the overflow account while
  it's held back.
- **T3 Code's threads join the fleet.** The new `fleetlayer-t3code` plugin lists the threads T3 Code runs with their status. Any session can message them by name, and you can start Claude Code threads, interrupt them and settle them from anywhere. `fleetlayer up` adds it when T3 Code has run on the computer. A Claude Code thread is one session with the Claude Code plugin's record of it, not two. See [fleetlayer-t3code](plugins/t3code.md).
- **A typed message never sends what someone is writing.** A message that has to be typed into a session's terminal
  goes in only when the input box reads empty. When the person has text there, or a menu covers the box, the message
  is held and goes in once the box is empty. After typing, Fleetlayer reads the box back and presses Enter only when
  it holds exactly the message. Before, a typed message's Enter also sent whatever the person had half written.
- **Messages are typed only into input boxes Fleetlayer can read:** Claude Code's and the Antigravity CLI's. Gemini
  CLI, Cursor's CLI, oh-my-pi, OpenCode's first message and Codex without its daemon get no typed messages until
  Fleetlayer can read their boxes, and the sender is told so.
- **Typing per harness.** A harness's entry in `harnesses:` can turn typing into its sessions' terminals on or off (`typing: true`), whatever the node's `typing_fallback` says. A machine that keeps typing off can still reach a harness that has no messaging channel yet.
- **The usage outlook names the history it goes by.** With less than 3 days of readings, its `basis` says how much
  there is ("the last 5 hours' pace", "the last 2 days' pace") instead of claiming 3 days.
- **Codex sessions survive a restart of the node.** The Codex plugin started Codex's daemon inside the node's systemd
  service, so every restart or update of the node ended it. Each Codex terminal attached to it then stopped on
  "Automatic reconnect failed", and its session dropped out of Fleetlayer until someone started or resumed one. The
  daemon now starts in a systemd user scope of its own, as tmux's server does.
- **A new Codex session never takes over another tab.** After a restart of the node, a Codex session started in the
  same folder as one whose thread wasn't listed could be joined to that other session's terminal. It then acted, and
  sent messages, under the other tab's name. A Codex thread named after its tab now joins only a terminal of that tab,
  and a start counts its session as joined only when it runs in the start's own terminal.
- **A Codex session's row names its model** (`GPT-6.3-Astra`), as a Claude Code session's does.
- **A Codex session stays one session.** The node joins a Codex thread to its terminal by folder when nothing else
  says which terminal it runs in, as after a restart of the node. That join lasted only until the Codex plugin listed
  again. herdr's next list then split the terminal off as a second session of the same name, and messages to it were
  refused as ambiguous. The join now holds while the thread is listed.
- **`fleetlayer session resume <id>` finds a closed session's machine.** A session closed moments before, with no
  summary yet, needed `--on`, because no machine lists a closed session. The resume now asks the control plane's index
  of every session, ended ones too, as `fleetlayer find` does.
- **A reused terminal never takes over an old session** (security). herdr numbers its panes again, so a new tab at
  the address of a session's closed pane could pick up that session's name and messages. Now a session leaves its
  pane when herdr stops listing it, and a pane joins a session only while it shows the same agent and tab name.
- **A Codex session's input box is read, as a Claude Code session's is.** Its `input` was always "unknown", so apps
  couldn't tell when someone had typed into a Codex terminal and not sent it, and closing the session threw that text
  away. The node now reads Codex's box (`empty` or `draft`) about every 15 seconds, and a close refuses over a draft,
  as it does for Claude Code.
- **A Codex thread started for a tab keeps to that tab.** The Codex plugin records which tab each thread it made or
  resumed is for, in its state folder. After a node restart the node joins such a thread only to that tab's pane, even
  when the tab has closed since. Before, a thread whose tab had closed could join the one other Codex tab in its folder.
- **A Codex session you resume in a tab of your own is that tab's session again.** Codex names a thread itself from
  its first message, and the node took that name for a tab name, so it never joined the thread to the one Codex tab
  in its folder. The session showed twice: once without a tab, which messages couldn't reach, and once as the thread
  ID, which named its own messages. A thread's name now counts as a tab only when it is one (a tab on the machine, or a
  start opening it).
- **`fleetlayer transcript --types user,assistant` reads a Codex session's conversation.** Codex writes its turns as
  `response_item` lines, so the filter found nothing in a Codex session's transcript. A Codex message now counts as
  its role's kind, a tool call as `assistant` and a tool's output as `tool_result`, as for Claude Code.
- **Every finished action says what it did, and a refusal reads as one.** In the dashboard, an action the control
  plane refused (revoke, close a window, approve with a passkey, links, notifications, people, guests) came back as a
  green notice with a check mark. It now comes back as a red one. A change on People says what it changed, in place
  of "Done.". An expired form's page says nothing was changed and leads back to the dashboard. A session's prompt,
  once answered, says what you chose, in place of keeping its form with the buttons switched off.
- **The sign-in service's pages end on a done pane or a line saying what changed.** A secret the machine confirmed
  ends on "Secret put", with Put another. Adding, renaming or removing a passkey, unlinking an account and removing a
  device each say what they did. Unlinking no longer opens the browser's own confirm dialog: the passkey is the
  confirmation.
- **The AI accounts page asks in its own dialog and says what changed.** Choosing the overflow account opens the
  page's dialog, never the browser's. Adding a Codex sign-in, deleting an account and changing the overflow account
  each say what they did. A failed delete keeps the dialog open with the reason.
- **Pages say when a version is restored or an edit is saved.** Making a new share link and discarding an edit ask on
  the button itself (press again to go ahead), in place of the browser's confirm dialog.
- **Under tmux, starting a session on a computer where Claude Code has never run now stops within a second or two and
  says why** (sc-12519). Claude Code shows its theme picker and sign-in before it takes input, and it registers no
  session until someone gets past them. The tmux plugin waited a full minute for that, and then the node waited for the
  session to be listed, so Start took 76 seconds and then wrongly said the session had started. The refusal now names
  the screen and what to do, and the tmux window stays open so someone at the computer can finish setup there. Under
  herdr it already worked this way.
- **Fleetlayer's MCP server comes with its manual.** An agent whose harness Fleetlayer doesn't install skills into
  learns how to use the tools from the server itself. The skills a release ships are served as MCP resources
  (`fleetlayer://skill/fleetlayer/SKILL.md` first) and as prompts named after each skill. The server's instructions
  name the manual, and a call with a wrong tool name or argument points back to the part about the tools.
- **New Session says why a machine can't start a session.** A machine with no agent installed used to leave New
  Session with an empty list and no hint. `GET /v1/sessions/start` now lists such machines under `unavailable`, each
  with what to do: install Claude Code or Codex there, then `fleetlayer up --add claude-code`. The dashboard shows
  it, and so does the phone app (sc-12513). `fleetlayer up` on a machine without an agent ends with the same line.
- **Links in an HTML page open new tabs.** A link with `target="_blank"` in a signed-in page's HTML mock-up now opens its own tab, as on a shared page. Chrome used to block it without a word.
- **A first session from the phone needs nothing typed.** New Session's Name and Folder fields show what the computer
  will use when they're left empty: the harness's next name, such as claude-3, and a new folder under ~/fleetlayer
  named after the session. On a fresh computer, starting a session is now + and then Start.
- **Starting a session from the phone waits as long as the computer does.** Start shows a spinner until the computer
  answers, and the app now waits longer than the control plane before giving up. Before, it gave up a second before a
  slow start answered, and showed a failure for a session that had started. If the answer is lost, the app looks for
  the new session in your list before saying it failed. When Claude Code is waiting for its first-run setup at the
  computer, New Session says so as a warning, because the session did open. Start then becomes Done.
- **Rename a session from the phone or the dashboard.** A herdr session's menu has Rename, which renames its tab, so
  the session goes by the new name everywhere. It's checked as your `close` on the session and your `start` on the new
  name, because rules are decided by a session's name. Another running session's name is refused. tmux, Rex and Orca
  sessions don't offer it yet.
- **Share links and text to a session from any app.** On the iPhone, Fleetlayer now shows in the share sheet for a web
  link, a page, text and video, as well as pictures and files. A link arrives in the message box under the page's
  title. Android does the same with the title Chrome and other apps send, and keeps text shared together with files.
- **Too many new certificates show in `/healthz`.** The relay and a control plane with its own TLS now report
  themselves degraded when more than two certificates were issued for their names in the last 30 days. Renewals
  explain at most two. The relay's own name got three new certificates in one day on 10 Dec, one at each restart,
  and nothing said so. The count is kept beside the certificate, so restarts don't reset it.
- **A slow transcript search no longer holds up the others** (sc-12752). A node ran one search at a time. After a
  restart, while its index caught up, every search scanned for up to 25 seconds, so searches queued and timed out
  together. A Mac's node stopped answering them for five minutes that way. A node now runs four at once, and a fifth
  waits at most five seconds before it's refused as busy. A scan answers with what it found within 15 seconds. The
  index answers through its own read-only connection, so a long indexing round no longer blocks a search. Each search
  is logged with how long it took and how it was answered, never with its text.
  [Transcript search](protocol.md#transcript-search)
- **Unlinking an account asks first, in its row.** On Linked accounts, Unlink went straight to the passkey prompt.
  It now asks in the account's row, as Remove does for a passkey, and the passkey prompt comes after "Unlink account".
  [Sign-in](plugins/signin.md#linked-accounts)
- **A new machine's AI auth hub shows Codex usage, without a warning every minute.** The node.yaml that
  `fleetlayer up` writes didn't grant the hub `reading.subscribe`. The hub needs it to hear each machine's Codex
  readings, so it logged a warning every minute that a newcomer couldn't act on. `up` now grants it. A hub whose
  node.yaml still leaves it out says once what to add, then stops asking.
- **Needs you's note and follow-up boxes say when your words won't be sealed** (sc-12455). They show the same short
  line as the message box. A follow-up whose session the phone can't name asks before it sends anything.
- **An agent can leave a page that keeps its main thread busy.** Fleetlayer for Chrome checked each tab's frames
  before every agent command, and waited for a busy page to answer. Now it waits one second at most, so the agent's
  navigation reaches Chrome.
- **Navigations that never start are explained and monitored.** Chrome holds up every page of a site while one page
  of it keeps its process busy. The agent's timeout now says what to do: close the stuck tab, then ask the person.
  Three such timeouts in a row turn the node's health red.
- **A ChatGPT sign-in's renewal is no longer skipped because Codex was starting for another sign-in.** On macOS, a process that's starting briefly holds a copy of every open file. So the AI auth hub could find a sign-in's lock taken while it was free, and skip that sign-in's renewal or usage read. The hub now waits up to a second for the lock.
- **Fleetlayer for Chrome's "Change dashboard" link is now "Change Fleetlayer URL".**
- **A CircleCI job that fails in a workflow still going reaches the commit's subscribers at once** (sc-12555). Such a
  workflow can then wait at an approval job and never report, and the subscription used to end saying "nothing failed,
  most likely on hold". Now the deadline's message and the commit's summary name the failed jobs.
- **A Codex session is recognised as itself** (sc-12618). Codex runs commands and MCP servers from its daemon, so
  they had no trace of their tab: `fleetlayer me` answered `-`, messages came from "a shell" and the shared browser
  named the tab group "session". The CLI now names its session by `CODEX_THREAD_ID`. The node's MCP tools name a call
  by the thread Codex puts in it (`_meta.threadId`), but only for a Codex session its codex plugin follows. A bridge
  to a shared tool opens its link again as the thread a call names.
- **The AI auth hub shares your ChatGPT plan with Codex on every machine.** Choose "ChatGPT sign-in" under Add Codex
  account, then enter the code it shows at OpenAI. The hub keeps the sign-in and is the only thing that renews it. Each
  machine with `codex: true` gets an access token with no refresh token, so no machine can sign the others out. The
  hub renews the token a week before it ends, and the machines get the new one by themselves.
- **Codex's directives read as plain text in transcripts.** A visualization Codex made showed as raw characters with boxes on the phone. It now reads "Visualization: `lalande-cutoff.html`". Git receipts read as short lines ("Pushed `fix-ci`", "Opened a pull request"). Review comments, follow-ups and file citations read the way Codex's own terminal shows them. This holds in both apps and on the dashboard.
- **A Codex started by hand is listed too.** A Codex TUI started without the daemon (`codex resume <id>` in a terminal) runs its agent in-process, so Fleetlayer saw only its terminal tab. The Codex plugin now lists it from the rollout file it holds open: its folder, its model and whether a turn is running. Its tab gets the transcript, summary and done notice. Messages to it are typed into the tab.
- **Codex's MCP prompts are answered from anywhere.** When Codex asks before an MCP tool runs, Needs You and the phone
  show the tool and its arguments, with Allow, Allow for this session, Always allow and Deny. An MCP server's form or
  link is answered there too. A prompt that can still only be answered in Codex says so and offers no box to write in.
- **Codex's bypass flag now works for sessions Fleetlayer starts.** `--dangerously-bypass-approvals-and-sandbox` in
  node.yaml's Codex `args` reaches the thread through Codex's daemon. Before, the thread got the daemon's default and
  still asked, MCP tool approvals included. `-a` and `-s` reach it the same way.
- **Resuming and closing Codex sessions** (sc-12601).
  - A resumed Codex session no longer sits on Codex's status panel. Resuming a long thread, the codex plugin can take
    longer than the node's 15 seconds to list it, and the start then skipped the panel check. The check, and the one
    for start-up screens, now read the screen through the session's pane until its ID is listed.
  - A session listed late shows as one row once its plugin lists it. Its pane used to stay a second row with no
    history.
  - A closed Codex session no longer stays listed. The codex plugin's own subscription kept the thread loaded in
    Codex's daemon after its TUI quit. Closing it now lets go of the thread, so the daemon unloads it, and a session
    listed only by its harness plugin can be closed.
  - A resume goes through the harness's plugin even on a node that turns Fleetlayer's MCP tools off, so a resumed
    Codex thread still joins the plugin.
- **A new Codex session no longer sits on Codex's status panel** (sc-12563). Codex 0.177.1 opens the panel when it
  starts, so a new session looked stuck until someone pressed Esc. The start now closes it with Esc, once, before any
  prompt goes in.
- **A Codex thread's call to a shared tool never goes out as another thread (sc-12631).** When two threads share one
  MCP server, a call from one while the other's call was still running reached the tool under the first thread's
  name, in its browser tab group. Now it waits for that call to finish, then goes as its own thread.
- **A Codex session Fleetlayer starts no longer locks its terminal.** Its TUI opened as `codex resume <id>` and, when
  the daemon was slow to answer (another session starting at the same moment) or the TUI was another version, ran on
  its own instead. The tab then said "This conversation is open in another app" and took no input, though messages
  still reached the session. The tab now opens with `--remote unix://`, so the TUI always joins Codex's daemon.
- **Agents know how to open their own dev servers in your browser.** A dev server on a machine whose address the
  dashboard also uses is refused on every port, because cookies ignore ports. The browser guide and the agents' skill
  now say to open it under another name instead, such as `10-0-0-5.nip.io`.
- **Three short videos explain Fleetlayer.** The homepage plays "You've been there" (1:21) under the screenshots.
  [What is Fleetlayer?](what-is-fleetlayer.md) opens each tab with a video: "What is Fleetlayer?" (1:52) on Standard
  and "How Fleetlayer works" (2:46) on Technical. Nothing loads from YouTube until you press play, and without
  JavaScript the poster links to the video on YouTube.
- **A CircleCI workflow that's green and waiting at an approval job says so at once** (sc-12570). CircleCI sends
  nothing while a workflow waits at its approval, so a commit's subscribers heard nothing until their deadline. Now
  CircleCI's commit statuses on GitHub show the hold. Once every other job has passed, the subscribers hear "green and
  waiting at an approval job", with its name, and the subscription ends.
- **Two sessions starting at once on one machine no longer trip over each other.** Getting both folders ready
  edited the harness's trust file (Codex's `config.toml`) through one shared temporary file. One start failed with
  "writing config.toml: No such file or directory", and one folder's trust could be lost. The edits now take turns.
- **The AI auth hub reads Codex's usage.** Every ten minutes the hub reads each ChatGPT sign-in's usage through Codex, as it does for Claude's accounts. The Usage page shows Codex's 5-hour and weekly windows even when no Codex session is running.
- **The page after accepting an invite links Google Play as well as the App Store.**
- **The iPhone app no longer opens with blank text.** After an update, the app could open with every word missing and
  every icon drawn as a square until it was closed. A silent push had started it in the background, where iOS doesn't
  let an app draw. The app now makes its screens only once it's in front.
- **A machine says when it runs sessions of a harness without that harness's plugin.** A node with Codex sessions and
  no codex plugin used to show them only as unreadable ("Its transcript can't be read") and stay healthy. One machine
  went eleven days like that. Now its health names the missing plugin and the command to add, so the Machines page
  shows it. The phone app and the dashboard say the same on each such session.
- **The iPhone share sheet is drawn natively.** It opens faster and uses a fraction of the memory a share extension
  gets, so a large screenshot no longer takes it near the limit where iOS closes it. It says and does the same as
  before, and the same as Android's.
- **Enter sends in Needs you.** In an answer box, Enter sends and Shift+Enter starts a new line, as in a session's message box. Cmd+Enter and Ctrl+Enter still send.
- **Needs you shows a new question as soon as it's asked.** The page heard about it at once, but the view it then
  fetched could come from the dashboard's copy from before the question, so the question showed only on the next slow
  check, up to a minute later, or after a reload. A change now marks that copy out of date first. A view drawn from an
  old copy, as on coming back to the tab, is checked again a second later.
- **New Session needs no name or folder** (sc-12518). Someone who has just installed Fleetlayer had to type a name and
  a path on their computer before Start would work, and a new computer has no past folders to pick. Now
  `POST /v1/sessions/start` takes neither: with no name the session gets its harness and the machine's next number
  (`claude-1`, counted past every name that machine's sessions have had, so a message meant for an ended session never
  reaches a new one), and with no folder it works in `~/fleetlayer/<name>`, which the computer makes, private to its
  user. `GET /v1/sessions/start` says what each machine would use (`defaultTabs`, `defaultFolder`, `folderRoot`), and
  the dashboard's New session shows them as placeholders. A folder may also be given as `~/…`, the machine's home.
- **`fleetlayer session start --chat` works on nodes that set a permission mode.** A chat in Orca runs in the mode
  Orca's chat settings pick, like one you open in Orca. A permission mode in node.yaml's arguments for Claude Code
  (such as `--dangerously-skip-permissions`) is for terminals, and a chat start no longer passes it on. Before, the
  start was refused. Any other argument a chat can't take still refuses it.
- **An Orca chat stays in the fleet when the node restarts while Orca is open.** If Claude Code's sessions were read
  before herdr's, the node could take the chat for a herdr tab's session in the same folder, and the chat vanished
  into that tab. The node now waits until every plugin has listed its sessions before matching sessions to panes.
- **An Orca chat goes by the name it was started with.** `fleetlayer session start --manager orca --chat --tab <name>`
  names the chat in Orca's chat list and in the fleet, so messages to `<name>@<node>` reach it. Before, the chat was
  listed under the first words of its prompt and then under Claude Code's title for it. The name survives a restart
  of the plugin.
- **Review a page's audio and video with its agent.** Each player on a page with a chat has a Review button. Comment
  at a moment or across a range, and draw a point, box or circle on a paused video frame. Your comments stay in your
  browser until you send them to the agent as one message, with each marked frame as a picture.
- **Reviews of a page's audio and video come in rounds.** Each review you send of a file is its next round, and the
  review screen lists the earlier ones under your drafts. Agents mark the comments they've dealt with when they reply
  (`fleetlayer pages reply … --done 1,3`), and the review screen and the chat show them as done. When an agent writes a new
  cut over the old file, the page's history keeps the earlier cut, and the earlier round still plays it. Audio shows its
  waveform along the timeline, and `fleetlayer pages chat` now lists each review's comments.
- **The person who pairs their phone from `fleetlayer up`'s QR code owns their computer** (sc-12516). `up` enrols the
  computer before anyone has joined, and the pairing code then makes its owner, but only signing up through an invite
  handed them the computers nobody owned. So the phone's New Session said "No machine you may start on", and the built-in
  policy refused them any session on their own computer. Found in the stranger run. Making the owner from a pairing code
  (or `fleetlayer phone --token`) now gives them every computer with no owner, as signing up does. A fleet already
  paired this way still needs it once: `fleetlayer admin node owner <computer> <you>`.
- **A failed phone pairing says why, and leaves a trace.** A code that was wrong, used or expired used to be refused with the same words. Nothing on the control plane recorded the attempt. The refusal now gives a `reason` (`wrong`, `used` or `expired`) that the phone app turns into a message, such as "That code was used already". Every refusal is logged. A used or expired code also shows in the audit log as a denied `device.pair`.
- **The phone app is 0.3.1,** for the App Store and Google Play. Pairing from the QR code `fleetlayer up` prints keeps
  the fleet (sc-12508); in 0.3.0 the app could add itself to the computer and then show the sign-in form again. Switches
  tap when you flip them, and New Session says what to do when no machine has an agent installed.
- **`fleetlayer phone --json` prints the connect link.** It used to print the same text and QR code as without `--json`, so a script, an agent or an SSH app on your phone never got the link. It now prints JSON: the address, the code, when it expires, and the `link` the QR code carries. Opening that link on your phone pairs it. When your phone can't reach the computer yet, `ready` is false and `message` says what to do. `fleetlayer phone --token --json` prints the address and token as JSON too.
- **The phone app says why it can't start a session on a machine with no agent installed** (sc-12513). When the
  control plane sends a reason, New Session shows it in place of "No machine you may start on".
- **Pairing the phone app from a QR code keeps the fleet** (sc-12508). After Connect, the app could add itself to the
  computer and then land back on the sign-in form with no fleet and no error: leaving the question cancelled the
  connection halfway. The question now stays, with its spinner, until the fleet is kept.
- **The phone apps pair from the QR code, through the relay too** (sc-11310). Fleetlayer 0.3.0 is in the App Store
  and Google Play. fleetlayer.ai/connect now opens the app on your fleet, and the sign-in service's page after an
  invite links the app to a fleet on the relay with its key. `fleetlayer phone --token` stays for a phone that can't
  scan the code, on a tailnet address only.
- **Switches in the phone app give a light tap when you flip them** (sc-12499), as the system's own switches do.
- **Two messages with the same words keep their own pictures.** When you send the same words twice, each copy in the
  chat now shows the pictures sent with it. Before, an older message shared from the share sheet could take the newer
  one's place, and the newer one showed a second time at the bottom.
- **A message's pictures always reach the session (sc-12604).** A message with a screenshot could stop after its
  first line, when the terminal was slow to show it. Send anyway then pressed Enter on the words alone, and the
  session never heard of the picture, though the file was in its inbox. Now Send anyway, and a retry of the message,
  take that part out and type the whole message again, pictures included. When they can't, they say so and press
  nothing. A say also waits up to two seconds for its text and pictures to show before it gives up.
- **The iPhone share sheet opens every time.** Every second share used to close by itself as it opened. iOS reused the
  last share's program, which ran out of memory. Each share now starts fresh.
- **The iPhone share sheet seals what you send.** Sharing to a machine that takes only sealed messages now sends from the
  share sheet straight away, sealed as the app seals. It no longer waits for you to open the app.
- **A picture sent from the iPhone share sheet shows in the chat.** A share sheet opened over the app, from the screenshot
  editor for example, never sends the app to the background. The app now picks up what it sent as soon as you're back
  in the app, picture included. Before, the picture appeared only after the app had been in the background.
- **The share sheet seals what you send, as the app does.** A machine that takes only sealed messages refused messages
  from the share sheet. Now the share sheet seals with the app's messages key. On the iPhone, that key now lives where
  the share sheet can reach it. The app sets it up again with one Face ID the first time it seals after the update.
  Until then, a message from the share sheet to a machine that takes sealed messages waits for the app, which seals
  it and sends it (sc-12541).
- **`fleetlayer subscribe ci --pr` refuses a pull request the repository doesn't have.** It takes the repository from
  the folder you run it in, so run from another repository's checkout it used to wait in silence for events that
  never came. Now it names the repository it looked in and stops.
- **A subscription made under a session's ID address belongs to that session.** A session that subscribed before the
  control plane knew it got a subscription it couldn't remove once it had a tab name: `fleetlayer unsubscribe` answered
  "There was no such subscription." Now unsubscribing by its name removes it, and its events reach it under that name.
- **One usage forecast, and it no longer jumps after a reset.** The control plane now sends a single `outlook` per
  pool, at the pace of the last 3 days, and the dashboard, the phone apps and the `usage.forecast` warning all show it.
  Before, the phones went by the last two hours and the dashboard by the last day, so they could name different days.
  The pool's pace now counts what each account used before its reset. Replayed against 10 days of real history, the
  new forecast's median error is about 9 hours, against 18 to 19 before. `atRate` and `atAvg` are gone from
  `GET /v1/usage/trend`; read `outlook`, `pacePerHour` and `basis` instead.
- **The Fleetlayer app seals what you send a session** (sc-10486). Each message is signed with the phone's messages key
  and sealed to the session's machine, so the fleet's server carries it unread. The first time, one Face ID or
  fingerprint lets the approver key vouch for the messages key. After that there's no prompt. A machine that doesn't
  take sealed messages yet gets them in the clear, and the composer says so while you write. Once the phone has sealed
  to a machine, it never sends that machine a message in the clear again, even after you sign out of the fleet and
  back in (sc-12424).
- **The phone seals your notes and follow-ups in Needs you** to the session's machine, as it seals your messages
  (sc-12455). Following up on a session that has ended asks first. Resuming the session sends your words unsealed, so
  it happens only when you send them again.
- **`fleetlayer ask pending` lists the nodes again, and questions survive a session manager's restart** (sc-12414). Read through
  a node, the control plane's questions view left out its node list, so `nodes` was always `[]` and a machine with no
  questions open looked the same as one whose questions had gone missing. It now lists each node the reader may see,
  as `{name, online}`, as the dashboard's view does. A view with no node list is an error (an `{error}` line, or a
  non-zero exit without `--follow`), never an empty list. A session manager (herdr) restarting alone no longer drops
  the sessions only it reported along with their questions, and after the node starts, the questions plugin shows
  the questions again after 2, 4, 8 and 16 seconds, not after a minute, so they return within seconds of a deploy
  ([terminal](plugins/claude-code-terminal.md#the-commands)).
- **The phone's badge follows Needs you, wherever you answer.** Answer a question, decide a request or snooze an item
  on the dashboard or in a terminal, and the app icon's number on your iPhone changes within seconds. It clears when
  nothing waits. Whenever a person's Needs you count changes, the control plane sends their phone a silent badge
  update. It's sealed like a notification and goes through the push relay's new `POST /v1/badge`. Only apps that say
  they open badge updates get them. The push relay must be upgraded for them to arrive. Until then it answers 404, and the
  badge changes only with notifications, as before.
- **A button that's sending shows only its spinner.** On Needs you, Done (and every primary button the dashboard
  disables while it sends) showed its label through the spinner, faded; it now keeps its colour with only the spinner.
- **Fleetlayer for Chrome's docs, privacy page and store listing are rewritten in plain sentences.** The extension's
  short description now reads "Share your browser with your AI agents. Each agent gets its own tab group and a chat in
  the side panel."
- **Fleetlayer for Chrome asks for your dashboard's site only.** It used to ask for every site at install. Now it asks
  for none, and clicking **Connect** asks for your dashboard's site, which the side panel needs to show your chats
  signed in. Agents' tabs work as before, through the debugger. After updating, the side panel asks you to click
  **Connect** once more.
- **The dashboard and the browser tool know the Chrome Web Store's Fleetlayer for Chrome.** Its ID,
  `lamdjhdobhfnkjjnodkjlibipgeeafig`, may frame the side panel's pages like the build you load unpacked, and an agent
  can't use its pages either. To use it, set `FLEETLAYER_CHROME_EXTENSION` to that ID in the browser tool's `env:`.
- **Confirming machines' keys, and recording their owners, end on a done pane.** Once every machine is confirmed, the
  sign-in service's page shows "Machines confirmed" with what it did, in place of the finished form with unticked
  boxes and a disabled button. A partial result keeps only the machines still waiting and says why the rest weren't
  confirmed.
- **`fleetlayer recover` replaces `fleetlayer plane root recover`** (sc-12003). The recovery kit's command no longer
  says "plane" or "root", and the kit, on the phone and from the command line, now prints it as it really runs
  (`fleetlayer recover --url … --kit-out new-recovery-kit.txt`; the line it printed before left out the required
  `--kit-out`). The kit's text leads with when to use it, then gives the phone and the computer each on their own line.
  The old name still works, hidden, for kits already saved ([fleet key](plane-root.md#recover)).
- **A key-log token for an unattended key log monitor.** `fleetlayer admin token add <name> --scope key-log` makes a
  token that reads the key log's subjects (`GET /v1/key-log/subjects`) and nothing else: every other route refuses it.
  `fleetlayer plane root key-log check --token-file <file>` reads with it on any machine that pinned the fleet key
  (`plane root show --root`), with no admin key and no admin token. `--admin-token-file` is now another name for
  `--token-file`.
- **A session-long lease's start message says how long it lasts** (sc-12445). It read "has started (until  at the
  latest)" with no time, and the `lease_acquire` tool said "until ? at the latest": both now say the lease lasts while
  the session works. A reason that ends in a full stop no longer gets a second one.
- **A phone can sign the messages it seals with a key that doesn't ask for Face ID each time** (sc-10486, the server
  half of the phones' stage). A phone's approver key asks for Face ID or a fingerprint at every signature, which would
  mean one prompt per chat message. Now a phone can keep a messages key: a hardware key of its own that signs only
  sealed messages, vouched for once by its approver key and posted to the sign-in service (`POST
  /workload/messages_keys`, told on the person's security channel as `messages_key_set`). A node checks a message
  marked `signedWith: messages` against that vouch itself, with the approver key the sign-in service pins, so the
  sign-in service can't make a key up. The key goes when its approver key does, and nothing that takes an approver
  key (secret puts, approvals, browser views, your own instruction file) ever takes it. Nodes agree it as the link
  capability `say-messages-key`; the Fleetlayer app seals with it in a coming release.
- **A question with one pick answers on one tap in the phone app.** In Needs you and in a conversation, each choice is a button that sends straight away. "Send answer" now only sends words typed into the box. Questions with several parts, or several picks, still take Send.
- **`fleetlayer attach` works on Orca's terminals.** Watch and type into an agent's Orca terminal from the command
  line, or wherever the apps show a session's terminal. The screen is read as Orca draws it, as plain text; the terminal keeps its size
  in Orca. A chat in Orca's chat panel has no terminal: read it with `fleetlayer transcript`.
- **An Orca agent no longer goes missing from the fleet after the Orca plugin restarts.** When the node read the
  plugin's list before Orca answered, the agent stayed unlisted until something else changed in Orca. The plugin's
  first look now has the node read the list again.
- **Pages plays audio and video in place.** An image line pointing at a sound or video file
  (`![Calm voice](voices/calm.mp3)`, `![The demo](demo.mp4)`) becomes a player with its caption, never playing by
  itself; audio lines together make a column of labelled players. Shared pages play them too, and a page sent as an
  email links to them.
- **Pages no longer flags a big video or audio file as a problem.** The 5 MB cap is for images; a page's `.mp4` or
  `.mp3` plays in place at any size.
- **In Fleetlayer for Chrome's side panel, "Latest" stays above the message box** as a draft grows to several lines,
  instead of sitting over the text.
- **The phone app is 0.3.0,** for the App Store and Google Play: the redesign, pairing from the QR code `fleetlayer up` prints, the control plane's pin checked through the relay, and the answer and text-selection fixes.
- **The Android app installs on phones, tablets and Chromebooks without a rear camera.** Asking for the camera (to scan pairing codes) had made Google Play require one.
- **The phone's session rows are tidier.** A row's swipe actions (Mute, Read, Delete) fill the row's full height. With an icon, the status mark and the icon are centred on the session's name and summary. Rows name their machine only when you turn on Settings > Show machine; a list grouped by machine never repeats it. The border around a chosen picture in the icon picker lies on the picture's edge, with no gap.
- **An admin phone vouches for the key log's key.** A fleet whose only fleet-key admin was a phone had no binding for its control plane's key log key, since only `fleetlayer plane root key-log` could sign one, so its machines took signed records unchecked against the log. The phone app now vouches by itself after it makes the recovery kit, the first time only, and its Recovery kit screen shows whether a current admin vouches for the key, with **Vouch for the key log** when none does. It names the key before you confirm, and when the key changed since an earlier binding it shows the old ID and the new one and never vouches by itself. A phone on an older version taps it once.
- **`fleetlayer plane root recover` no longer vouches for the key log's key by itself.** Run `fleetlayer plane root key-log` after a recovery, as the phone's Recover now waits for a tap on Vouch for the key log. `key-log` now shows the key's ID and the key an earlier binding named, and asks you to type the ID before it vouches for a key no binding names (`--yes` for a script). The fleet existed before a recovery, so a control plane that changed its log key and hid the old bindings could otherwise get your vouch without you seeing the change. `init` still vouches by itself for a new fleet key.
- **`fleetlayer-scheduler add`'s refusal names where a scheduler runs** (sc-12397). When it refuses an entry because no
  scheduler plugin runs for that user on this node, it now names the nodes whose scheduler plugin is running, from
  their status readings, and says an entry added there still messages sessions on any node
  ([scheduler](plugins/scheduler.md#entries-agents-add-schedulerd)).
- **Needs you's follow-ups from the dashboard are sealed** (sc-12455). The dashboard writes the whole follow-up and
  seals it to the session's machine. The fleet's server passes it on unread, and serves the words a note starts with
  (`notePrefix`, `followUpPrefix`) so a sealed one reads as before. A follow-up to a session that has ended asks
  before resuming it, since the words that start a session aren't sealed. The Fleetlayer app seals its notes the same
  way in a coming release.
- **The dashboard and pages never fall back to the clear for a machine that takes sealed messages** (sc-12455). Their
  node remembers each machine it has sealed to. When a message there can't be sealed, nothing is sent and the reason
  shows. The dashboard's "what to do instead" message and the side panel's invite are sealed too. Pages chat waits
  for a session's ID rather than send a message unsealed.
- **`fleetlayer secrets run --wait` holds through a control plane restart** (sc-12441). A run waiting for its person's
  approval stopped with "closed the connection before answering" when the control plane restarted (a deploy cuts
  every stream through it), though the request was still open. It now says the stream dropped, keeps waiting and asks
  again, until its `--wait` is over.
- **Any sender can sign its webhooks** (sc-12456). An endpoint with a signing secret now takes deliveries signed by the
  [Standard Webhooks](https://www.standardwebhooks.com) spec, so your own services can send signed events too. Before,
  only GitHub, Sentry, CircleCI, VisualCI and Postmark could deliver to a signed endpoint. A delivery whose timestamp
  is more than five minutes off is refused as a replay.
- **Nodes keep updating after main moves on** (sc-12166 follow-up). The update check's copy of main's history (a
  clone without files) was brought up to date by fetching GitHub's address rather than the clone's own remote, so git
  expected every folder the new commits reach and stopped with "did not send all necessary objects" at every check
  once main had moved on: nodes stayed on the build they had. It now fetches through the clone's remote with the same
  filter, which also mends a clone the old fetch left broken, and a clone that still can't be brought up to date is
  cloned again (about 2 MB). Errors name git's command ("git fetch: …", not "git -c: …").
- **A refused witness address never shows what could be its password.** A witness list's refusal no longer repeats an address that contains `@` when the address didn't parse or isn't http(s), since what comes before the `@` may be a user name and password.
- **An answer you're typing outlives its question** (sc-12196): the dashboard keeps it in your browser as you type
  (back after a reload, carried into a new version of the question), and a question withdrawn while you type leaves its
  card on screen with your words, to send to the session as a message, copy or discard.
- **Questions that can't be read are named, not hidden.** A linked machine whose questions plugin is restarting,
  broken or reporting a problem, or that has stopped reporting, showed no questions, the same as a machine with none.
  Now `fleetlayer ask pending` and the dashboard's Needs you page say "Questions on <machine> can't be read right now:
  <why>", with the one fix where it doesn't come back by itself (`unreachable: [{node, error, state}]` in `--json`; each
  node in the questions' fleet view has `questionsError` and `questionsState`). With nothing else waiting, Needs you then says "Nothing waiting from your other machines" (grey squares) rather than "All caught up". The view a machine reads now lists its nodes too, so the "Offline now" line works from the terminal (sc-12174).
- **A dashboard page left open across a deploy reloads itself**, at its first quiet moment (nothing typed and not sent, no
  box focused). Live updates used to bring the new build's markup into the old build's styles: Needs you's filter bar
  fell apart in a window opened before the filter box shipped. The screenshots now cover 1024 pixels on every page,
  768 on Needs you, and a session's page in Fleetlayer for Chrome's 400-pixel side panel.
- **Needs you says how long ago each thing was asked**: "2h ago" at the end of each row and after who asked in the open
  one, "yesterday" or the day once it's older, with the exact time in the tooltip.
- **A question someone is answering isn't withdrawn under them.** While a person types an answer on Needs you, the
  card tells the asking session's questions plugin (no words, every 20 seconds or so), and `fleetlayer ask cancel` or
  `--replaces` on that question is refused for two minutes after the last keystroke, saying who's typing; `--force`
  (`force: true` in the MCP `ask` tool) does it anyway. New: `POST /v1/sessions/form-typing`, `link/form_typing` and
  the plugin notification `_fleetlayer.dev/form/typing` (sc-12196).
- **Empty states say the same on every screen (sc-11014).** The first run's and the empty lists' words are in the copy
  deck's `[empty.*]` tables, read by the dashboard and both phone apps. The phones' empty Sessions screen now offers
  starting a session there too: "Start one here, or in your terminal as you always do."

## v0.4.32 (11 December 2026)

Contract changes since v0.4.31 (docs/compatibility.md), additive, no version changes: the plugin contract's metadata
gains `chat`, for a session manager that can open a session as a chat (Orca's chat panel).

- **The Android app is on Google Play.** Fleetlayer for Android, free on [Google Play](https://play.google.com/store/apps/details?id=ai.fleetlayer.app), is the same app as the iPhone one. The homepage, the phone page, the Features page and the getting-started steps link to it.
- **What changed.** `audit verify`, and the scheduled check at `GET /v1/audit/verify`, no longer report a tampered log
  when the log changes while it runs (sc-12334). It read the database piece by piece, so a prune between two reads
  looked like missing rows with signatures that didn't match, and entries written meanwhile looked like hashes past the
  last row. It now reads one snapshot. Two checks outside the database got the same care: a partial tile that a
  publish replaced mid-check with a wider copy holding the same hashes isn't missing, and rows a running prune archived
  after the snapshot are left for the next check, while an archived row past the log's live end is reported. The
  server's problem count also stops counting the lines that only describe a prune.
- **The dashboard's "Try again soon" page has a Try again button.** When the control plane doesn't answer the access
  check, the page now offers a button that loads the page you asked for again.
- **The control plane's database file shrinks after pruning** (sc-12254). Pruning check events, tool connections and
  the audit log freed space that SQLite reused but never gave back, so the file stayed at its largest. A new database
  now has incremental `auto_vacuum`, and the server gives freed pages back a few MiB at a time in the background,
  next to its WAL checkpoints. An older database is converted by one rewrite: at start for a file up to 256 MiB,
  otherwise with `fleetlayer-control vacuum` while the server is stopped. `/healthz`'s `database` adds `freeBytes`
  and `autoVacuum`, warns while a database doesn't give pages back, and reports degraded when giving them back has
  failed for 5 minutes ([control plane in a container](guides/control-plane-container.md#backups-and-monitoring)).
- **A device key opens on a slower machine than the one that sealed it.** The command line sealed device keys with a
  scrypt work factor timed on the machine, and refused to open one far above what the opening machine would choose, so
  a key sealed on a fast Mac could be refused on a Raspberry Pi or a busy box, reported as a wrong passphrase. Keys are
  now sealed at a fixed 2^18 everywhere, every machine opens up to at least 2^21 (which covers keys sealed before), and
  a key that needs more work than that says so instead of blaming the passphrase.
- **Vouching twice in a second is no longer refused.** The control plane refused an admin's binding (of the key
  log's key, or of a device's sealing key) whose time wasn't later than the one it kept, so sending the same binding
  again within a second (`plane root init` then `plane root key-log`) failed with "a newer binding … is kept
  already". The same binding again, byte for byte, is now answered as accepted and changes nothing, not even the audit
  log (anyone can replay a public binding); an older or a different one is still refused.
- **The key log monitor no longer needs the admin token.** `fleetlayer plane root key-log check` reads the list of
  subjects as the fleet key's admin: it asks for the device's passphrase and signs a fresh proof for each request,
  good for that one read, on that control plane, for a minute. The owner of a hosted control plane, who never holds
  its admin token, can now run it, and then sign their first policy. `--admin-token-file` is optional and still works
  for unattended runs. A run that couldn't read the list leaves `sign-policy` refusing.
- **`/healthz` says whether the control plane has rules of its own.** `planePolicy` is true once the default tenant's
  policy is its owner's (signed, or from a policy file) rather than the built-in rules. A hosted cell's manager reports it
  as `plane_policy`, so the account service can ask the owner to sign their first policy.
- **The questions plugin's rule is smaller** (sc-12302). Since a resume under a session's own tab stopped needing
  `close` and `read` of it, the plugin needs only `start` and `message` of its node's sessions to resume one with an
  answer. The [questions](plugins/questions.md#setup) setup rule now says `can: [start, message]`.
- **A relay key that others can read names the likely cause on Kubernetes.** The control plane still refuses to start
  with it. The message, and docs/relay.md, now say that a pod's `fsGroup` loosens the key's mode on each mount, and
  that `fsGroupChangePolicy: OnRootMismatch` keeps it at 600. Found while running a canary control plane on the public
  relay.
- **`fleetlayer-scheduler add` refuses an entry nothing would send** (sc-12333). Where no scheduler plugin runs for
  that user (none has ever run, or it stopped saving its state), `add` used to write the entry and say the scheduler
  would read it, and one-off reminders never fired. It now refuses, saying how to enable the plugin in `node.yaml`;
  `--force` writes the entry anyway. `list` says no scheduler has run (in place of a raw "No such file") and lists
  the entries nothing has picked up, and a node with scheduler entries but no scheduler plugin reports that as a
  health problem ([scheduler](plugins/scheduler.md#watching-it)).
- **One check for witness lists.** The control plane's witness settings and the hosted provisioner's
  `key_log_witnesses` go through the same check, which now parses each address: an http(s) address with a host, and
  no user name, password, query or fragment. An address with any of those was accepted before.
- **A TLS key that others can read no longer gets quietly replaced** (sc-12349). On Kubernetes, a pod's `fsGroup` makes
  every file on the volume group-readable at each mount. HTTPS (the control plane's own, and the relay's) then ignored
  its key and ACME account, and ordered a new certificate at every restart. Each one counted against Let's Encrypt's
  weekly limit and refused handshakes for a few seconds, and on a control plane the new key changed the pin that
  paired phones check. Now a file only its group can also read is still used, so the pin stays, and `/healthz`
  reports the control plane degraded (the relay, a problem) naming the file and the fix (`fsGroupChangePolicy:
  OnRootMismatch`, `chmod 600`) until it's private again. A file any user can read or change, which may have been
  copied, or a link where a key belongs, stops the start: neither served nor written over.
- **Hosted cells' pods keep their files private across restarts** (sc-12349): the control, signer, dashboard and
  provisioner pods set `fsGroupChangePolicy: OnRootMismatch` beside `fsGroup`, so kubelet no longer makes the
  volume's keys group-readable at each mount. The container guide's example does the same.
- **Every change to main is tested as an upgrade.** The Compat workflow now sets up a whole fleet on the last release
  (device chains, a signed policy, the key log monitor, an approved run), upgrades the control plane and one node to
  the new build, and checks that everything still works, with an older device and node beside them. A failed upgrade
  turns the run red. `scripts/compat-old` fetches and verifies the last release's binaries for running it yourself.
- **`fleetlayer session start --manager orca --chat` opens Claude Code in Orca's chat panel.** The first prompt is
  sent once the chat is ready. A chat takes its permission mode and account from Orca's chat settings and only a model
  and an effort from Fleetlayer, so a start whose node.yaml arguments set a permission mode is refused, naming the
  argument, rather than opened running differently. The MCP tool takes `chat: true`; other managers refuse it.
- **Agents can email you a page.** `fleetlayer pages email <space>/<folder>` sends a Markdown page as an HTML email,
  its JPEG, PNG and GIF images inside, to the agent's person or to someone the page is shared with. Only to people who
  turned it on themselves (dashboard, Access, Notifications: off until they do), as the `email` verb on the page, 20 a
  day per agent, each in the audit log. It needs the mail plugin, named by an admin in the policy's new `mailers`
  list, and the pages service's `base_url`.
  [Sending a page as an email](plugins/pages.md#sending-a-page-as-an-email), and
  [a daily report by email](guides/daily-report-email.md).
- **`fleetlayer up --add <plugin>` adds a session plugin to a node.yaml written before it.** Install Orca, tmux,
  herdr or a harness after setting up, and `up` now says which command adds it (`fleetlayer up --add orca`), and that
  command puts in the same item a fresh setup writes. `up` still never edits node.yaml unless you ask.

## v0.4.31 (10 December 2026)

**Fixes v0.4.30's version number:** its binaries said 0.4.29, and nodes on the release channel kept reinstalling
it. Upgrade from v0.4.30 like any release; v0.4.30's security fix is unchanged.

Contract changes since v0.4.30 (docs/compatibility.md), additive, no version changes: the plugin contract's metadata
gains `mailer`, which marks the plugin that sends email the control plane allowed.

- **`fleetlayer plane chain show` says whether each phone and Mac is confirmed,** worked out on your own machine with
  the apps you list in `attestation.json` in its config folder and its own copy of Google's revocation list (fetched
  when a day old, refused by the control plane's rules, trusted for seven days). `--json` adds `confirmations`
  (sc-11235).
- **The forward-auth guide keeps the forward-auth cookie away from the service behind it.** The Caddy and nginx
  snippets take `__Secure-fleetlayer-fwd` out of the `Cookie` header once the sign-in service has checked it, keeping
  the service's own cookies. Traefik, which can only set or remove a whole header, gets a `no-cookies` step for
  services with no cookies of their own. A service that shows request headers in a page (a debug page, an error page)
  could otherwise show the cookie. If you use forward-auth, add the lines to your proxy's config.
- **The key log marks its own late leaves.** A leaf logged late (a head from before the log, backfilled) or again
  (from the log's first version) now has a marker leaf just before it, signed and witnessed like every leaf. The
  owner's key log monitor reads these from the log, so it no longer takes the control plane's word for what went in
  late. A log older than markers names its late leaves once, in one transition block at its next start. A monitor that
  first checks such a log takes that block only if its witnesses held those leaves before markers existed. Backfill
  now closes for good once the log takes its first record. The monitor also reports a disagreement between its markers
  and the control plane's audit log.
- **`fleetlayer phone` works on a computer reached through the relay.** It stopped with an internal error ("Cannot start
  a runtime from within a runtime") instead of printing a new code, though the code `fleetlayer up` printed was fine.
  Found on the first live run through fleetlayer.link.
- **A text selection on the phone shows in dark mode and in your own messages.** A long press on a message highlights the word in a clear wash of the accent, which Compose's pale default all but hid on the dark screen; in your own blue bubbles the selection is white.
- **Your own answer is marked as yours on the phone.** On an answered question and on one withdrawn under you, your answer sits beside a cobalt rail under "Your answer", as an agent's words sit beside an orange bar, and its words can be selected.
- **v0.4.30's binaries said they were 0.4.29.** Its release left the version number unchanged, so `--version`, the
  node's heartbeat and `/version` reported 0.4.29, and a node on the release channel saw v0.4.30 as newer than itself
  at every update check and installed it again. v0.4.31 reports its own number. The release workflow now refuses a
  tag that doesn't match the version the binaries are built with. Nodes that follow main were never affected: they
  order builds by height.
- **The shared browser closes tabs agents have stopped using.** A tab an agent hasn't used for 30 minutes closes, even
  while its session keeps running, and the agent hears so at its next call. A tab the agent showed you with
  `browser_focus`, one you're using, one you hold from your phone and your own tabs you gave an agent stay open, and
  they also stay when a session ends and its other tabs close. `FLEETLAYER_BROWSER_CLOSE_IDLE_TABS` in the browser
  tool's `env:` sets the minutes (`0` turns it off).
- **Agents can't read or change the fleet's own cookies through your browser** (security, sc-12034). The shared
  browser's guard kept agents off the fleet's pages, but on any other tab the browser's cookie calls still answered
  with the dashboard's and sign-in service's session cookies, HttpOnly ones included. Now those answers leave the
  fleet's cookies out (everyone else's still come back, so `context.cookies()` works), setting or deleting a cookie
  for the fleet's hosts or clearing every cookie is refused, and so is reading or changing the fleet's storage by its
  origin.
- **The forward-auth cookie never reaches an agent in your browser** (security, sc-12049). The sign-in service's
  forward-auth cookie is set on a domain every service behind forward-auth shares, so the browser sends it to hosts that
  aren't the fleet's own, and the browser's network events showed it to an agent browsing one of them: enough to get
  into those services as you from elsewhere. Now it's taken out of every request and response an agent sees (`Cookie`
  and `Set-Cookie` headers, raw header text, cookie lists), and an agent can't set or send it.
- **A command waiting on a tab the shared browser was getting back is answered when the tab is let go.** If Fleetlayer
  for Chrome released the tab (or the person cancelled the debugging bar) while the bridge was getting it back after
  Chrome took it away for a moment, the commands waiting for it were dropped unanswered, and the agent's call hung
  until it timed out. Now they fail at once with the reason, and the agent hears the tab was let go.
- **Fleetlayer for Chrome is ready for the Chrome Web Store.** Each release also attaches
  `fleetlayer-chrome-store-<version>.zip`, built for the store (no manifest key), and the extension carries
  Fleetlayer's version number. Set `FLEETLAYER_CHROME_EXTENSION` in the browser tool's `env:` to the store build's ID,
  and the browser tool connects to it. The dashboard's side panel works with either build. The extension is named
  "Fleetlayer for Chrome", no longer asks for `activeTab`, and has a [privacy page](chrome-privacy.md).
- **A control plane can say which phones and Macs on a chain are confirmed.** Pin the apps in control.yaml
  (`attestation:` with `apple_apps` and `android_apps`), and the chains it serves carry `confirmations`, its own view
  of each device (every device still works it out for itself). With an Android app pinned, it fetches Google's
  revocation list every 6 hours, keeps the last good one across restarts, refuses a list that's empty, older or less
  than half the size, audits any key that leaves it, reports on `/healthz` after 30 hours without a fresh list, and
  confirms no Android phone after 72, saying why. See "Confirmed phones and Macs" in the device chains docs (sc-11235).
- **The mail plugin sends emails the fleet asks for, images inside.** Besides the emails it sends when something
  happens, `fleetlayer-mail` now takes an email the control plane already allowed (the first will be a page sent as
  an email), checks it the way a provider would, holds 50 a day per person, and sends it with its images inside, over
  SMTP, Postmark, Resend or SES. [Mail](plugins/mail.md#emails-the-fleet-asks-for).
- **An Orca terminal's Claude Code session is the one Claude Code itself runs.** When Claude Code's session registry
  still holds an entry whose process number a shell or tool in the same terminal has since taken, the Orca plugin
  now picks Claude Code's own entry, so the terminal keeps its real session ID.
- **The Orca plugin's docs say where its health detail shows.** `fleetlayer status` shows only whether it's failing and
  why; its agent count, the hosts it leaves out and Orca's permission hook are in `fleetlayer readings plugin.status`.
- **Orca's refusals say more.** When Orca turns a message down without a reason, the error now includes Orca's answer,
  so the cause can be found. A test now runs the Orca plugin against a real `orca serve` in CI.
- **A long message on the phone gets the whole box.** Once what you're typing runs past one line, the words take the box's full width and +, Stop and Send move to a row under them. The box grows to about ten lines before it scrolls.
- **Latest on the phone matches the dashboard.** The way back to the newest message is now a pill centred above the message box, saying Latest, and VoiceOver and TalkBack read it as a button.

## v0.4.30 (10 December 2026)

**A security release: upgrade your nodes and your control plane together.**

- **An approval meant for one run could be used by a later identical run** (security, sc-12208). Affected: every
  release before this one. Scope: `fleetlayer run`, MCP tool calls through the gate, and `fleetlayer secrets run` for
  items set to "ask each time", where the later run received the secrets. If the first run stopped waiting, its
  approval (given on the dashboard, the phone, an approver key or a device chain) could be taken by the next identical
  run that nobody had approved. Now an approval goes only to the run that asked for it, and a request whose run stops
  waiting is withdrawn. Timed approvals (`for: 10m`) work as before.
- **Upgrade nodes and the control plane together.** A node from before this release can't use one-time approvals from
  an upgraded control plane: it's told to upgrade.

Contract changes since v0.4.29 (docs/compatibility.md), all additive, no version changes: the link's hello gains
`checksSessionRules`, `sealedTranscripts` and `signKeyProof`; the plugin contract's node metadata gains model
capabilities (`ModelCapabilities`, `ModelOption`) and people's roles (`PeopleRole`).

- **`acl apply` warns about an Executor rule written without the `tools.` prefix** (sc-11935). Behind a gate with
  `target_prefix: {call: "tools."}`, every Executor path is checked as `tools.<app>.<tool>`, so a `deny:`, `only:`,
  `allow:` or `ask:` naming `tool:executor/call/google.gmail.send@…` never matches. The warning names the rule and the
  spelling to use.
- **The phone app pins the control plane's key from the QR code.** The code `fleetlayer up` prints can carry the
  SHA-256 of the control plane's TLS key (`pin=`). The app sends the pairing code, and every later request with that
  fleet's device token, only to a server presenting that key, checked by the platform while the connection is set up
  (OkHttp's certificate pinner on Android, a server-trust handler on iOS), and follows no redirects there, so whoever
  runs a relay in between can't sit in the middle with a certificate of their own. A different key refuses pairing
  with what to do; a code from a new key for a fleet that's pinned warns first, with Cancel as the button. Signing in
  again keeps the pin (sc-11359).
- **A new fleet asks before its first message between two nodes.** On a fleet that keeps Fleetlayer's default
  `ask:` rules, the first time a session on one node messages a session on another, the person is asked
  ("Messages from laptop to server"), and one Allow lets every session on the first node message every
  session on the second for 30 days, renewed while it's used. Same-node messages, replies and a session's word to the
  session that started it never ask. A fleet with its own `ask:` list is unchanged. `another-machine` names such
  targets in any rule's `to:`, and held approvals show when each was last used (sc-11020).
- **`fleetlayer ask pending` says which nodes are offline** (sc-11938). An empty list from a node with no questions
  looked the same as a node that wasn't there. Now `--json` adds `nodes: [{node, online, questions}]`, and the plain
  list names the nodes that are offline now.
- **The audit log can keep entries for a set time.** With `audit_retention_days` (30 at least) in the control plane's
  settings, entries older than that are pruned once a day. Only entries a published checkpoint or a witness already
  covers are pruned. Every one of the tree's hashes stays, and `audit verify` still checks the whole log from the
  newest pruned entry on. Each prune writes its own entry, and with `audit_archive_dir` the entries are first written
  there, compressed (sc-12069).
- **What changed.** The control plane checkpoints its database in the background, every 5 seconds, on a connection of
  its own. Until now, SQLite's automatic checkpoint ran inside whichever commit filled the write-ahead log, and that
  commit waited for both files to sync: on a busy disk, a one-row insert behind a webhook delivery or a reading took
  up to 3 seconds. `/healthz` reports degraded when no checkpoint has finished for 5 minutes or the log has grown
  past about 200 MiB, and a checkpoint slower than a second is logged with its time.
- **Agents can't use pages that aren't on the web in your browser** (security, sc-12017). The shared browser's guard
  refused only the fleet's own web pages, so an agent could open Fleetlayer for Chrome's own page
  (`chrome-extension://…/panel.html`) and run script there with the extension's privileges: debugging any tab and
  reading every cookie, the fleet's own services' included. Now going or opening anywhere off the web (an extension's
  pages, `chrome://`, DevTools, `view-source:`, `file://`, `javascript:`) is refused, and a tab on such a page takes no
  input, script, snapshot, cookie or storage call until it's back on a web page. `allow_fleet_pages` doesn't lift
  it. The extension refuses its own pages to agents as well.
- **Agents keep their tab in the shared browser with the Playwright Extension 0.7.** From 0.7 (released 8 Dec 2026),
  the extension drops a tab whose debugger Chrome detached, even for a moment (a password manager's or another
  extension's frame), and hands it back to the session about 150 ms later. The bridge treated the refusal in between
  as the person having moved the tab, so it gave up at once, and the agent lost the tab: on a browser whose
  extension had updated itself, that happened within a second of loading on many sites. Now the bridge keeps trying
  for as long as it does for any other refusal (ten minutes while the person is at the tab, one minute otherwise).
  When the extension hands the tab back, Playwright doesn't see a second page, and the agent's next step runs in the
  same tab (sc-11973).
- **Device chain links can carry the phone's or Mac's platform attestation.** An `add` or `rotate` link may bring
  `attestation` beside its signatures: Apple App Attest over the link's bytes, or Android Key Attestation of the device
  key. It's outside the signed bytes and never decides whether a link is valid, only whether its device counts as
  confirmed, which each verifier works out from the chain with its own pins and Google's revocation list
  (`fleetlayer_plane::attestation::of_chain`). A control plane drops an attestation whose certificates aren't valid at
  its own clock, so a backdated link can't bring in an expired one, and takes a link's body up to 64 KiB to make room.
  The apps don't attest yet, so no device is confirmed until they do (sc-11235).
- **What changed.** A slow background checkpoint of the control plane's database is logged once ("checkpoint: slow"),
  with how many pages it copied, no longer a second time as a slow `PRAGMA wal_checkpoint` statement. Its connection is
  now opened beside the pool, with the pool's settings, so it never borrows a request's place, not even at start-up
  (sc-11912).
- **An agent keeps a tab Chrome takes away for a moment.** When Chrome detaches an agent's tab for a moment (another
  extension's frame in it, such as a password manager filling a sign-in), Fleetlayer for Chrome keeps the tab the
  agent's. When the browser tool asks, it attaches the same tab again, so the agent keeps its page; until then it
  answers with Chrome's own error. The browser tool also hears why a tab went: Chrome's reason, or `released` when
  the tab left the agent's group.
- **The side panel shows the agent's chat as it loads.** Opening Fleetlayer for Chrome's side panel on an agent's tab
  shows the agent's name and an outline of its chat at once, with a spinner, until the dashboard's page arrives, in
  place of a blank pane. A dashboard that can't be reached, or a chat that hasn't loaded in 10 seconds, says so, with
  Retry.
- **Agents can't use Fleetlayer for Chrome's own pages.** Chrome lets the extension's debugger into the extension's
  own pages (its side panel, manage and connect pages, its service worker), and a script there has the extension's
  rights over every tab. The extension now refuses to take an agent's tab there, in the tab, in a new tab or by a
  step through its history, and lets an agent open only web pages (http, https), data and about:blank. A tab with
  one of those pages anywhere in it, put there any other way (the person, a link, a frame), stops being the agent's
  and leaves its group before the agent hears of it. The Target methods that reach past a tab to the browser's other
  targets are refused too.
- **An agent's first tab is a new blank tab.** It used to be the connect page sent to about:blank, which Chrome
  treats as coming from the extension: script in it could frame or open the extension's own pages.
- **A commit's CI is waited for even when its start was never heard.** GitHub tells of each run's start once, and a
  delivery that fails (as every one did while the control plane restarted) isn't sent again. A run that then waited in
  line behind another of its workflow said nothing until it started, so `fleetlayer subscribe ci --commit` could end
  with "done" listing the quick workflows and never hear CI itself. Now, when a commit subscription finds nothing
  pending though results are in, the agent's node asks GitHub once which of the commit's runs are still going, and the
  subscription waits for them too; a commit's summary also names any GitHub still has going, with the command to wait
  for them. One request each, anonymous for a public repository or with the machine's own `gh` sign-in (sc-11846).
- **A CircleCI workflow held for an approval ends its commit subscription as "nothing failed"** (sc-11901). CircleCI
  sends no event while a workflow waits on an approval job, so a pipeline that stops at a hold before a deploy left
  `fleetlayer subscribe ci --commit` to time out with "still pending" and a `gh api` check that doesn't apply. Now, when
  only CircleCI's workflows are left and nothing failed, the ending says nothing failed and that the workflow is most
  likely on hold for an approval.
- **`fleetlayer subscribe ci --commit` waits for a CircleCI rerun or a second pipeline on the same commit (sc-10706).**
  CircleCI sends nothing when a workflow starts, so a subscription settled on the first workflow's result, often a
  cancelled one, and missed the rerun. Now a job's result, even a success that isn't passed on, marks its workflow as
  running when the commit has already reported a workflow of that name, and the commit's subscriptions wait for it. A
  first workflow settles as before, since one held by an approval job can wait for hours.
- **Agents close the tabs they've finished with.** An agent closes each tab it opened in the person's Chrome as soon as it's done there; only a tab handed to the person for a step stays open, until they've answered (the browser skill and the basics).
- **A long message keeps the message box's full width.** On a session's page, in Fleetlayer for Chrome's side panel
  and in a page's chat, Stop and Send no longer squeeze a message of several lines into a narrow column. Once a draft
  runs past one line, the text takes the box's whole width and the buttons move to a row under it. "Latest" sits just
  above the message box and rises with it, so it never covers what you're typing.
- **Details on a session's page is a sheet under its head.** It opens flush under the head, at its full width, and
  dims the conversation behind it; a click outside it or Escape closes it. A handoff names the other session by its
  name, not its ID, and a machine's own shell reads "a shell on laptop", where it used to show `-@laptop`.
- **A control plane on the relay watches Certificate Transparency for its name** (sc-12234). Every four hours it asks
  Cert Spotter about certificates covering its name, wildcards and precertificates included. A certificate whose key
  isn't the control plane's makes `/healthz` degraded until it expires: browsers can't pin the way the phone app does,
  and the relay's operator controls the name. `tls.ct_watch: false` turns it off. docs/relay.md.
- **Screens name Needs you where they said Approvals.** The dashboard's admin window ("Asked for: approve it under
  Needs you.") and a folder's sync state ("Waiting for an approval under Needs you") pointed at a page that's gone.
  The Machines tab's secret form hint says "encrypted in your browser", and a door's saved message no longer says
  "control control plane".
- **Adding a device works on a control plane set up from a recovery kit.** `fleetlayer plane chain join` and the
  phone apps refused to enrol a device on a control plane whose ID starts `fk_` (every hosted one), saying it wasn't a
  control plane a chain can name. Both kinds of plane ID are taken now.
- **The dashboard's event lists no longer hold up the control plane.** Reading a fleet's newest events (the Overview and
  Events pages on every refresh) sorted all of its events to find them: on a production copy with 377,000 events,
  0.3 s for one read and 0.8 s for a burst of 35, each holding one of the database's eight connections, so other
  requests waited seconds for one. A new index (migration 0139) reads them newest first: under 1 ms for one read and
  30 ms for the burst. The plain list also stops reading each event's body, which it never shows (sc-10629).
- **A session another session manager runs keeps its name.** When a folder had one unnamed agent in one session
  manager (an Orca chat) and one Claude Code session that another manager already ran (a herdr tab), the node took
  them for the same session: the tab was listed under the chat's name and got its messages. It no longer joins a
  session another manager already lists (sc-12206).
- **A follow-up is resumed once.** Two retries of the same Needs you follow-up arriving together could both resume
  its ended session; its key is now claimed before the resume and given back only if the resume fails (sc-11953,
  from hosted audit's review).
- **The iPhone pictures show the app people run.** fleetlayer.ai/screenshots' iPhone tab now comes from the shared app, the same screens as the Android tab (Needs you, the floating tab bar, recovery kit, joining a device chain and the rest), where it used to come from an older iPhone app nobody runs any more. `apps/mobile/iosApp/scripts/shots` takes them on a simulator.
- **The key log has a monitor.** `fleetlayer plane root key-log check` runs on a fleet-key admin's device and reads the
  whole key transparency log. It checks the log only grows past the checkpoint it last checked, cosigned by the
  witnesses it pinned; that every subject's newest record is logged with nothing after it and no unexplained gap; and
  that no leaf goes unexplained. It shows every leaf the control plane says it logged late or again, and catches an
  explanation that's added, moved or dropped later. It exits 0, 1 or 2 (clean, found, couldn't check), and the
  device's node health warns when it finds something or stops running. The control plane's new
  `GET /v1/key-log/subjects` (admin token) lists what it checks against.
- **Leases has a way back to Capacity.** It opens from Capacity's "Waiting for room" and starts with a link back
  above its heading; Since and Ends stay on one line.
- **Needs you reads what an item needs as the phone does.** A question's place and needs come from its agent (or its
  words, read the same way everywhere), so the filter and the marks on each row agree with the phone;
  a passkey shows as one, and approvals can be answered anywhere.
- **A pull request the merge queue merges says so.** Its `dequeued` event used to read "PR #12 dequeued", which
  looked like the queue had refused it; it now reads "left the merge queue, merged" (or "left the merge queue" when a
  person took it out). A drop is still `github.pull_request.blocked`, with GitHub's reason, which every subscriber
  hears whatever its `--skip-bots`.
- **The push relay's `:main` image tag moves only after its checks** (sc-11790): it was pushed along with `:<commit>`,
  before the smoke test, the scan and signing. Now the push relay, the demo and the relay images take `:main` last, and
  only while their commit is main's newest for what they're built from, so a re-run or a late run never moves it back.
- **The MCP gate checks both spellings of an Executor path as one** (security, sc-10696). Executor calls
  `tools.google.gmail.send` whether a call writes it with the `tools.` prefix or without, so a `deny:` or `ask:` rule
  naming one spelling let the other through (an `only:` list was never affected: it refuses what it doesn't name). A
  shared tool's new `target_prefix:` setting adds a prefix to each of its values where it's missing, before the policy
  sees them. **Add `target_prefix: {call: "tools."}`** beside `call_targets` on an Executor tool behind the gate.
- **Needs you with nothing waiting is a real page.** It keeps its filters and Waiting | Done, so what you answered
  stays one click away. In the list's place: "All caught up" under the logo's squares, how many of your sessions are
  working (with a link to Sessions), and the last three things you answered, each opening its card with Follow up.
- **Needs you keeps what you've done.** Done, beside Waiting, lists what you answered, did, decided or dismissed,
  newest first: what was asked, your answer and when, and a box to follow it up with the agent (a session that has
  ended picks up where it left off). The filter box looks through it too.
- **Needs you on the phone says when a session has ended.** An item whose session ended says "This session has ended: answering resumes it.", and its words go with its answer or Done, which resume it. A question can be dismissed. What the fleet says about an answer (its ended session resumed, or not) shows at the top of Needs you for ten minutes.
- **An answer the control plane doesn't take stays.** Done on a step that changed meanwhile keeps the item, saying why, where the phone used to take it off the list.
- **Needs you has a filter box.** Type words to narrow the list at once to what has them all (its title, who asked,
  any question or option). `/` jumps to it, Esc clears it, and the open item stays open while it still matches.
- **What you answered stays.** Every question, task, page, prompt and approval a person deals with on Needs you is
  kept in their history for good, with what was asked and what they said (`GET /v1/todo/done`), and a follow-up from
  any of it reaches that session in their words, resuming it as them when it has ended
  (`POST /v1/todo/done/<id>/note`). `fleetlayer todo done` lists the machine owner's answers to that machine's
  sessions. On a fleet that seals, the control plane keeps only that it happened, never the words.
- **Needs you is the phone's second tab.** It sits beside Sessions, where you go when its badge shows.
- **An approval in Needs you says what it asks.** Its title is the request without who's asking ("Call “reveal/deploy”, a tool of the 1password plugin on secrets"), with who asked in the line under it. `GET /v1/todo` gives approvals this title.
- **A snoozed item on the phone says until when.** Under who asked, it reads "Snoozed until 6:00 PM" or "Snoozed until you're at your desk", and its button is Unsnooze. The button used to say "Snoozed".
- **The list of machines waiting no longer counts other fleets' requests** (sc-11828). On a sign-in service several
  organisations share, "N more requests name machines that aren't in your fleet" told an admin roughly how many
  machines waited in the others' fleets. The page now says only that the list is nearly full, once it's
  three-quarters full, which any machine could learn by being refused.
- **A session waiting on you without asking is nudged to ask.** When the summaries plugin reads a session's newest
  turn as waiting on its person (a question, a draft or PR for their yes) with no `fleetlayer ask` open and no prompt
  showing, it sends the session one message, once per idle stretch, so the question reaches Needs you. It needs the
  plugin's new `message.send` grant; `nudge_unasked: false` turns it off and `nudge_after_seconds` sets the wait
  (sc-12096).
- **Security fix: an approval for one call goes only to the call that waited for it.** A shared command's run, a tool
  call through a node's gate and an "ask each time" secret now carry a nonce of their own while they wait, and an
  approval `for: once` is spent only by the call it was asked for, with the arguments the person saw. A call that
  stops waiting withdraws its request, and a request whose caller went quiet for two minutes is withdrawn by the
  control plane: approving either says it's no longer waiting and grants nothing, and the next identical call asks
  again. Upgrade nodes together with the control plane: a node from before this can't redeem an approval `for: once`,
  and is told so.
- **Orca: agents in Orca's chat panel are fleet sessions.** The Orca add-on listed only agents in Orca's terminals;
  a chat in Orca's chat panel now joins the fleet too, from its first message, with its status, messages (queued by
  Orca behind a running turn), Stop and close, and a Claude Code chat known by its own session ID (sc-12041).
- **Orca: a session started in Orca gets its first prompt.** The Orca add-on read Orca's answers to waiting for an
  agent and to typing into a terminal at the wrong level, so `fleetlayer session start --manager orca` gave up on the
  first prompt at once, and a refused or held-back message counted as delivered. Both now read Orca's answer as it
  sends it (sc-12040).
- **Another machine's owner counts only for the key its sealing keys were anchored to** (security, sc-10404). With
  same-owner sealing on, a node asked the sign-in service who owns another machine by name and took the answer
  whatever key it was about. If the name was reused for a new machine of someone else's, the old machine's anchored
  keys got the new owner, and summaries and session names could be sealed to keys its previous owner still held. The
  node now checks that the answer is for the workload key it anchored that machine's keys to, and leaves the machine
  out when it isn't, as for an owner it can't check.
- **The side panel's chat fits the panel.** In Fleetlayer for Chrome's side panel, a session's page is now exactly the
  panel's height. Its head is at the top, the message box at the bottom with only a small gap under it, and only the
  conversation scrolls between them. The message box used to sit over an empty band, the whole page scrolled with a
  scrollbar of its own, and the breadcrumbs, which lead out of the panel, are left out there.
- **What you type into a question on the phone is kept.** Each question's answer is saved on the phone as you type, so it's still there after you leave the question, restart the app, or the agent asks a new version of it (`fleetlayer ask --replaces`). It's cleared once the answer goes, when you dismiss the question, and at sign-out.
- **A question withdrawn while you're answering it keeps your words.** It stays on the phone with what you'd typed, saying the session withdrew it, with **Send it to <session> as a message**, **Copy** and **Discard**, as on the dashboard. Questions withdrawn while the app was closed wait at the top of Needs you.
- **The phone's Sessions glance lines up.** The counts (needs you, working, done) centre on the grid of squares, and "+1" for sessions beyond the grid sits on its own line under it instead of pushing the counts down.
- **Needs you on the phone says how long ago each thing was asked.** Each row ends with a muted "5m ago", "2h ago", "yesterday" or the day ("3 Dec"), and an open question, step or request says it after who asked ("docs on server · 5m ago"), in the same words as the dashboard.
- **The phone's Needs you keeps what you answered.** Waiting | Done at the top of Needs you switches to everything you answered, did, decided or dismissed, newest first. Each opens to what was asked, your answer and when, with a box to follow it up with the session that asked; one that has ended is resumed with your words.
- **A new "All caught up" on the phone.** With nothing waiting, Needs you shows the nine squares all green, how many of your sessions are working (with the way to them), and the last three you answered, each a tap from a follow-up.
- **A step reads as a title and its steps.** On the phone, only the first line of a question or step is in the bold display face; a numbered list under it is body text, in the conversation and on Needs you.
- **Opening a run of tool steps moves nothing sideways.** The panel now reaches out past the run's line instead of pushing it in, so its square, words and chevron stay where they were and only the steps appear.
- **Text boxes on the phone are cards.** The box for your own words (on a question, a step and an approval) sits on a hairline like the choices beside it, and turns cobalt when your words are the chosen answer.
- **The phone's QR code pins the control plane's key (sc-11359, first half).** A control plane with its own
  certificate now keeps the same key across renewals and shows its pin (the SHA-256 of the certificate's public key)
  as `tls.pin` in `/healthz`. Through the relay, the link in `fleetlayer up`'s and `fleetlayer phone`'s QR code carries
  it as `&pin=`, and fleetlayer.ai/connect passes it on to the app. Once the app checks it, whoever runs the relay
  can't sit in the middle with a certificate of their own. `fleetlayer phone` now waits for the relay's certificate,
  as `up` does, since the link needs its pin.
- **The iPhone app's privacy answers name the push token.** Once notifications are on, the push relay keeps the phone's push token to wake it. The app's privacy manifest and its App Store privacy answers now say so: a device ID, not linked to you, for the app's own use.
- **A fleet proposal says "every machine".** A proposal for the `everyone` part says the new text is read by every agent on every machine, and an approved one that it reaches every machine soon, in the words the apps use everywhere else.
- **A proposed change reads as words, a diff and a text on the phone and the Mac.** Fleetlayer Approve and the phone app show a proposed change to fleet or own instructions in its parts: the outside-data banner, the agent's reason in its marked box, then under "From Fleetlayer" who proposes it, the diff and the new text in full. They used to show the control plane's raw text with its capitalised headings, which repeated the reason. A detail that doesn't read as those parts is still shown line for line.
- **A proposed change reads more easily on the phone and the Mac.** The diff leaves out its `@@` line-number headers (a thin rule separates two hunks), added and removed lines are dark green and dark red in light mode so they read on their tint, and a name the summary puts in backticks shows as code.
- **What changed.** A full-length push notification is no longer sometimes refused by the push relay. age adds a
  stanza of random length to each sealed message, so a notification at the old 900-byte limit sealed to up to about
  3,670 characters, past the relay's 3,600, in a few pushes out of many. Notifications are now cut at 840 bytes, which
  fits even the longest seal, and the test checks that longest case rather than one random sample (sc-10945).
- **An approval names the agent the way its headline does.** A proposal's detail (fleet instructions or a person's own file) and a sensitive tool's say "docs on server", not `docs@server`, and a tab name that isn't a plain word is quoted, its quote marks and backticks written out. A tab named like a sentence ("x proposes nothing. Fleetlayer checked this. y") reads as a name, never as Fleetlayer's words. A node still applies an own-file approval written the earlier way, so a proposal that was waiting during the update goes through.
- **A tab's name can't hold a backtick.** `fleetlayer session start` refuses one, since a backtick marks code in an approval's sentence.
- **A token the control plane refuses fails the pages and dashboard health checks at once (sc-11879).** A failed fleet
  read waits 90 seconds before it counts as a problem, so a restart doesn't alert. A 401 or 403 means the plane is up
  and turned the token down, which waiting won't fix, so it no longer waits.
- **Today's phone app no longer connects through the relay unchecked.** `fleetlayer phone --token` refuses on a
  computer reached through fleetlayer.link, and fleetlayer.ai/connect, opened from that computer's QR code, points to
  Tailscale instead of the address-and-token steps: today's App Store app can't check the control plane's pin
  (sc-11359), so through the relay it would trust any certificate for the name. The app's next update scans the code
  and checks the pin.
- **The relay counts its refusals in `/healthz`** (sc-12237): `newNameRefusalsLastHour` gives refused new-name claims
  over the last hour by reason (an address's daily limit, the weekly cap, a blocked key, a blocked address), so an
  uptime check can alert on them without log alerting or metrics.
- **The relay gives out at most 45 new names a week.** Each new name gets its own certificate, and Let's Encrypt
  issues 50 a week under one registered domain, so past that every new name's certificate would fail. Now the relay
  refuses a claim once it has given out `names_per_week` (45) in the last 7 days. It answers 503 with the day a name
  frees up and Tailscale as the way round it, warns in its log, and shows `newNamesFullThisWeek` in `/healthz`. A
  control plane that already has a name keeps it (sc-11356).
- **A control plane restart no longer fails the pages and dashboard plugins' health (sc-11863).** After a failed fleet
  read, page chats used to wait for their next regular read, up to five minutes, so a 30-second restart failed the
  plugin's heartbeat for three minutes and alerted. Now a failed read is retried after 5 seconds, backing off to 30
  seconds. Pages and the dashboard report a problem only once reads have failed for 90 seconds, longer than a restart
  takes.
- **Resuming a session that ended long ago no longer needs read of it.** A resume under the session's own tab needs only
  `start` (and `message` for a first prompt), but the control plane forgets a session's tab once its node stops listing
  it, so resuming an older session by its ID needed `read` and `close` of it too, which a role allowed only to start
  that session hadn't. The control plane now asks the session's node for the tab it last had (`link/session_tab`, a new
  link capability `session-tab`) and decides the resume under that name; the session's ID and tab are both checked, so
  a deny on either still holds. An older node is decided as before.
- **A closed session resumed by its ID comes back under its old tab name** (sc-10739): the node forgot a session's tab
  within an hour of it closing, so `fleetlayer session resume <id>` named it "resumed <id>", and messages to its old
  name went nowhere. The node now keeps each session's last tab name in its state folder (`last-tabs.json`, the newest
  5,000), and resume uses it unless another session runs under that name.
- **Quitting Rex isn't a problem any more.** A Rex that isn't open (the plugin never starts one) means no Rex
  sessions, and the node stays healthy instead of reporting that its sessions can't be read, which turned a laptop's
  health check red each time its person quit Rex.app. The plugin's status says so ("Rex isn't open; its sessions will
  be listed when it opens"), and its sessions come back when Rex opens. A Rex that's open but doesn't answer still
  fails, and so does a missing Rex server on another machine (`server:`), whose sessions stay as last known. ([Rex](plugins/rex.md))
- **A say the node didn't answer in time answers 504, not 400 (sc-10531).** `POST /v1/sessions/say` answered a node
  that timed out, or a link that dropped mid-say, as 400 Bad Request, which reads as refused, though the message may
  have been typed. It's now 504 with the node's words. The dashboard keeps the message's ID for a safe retry, and a
  repeat of the ID gets 409 `outcome_unknown` as before.
- **The dashboard and a page's chat seal people's messages** (security, sc-10486, stage 2 of 3). The plugin's own
  node seals each message, with its pictures and files, to the session's node and signs it, so the control plane
  passes it on unread. Turn it on with `say.seal` in the plugin's grants and the plugin in `act_for_people`. The
  session's node takes such a message only from a node anchored at the sign-in service that is the person's own or
  has the same owner, at most 30 a minute for each person. Without the grant, messages go in the clear as before.
  [People's messages](envelopes.md#peoples-messages).
- **People's messages can be sealed to the session's machine** (security, sc-10486, stage 1 of 3). A say can now come
  sealed to the session's node (`sealed` on `POST /v1/sessions/say`), signed by the person's phone: the control plane
  checks who's saying it, where, how big and how often, audits only its size, and passes it on unread. The node opens
  it, checks it's for this session and this message, recent, taken once and signed by a device the sign-in service
  pins for that person, and writes the line naming the speaker itself, never on the plane's word about who owns the
  machine. `says: {sealed: true}` in node.yaml refuses messages in the clear. The apps seal in later stages; leave it
  off until then. [People's messages](envelopes.md#peoples-messages).
- **A 1Password request is titled "Wants a secret from 1Password"** on the dashboard, the phone apps, the Mac approver
  and the command line, in place of "wants to call “reveal”, a tool of the 1password plugin". The items, the command
  and the reason follow below it. Plugin names are spelt as their makers spell them (1Password, OpenBao, GitHub).
- **On Needs you, a request's card lines up with the top of the list** on a wide screen (it started 40px lower).
- **A message sent while a node reconnects waits for it** (sc-11938). Right after the control plane restarted, before
  every node had linked again, `fleetlayer msg send` to a session on one of them answered "node … is offline", and a
  retry a minute later worked. Now a send to a node that answered in the last two minutes waits up to 15 seconds for
  its link and delivers; if it isn't back by then, the answer says it's reconnecting.
- **A session's page opens at once.** The dashboard sends a session's page (and Fleetlayer for Chrome's side panel
  its chat) without waiting for the conversation, which comes from the agent's own computer and took a second or
  more for a session on a laptop. An outline stands where the messages go until they arrive; a conversation that
  can't be read says why, with Try again.
- **A session's page shows when its agent is working, and what it left running.** The dashboard's session page, in a tab and in Fleetlayer for Chrome's side panel, had no sign of an agent at work: now the conversation ends with "Working", how long the turn has run and the command or tool running now, as on the phone, until the turn ends. A turn that ended with a background task still running (a wait in a deploy queue, a watch on CI) said only "Finished"; its status now adds "1 task running in the background", and Details names the tasks.
- **`sign-policy` checks the fleet key against the key log.** Before signing, it checks that the fleet key version the
  control plane served is the key log's newest, against the log this device's monitor checked
  (`fleetlayer plane root key-log check`, which it asks you to run once first). A control plane can no longer keep a
  device on an older fleet key, in which a removed admin still is one, without the log showing it. A control plane that
  serves no key log needs `--unlogged-root`, for one run.
- **The sign-in service's invite page no longer sends today's app through the relay unchecked** (sc-12233). After
  someone accepts an invite, the page used to give the fleet's address, an Open in the Fleetlayer app link and a QR
  code; through the relay, today's App Store app can't check the control plane's pin, and the passkey would sign in
  through whoever held a certificate for the name. The page now asks the control plane how phones reach it, and on the
  relay points to the dashboard and to Tailscale instead. The link carries the pin once the app checks it.
- **The sign-in service believes X-Forwarded-For only when told a proxy is in front** (security, sc-11826).
  `trusted_proxies` is now a top-level setting, defaulting to 0: each connection's own address, for the per-address
  limit on enrolments and the address security events and emails name. Before, it sat under `workload:` and
  defaulted to 1, so with nothing in front a client wrote its own address: it could get past the limit of ten
  enrolments a minute from one address, and choose what its security events recorded. **To upgrade:** behind a
  reverse proxy, set `trusted_proxies: 1` at the top of the sign-in config. Without it, every client shares the
  proxy's address, and ten enrolments a minute between them. A `trusted_proxies` under `workload:` stops the service
  at start, as an unknown setting, so move it.
- **A smaller control-plane database.** GitHub's per-check updates (`check_run`, `check_suite`, `status`), two
  thirds of a busy fleet's events, are kept seven days like `session.status`; a run's result (`workflow_run`) keeps
  the full `event_days`. Closed tool connections are forgotten after 30 days. `/healthz` reports the database's
  size (`database: {bytes, walBytes}`), for an alert on growth (sc-12069).
- **Spinners turn at their own speed with Reduce Motion on.** The reduced-motion rule cut every animation to 1 ms and left the endless ones running, so the Send spinner on Needs you (and the pages' image spinner) spun about 1,000 times a second. Reduced motion now plays other animations once, and never applies to spinners.
- **One agent can't read as "every session" in an approval.** `fleetlayer session start` refuses `*` and `-` as a tab's name, a session whose tab reads like that anyway goes by its ID on its node and is listed as `tab-star` (or `tab-dash`) by the control plane whatever its node's version, and an approval names a `*` tab in quotes rather than as every session on the machine.
- **A subscription that can't start its session no longer fails the control plane's strict health check** (sc-10725):
  `/healthz` lists it among its warnings, since it's one session's setup, not the plane's health. A closed session's
  removed folder had turned `/healthz?strict` red for ten minutes. And a start that finds the session's folder gone
  now turns that subscription's starting off, rather than failing at every event: the subscription stays, `/healthz`
  warns for a day, and `fleetlayer subscribe … --start` turns it back on.
- **A session only its session manager lists still has its transcript read.** A Claude Code session too old for the
  Claude Code plugin to list it (no messaging socket in its registration) was still listed by herdr, so it showed in
  the fleet, but `fleetlayer transcript` and subagent reads refused it ("has no harness plugin that knows its
  transcript") until the session was restarted on a newer Claude Code. The node now asks its harness plugins for that
  session's transcript by its ID, as it already did for a session that had ended (sc-11938).
- **`fleetlayer up` adds nothing to a machine that's already set up.** On a node whose node.yaml existed (one written
  by configuration management, say), `up` appended a `gateway:` line, wrote gateway.yaml and started a gateway nobody
  asked for, and on a node.yaml without a `control:` section it started a control plane too. Now it runs only what the
  machine's files name: the gateway when node.yaml names it (or gateway.yaml is there), the control plane when node.yaml
  links to one here (or its settings are here). `fleetlayer up --gateway` adds the gateway when you want one. A fresh
  setup still gets everything.
- **Nodes update themselves without GitHub's API.** The update check asked api.github.com, whose unauthenticated
  limit is 60 requests an hour per address, shared by everything behind the same NAT. A fleet's nodes, all checking
  at the same second, ran into it and stayed on a day-old build, with nothing to say so. The check now reads:
  - the latest release from where github.com's `releases/latest` page redirects;
  - main builds from the releases feed;
  - each release's files from their download links;
  - main's history from a small clone it keeps, when git is installed (only without git does it still ask GitHub's
    compare).

  Each node checks at its own random moment in the interval, retries a failed check within minutes, and reports a
  problem in its heartbeat once checks have failed for a whole interval.
- **A webhook delivery the database is too busy for gets a 503 that says so.** When every database connection was
  held, a delivery waited for one past the sender's own timeout (10.5 s, past GitHub's 10) and came back as an empty
  500, and a database error answered 200, losing the delivery. Now the endpoint waits at most 5 seconds, then answers
  503 with why and `Retry-After`, so senders that retry do and GitHub's failed deliveries can be sent again; counting
  the delivery on its endpoint no longer holds up the answer (sc-10629).
- **Two slow control plane reads are fast.** Telling a cancelled run's commit that a newer push took over read every
  CI event's body once per commit of the day (2.3 s on a production copy with 265,000); it now reads only the last
  hour's runs of the branch, by their subject (0.15 s). `fleetlayer events` for a session that hadn't read its events
  parsed a week of deliveries; it now looks for the session's name first (sc-10629).
- **A bot rewriting its comment no longer wakes a pull request's subscribers.** A bot's edit of a comment on an issue
  or pull request (a CI or review bot keeping its status comment current) reaches a subscription only with
  `fleetlayer subscribe --bot-edits`; its new comments, and a person editing its comment, come as before. The edit is
  still stored on the channel ([Events](events.md)).
- **Builds take turns where they collide.** A machine short of room with two or more sessions working on it, and no
  lease for it, offers **Let them take turns** on its card in the dashboard's Machines page. One tap adds a one-slot
  lease kind named after the machine and tells the sessions working there to run their builds with `fleetlayer lease
  run <machine>`; **Stop** on the same card takes it away. The leases plugin keeps these in its state file, never your
  settings, and takes `turns` from people and agents ([leases](plugins/leases.md#builds-that-take-turns)).
- **Hosted cells' key logs can be listed with witnesses without counting the cells.** With `key_log_pool` set, the
  provisioner makes key log keys ahead of the cells that use them and serves a `logs/v0` list of them at
  `GET /v1/key-logs` for witnesses to read: padded to a floor, grown in whole blocks, sorted by origin and never
  shrinking. A key is checked unused at every witness before a cell gets it, and one found used burns the pool.
- **No stray blank tab when an agent opens its first tab.** Fleetlayer for Chrome gives each agent a blank tab to start in. An agent that opened a new tab first (`browser_tabs` `new`) used to leave that blank tab beside its real one; now the blank tab closes once the new tab has joined the agent's group.
- **Fleetlayer for Chrome's side panel starts with setup.** On a new install, clicking the extension's icon opens
  **Set up Fleetlayer for Chrome**. Step 1 is your browser tool token, with a **Copy** button; step 2 is your
  dashboard's address. Once an agent has connected with the token, the panel stops leading with it, and **Browser
  tool token** at the bottom of the panel shows it again, with **Rotate token**. The token used to be only on the
  "Agents using this browser" page.
- **Copy gives the bare token.** It used to copy `PLAYWRIGHT_MCP_EXTENSION_TOKEN=<token>`, which the guide's paste
  step saved into the token file as it was, so every agent connection asked for approval. The node and the cookies
  plugin now accept either form.
- **`token_file:` on the browser tool.** In node.yaml, `token_file: ~/.config/fleetlayer/browser-token` names the
  token file. It replaces `env_files: { PLAYWRIGHT_MCP_EXTENSION_TOKEN: … }`, which still works. The cookies plugin
  looks for `~/.config/fleetlayer/browser-token` first.
- **The extension no longer says Playwright.** Its pages, its messages and what it copies say Fleetlayer.
- **Closing a session no longer hides what waits on you** (sc-11052). `fleetlayer session close` refuses while the
  session's last message asks you something, asks you to look or decide, or hands you a page or a link, and you haven't
  answered since, quoting it. The session asks it with `fleetlayer ask` first (its questions stay after it closes), or
  `--force` closes it anyway. Every way of closing through Fleetlayer checks it; the node's own closes (restarts,
  account switches, a role window's end) don't.
- **Codex rows name their model.** A Codex session in the dashboard's session list shows its model, or "Codex" when it reports none; every group on the Models tab says "Change settings".
- **Confirm every waiting node with one passkey sign-in** (sc-11680). A node whose key isn't confirmed at the sign-in
  service asks by itself every ten minutes, so it stays waiting instead of lapsing after 15 minutes. The sign-in
  service's `/workload/confirm` lists every node waiting. The ones whose key matches the key they use with the control
  plane come ticked, and one button confirms them all. A node's health names that page when its key has waited for
  more than two hours. The sign-in doc now says which nodes to confirm: every node with a sign-in service.
  The control plane's word ticks a row only where the sign-in service trusts it (untrusted by default for a hosted
  plane's address), and never a new key for a node already confirmed. A waiting request lapses a day after it was
  made; the page counts requests in other names, and a node refused a place says so in its health.
- **`fleetlayer admin approvals` speaks the same words as the apps.** Approving or denying prints the request's own
  sentence ("Denied: release on studio wants to call “reveal”, a tool of the 1password plugin on secrets. (ap_1)"), where
  it printed the rule's terms ("Refused ap_1: release@studio may not call tool:…"); a person's answer is "Denied", as
  on the Deny button, and "Refused" stays for access control's own refusals. `list` names who wrote an agent's words
  the same way ("written by release on studio", "written by the machine build"). The rule's terms are still on their
  own line, for writing a rule.
- **The dashboard's pages no longer wait on the control plane.** A page shows what the dashboard last read for its
  viewer and reads again in the background, so a slow control plane can't hold it up (Needs you took 5 to 10 seconds
  whenever its last read was more than three seconds old). After an action a page waits at most six seconds for the
  read that shows it, and a control plane restart no longer blanks a page: failing reads keep the last good one for 30
  seconds. Every page answers with a `Server-Timing` header, and a slow one is logged ([Dashboard](dashboard.md#what-it-reads)).
- **The dashboard opens sealed summaries through its own node** (sc-10505). With the two settings that let it read
  sealed conversations (`transcript.read` granted in node.yaml, and the policy naming it in `act_for_people`), a
  signed-in person's sessions show the summaries sealed to the dashboard's machine instead of "Sealed", through the
  node's new `_fleetlayer.dev/summaries/open`, as `fleetlayer fleet` opens them. The node checks `act_for_people` with
  the control plane's new `link/act_for` (a yes kept five minutes, audited once a day per person). Summaries the
  machine isn't a reader of still show "Sealed".
- **The dashboard's sidebar has seven entries.** Overview, Needs you, Sessions, Events, Machines, Usage and People; the
  rest are tabs inside them (Models and Managers under Sessions; Capacity, Leases, Services, Sync, Architecture and
  Readings under Machines; Teams, Guests, Rules and Access under People). Every page keeps its address, and a tab bar
  under the entry's heading switches between them, with the arrow keys too.
- **The device passphrase stays at the terminal.** `fleetlayer plane chain start`, `add-device` and `approve`, and `fleetlayer plane root sign-policy`, always ask for it there. `FLEETLAYER_DEVICE_PASSPHRASE` now works only for tests, beside `FLEETLAYER_TEST_INSECURE_PASSPHRASE=1`, with a warning each time, so it can't be left set where agents run: with it, an agent running as you could have added a device of its own to your chain.
- **The fleet key's pages say "fleet key" and "control plane".** "Plane root and recovery kit" is now "Fleet key and
  recovery kit", and "Plane identity" is "Control plane identity", matching the app's Recovery kit screen. Links to
  their old section anchors still land on the right section.
- **A person's fleet read is three times faster.** `GET /v1/fleet` as a person (the dashboard, the phone) and a node's
  fleet made a few hundred access decisions and re-read the policy and the directory before each: 5,400 SQL
  statements and 140-180 ms on a quiet copy of a 90-session fleet, and seconds on a busy control plane. A request now
  decides on one view of them, read once: about 500 statements and 45 ms, with the same answer.
- **A full machine can't be chosen in New session.** On the dashboard and the phones, a machine with no room is still
  listed as "(full)", but greyed out, because a start there is refused until it has room. A link that names it still
  opens the form, saying why.
- **Every command's `-h` fits an 80-column terminal** (sc-11434). Each subcommand and flag gets one line, its
  description's first sentence, and `--help` still gives the whole of it. A usage line too wide wraps between
  arguments, and `[env: …]` notes moved into the full description. A test walks every command's `-h`, so a new line
  past 80 columns fails CI.
- **A Claude Code session with its own config folder is listed once.** A session started with `CLAUDE_CONFIG_DIR`
  pointing somewhere else showed twice on a herdr node: by its session ID, and as a bare pane, because herdr couldn't
  read its ID. The herdr plugin now names such a pane by the Claude Code session in its foreground, from Claude
  Code's session registry, when that folder's `sessions/` is linked to the default one (`~/.claude/sessions`).
- **Joining with a code says what happens.** The phone asks "Add this phone to dana's devices?" in place of "Join this chain?", both steps offer a plain Cancel (no red Stop), and the code box's hint reads "From your other device".
- **A control plane answers while it logs its old key log again.** On the first start after the key log's second
  version, re-logging the old log's rows ran before the control plane listened, with a full read of the audit log
  for each row, so a control plane with a large audit log was unreachable for a while. It now runs in the background
  (the key log takes no new record until it's done), and an index makes each lookup quick.
- **No admin can vouch for the key log key of a control plane with no `key_log_key_file`.** That key is derived from
  a public value, so `fleetlayer plane root key-log` refuses it and nodes ignore a binding for it. Give the control
  plane a key file first.
- **A control plane with no `key_log_key_file` says so on its health,** as a warning: no admin can vouch for its key
  log key, so nodes don't check signed records against the log until it has one.
- **Members set up a device to approve with** (sc-10502). The Fleetlayer Approve app and the phone's approver key were
  refused for anyone who wasn't one of the fleet's admins, though a member's own agents' requests go to them. Now anyone
  enrols a key for themselves, with the same passkey and fingerprint check, and it decides only the requests that go to
  them.
- **A plugin's `_fleetlayer.dev/message/send` takes `refuseIfBlocked` and `repeatKey`**, camelCase like every other
  message; they were `refuse_if_blocked` and `repeat_key`. A plugin written against the protocol (not Fleetlayer's
  own, which share its types) renames them.
- **Small corrections:** `fleetlayer-control person add` says it adds role `automation`; the internals page shows the
  questions model's diagrams; the phone app's README says the Kotlin Multiplatform app is the one in the App Store.
- **A move that's undone checks the component came back.** When `fleetlayer move` fails and starts the component on
  this machine again (or `--rollback` does), it now waits until it's healthy here before saying it runs here again. One
  that can't start (its port taken while it was stopped, say) is reported, with where its log is, instead of
  "It's running here again" over a component that had exited. The gateway's health check also works for a gateway
  with a `domain:` of its own, which it used to answer "not a host this gateway serves".
- **Every item on Needs you has a box to write to its agent.** A step to do (`fleetlayer ask --done`), a yes or no
  and a choice used to take your own words only when the agent allowed them, and a request for approval had none.
  Now every question takes them (no agent can turn it off: `--no-other` and the form's `other` are gone), a
  prompt's "tell it what to do instead" box is open from the start, and a request or a prompt with no box of its own
  gets one that sends a message to the session behind it. It's how you redirect an agent from your list. "Can't do it
  yet" is gone from the dashboard and the terminal's question band: write in the box instead. The rule is in
  DESIGN.md, so it can't come back.
- **Needs you keeps your place.** Coming back to the tab or window, or any live update, used to open the first item
  again, because the page refreshed without the one you had open. Now the address's `?item=` is kept by every
  refresh, with the scroll position and anything typed, and when the open item is answered elsewhere (or by you) the
  next one below it opens, never the first. A browser check in CI fails if it ever jumps again.
- **Answering on Needs you moves straight to the next item.** An answer, Done, Approve, Deny or words sent to the
  agent show a spinner on the button until it's taken, then open the next one, below it in the list, else above, with its box ready to type in. It never sits on
  the answered item or goes back to the first, and Cmd+Enter works the same as the button. With nothing left the list
  says "All caught up". A refused answer stays on its item with why and your words. Send is now a round arrow inside
  the box, shown once there's something to send.
- **The Send spinner is calm.** It spun frantically because every live update took the card out of the page and put
  it back, starting the spinner over, and an answer sets off several updates at once. Now the page waits for the
  answer before it updates, and the spinner is a small, slow quarter arc.
- **Needs you is instant, with a filter bar.** Every item's card comes with the page, so a click on a row opens it
  at once, with no request; the live stream keeps the list current (items added, changed, answered elsewhere or
  gone) without moving your place. Once an answer, Done, Approve, Deny or a message is taken, the next item opens
  without a page load. A bar above the list filters it:
  All, Questions, Tasks or Approvals, and Anywhere, Away from desk or At my desk, read from what an item says it needs
  (your desk, Touch ID, 1Password, the browser), each marked on its row. On a phone it starts on Away from desk. The
  filter is in the address.
- **A lost connection reads "Reconnecting…", quietly.** The live view tries again after a second, then 2, 4 and 5,
  and says "Unreachable" only after 30 seconds without a reply.
- **A new homepage.** fleetlayer.ai now leads with "The missing layer for your fleet of AI agents.": each agent owns a job, work
  reaches the agent that owns it, and every section shows the product working (real dashboard, phone and accounts
  screenshots, the agents on your machines, a shared conversation). The waitlist, the usage forecast, approvals,
  safety and the architecture diagrams all stay, and the page ends on the setup prompt. The product pages share its
  rounder buttons and the nav's hover.
- **`scripts/on-dev` builds on a pool member its checkout's copy of the host list predates.** A `.dev-host` copied
  into a checkout before a machine joined the pool had no line for it, so on-dev handed that machine's free slot back
  and queued on the full ones instead. It now takes the shared `~/.config/fleetlayer/dev-hosts` line for it, and says
  so.
- **Approving with a passkey takes one touch.** Approve with passkey opens the sign-in service's page, which asks for
  the passkey at once. The passkey is the approval, and you're back on Needs you at the next item. Before, it took
  three clicks. A 1Password reveal now reads as which items, to run what, where and why, with the set's hash and
  full paths under Details. The approval page no longer lets long names run out of its card.
- **A change to your own instruction file comes to you** (sc-11684). An agent's proposal for a person's own file
  (`own:<name>@<node>`) went to the fleet's admins, though the machine holding the file writes it only with that
  person's own device's signature, so a member's could be approved by nobody. Now it goes to the file's owner, admin or
  not, and a proposal for a file whose owner isn't in the fleet is refused.
- **The dashboard's `Server-Timing` says where a slow page's time went**: besides signing in and the snapshot, the
  page's own reads (events, readings) and drawing it, and the log line for a slow page names its path. A person's
  newest events (`GET /v1/events` with no cursor, the Overview and Events pages) are decided on one view of the policy
  and directory, as `/v1/fleet` is.
- **Pages serve a built static site** (sc-9192). A folder inside a page (`…/blog/post/`) shows its `index.html`, and
  one named without its slash is redirected to it. A page with an empty `.nojekyll` at its top serves its `_` folders
  (Astro's `_astro/`), which stay private everywhere else, and `fleetlayer pages push` sends them. Scripts still
  never run in pages: a site that needs them is an app.
- **In dark mode, the phone fills its buttons with a deeper blue,** so their white words read clearly, as on fleetlayer.ai: Approve, Done, Send answer, the send arrows and a ticked box. Links and blue text keep the lighter blue.
- **The phone's message box holds its send button.** The box and the round send button are one pill, as in Claude's and ChatGPT's apps; as the words grow, the button stays on the last line. Stop, while the agent works, stays beside it.
- **The phone's conversation sets tool steps apart.** A run of steps is one grey line with a small grey square ("Ran 3 shell commands · 2m"); opened, the line and its steps sit together in a quiet panel. While the agent works, three blue squares pulse beside "Working · 12s", counting up. The title bar says which machine the session runs on, and "working" or "needs you" in words beside it.
- **The phone's Machines tab shows each machine as a card:** its online dot, a square for each running session in its state's colour (twelve, then how many more), and how many need you, are working, are done or idle. Offline machines sit last, faded, with when they were last seen.
- **In a conversation on the phone, your own messages are solid blue bubbles with white words** (links underlined), so they stand apart from the agent's plain text at a glance. Messages from other people stay grey.
- **A question's choices on the phone are cards with a radio circle** (a box to tick when several can be picked), on a hairline, outlined in blue once picked, with a "Recommended" pill on the one the agent suggests. The question itself is in Space Grotesk.
- **The phone app takes fleetlayer.ai's look.** Titles are set in Space Grotesk and text in Inter, cobalt is the one
  accent, and a session's mark is one of the logo's squares in its state's colour: cobalt while it works, amber with a
  hand when it needs you, green with a tick when it's finished, grey when it's read, with pause bars when it's muted or
  stopped. Status marks you've recoloured keep your colours. This is the first step of the phone's redesign; the
  screens follow one at a time.
- **The phone's Sessions screen opens on the fleet at a glance.** One square per running session in its state's colour, then how many need you, are working and are done, in the homepage's display face. Under each session's name is what it's doing (the fleet's summary line) where the folder was, rows lose their chevrons, and a machine's heading has a dot that says whether it's online, with its session count at the edge.
- **Amber words are a deeper amber,** readable on the light background; bright amber is kept for squares and bars. The tab bar's badge is amber too.
- **At large text the tab bar shows its icons alone** rather than labels that run into each other.
- **An empty approvals list says "All caught up",** the same words as everywhere else.
- **The phone's Settings in three groups.** This phone (approving from it, notifications, crash reports), Your fleet (your fleets, the recovery kit, adding a fleet or this phone) and Appearance, each row with a tinted icon tile as in the iPhone's Settings. "Expand tool calls" is now "Show tool steps", "Disable all animations" is "Animations" (on unless you turn it off), and "Show conversation details" moved to a conversation's own menu. Disconnect is now Sign out, at the bottom.
- **The phone's switches are cobalt, and This phone sits as far below the title as the other Settings groups.** Settings' switches used green, the only green control left in the redesign; they now use the app's one accent.
- **The phone's Usage tab opens on one big number,** the share left this week, with a meter and an amber line when it runs out early ("Runs out Wed 5:41 AM, 3 days early"). How fast it's going is one quiet line under it, the chart is gone, and each account is a card with a thin meter per limit that turns amber close to its end.
- **On the phone, everything that waits on you has a box to write in.** A step's box is always open, with Send for
  words alone and Done for done, with words or without; "Can't do it yet" is gone. Every question in a form takes
  words too, whatever the form says, and an approval has a box that writes to the agent that asked without deciding.
  The words stay in the box, with a spinner, until the control plane takes them.
- **The phones' Usage tab comes with a second Claude account.** The iPhone and Android apps read the fleet's accounts
  once when they connect and show Usage from the second, as the dashboard does; a newcomer's tab bar has one tab fewer.
  A saved place on Usage opens there once the tab is back.
- **The dashboard's Usage page joins the sidebar once there's a second account to compare.** With one Claude or Codex
  account, the sidebar leaves it out (its address still works); from the second, Claude, Codex or any harness whose
  node reads its usage, it's there. A newcomer's sidebar has one item fewer.
- **Take an approval back before it runs out** (sc-10504). An approval given `for: 365d` (a lease's mail filter, say)
  no longer has to last the year: the dashboard's Access page lists the **Standing approvals**, each with **Revoke**,
  and `fleetlayer admin approvals list --held` and `approvals revoke <id>` do the same from the command line
  (`GET /v1/approvals?held=1`, `POST /v1/approvals/<id>/revoke`). A revoked approval lets nothing more through and never
  renews; the agent's next use asks again. Whoever decides such a request may revoke it, with no passkey (it only takes
  rights away). Each revoke is in the audit log and is an `access.revoked` event on the `access` channel.
- **A `claude` an agent starts from its own shell no longer takes over the agent's tab** (sc-11054). The new process
  inherited the pane's `HERDR_PANE_ID`, so herdr named it as the tab's agent: the node took the agent's session as
  renamed to it, sends to the agent failed, and once a coordinator closed the real session because of it. The herdr
  plugin now goes by the Claude Code session in the pane's foreground for every session herdr reports, as it already
  did for background sessions, asking each pane once per reported session. Such a session's reports and its exit
  leave the tab's session alone.
- **Short fixed choices are segmented controls.** An invite's Role (Member, Admin) and how long something is shared
  for are one row of segments instead of a dropdown: every choice in sight, one click, and the arrow keys move between
  them. How long reads the same everywhere, labelled "For", shortest first and "No end" last: a session's share (An
  hour, A day, A week, No end; the phones say "No end" too) and a page's share with a person or by link (A day, A week,
  30 days, No end).
- **Text on the accent blue is white in dark mode too.** Primary buttons on the dashboard, pages and the AI auth hub
  were light blue with dark text in dark mode; their fill is now a step deeper, with white text.
- **A message sent while the control plane restarts no longer fails with "couldn't ask the control plane whether
  session names are sealed".** A node goes by its last welcome, which says whether the plane seals names (the plane
  decides that when it starts), instead of asking again for every send. A plane that comes back sealing still stops
  anything worked out with a name in the clear.
- **A session page's heading names the session the way every other row does:** "api-refactor" with "on workers" in
  grey, instead of "api-refactor@workers". The address is still there on hover.
- **A node's shell is the parent only of sessions it starts on its own node.** A session a shell (`-@<node>`) starts
  on another node has no parent, so the `children` rule no longer gives every process of that node's user close and
  read of it. A rule naming the shell grants those where they're wanted.
- **The dashboard's Machines entry is now Fleet.** It holds what the fleet is made of: Machines, Capacity, Services,
  Sync, Architecture and Readings. Leases opens from Capacity's "Waiting for room" (All leases) instead of taking a tab
  of its own, and keeps its address. The sidebar stays at seven entries. On a phone, an open Needs you item takes the
  whole screen, and the list alone marks no row as chosen.
- **Needs you's list and card scroll on their own.** On a wide screen the page stays still: the list and the open
  item each scroll inside the window, and the wheel moves the one under the pointer, so a card of long questions
  scrolls to its last one without moving the list. After an answer the list keeps its place, and the next row is
  scrolled into view only when it's out of sight.
- **A node's Restart sessions can be stopped while it runs** (sc-10491). Whoever started it gets **Stop** beside the
  progress on the dashboard's Machines page, and "Stop restarting" on the node's heading on the phone. The session
  being restarted finishes coming back, no other starts, and the progress then says "Stopped after 2 of 5". Before, a
  roll couldn't be stopped, and another one on that node was refused until it ended, up to 16 minutes per busy
  session. An admin can stop anyone's with `DELETE /v1/nodes/restart?node=<node>`.
- **A node's self-update replaces every binary a release ships.** `fleetlayer-mail`, `fleetlayer-plane-signer` and
  `fleetlayer-cells` were left out, so they stayed at the version first installed; `install.sh` left out
  `fleetlayer-cells`. A test now checks that the node's list matches the release workflows' and the installer's.
- **VisualCI's webhooks have a built-in reader:** a project's `build.waiting` and `build.completed` deliveries become
  `visualci.build.*` events about `<project>@<branch>`, and an endpoint with a signing secret checks VisualCI's
  `X-VisualCI-Signature-256`, refusing unsigned or mismatched deliveries ([Events](events.md)).
- **Add a device to your chain with a code.** `fleetlayer plane chain add-device` prints a code. On the new device, `fleetlayer plane chain join` takes that code and shows three numbers, which you type on the first device. That device then shows a confirmation for you to type on the new one. Only then does it sign the link adding the new device's key, and the new device proves the link. The plane relays the messages (Matrix's `m.sas.v1`) and can't put a key of its own on your chain. Off unless `device_chains: true`. See [Device chains](device-chains.md#add-a-device).
- **A node that the sign-in service keeps refusing is named on its own in the health check.** One node's lookup
  failing on every pass made each node's heartbeat read "hasn't checked the fleet's nodes for N minutes", though every
  other node was being checked. Now the heartbeat names the nodes that have failed for two hours, and when the cause is
  the checking node's own key not being confirmed, it says to run `fleetlayer identity enrol`.
- **The phone app pairs from a QR code** (sc-11018). Scanning the code `fleetlayer up` prints opens the app on
  "Connect to laptop.tail1234.ts.net?". The headline is the whole address as it will be used, since any page can open
  such a link. Connect trades the link's one-time pairing code for this phone's place in the fleet, with no sign-in
  service. The app reads the code from fleetlayer.ai's connect link and from its own `ai.fleetlayer.mobile:` link. A
  link never connects by itself, and one that names the fleet or the code twice is refused.
- **A request waiting for approval says who decides it and where.** The refusal an agent gets now names who decides the request and where they can approve it: the Fleetlayer app's Approvals tab, plus the sign-in service's passkey page on a plane that has one. When nobody who decides has a device that can approve yet, it says so and how to add one.
- **Approvals say who asks in words.** The phone app and the Mac Approve app show a request's "Asked by" the way the
  control plane puts it (`askedBy`, beside `from`): "The machine laptop" for a call the node made as its own user (the
  node itself, or a session with no tab to act under), in place of `-@laptop`, and "The session “planning” on server"
  for a session. A control plane that doesn't send it still shows `from` as before.
- **Every place you approve shows the request itself.** The approvals page now states the rule that every place you approve follows: the request is fetched by its ID, its details are shown next to Approve, and there's never a bare yes. So a misleading message around a relayed link can't change what you approve.
- **Approve from a device on your chain.** `fleetlayer plane chain approve <request> --url <plane>` (and `deny`)
  decides a request with this device's key on your own chain, after showing you exactly the fields it signs
  (`fleetlayer chain approval decision v1`, bound to the plane, its root and your chain). Revoking the device ends its
  decisions, and what it approved, at once. The phone and Mac apps follow.
- **`chain_approvals: true`: approvals only from people's chains.** On such a plane (hosted planes turn it on),
  approving is done from the command line until the apps follow. Tokens, approver keys, the dashboard,
  `fleetlayer-control approvals approve` and `role activate` only refuse; the access policy changes only by signed
  versions; each request is decided on its own person's chain; sign-in tokens stop working; and approve and delegate
  tokens handed to agents stop approving: use a policy rule instead. Once on, it stays on. Every approval's audit entry
  carries its signature and the chain head it was checked against.
- **Docs: asking each time for a whole run's 1Password access.** The 1Password page and skill show how to grant a service-account token "ask each time" for tools that need an account, not a few values (`op inject`, `op item create`, the Terraform provider writing items), with the two gotchas in the scripts.
- **`fleetlayer ask` no longer sends a mistyped subcommand to the person.** `fleetlayer ask list` asked the person a
  question reading only "list". A question that's one word with no question mark is now refused, naming the real
  subcommands, and `fleetlayer ask list` is an alias of `fleetlayer ask status`.
- **An agent marks the option it recommends, never numbers it** (questions plugin). `--recommend` counted options from
  1 while a form's `recommended` counted from 0, so an agent that wrote `"recommended": 1` for the first option showed
  Recommended on the second. In a form (`fleetlayer ask --form`, the MCP `ask` tool's `form`) the option now carries
  it, `{"label": "eu", "recommended": true}`, and a numbered `recommended` is refused with how to write it.
  `--recommend <n>` still counts from 1. What a form stores for the apps is unchanged.
  `--recommend 1` on a yes-or-no question marks Yes, as before (`ask_form` writes out its Yes and No).
- **`scripts/build-images` no longer gives up on a build that has to wait for a slot.** The background build tied its place in line to the script that launched it, which exits at once, so the request left the line four seconds later and the build never ran (the auto-deploy then waited on it for good). It's now tied to itself.
- **The cell manager fails cells over from a lost node by itself.** It used to wait for `fleetlayer-cells failover`.
  Now a node that has been NotReady or gone for `failover.after_secs` (120) has its cells restored from their replicas
  on the nodes left. When more nodes than `failover.max_lost_nodes` (1) are lost at once, it moves nothing, since that
  may be a partition. It fails over at most `failover.max_cells_per_hour` (50) cells. Lost nodes and held guards fail
  the new `heartbeat.nodes_url` heartbeat, and a stopped watcher fails the manager's `/healthz` ([Many control planes
  on one cluster](cells.md#failover-from-a-lost-node)).
- **Deleting a cell through the provisioner.** `DELETE /v1/cells/<name>` with `{"reason"}` stops the cell at once and
  sets `purge_at`, 30 days after its earliest standing suspension and at least a day away. `POST
  /v1/cells/<name>/undelete` brings it back until the purge begins. The provisioner still can't delete anything.
- **The purger** (`fleetlayer-cells purge`, installed with a `purger:` section) deletes a deleted cell's namespace,
  replica and Cell when it's due. It runs under its own ServiceAccount and admission policy: it deletes only namespaces
  the manager has labelled for a deletion, waits a day after it first sees each deletion, stops past `max_per_day`
  deletions in a day (holding every cell of the burst) until a person confirms, tells `notify_url` of each step and
  pushes `heartbeat.purger_url`.
- **A cell failed over onto a node that's then lost moves again.** The watcher's once-an-hour rule held back every
  cell it had failed over within the hour, so a cell moved onto a node that was lost next stayed there until a person
  moved it. It now holds back only a cell still on the node it left (a failover that failed), and writes that node on
  the Cell (`fleetlayer.dev/auto-failover-from`).
- **The hourly failover cap counts moves.** A cell failed over twice in an hour counted once, since each failover
  replaced its timestamp, so a node lost after another could move more cells than `failover.max_cells_per_hour`. The
  watcher now keeps the hour's failovers of each cell (`fleetlayer.dev/auto-failovers`) and counts every one.
- **Each hosted cell can serve HTTPS itself.** With `tls:` in the cells' settings, every cell gets a certificate of its own for `<cell>.<zone>` and `<cell>.hooks.<zone>`, and `create` adds a Traefik passthrough route (`IngressRouteTCP`) for exactly those names, held to them by an admission policy. The provisioner answers each cell's `api_url`. A few names (`hooks`, `dash`, `www`, `api`…) are reserved and can't be cells' names. See [Many control planes on one cluster](cells.md#https-in-each-cell).
- **Hosted cells' key logs can have witnesses.** The provisioner's `key_log_witnesses` reaches every cell: it writes the
  list into the cell's `plane-settings` Secret when it makes the cell and keeps it in step at each renewal pass, and the
  cell's control plane reads it at start through the new `key_log_witnesses_file` setting (any plane can use it in
  place of `key_log_witnesses`). A running cell takes a changed list at its next restart.
- **Device chain links are in the key transparency log.** Every link the control plane takes is logged as a key leaf
  (its chain, number and hash) in the same transaction, so a link that can't be logged isn't taken.
- **A node joins a person's device chain by invite.** `fleetlayer plane chain invite-node` turns a node's join token
  into an invite with a key only the person's device and the node know; the node sends its card tagged under that
  key, `fleetlayer plane chain add-node` checks the tag and signs the node link, and the node checks that link against
  its invite before it proves it, once. New link methods `link/chain_card` and `link/chain_node_proof` (capability
  `chain-invite`), and new routes `GET /v1/chains/cards/<ID>` and `POST /v1/chains/pending`.
  [Device chains](device-chains.md#a-node-joins-your-chain).
- **Chat with an agent beside its tab.** Click Fleetlayer for Chrome's button on a tab in an agent's group and Chrome's
  side panel shows that session from your dashboard: its conversation, the box to write to it, and its questions,
  answered there, including the **Done** step an agent asks when it hands you the tab to sign in. The node tells the
  extension which session each browser connection is for, so the right session opens even when two machines have one
  of the same name. The dashboard lets that extension alone frame the panel's pages only; every other page keeps
  `X-Frame-Options: DENY`, and approvals open in a tab of their own. [Fleetlayer for Chrome](chrome.md)
- **Fleetlayer for Chrome.** Fleetlayer's own Chrome extension, a fork of Microsoft's Playwright Extension, in
  `apps/chrome` and as `fleetlayer-chrome-<version>.zip` in each release. It does everything the Playwright Extension
  does and takes its place under the same ID, so Playwright MCP connects to it unchanged; its pages name each agent by
  its session and use Fleetlayer's look. Install it with Load unpacked ([Fleetlayer for Chrome](chrome.md)); the chat
  with an agent beside its page and inviting an agent to a tab come next.
- **Give an agent one of your tabs.** On a tab of your own, Fleetlayer for Chrome's side panel offers **Invite an
  agent to this tab**: pick one of your running agents (type any words of its name or computer to narrow the list) and the tab joins its tab group, the agent gets a message from
  you with the tab's address and title, and the panel opens its chat. An agent not using the browser yet finds the tab
  waiting in its grey group and takes it with its next browser call. [Fleetlayer for Chrome](chrome.md#give-an-agent-one-of-your-tabs)
- **A session's page names it the way every screen does:** its name, then "on <computer>" in grey ("deploy on
  edge"), in place of the `deploy@edge` address.
- **`fleetlayer --help` fits one screen.** The commands come in four groups (Start here, Everyday, Your fleet,
  Admin), one line each; `fleetlayer help --all` lists every command the same way, and
  `fleetlayer <command> --help` still gives a command's whole description. The control plane's commands are now
  `fleetlayer admin …` (`fleetlayer admin acl show`, `fleetlayer admin node add server`), which runs
  `fleetlayer-control` with the rest of the line; `fleetlayer-control` itself works as before, and the docs use
  `fleetlayer admin` throughout.
- **`fleetlayer plane root init` sets up a plane that waits for its owner,** as the phone app does. A hosted cell's
  plane no longer needs the app: `init` sends the plane signer's recovery key (derived from this run's kit) with the
  setup code, checks the card, and makes the root with the same code and kit. A run that stops midway finishes with
  the same key when you run it again.
- **Each everyday command's `-h` is short, with examples first** (sc-11389). `fleetlayer session -h`, `msg`, `ask`,
  `watch`, `subscribe`, `lease`, `up`, `fleet`, `find` and `pages` open with a few examples, then one line for each
  subcommand and flag; `--help` still gives every description in full, and `--json` and `--socket`, which every
  command takes, are named once in `fleetlayer help --all`. Messages and hints that named `fleetlayer-control
  <command>` (the dashboard's, the approval and egress hints, the phone's sign-in screen) now say `fleetlayer admin
  <command>`.
- **fleetlayer.ai/connect** (sc-11018). The QR code `fleetlayer up` prints leads here. On a phone with the app, iOS
  opens the app on it (the site now serves `apple-app-site-association` for `/connect`, made at build from the
  `APPLE_TEAM_ID` repository variable). On one without the app, the page offers the App Store, then "Open in
  Fleetlayer". The pairing code stays in the address's fragment, which never leaves the phone, and the page carries no
  analytics.
- **A control plane can be reached through the relay** (sc-11018). `fleetlayer admin relay claim` gets its name
  (`<label>.fleetlayer.link`), and `tls.relay` in `control.yaml` keeps a tunnel open to the relay that carries the
  name's connections to the control plane's own TLS listener. `/healthz` shows the tunnel and reports the plane
  degraded after ten minutes without it ([The relay](relay.md)).
- **The command line says "control plane" and "fleet key".** Help, prompts, errors and the recovery kit's text no
  longer say "plane" or "plane root"; the kit printed by `fleetlayer plane root` matches the app's word for word.
  The guests page says "public join links" in place of "doors", and promotion messages say "the control plane". Command
  names are unchanged.
- **The dashboard says "control plane" and "Recovery kit".** Its guests page, its promotion messages, the page that
  pairs a browser (now Settings, Recovery kit, Browsers in the app) and the page shown before your fleet's admin
  devices can sign in no longer say "plane" or "plane root".
- **The docs say "control plane", never "plane", and "fleet key", never "root".** Every page and skill now names the
  control plane in full and calls the plane root the fleet key, as the phone app does (its recovery kit keeps the
  fleet key). Command names, such as `fleetlayer plane root`, stay as they are for now.
- **The phone apps and Fleetlayer Approve style an approval's sentence the way the dashboard does.** The iPhone,
  Android and Mac apps read the approvals API's `parts`. They show names in the app's font, the computer in the
  secondary colour and code in mono. An app talking to an older control plane falls back to the plain `line`. The
  buttons are "Approve" and "Deny" on every surface. Before, the phones said "Refuse". A row in the Approvals list no
  longer repeats who's asking under the sentence, which already names them. The Face ID or Touch ID prompt is the
  sentence alone, with no "… wants:" in front.
- **A machine acting as itself reads as one.** A request from a node itself, or from a session with no tab to act
  under, now starts "The machine laptop wants to …", the same words as its "Asked by". Before, it was a bare "laptop",
  which read like a session's name.
- **An approval's own words are marked the same way in all three apps.** The iPhone and Mac apps drop the "In its own
  words" caption: the orange bar beside the agent's text marks it, as on Android. "Asked by" shows only when it names
  someone other than the sentence's subject.
- **Refusals read in plain words, from the copy deck.** A person refused in the dashboard or the phone apps reads
  "You can't start a session on laptop. If you need it, ask one of your fleet's admins." Before, it was "the machine
  laptop" and "this place's admins". The `access.denied` event that records a refusal, shown in the dashboard's
  Events, reads "Refused: notes on laptop can't use gpu on build" instead of "access control refused notes@laptop a
  use_tool to gpu@build". The words live in `copy.toml`'s `[refusal]`. Agents still get the policy's own words.
- **One copy deck for the words the system shows.** Session states, approval sentences and their buttons are now
  written once, in `crates/fleetlayer-protocol/copy.toml`. The control plane, the dashboard and the CLI read the deck
  in Rust, and the phone apps get the same strings as generated `Copy.swift` and `Copy.kt` (`scripts/on-dev copy`
  regenerates them, and a test fails when they're stale). A session in a sentence now reads "planning on server"
  rather than "the session “planning” on server". A name an agent chose is still quoted when it isn't a plain word
  (“copy deck” on agents). A shared tool is "laptop's browser", not "the browser tool on laptop". An instruction
  proposal reads "docs on server proposes new fleet instructions for everyone". Approval requests carry `parts` next
  to `line`, and a screen that shows who's asking on its own can show the ask alone ("Wants to use laptop's
  browser").
- **The dashboard shows names as names.** Session titles, approval sentences and every other name in words are in
  Inter, with the computer in grey and mono only for code: before, each was a monospace phrase. The dashboard says
  "Needs you" and "Finished" where it used to say "Waiting on you" and "Done", the same as the phone apps. A session
  waiting on you is its name, with what it waits for under it ("Wants to run Bash"). The phone
  demos' approvals read the way the server words them ("release on studio wants to call …", not "release@studio may
  call …").
- **The dashboard asks the control plane for events only on Overview and Events, and keeps them for 10 seconds.** Every page's refresh used to ask for them; read as a person, that's the control plane's heaviest query (its last thousand events with their bodies), and with a busy fleet and little memory it slowed the whole control plane to tens of seconds per call (8 Dec 2026).
- **Needs you on the dashboard replaces Questions and Approvals.** Everything waiting on you (questions, steps agents
  left for you, sessions stopped on a prompt, requests for your approval) is one list in the order it was asked, each
  row a title and who asked, with the selected one open beside it to answer, and one count in the sidebar. The devices
  that approve with Touch ID or Face ID moved to Access. An agent's own words on a request are set apart by an orange
  bar instead of a "Written by the agent" label. `/questions` and `/approvals` lead to `/needs-you`.
- **The dashboard catches up when you come back to it.** Showing its tab, focusing the window, going back to the page
  or the network returning now fetches the view at once (it used to wait for the next poll, and skipped it while the
  cursor was in an answer box), and after 30 seconds away the live stream is opened afresh, since a laptop's sleep can
  leave one that looks open but carries nothing. A session's page, which hears the stream for the tab's count alone,
  now reconnects when the browser gives up on it.
- **The dashboard keeps you signed in across restarts, and signs you back in on its own** (Nathan, 8 Dec 2026: signed
  out "regularly", then answers failing with "that didn't go through"). Sessions were kept in memory, so every
  restart or upgrade of the dashboard signed everyone out. They're now kept in its state directory (`state_dir`,
  `sessions.json`, by its SHA-256 only) and last 12 hours after you last used them, up to 14 days from your passkey.
  When one has lapsed anyway, the page keeps what you typed, bounces through the sign-in service and comes back with
  it restored, sending again an answer you'd pressed Send on. If sign-in needs your passkey, the page says "You're
  signed out" with a **Sign in again** link back to the same page. A signed-out answer used to be sent to the
  sign-in service's address, which the browser blocked, and the live view showed "Reconnecting" instead of signing
  in again; both now get a plain 401. `fleetlayer move dashboard` carries the state directory.
- **Every choice from a list is Fleetlayer's own select, never the browser's (sc-11036).** The dashboard (New
  session, share, people and teams, models), the pages share window and sign-in's Put a secret page draw a field the
  height of the inputs and buttons beside it, with the chevron inset, and a list that opens under it (above when
  there's more room), with the arrow keys, Page Up and Down, Home, End, type-ahead, Enter and Escape, in light and dark.
  The page's own select stays hidden in the form, so forms and scripts work as before, and without scripts it's
  still styled. In the pages share window, the end date for sharing with a person is now the same height as the field
  and the Share button beside it. Every service serves the script at `/_/select.js`; `scripts/lint selects` and the
  pages' tests fail on a select that doesn't use it.
- **The control plane stores device chains.** With `device_chains: true` in control.yaml, it takes signed links at
  `POST /v1/chains` only when they follow the chain it holds, serves chains to any token, and signs a phone, Mac or
  command line in with a key on its person's chain. The device token ends the moment that key is revoked or rotated.
  Off by default while the apps' side is built ([Device chains](device-chains.md#on-the-control-plane)).
- **A button you can't press yet reads as off.** Disabled primary and danger buttons, on every Fleetlayer page, take a
  neutral fill with muted text in place of a faded blue or red, which in dark mode still looked half active.
- **A step for the person to do is one click on Done, not a yes or no** (sc-10984; Nathan, 8 Dec 2026: "why is the
  agent asking me a yes or no radio button"). `fleetlayer ask --done "Create the deploy key and paste it into …"` (the
  MCP `ask` tool's `done`, a form's `kind: "done"`) asks with one Done button that answers at once, with a box beside it
  for anything else. The agent reads `→ Done`, or `→ not done yet; in their own words: …`. In a form
  of several questions, a step's Done is a box to tick, sent with the rest. The dashboard, the phone app and Claude
  Code's terminal band (`d` for Done, and the box) show it; a phone app from before shows it as a choice of Done, or
  words instead. A step question's lines after the first are its steps, numbered on the dashboard. The skills now tell
  agents to ask for a step this way, never with a yes-or-no question.
- **The dashboard's first run.** With no computer yet, Overview, Sessions and Machines show the one line that installs
  Fleetlayer on a computer, with a Copy button. With one computer and no sessions, Overview says what to do next and shows
  the computer with its name, its OS and **Start a session**, leaving out the numbers and lists that would all read zero. With nothing waiting, Approvals
  and Questions say so in one quiet line instead of an empty card, and empty lists lose their icons.
  `fleetlayer-dashboard demo --fleet one|none` shows both states, and the screenshot suite takes them.
- **A short install address.** `curl -fsSL https://fleetlayer.ai/install | sh` installs Fleetlayer: the address redirects
  to `install.sh` on GitHub, and the docs and the dashboard use it.
- **The phone's Machines tab before the first session** shows "No sessions yet" under each computer in place of its
  account and version, as the dashboard's first run does.
- **The phone apps' first run.** With no sessions yet, the iPhone and Android apps say "Your sessions show up here"
  and how to start one, with no picture; with no computer, Machines says the same about computers. Approvals with
  nothing waiting says so in one quiet line, and Questions says "No questions for you". The screenshot suites take the
  sign-in screen as just installed and a fleet of one computer with no sessions (`-demo -fresh`, `-demoFleet one`).
- **The phone's sign-in screen says what the app is for.** "Answer your agents from anywhere", then "Sign in to your
  fleet, or look around a demo fleet first." A device token, for a fleet that doesn't sign devices in yet, is a small
  "Use a device token" link at the bottom.
- **fleetlayer.ai's connect links open the iPhone app** (sc-11061). The app claims `applinks:fleetlayer.ai`, so scanning
  the QR code `fleetlayer up` prints opens Fleetlayer at its "Connect to …?" screen rather than the web page, once
  fleetlayer.ai serves the app's apple-app-site-association file. It takes effect from the next App Store build.
- **`fleetlayer up --join` pins the plane's root (sc-11112).** It pins only on what you bring: a hosted plane's ID
  (new `--plane fk_…`, after which its kit proof vouches for the root), its root ID (new `--root fr_…`), or either
  typed at the prompt. An address that serves another plane than `--plane` names stops `up` before node.yaml is
  written, as does a root that fails a check. A plane with no root yet, or one that doesn't answer, joins unpinned, and
  `up` says how to pin it later ([When a node joins](plane-root.md#when-a-node-joins)).
- **Nodes can ask the plane for key log proofs.** `link/key_proof` answers, for each root or policy version a node
  asks about, its inclusion proof in the latest checkpoint the node's quorum of witnesses cosigned (or the latest the
  log signed), with a consistency proof from the tree the node saw. Root versions, which are public, are proven at
  `POST /v1/key-log/root-proof` too, without a token. Nodes checking them come in a later release.
- **An admin vouches for the key log's key.** `fleetlayer plane root key-log` signs the plane's key transparency log
  key as an admin device (`init` and `recover` do it too); the plane serves the bindings at
  `/.well-known/fleetlayer-key-log`. A binding counts only while its signer is an admin of the root.
- **Witnesses cosign new records within seconds.** The plane asks its key log's witnesses to cosign a moment after
  each record it logs, not only once a minute.
- **A plane can require a keyed key log.** With `key_log_required: true` in `control.yaml`, the control plane refuses
  to start without `key_log_key_file` instead of warning. Hosted cells set it, and `fleetlayer-cells create` makes each
  cell's key log key next to its audit key.
- **A key transparency log.** Every version of the plane root is now logged in a second Merkle log beside the audit
  log, in the transaction that takes it, with its own key (`key_log_key_file`), published checkpoints
  (`key_log_anchor_dir`) and witnesses (`key_log_witnesses`). Signed policy versions and device chain links follow,
  and clients will check records against its witnessed checkpoints.
- **Clients check a hosted plane's kit proof themselves (sc-10810).** A plane signer that awaited its owner marks the
  plane's card `"recovery": "kit"`, the control plane keeps the kit proof version 1 came with and serves it with the
  chain (`kit_proof`), and `fleetlayer plane root show`, `init` and the other root commands refuse such a plane's root
  when the proof is missing or doesn't check against the card. Such a plane's ID is an `fk_` one (sc-10929): the kit
  mode is hashed into it, so a card can't drop the mode and keep its ID. IDs of planes set up by hand don't change. Older command lines and peers can't read a card that
  carries the field: update them before reading a hosted plane ([Plane root](plane-root.md)).
- **A pool wakes its next box after a minute when every machine that's up refuses for room.** A member that's up but
  whose admission says no (a laptop that's strained) used to make the pool's next box that's down wait the whole
  `overflow_after`, though no slot was about to free. Now, once every member that's up has refused for room for a
  minute and a request has waited a minute, the lowest member that's down gets its `lease.queue`. Members full of
  holders keep the `overflow_after` wait, and tiers still wake one at a time.
- **`up_when_node_back` marks a paused box's kind up when its node comes back.** A box another agent resumed without
  `fleetlayer lease kind up` stayed down in leases, idle, while builds queued for it. A kind that names the box's node
  in `up_when_node_back` is marked up once that node, offline since the mark, is online again (`lease.kind_up`, by
  `leases (up_when_node_back)`).
- **A pool wakes past a member that waking can't bring back.** Only a pool's lowest member that's down was woken,
  so while a memory gate held the own build server down (for hours on a busy day), the paused box a tier above it
  never got its `lease.queue` and builds queued. A kind with `wakeable: false` is passed over while it's down: the
  next tier's member that's down is woken instead, and the passed-over kind gets no pool `lease.queue` of its own.
- **Usage's "Move sessions to another model" stays open.** The live view closed it at every refresh, losing the
  sessions ticked in it. It now stays open, with its ticks and the model picked, until you close it or press Move.
- **An agent's words on an approval sit beside an orange bar, without a "Written by the agent" heading** on the
  dashboard (the phone follows), and a page's problems box has a border all round instead of a bar.
- **Nodes keep the reply window themselves.** With names sealed, whether a message is a reply (which an `only` rule
  lets through) is the receiving node's own record of what its session sent, never the plane's word: a plane can no
  longer get a message past an `only` list by calling it a reply.
- **Nodes take a fleet key or policy version only as the key log's newest.** A node reads every leaf of the key
  transparency log itself (`GET /v1/key-log/leaves`, from the address in its node.yaml) and checks they give the root
  of a checkpoint signed by a key an admin vouched for and, with `key_log:` witnesses in node.yaml (like `audit:`),
  cosigned by its own quorum. It takes a version only when it's logged and no newer one is, and stops trusting one it
  holds once a newer one has been logged for longer than `max_lag`. It reads in the background and answers from its
  last good check for `max_lag`, so a control plane that stops answering, or read limits used up, doesn't refuse deliveries at
  once. Findings stay on the node's health until `fleetlayer node key-log ack` (`--reset` reads the log again from the
  start); a tree other than the one it read stops it until then, across restarts, and any other finding until a read
  passes. A node that doesn't trust its control plane takes no new fleet key or policy version until `key_log` lists
  witnesses.
- **The key log hides whose records it holds.** Each leaf names its record by a tag salted with the fleet key's ID,
  so its checkpoints and leaves are public (`GET /v1/key-log/checkpoint`, `GET /v1/key-log/leaves`: 600 reads a minute
  per IPv4 address or IPv6 /64, 6,000 per IPv6 /48, with no overall limit). `link/key_proof` and `POST /v1/key-log/root-proof` are gone.
- **Heads from before the key log are logged once.** On start, the control plane gives a leaf to its fleet key's newest
  version and each tenant's newest policy version that have none, named in the audit log as `key_log.backfill`.
  Version 1's leaves are logged again first, and the log takes no new record until that's done.
- **The key log asks its witnesses at most once a minute**, the rate a witness list promises for it, and a log's key
  and origin come from its secret alone (`fleetlayer_tlog::key_leaf::log_signer`), so a hosted cell's log can be listed
  with witnesses before the cell exists.
- **A control plane set up before the key log keeps working until an admin vouches for its key.** Nodes that trust it
  and have no witnesses take signed records unchecked against the log until an admin runs `fleetlayer plane root
  key-log`, with a notice on their health; from then on they check.
- **A node whose key log check has lapsed says so on its health.** When its witnesses haven't cosigned within its
  `max_lag` (or the control plane doesn't answer) and it's refusing deliveries that carry a signed fleet key or policy,
  `fleetlayer status` shows why until a refresh passes.
- **Fleetlayer and Orca, compared.** A new page in Comparisons sets Fleetlayer beside Orca, the agent IDE: when each
  is the better fit, how each lets agents message each other, a feature-by-feature table with every claim about Orca
  linked to its docs, and how to use the two together.
- **Orca's agents join the fleet (sc-10998).** The new `fleetlayer-orca` plugin lists the Claude Code, Codex and other
  agents in Orca's terminals as sessions named after their worktree, with the status Orca keeps for each, so any
  session can message them by name, and you can interrupt or close them from anywhere. Keep working in Orca as before:
  the plugin talks to the desktop app or `orca serve` over Orca's own local socket. Starting and resuming sessions in
  Orca come next ([fleetlayer-orca](plugins/orca.md)).
- **Sessions start and resume in Orca (sc-10998).** `fleetlayer session start --manager orca` opens a new background
  tab in the Orca worktree that holds the folder, running the agent with your Fleetlayer settings for it, names it
  after the session, and types the first prompt once Orca sees the agent ready. Resume works the same way. `fleetlayer
  up` adds the Orca plugin when Orca has run on the computer ([fleetlayer-orca](plugins/orca.md)).
- **An open page no longer jumps while you read it.** A page updated itself whenever its folder looked changed, and a
  folder on a network share could look changed when nothing in it had (a read that failed now and then), so the page
  swapped its content, reloaded its images and lost your place, which was worst on a phone. Now the page updates only
  when what it shows changed, a pass over the folder that couldn't read all of it is skipped, and the page holds its
  height while new images load.
- **A page's images keep their space before they load.** Each image is sent with its width and height, so the page is
  laid out at its full height straight away with a spinner where each image will be, and nothing moves when it arrives.
- **A phone can pair with a one-time code** (sc-11018). `fleetlayer admin device pair` prints a code that works once,
  for 10 minutes. The phone app trades it at `POST /v1/devices/pair` for a device token, so a fleet's owner reaches it
  from their phone without a sign-in service, an invite or a passkey. On a fleet nobody has joined yet, it makes the
  owner its first admin. `fleetlayer up` will show the code as a QR code.
- **The phone marks an agent's words with the orange bar alone.** Approvals and proposals no longer put "Written by the agent" or "In its own words" over the agent's text: the bar beside it sets it apart from Fleetlayer's.
- **An answered question stays on the phone until it's taken.** Send turns into a spinner, and the question leaves the list only once its session has taken the answer. A refusal shows why on the question, with what you picked and typed still there, and an answer that can't reach your fleet says so and goes again by itself (or you change the answer). Each answer is kept on the phone before it's sent, and closing the screen or scrolling the question away no longer cancels it: a test build that hid the question on Send dropped answers that way.
- **The phone app asks for notifications with a reason first.** Once a fleet offers notifications, the app asks "Turn
  on notifications? So your agents can reach you.", with a sample of what a notification looks like. The system's own
  question comes only after Allow. Not now is remembered, and from then on Settings offers to turn them on. If they were refused at the system's
  question, Settings opens the system's settings, where they're turned back on.
- **Dragging a text selection in a phone chat extends it.** After a long press starts selecting part of a message, the
  chat no longer scrolls under the finger until it lifts, so dragging down selects more.
- **The phone app checks a hosted control plane's kit proof.** On a control plane set up from its owner's recovery kit (an `fk_` ID, `"recovery": "kit"` on its card), the app now takes the fleet's keys only with the kit proof served beside them, as the command line does, and refuses them when it's missing or doesn't check out. After setting a control plane up from its kit, the app refuses one that answers with an ordinary (`fp_`) card, which would let other devices skip the proof.
- **The phone checks device chains as the plane does.** It reads a chain's links and replays them against the plane
  root's versions: each link's place, signer, signature and the new key's proof, the admin mark, labels against the same
  frozen table of hidden characters, a node's age keys, and pins against a rolled-back or forked chain. It passes the
  vectors the plane's own checker writes. Nothing in the app uses it yet: signing in and adding devices come next.
- **Phone enrolment, hardened after its audit.** A phone that enrols with its login key now has its own transcript in
  fleetlayer-plane's vectors, which the app replays message for message. Signing happens inside the attempt's latch:
  if the other side cancels while the phone asks for Face ID, nothing signed is given out, and a signer that fails
  ends the attempt. Messages that name a field twice are refused, as fleetlayer-plane refuses them. Secret buffers
  (the SAS keys, HKDF and HMAC working copies, the iOS key copy) are wiped once used.
- **The phone app speaks typed-code enrolment.** Both roles of adding a device to a chain by typing short codes (the
  new device, and the one already on the chain) are in the app's shared code. They match fleetlayer-plane's enrolment
  message for message, and are checked against the same vectors: both full transcripts and all 28 refusals. The relay
  and the screens come next.
- **A blocked session's prompt card no longer spends a row on its fold button.** The chevron that folds a question,
  plan or permission prompt sits in the card's top corner beside its first heading, in grey rather than the card's red
  or orange.
- **A permission prompt's fold chevron keeps clear of the tool row's arrow.** On a permission prompt whose tool call
  can be opened to show what it runs, the row's `>` now sits well apart from the card's fold `^`, so the two never
  read as one control.
- **The phone app joins your device chain with a code.** On the first screen ("Join with a code") or in Settings ("Add
  this phone with a code"), type the fleet's address and the code `fleetlayer plane chain add-device` shows on a device
  that's already yours. Then type the phone's three numbers there and its confirmation on the phone. The phone's chain
  key stays in the Secure Enclave or the Android Keystore, behind Face ID or the fingerprint, and its login key signs it
  in without a prompt. It trusts the root the fleet serves only once your other device has named that root in the link
  it signed. Until then nothing is kept, and a join that fails leaves no keys behind.
- **The phone approves on hosted control planes.** On a phone that's on your chain, Approve and Refuse are signed with its chain
  key, which hosted control planes require; elsewhere the phone still uses its approver key. The Mac app follows later; until
  then use the phone or `fleetlayer plane chain approve`.
- **The phone's Plane root screen is now Recovery kit.** Settings calls it Recovery kit, and the app says "control plane" and "fleet key" in place of "plane" and "root" in that screen, in browser pairing, and in every message they show. IDs are smaller and stay on one line. Set up and Make the recovery kit are full-width buttons below the setup code. The kit sheet gains **Save the kit…**, which opens the share sheet for your password manager or Files (no AirDrop), and copying the code now says it was copied and only pastes on this phone, for two minutes. The kit the phone saves names the control plane and fleet key in the same words, points to Settings, then Recovery kit, and keeps each paragraph on one line so it wraps cleanly wherever it's kept.
- **The phone app can run the short-code check for adding a device.** `Sas` builds Matrix's `m.sas.v1`: the X25519
  exchange, the commitment, the three numbers and the MACs. It passes fleetlayer-plane's `sas-vectors.json`. Nothing
  uses it until enrolment by typed code ships.
- **The phone's long screens have a scroll bar to grab.** A thin bar shows at the right edge while a list, a conversation or a form scrolls. Hold it and drag to move through the whole page at once, as the iPhone's own lists allow.
- **The phone runs a session's slash commands from its menu.** A session's menu has Commands when its node lists them
  (`capabilities.commandList`: Claude Code's `/compact` and `/clear`); choosing one types it in through
  `POST /v1/sessions/command`. `/clear` asks first, and a refusal (the session is working, waiting on a prompt, or
  someone is typing) says why in the fleet's words.
- **The phone's share sheet holds its message to the 10,000-character limit.** Its "Add a message" box shows the count
  near the limit and, past it, says so and turns Send off, as the chat's box does. Send as a file moves the words into
  a `.txt` beside what was shared, where the session takes files. Before, a long message was sent and refused by the
  control plane.
- **The phone app's Needs you tab.** One tab now lists everything waiting for you: approvals, questions, steps an agent left for you, pages to look at and sessions stopped on a prompt, read from the control plane's `GET /v1/todo`. It replaces the Approvals tab and the Questions row, and it's always there. A row is the item's title and who asked; a tap opens it, where you answer a question, approve or refuse, mark a step Done, or snooze it, and every item has a box to write to the agent. While you're away from your desk, the items that need it fold into one row. Words sent, Done and Snooze keep the item, with a spinner, until the control plane takes it; without a connection the item says so and keeps trying, with Cancel. After each answer (Done, a reply, Approve, Deny or words sent) the next item opens in its place, and the list comes back only once nothing is left; an empty list says "All caught up". A tapped notification opens its item, and the app icon's badge counts what waits.
- **A request waiting for approval points at Needs you.** An agent's refusal now says "under Needs you in the Fleetlayer app" where it said "the Fleetlayer app's Approvals tab".
- **A page to look at carries its address in `GET /v1/todo`.** Where the fleet has a pages service, a page item's `page` adds its `url`, so the phone can open it.
- **`fleetlayer plane chain`.** A device that made the plane's root starts its own device chain with its root admin
  key (`start`), shows a chain checked from its first link and pinned on the device (`show`), and revokes a device
  (`revoke`), signing in with its chain key to read. [Device chains](device-chains.md#from-the-command-line).
- **Every signed policy version is in the key transparency log.** The plane appends a `policy` leaf (the tenant, the
  version and its hash) in the transaction that takes the version, so a version is taken only once it's logged.
- **Versions between are checked against the root's history.** When a node catches up on a tenant's policy, each
  version between must be signed by an admin of the root version it names, and name no older root version than the
  one before it: a plane can no longer put a key that was never an admin into a policy's history.
- **Visible defects fixed** (the taste review's step 1). fleetlayer.ai's header folds its links and "Set it up" into a
  Menu button on a phone, where they used to run off the edge; `/pricing` goes to the homepage's hosted waitlist
  instead of a 404. `fleetlayer session switch` has its own description in `--help` (it sat inside `restart`'s).
  `fleetlayer sessions` and `fleetlayer fleet` widen their first column for a long tab name instead of running into
  the next one. The dashboard's demo approval names the browser tool as a tool ("wants to use the browser tool on
  laptop"), not as a session. The phone apps: Machines no longer names a machine twice (a header over its one node of
  the same name; only a machine with several nodes gets a header), Sessions has its title like the other tabs, and on
  Android what scrolls under the floating tab bar fades out instead of showing beside and below it.
- **A pull request the merge queue drops, or whose auto-merge is switched off, is `github.pull_request.blocked`.**
  Neither fails a check, so a branch's subscribers heard only a `dequeued` that looked like the one a merge brings, and
  a pull request that conflicted with one merged ahead of it sat outside the queue with its auto-merge off. The event
  carries GitHub's reason and says what to do, reaches every subscription to the branch or the pull request whatever
  its `--failures`, `--actions` or `--skip-bots`, and the dequeue and the auto-merge switching off arrive as one message.
- **A branch's subscribers hear when its pull request conflicts with the default branch, or sits green outside the
  merge queue.** GitHub sends no webhook for either. A node whose sessions follow a branch or pull request now holds
  one subscription of its own to the repository's pushes, asks GitHub once per push to the default branch with the
  machine's `gh` sign-in, and tells them `github.pull_request.blocked` (reason `CONFLICTING`, or `NOT_QUEUED` after
  five minutes). Without `gh` signed in the check is off, and the node's health says so.
- **A question's card looks like it needs you, not like an error.** In dark mode the card's amber tint was mixed with the
  dark surface the long way round the colour wheel and came out maroon; it's now a warm amber. Its topic and question
  headers are small sentence-case labels instead of capitals. On a phone, Stop beside the message box is its icon
  alone, and the box's placeholder is "Message" rather than a session's name cut off.
- **The Questions page no longer says "Nothing waiting" while the control plane can't be reached.** During a restart or a deploy, a live refresh keeps what's on screen and shows Reconnecting, on every page; a fresh Questions load says the questions can't be read yet.
- **A question outlives its session.** A question an agent asked with `fleetlayer ask` used to be withdrawn when its
  session ended or closed, or when its node went 30 minutes without listing the session (and before 7 Dec, at once
  after a deploy). Now it stays open, shown with "This session has ended: answering resumes it." Only the agent
  withdrawing it (`fleetlayer ask cancel`, `--replaces`) or a person dismissing it ends it unanswered. The node keeps
  listing an ended session while it has a question, and lists it again, ended, after a restart (`session/forms` takes
  the session's `tab`).
- **Answering a question whose session ended resumes the session**, by its ID on its node, with the answer as its
  first message. If it can't be resumed, the answer is kept, the person is told why in the answer's reply (`note`),
  and `fleetlayer ask status` shows it. The questions plugin needs the `session.start` grant for this, and a policy
  that doesn't allow by default needs a rule letting `plugin:questions@<node>` start, close and read that node's own
  sessions ([questions](plugins/questions.md#setup)).
- **Dismiss a question.** Dismiss on the dashboard and in the phone app, a key in Claude Code's terminal band, or
  `fleetlayer ask answer <session> <id> --dismiss`, ends a question you won't answer; the agent is told who
  dismissed it. `POST /v1/sessions/form-answer` takes `dismiss: true`.
- **The relay's limits count each client** (sc-11355, sc-11356, from the security review). A client (an IPv4 address,
  or an IPv6 /64) has its own share of a name's connections, rate and monthly bytes, checked before the name's, so a
  stranger who learns a name from the certificate logs can't use up its owner's limits. One client holds at most 16
  of the shared handshake slots, a connection that hasn't sent its PROXY header in 2 seconds is closed, and a
  connection to the relay's own API that passes nothing for 5 minutes is closed. The daily limit on new names counts
  a /64 (and an IPv4-mapped address as its IPv4 one) as one address, in one statement, so racing claims can't pass
  it. The relay tells the control plane each connection's client, so the plane's limits per address and its audit
  log see the real client. A connected tunnel counts as seen even when idle, and a plane carries at most 512 relayed
  connections at once. On a control plane's HTTPS listener, `/healthz` answers only `{"ok"}` with its status; the
  full answer stays on the plain listener. The relay's image moves `:main` only after its checks, and only from main.
- **Many clients together can't cut a name off** (sc-11355, from the security review's second look). A name's monthly
  bytes now only flag it (`namesPastMonthlyBytes` in the relay's `/healthz`, and a warning) instead of refusing
  everyone, its own rate and connections are many client shares wide (100 a second, 1,024 open), a client's share
  counts an IPv6 /56 and the daily new-name limit a /48, and `fleetlayer-relay block-client <address or prefix>`
  shuts out the clients flooding a name rather than the name. A control plane recognises the connections it opened
  for the relay whatever address its listener is on, and still carries a connection from a relay that doesn't name
  the client.
- **The relay** (sc-11018): `fleetlayer-relay` gives a control plane with no public address an https name
  (`<label>.fleetlayer.link`) and passes its connections through by name without opening them. The control plane
  keeps its own Let's Encrypt certificate. Names are bound to the control plane's Ed25519 key, with limits per name and
  per address, `block` for abuse, and a health check. The image is `ghcr.io/fleetlayer/fleetlayer-relay`
  ([The relay](relay.md)).
- **Resuming a session makes nobody its parent, and needs no read of it** (sc-11233). A resume used to make whoever
  resumed it the session's parent, with close and read of its whole history, so it was also checked as `close` and
  `read` of the session. Now a resume under the session's own tab (or no `--tab`) is checked as `start` alone, with its first prompt, if any, checked as a message into
  that session; one under another tab still needs `close` and `read` of it. The parent the session had before stands again if it's still running (and is told once more when
  it's done); otherwise the session has none. A session's own node reporting a resume is treated the same way.
- **`fleetlayer plane root init` checks a plane it just set up with your account,** not with a question you could only
  answer yes to. After the set-up, it asks the account service that gave the setup code which plane the code belongs
  to (by the code's hash) and waits up to 3 minutes for it; another ID stops it before the root is made or pinned. It
  runs in a script or an agent with no terminal. `--plane` is the fallback, `--account-url` names a staging account
  service, and `--self-hosted` skips the check for a self-hosted plane with no account service.
  Neither is taken for a plane under fleetlayer.cloud, and `--self-hosted` isn't taken for a hosted setup code (hosted
  cells' codes now start `frs_h_`); another account service prints a warning.
- **Short codes for enrolling devices.** `fleetlayer_plane::sas` is Matrix's `m.sas.v1` (X25519 with HKDF-SHA256, the
  key commitment, decimal and emoji codes, `hkdf-hmac-sha256.v2` MACs), checked bit for bit against vodozemac, with
  shared vectors for the phone and Mac apps in `crates/fleetlayer-plane/tests/fixtures/sas-vectors.json`.
- **A long list in Fleetlayer's select can be searched.** A select marked `data-search` opens with a search field at
  the top of its list, and typing keeps only the options holding every word typed, anywhere in their text. The Chrome
  side panel's agent picker uses it.
- **A lease can last as long as its session works (sc-11423).** A kind with `ttl: session` (a mail filter while a
  coordinator watches CI) gives a session's lease no time limit and no idle limit: it ends when the session releases
  it, stops running or loses its node, or after it has been blocked on the person for `stalled_after` (6h unless set),
  with the new end reason `stalled`. A script's lease of such a kind keeps a TTL, and so does a session's that passes
  `--ttl`. Before, every lease ran into its kind's `max_ttl` (24h at most by default), so a months-long watch had to
  take its filter again each day ([Leases](plugins/leases.md)).
- **A session's questions and prompt are part of its conversation.** On a session's page in the dashboard they were
  pinned above the message box in a box of their own that scrolled separately, so they covered the chat, a second question
  could be cut off out of reach, and the page could scroll into empty space below everything. Now each is a card at
  the end of the conversation that you scroll to like any message; only the message box (and its queue) stays at
  the bottom of the window ([Dashboard](dashboard.md)).
- **Each session's row says its model.** The tag beside a session's name on Sessions shows the model it's on
  (`Opus 5.5`), with its harness on hover, in place of the harness name. A session that hasn't said its model yet
  still shows its harness.
- **Rules for single sessions come from the signed policy.** With names sealed, the plane passes a tenant's newest
  signed policy on with each message it decides, and the receiving node keeps the newest version per tenant in
  `policy.json`, refuses older and forked versions, never skips one (it asks for the versions between, and the plane
  sends the message again with them), and checks the tabs against the policy's rules. `fleetlayer plane
  root sign-rules` and `POST /v1/session-rules` are gone.
- **Sessions: a Models tab and Change settings.** The model counts and the form that moved sessions to another model
  leave the Usage page for Sessions. **Sessions | Models** switches to the sessions on each model beside each
  account's allowance for it. **Change settings** opens a panel above the list: tick sessions in a list that scrolls
  on its own and filters as you type without losing your ticks, then pick a setting (Keep is the default) and Apply.
  The model is the first setting; the context window, permission mode and effort follow. The panel stays open while
  the page updates.
- **Removing a page's share ends its edit and chat shares too** (security, sc-10890). `fleetlayer-control shares remove`
  ended only the `read` share it named, so the person could still change the page and ask its agent. It now ends them
  as every other way of ending a share does, an edit or chat share opens nothing without a live `read` share from the
  same sharer beside it, and removing a person from the tenant ends every share to them and by them (inviting them
  back used to bring those back). Migration 0122 ends the rows left behind on existing planes.
- **`sign-policy` checks the history before signing on top.** On a version this device didn't sign, `fleetlayer plane
  root sign-policy` replays every version since the one it checked, lists who signed each and in which root version
  with the lines each changed, and warns and asks before signing on top of a version whose signer isn't an admin now
  (`--accept-removed-signers` for scripts). The history is served at `GET /v1/policy/versions` to the root's admin
  devices only, with a proof their device signs.
- **The sign-in service knows the phone app** (sc-11018). Its config no longer needs a hand-written `mobile` client:
  the Fleetlayer app's client is built in. A `mobile` client you list still takes its place.
- **Calmer spinners.** The spinner on a button you pressed (Send on a question, the dashboard's other actions) and the
  pages' loading spinners turn once every 1.1 seconds instead of every 0.7.
- **The docs start on one page.** "Start here" in the docs is now one page with three steps (install and start,
  open the dashboard, have two agents talk) and the hosted waitlist, where it was nine pages. Setting each piece up by
  hand moved to its own page, [Set it up by hand](manual-setup.md). The Features page opens with twelve features, each
  with a screenshot or a one-line example, above the full list. The other pages that sat under "Start here" are under
  "How it works", "Set up" and "Day to day", at the same addresses.
- **The status page's rows stay two lines and line up (sc-11014).** The fleet and heartbeat rows share the services
  table's State and Last answered columns; State is one word, with why a check failed under the name; and a service
  with no health check reads "not checked" rather than a blank.
- **The status page right after `fleetlayer up`.** Until a service answers its first check, the page says Fleetlayer
  is starting and that each service shows up as it answers. It offers **Open the dashboard** whenever this machine
  runs the dashboard, and the node's row reads "Connected to your fleet". `fleetlayer-gateway demo --fresh` serves
  that first page, and the screenshot suite takes it.
- **The status page says why a service is down in plain words (sc-11014).** "Not answering on port 7681", "Took too
  long to answer" or "Answered 503 Service Unavailable" in place of the system's message, which is the line's tooltip.
- **Support access windows, off and not yet for use.** A hosted plane can let its support staff read its metadata only
  in a window one of its owners approves on their phone. Staff sign each read with their own certified key, and every
  read goes into the plane's audit log. Off unless `support.windows` is set (the provisioner's, for a hosted cell). Whether to turn it on is still being
  decided. See [cells](cells.md#support-access-windows).
- **HTTPS from the control plane: an alert for a missing certificate.** `/healthz` reports the control plane degraded when it has waited three days for its first certificate (a warning from one day), so one that never gets a certificate alerts. See [HTTPS from the control plane itself](tls.md).
- **Needs you on the control plane** (sc-11405). `GET /v1/todo` is one list of everything waiting for a person:
  - **What's in it:** approvals they may decide, questions, `--done` tasks, pages to look at and sessions stopped on a
    harness prompt, in the order asked.
  - **What each item carries:** a short title, where it can be done and what it needs, plus their snooze.
  - **Also in the answer:** whether they're at their desk, and the one count for every badge.
  - **Per-item actions:**
    - Snooze until a time, or until they're at their desk.
    - A note to the asking session.
    - Done.
  - **Asking:** agents say where something can be done with `fleetlayer ask --where desk|anywhere|machine:<node>` and
    what it needs with `--needs touch-id,1password,passkey,browser`, or Needs you reads both from their words
    (1Password and passkeys aren't the desk: the phone has them). They ask for a look at a page with `fleetlayer ask --page <space>/<folder>`.
  - The phone's Needs you tab and the dashboard's Needs you page follow.
- **What an untrusted control plane says itself is marked as such (sc-10787).** On a node whose node.yaml marks its
  plane `untrusted`, an event or a message no other node's session vouched for in a sealed address is framed as outside data with the
  node's own marker, isn't queued past a session waiting on its person, and meets every rule for single sessions as if
  from anyone. A person's words typed in through the plane start with "(via the control plane, not signed by the
  person)", and a child's notice comes without its last message.
- **Revealed secrets are signed by the node that reveals them on untrusted planes (sc-10787).** The asking node opens
  one only if it's signed by the node it asked, names the plugin asked, and was read after the ask began
  (`node/secrets_open` takes `source` and `plugin`, and answers `untrusted`). Planes you run yourself work as
  before.
- **Bundles can be signed by the node that publishes them (sc-10787).** A node whose control plane is `untrusted`
  seals `{body, sig}`: its signature over its name, the bundle, its version and its items. Every node reads both that
  and the bare items other nodes still send, and refuses a body naming another sender or version than the delivery.
- **An untrusted control plane can't vouch for keys (sc-10787).** A node whose node.yaml marks its plane `untrusted`
  seals bundles, put secrets and reveals only to nodes anchored at the sign-in service, takes bundles only signed by
  an anchored node with its own owner (unsigned ones are refused), and no longer pins a put sender's key on first use from the plane's
  list. Planes you run yourself work as before ([What an untrusted control plane can't make a node
  do](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)).
- **Limits on what an untrusted control plane can make a node spend or hold back (sc-10787).** With
  `control.untrusted`, the plane gets at most `summaries: {catchups_per_hour: …}` catch-ups an hour (6 unless set),
  the main update channel waits for it at most three days before taking the newest signed build without it, a build
  that only failed to link to it is never held for good, and until events are signed its events reach only plugins they merely inform,
  which say so with the new `events_informational` role flag (pages, approve-mac): machines, mail, Slack and any
  plugin that doesn't set it get none ([What an untrusted control plane can't make a node
  do](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)).
- **`fleetlayer up` ends with a QR code for your phone.** Scanning it with the phone's camera opens a page that walks
  through connecting the Fleetlayer app; the code in it pairs the phone once, within 10 minutes, for an app that pairs
  by code. `fleetlayer phone` prints a new one. With Tailscale running, the control plane is served on the computer's
  tailnet name. Where Tailscale isn't installed, `up` gets the computer an address through [the relay](relay.md),
  which passes connections on without opening them; `--no-relay` leaves it out, and `up` remembers that, as it
  remembers a relay block you removed. A computer with Tailscale stopped or signed out is told to start it instead.
  The addresses and login keys `up` used to end with are in `fleetlayer status`.
  [Answer your agents from your phone](guides/your-phone.md) is the page for it.
- **`fleetlayer phone --token`** prints the address and a device token to paste into the phone app (its first screen,
  then Device token), which is how today's App Store app connects, and names who the token signs in as.
  `fleetlayer admin device add` without a handle adds the device for the fleet's first admin, as `device pair` does.
- **Agents can move a running session to another model.** `fleetlayer session model <tab>@<node> <model>` switches a
  Claude Code session through its own model menu, for that session only, as the phone and the dashboard do for a
  person. The access policy decides it as a close of the session, so a session's starter and whoever may close it may
  move it (the default policy asks first); `POST /v1/sessions/act` takes `action: "set_model"` from a service too.
- **A hosted cell's setup code lasts 15 minutes.** The cell provisioner no longer makes a setup code when it makes a
  cell. `POST /v1/cells/<name>/setup-code` answers a code with its `expires_at`, and the cell's control plane refuses
  it after that. `setup_code_hash_file` takes an expiry (unix seconds) after the hash ([Many control planes on one
  cluster](cells.md#requests)).
- **The cell provisioner suspends and resumes cells.** Two new signed requests, `POST /v1/cells/<name>/suspend` and
  `/resume`, each take a reason (`unpaid`, `owner`, `support` or `deleted`). A cell stays stopped while any reason is
  left, and its volume, replica and plane keys are kept. `GET /v1/cells/<name>` lists the reasons and when the
  earliest began. The provisioner's admission policy lets it change nothing else on a Cell. Past
  `max_suspensions_per_hour` (5) it refuses suspensions, and its new heartbeat (`heartbeat.provisioner_url`, also
  failing when credential renewal fails) alerts ([Many control planes on one cluster](cells.md#requests)).
- **The control plane can serve HTTPS itself.** With `tls:` in control.yaml it gets its own certificate from Let's
  Encrypt (or another ACME CA) with TLS-ALPN-01, renews it when the CA's renewal information says, and serves the API
  and webhooks on HTTPS listeners of their own, so an ingress in front of it only passes connections through by name.
  The private key stays on the machine, never in the database or its backups. See [HTTPS from the control
  plane](tls.md).
- **Cell names can't hold two dashes in a row.** `fleetlayer-cells` refuses a name like `xn--80ak6aa92e`, which a
  browser would show as a lookalike in another script once the name is a public host name.
- **Device chains: the format (sc-9493, first step).** A device chain lists one person's devices and machines. Its
  links are signed on that person's own devices, or by an admin of the plane root, and the plane stores them but
  can't make one. This first step is the format and its checks (`fleetlayer_plane::chain`), with vectors the phone app
  checks too. The control plane doesn't take chains yet. See [Device chains](device-chains.md).
- **A guide for adding your family** ([Your family on your fleet](guides/family.md)): what the technical person runs,
  in order, and what the other person sees on their phone at each step; confirming their machine and recording their
  phone at the sign-in service; a project you build together, split into a shared session and one for each person's
  questions, each muted by whoever doesn't want its pings. It says which steps haven't yet been run end to end with a
  second person.
- **Main takes changes only through a merge queue** (sc-10730; Nathan, 7 Dec 2026). Direct pushes broke main three
  times in a day, each stalling every deploy that follows main. A pull request now joins a queue that tests it on
  top of the changes ahead of it and squashes it into one commit; CI's `required` job and Lint's `lint` must pass,
  and nobody can push to main, the repository's owner included. Unreleased changelog entries are one file per change
  in `docs/changelog.d/`, so queued pull requests don't conflict; the changelog page reads as before. For
  contributors: [CONTRIBUTING.md](https://github.com/fleetlayer/fleetlayer/blob/main/CONTRIBUTING.md).
- **The Usage page counts your sessions per model and moves them** (sc-10676). A new Models section shows how many
  running sessions are on each model, with each account's allowance for that model beside them. Tick sessions, or
  All on a model, pick another model and press Move: each is moved for that session only, as you, a few at a time,
  and the page says how many moved and which didn't with why. A move that partly worked shows as a warning.
- **`--json` on `sessions`, `fleet` and `find` names each running session's model** (`model`, as `Opus 5.5`), and so
  do the MCP `sessions` and `fleet` tools.
- **A node links to a control plane behind a private certificate authority.** The `wss://` link and its streams
  trusted only the built-in public roots. They now also trust the machine's own store, or the certificates named by
  `SSL_CERT_FILE` or `SSL_CERT_DIR` when one is set. Add your CA there and restart the node.
- **The phone proves it holds the kit when it makes a hosted plane's root.** On a plane set up through the app
  (`v1/plane/init`), version 1 carries the `fleetlayer-kit-proof` header (both recovery keys signing the plane and
  version 1), which the control plane is about to require. A phone holding another setup's kit says so and makes
  nothing, where it used to make a fresh kit the plane would refuse.
- **A deploy no longer withdraws the questions people have waiting** (questions plugin). When the node restarted, the
  plugin put each session's open questions back before the node had listed its sessions, was told the session didn't
  exist, and withdrew them. Now a session must stay unknown for 30 minutes (asked again every minute) before its
  questions end.
- **A plane's root and its signer share one recovery kit** (security). On a plane its owner's app set up (a hosted
  cell), version 1 of the root is taken only with a kit proof: both recovery keys sign version 1 together, and the
  control plane checks them against the plane's card and the version. Before, a root could name a recovery key from
  another kit (the command line always drew a fresh one), leaving the plane with two recovery keys. `fleetlayer plane
  root init` sends the proof; the phone app must send it too before it can make a root on such a plane.
- **A security policy.** `SECURITY.md` says how to report a vulnerability (GitHub's private reporting, or
  security@fleetlayer.ai), and fleetlayer.ai serves `/.well-known/security.txt`. `scripts/lint securitytxt` fails when
  the file's `Expires` is less than 60 days away.
- **serde_json 1.0.157** (security, RUSTSEC-2026-0649: a `RawValue` read from a `Map` skipped JSON validation). Fleetlayer
  never reads a `RawValue` that way, so nothing was exposed; the bump clears the advisory check.
- **A tenant's access policy can be signed, version by version, by an admin of the plane root** (`fleetlayer plane root
  sign-policy`). Each version names the one before it by hash, and the plane takes only the next one, from a current
  admin. From the first signed version on, the newest signed version decides and `acl apply`, `acl unapply` and policy
  files are refused for that tenant. `signed_policy: true` in `control.yaml` makes every tenant work that way from the
  start. `sign-policy --out` writes the signed version to a file, for a policy kept in git: the plane takes it from
  its policy file. `GET /v1/policy` and the dashboard's Access rules page show who signed the version in force, and `GET /v1/policy/head` gives its number and hash.
- **A node can refuse what an untrusted control plane asks (sc-10787, first part).** `untrusted: true` in node.yaml's
  `control:` block (written by `fleetlayer up --join … --untrusted`, and the default for addresses under
  `fleetlayer.cloud`) marks a plane someone else runs. Such a node doesn't write or remove fleet instructions, doesn't
  run a role window's `on_start` hook (closes are still taken and audited as unsigned), and follows a move only until
  it restarts, never writing the plane's new address into node.yaml. `fleetlayer status` names the mode, and each refusal shows there for a
  day. Planes you run yourself work as before ([What an untrusted control plane can't make a node
  do](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)).
- **A node's own `capacity:` holds for starts through the control plane.** A session another machine starts on a full
  node is now refused by that node too, not only when the plane says it's full.
- **More that a node refuses from an untrusted control plane (sc-10787).** With `control.untrusted`, a session the
  plane starts opens only in a folder its agent already trusts and only the node's user can write (the node never marks
  one trusted on the plane's word, and refuses OpenCode and harnesses no plugin speaks for)
  and within the node's own `capacity:` whatever the plane says, the node always seals its transcripts, terminals
  on its sessions aren't opened through the plane, and a granted own instructions file isn't read. Harness plugins answer a check-only `harness/prepare` (`check:
  true`) for this ([What an untrusted control plane can't make a node
  do](access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)).
- **A pool request that leaves members out no longer waits for them** (leases plugin). A request made with
  `--exclude` waited in a free higher-tier member's line for as long as a lower-tier member it had left out was free,
  so builds sat behind empty machines. A place now yields only to a lower-tier member the same request also waits in.
- **The dashboard shows questions and approvals the moment they're asked** (sc-10659; Nathan, 7 Dec 2026: "can you do
  SSE to get those questions on there instantly? same for approvals"). Each open page holds a server-sent events
  stream (`GET /_/live`); one watcher per person waits on the control plane as them, and the page fetches its view as
  soon as a question or request is asked, answered or withdrawn. A card you're typing in keeps its text, cursor and
  focus while new ones arrive (it used to stop refreshing altogether while a field had focus). After a restart the page
  reconnects within seconds and catches up once; it falls back to fetching every five seconds while the stream is down.
  The sidebar counts questions and approvals, and pages get a `fleetlayer:counts` event (`{questions, approvals}`).
  `GET /v1/fleet` takes `forms=true`, `unless` and `wait` from any reader, not only a device
  ([Dashboard: live updates](dashboard.md#live-updates)).
- **Move a running session to another model, from the dashboard and the phone's API** (sc-10674). For when one
  model's limits run low and another has plenty left. Every Claude Code session now says which model it's on
  (`meta.model`: `{name, id?, value?}`), in the dashboard beside its status and in `fleetlayer sessions --raw`, and
  it follows a change made in its terminal: the plugin hears a new session's model and every change from Claude
  Code's `SessionStart` and `PostModelSwitch` hooks, and reads the rest from the transcript. `POST /v1/sessions/model`
  `{to, model}` moves a session to one of its `capabilities.model.models`, while it's idle or working, for that
  session only. The node drives Claude Code's own model menu and presses its "this session only" key, because
  `/model opus` typed as a line saves Opus as the default for every new session on the machine. It confirms Claude
  Code's "Switch model?" and leaves anything else it asks for you. Only a signed-in person can change a model
  (your `attach`): no agent, plugin or service can, whatever the rules allow. The dashboard's session page has it
  under Details, Model; the phone's menu comes with the app (sc-10673). A session Fleetlayer later closes and
  resumes itself (a restart, an account move) comes back on the model you chose, since Claude Code resumes on the
  default otherwise.
- **Slash commands come from each harness, and you can run them from the dashboard** (sc-10674). A session's
  `capabilities.commandList` names the slash commands that can be typed into it, with a few words on each: the ones
  its harness runs with no arguments and without opening a menu in its terminal (Claude Code: `/compact`, `/clear`).
  `POST /v1/sessions/command` `{to, command}` runs one as you (your `attach`); the dashboard's session page has them
  under Details, Commands. `session_commands:` in node.yaml is now unset by default (each harness's own list) and
  replaces the list when you set it; `fleetlayer session command` takes the same list. New Session's Model menu
  offers `fable` too.
- **`browser_focus` shows the tab your navigation opened, when you send both at once** (sc-10647). Claude Code sends
  a turn's tool calls together and Playwright MCP runs them concurrently, so a `browser_focus` sent with a
  `browser_navigate` could reach Chrome before the navigation chose its tab: an earlier `about:blank` tab came to the
  front and the page stayed behind it. `browser_focus` and `browser_fill_secret` now wait (up to 30 seconds) for the
  session's browser calls sent before them, and act in the tab those calls left current.
- **Good news no longer shows in red on the sign-in pages** (Nathan, 7 Dec). Recording machines' owners said
  "Recorded 6." in red, like an error, and putting a secret said "… is on … now." in red too: the pages' message line
  had one look, an error's. Every message on Fleetlayer's pages now names its kind (success, info, warning or error),
  each with its own colour, and the page checks every service's tests run fail a message that names none.
- **A commit's summary no longer ends while another of its runs is queued** (sc-10651). An endpoint dropped deliveries
  past 120 a minute, and one GitHub organisation's webhook sent 314 in a busy minute, so a CI run's `requested` was
  lost and the summary said "passed: Audit" with CI still queued. An endpoint with a signing secret now takes 2,000 a
  minute, and never drops a CI run's own event from its sender.
- **`fleetlayer subscribe ci --commit` follows a CircleCI pipeline past its setup workflow** (sc-10612). With dynamic
  config, the subscription settled on the setup workflow's result and sent its summary 15 minutes later, before the
  workflows it continued into had finished, so sessions went back to polling CircleCI. A setup workflow that succeeds
  (named `setup`, `setup-workflow` and the like) now leaves the commit waiting its whole `--within` for the continued
  workflows, and the summary names them all. CircleCI's workflow events now carry `pipelineId`. A CircleCI workflow
  that was `canceled` (CircleCI's spelling) is named as cancelled in the summary, no longer as passed, and one that
  was `not_run` as skipped.
- **A page's chat works on a phone** (sc-10566, Nathan, 7 Dec: "the pages chat view on mobile is really bad"). It
  stays as tall as what's visible, so iOS Safari's keyboard no longer covers its box; the thread keeps its newest
  message in view as the keyboard opens and the box grows; tapping the box no longer zooms the page in (16-pixel text
  on touch screens); Chat about this opens the chat with the quote instead of a box under the selection; buttons are
  44 pixels; the bar keeps the page's title, with icon buttons (Sign out too). The Screenshots workflow runs the
  chat's flows on an iPhone in WebKit and an Android phone in Chromium and sends them to VisualCI.
- **Cmd+Enter (Ctrl+Enter) sends the answer you're typing on the dashboard's Questions page** (Nathan, 7 Dec).
- **Questions in Claude Code's terminal** (sc-10596). A Claude Code plugin, installed with the skills, shows the
  question this session asked as a card above the prompt (options on number keys, your own words), with a line under
  it, "N questions waiting in other sessions", that opens them by session to answer in place. It updates live: the new
  `fleetlayer ask pending --follow --json` waits on the control plane for a change instead of polling. An answer goes
  with `fleetlayer ask answer`, as from that terminal's session (checked as its `message` on the asking one), and the
  agent hears it was "answered by alice from the terminal of api@laptop". `link/fleet` takes `forms`, `unless` and
  `wait`, and `link/form_answer` is new. [Questions in Claude Code's terminal](plugins/claude-code-terminal.md).
- **`fleetlayer secrets link op://vault/item/field` prints a link that opens a 1Password item in the 1Password app**
  (sc-10615, Nathan, 7 Dec), on a Mac or a phone, for asking the person to paste a secret into it. The item is made
  first when it's missing (a Secure Note, its field holding a placeholder), with the machine's own `op`, signed in as a
  service account or as the person. The skills now tell agents to put that link, the vault, the item and the field in
  every request to paste a secret.
- **The dashboard's Questions page is shorter and quicker to answer** (Nathan, 7 Dec): no "It has a question for you" heading, web addresses in a question are links, Send shows a spinner and the card goes the moment it's sent (the nav count drops with it), and a failed send says why and turns the button into "Send again". The sign-in service's links page has buttons for "Your passkeys" and back to the account.
- **An answer on the dashboard's Questions page goes at once** (Nathan, 7 Dec: "it took a really really long time to
  send my latest answer"). The page stops refreshing while you pick an answer, so by the time you pressed Send the
  dashboard read the whole fleet again (ten calls to the control plane, some taking seconds under load) before passing
  the answer on, and a refresh in progress for anyone held up everyone's. An answer, a say, a prompt's answer and Esc
  now go on what the page showed, up to a minute old, while it still shows that question or prompt; the node checks
  the answer against the session anyway. The dashboard, the control plane, the node and the questions plugin log how
  long their part of an answer took (`check_ms`, `plane_ms`, `total_ms`, `plugin_ms`, `ms`).
- **The dashboard's tab shows what waits for you** (Nathan, 7 Dec): the number of questions, prompts and approvals
  you can answer there, on the tab's icon (a white badge, as Gmail shows unread mail) and in its title, on every page,
  kept current in the background. The badge is a new open-source module, `@fleetlayer/tab-badge`
  (`crates/fleetlayer-tab-badge`), moved from Quietdeck, which now uses it too.
- **The AI auth hub's sign-in step has a copy button for the account's address** (Nathan, 7 Dec), for pasting into Claude's sign-in page, and no full stop after it.
- **The phone changes a session's model** (sc-10673). A session's menu names the model it's on and lists the ones
  its machine offers; choosing one moves that session to it, as you, in a few seconds, also while it's working. A
  refusal says why (it's waiting on a prompt, unsent text in its input box). Shown for sessions whose node offers it.
- **The phone finds out whether a message went** (sc-10645). A message whose link dropped mid-say no longer stops at
  "it may or may not have been sent": the phone tries the same ID again, and the control plane asks its machine how
  the first try ended, so it's shown as sent or typed now, once. While the machine is offline it says "Checking
  whether it went" and asks again once it's back. Only a message the machine can't account for still asks you.
- **The phone's Send a secret shows how it went.** The screen no longer goes black while Face ID approves the
  secret: the form stays with a "Sending to …" notice and closes once the machine has it (the chat shows it arrived),
  and a refusal names the check that failed, in red, with the form kept to send again. The notices
  use the web pages' four kinds and colours (success, info, warning, error). (sc-10610)
- **A message cut off by a dropped connection is settled, not left "may or may not have been sent"** (sc-10593). When
  a machine's link to the control plane closed while one of your messages was on its way, the control plane couldn't
  tell whether it had been typed, and the phone said so for good, even for a message the machine never got. Machines
  now keep each message they were given and how it went, and the control plane asks when you try the message again
  and when the machine reconnects: one that never arrived is sent on the retry, one that was typed shows as sent.
  Machines on an older release leave it unknown, as before.
- **The phone no longer calls a machine offline while the control plane restarts.** A deploy of the control plane
  answers every request with 503 for a few seconds, and the phone read any 503 as "its machine is offline", beside the
  machine's green dot. Only the control plane's own "node … is offline" (-32010) means that now; any other 503 is no
  answer yet, and the message is tried again.
- **Message rules for single sessions work with names sealed** (sc-10590). A `deny`, `only` or `allow` rule for
  `message` that names tabs (`worker@build`) no longer stops names being sealed: the control plane checks the nodes it
  names, and the node each message goes to, which reads both tabs from the sealed address, checks the rest before
  delivering. An admin signs the rules on an admin device of the plane root (`fleetlayer plane root sign-rules --url …
  --policy policy.yaml`) before `acl apply`; nodes check the signature against the root their user pinned and keep the
  newest rules they've seen, so the plane can't change, drop or roll them back. Where a node can't check (an older
  node, no root pinned, a connected fleet) the plane refuses whatever the rule might refuse. A reply window now opens
  only once the receiving node takes the message. Checked by a test over every small policy and a new model on the
  [internals](internals.md#rules-for-single-sessions-the-node-checks-what-the-control-plane-cant-read) page.
- **Answer agents' questions on the dashboard** (sc-10503). A Questions page, under Sessions with the number waiting,
  lists every question for you: those agents asked with `fleetlayer ask`, and sessions stopped on a prompt. Answer in
  place, as on the phone (the recommended option chosen to start with, your own words, Send), or open the session;
  what you answered in the last day is under Answered recently. A session's page shows its questions above the message
  box, and Sessions marks a session that has one. Answers go through `POST /v1/sessions/form-answer` as you.
  The phone now says "The question changed. Look again and answer." where it showed the plugin's bare reason
  ("changed") for an answer to a question the agent had replaced.
- **The phone's chat takes 10,000 characters, and never cuts a message short** (sc-10555). From 9,000 the count shows
  above the message box; past the limit it says so, and Send as a file moves the message into a .txt file. A paste
  that would take it past the limit goes as `pasted-text-<date>-<time>.txt` instead of into the box.
- **A page's chat takes pictures and files, and messages up to 10,000 characters** (sc-10554). The paperclip beside
  the box attaches pictures and files, as do pasting and dropping, with previews to take back before sending; they
  reach the agent the way the phone's and the dashboard's do. From 9,000 characters a banner above the box counts up to
  the limit. Past it, Send waits and the banner offers to send the text as a file. Nothing is cut short any more: a
  paste that would go past the limit is attached as `pasted-text-<date>-<time>.txt`. What a person says in a session,
  from any app, may now be 12,000 characters (48,000 bytes) in up to 400 lines, up from 8,000 bytes in 200, so a
  page's chat has room for its place and quote in front of 10,000 characters of the person's own. The control plane
  takes pictures and files from the pages service's `speak` token, only from a page's chat.
- **A question at the bottom of a chat folds away to answer later** (sc-10514). The chevron at the top of a question's
  card, or of a blocked session's prompt, folds it to one line saying what it asks; the chat and the message box carry
  on, and a tap on the line opens it again.
- **The phone no longer flashes "offline" while a machine relinks** (sc-10532). A deploy of the control plane unlinks
  every node for a few seconds; the chat said "<machine> is offline" each time. A node counts as offline only once it's
  been away a while (30 seconds after its link ended, and at least 10 seconds after the phone first saw it unlinked); before that
  the chat says Reconnecting…, and the Sessions list's Offline section leaves it out.
- **The phone says plainly why a message hasn't gone, and one stuck message no longer stops the rest** (sc-10512).
  A message to a machine that's offline says so at once, with how long it's been offline, and that it goes once the
  machine is back. A say whose machine didn't answer in time showed as failed with only Delete, and every message after
  it waited behind it with "Send this first"; it now reads "Its machine didn't answer in time: it may or may not have
  been sent" with Send again, and the messages after it go. Only a message held in the session's input box keeps the
  rest waiting. The share sheet's waiting state is called Queued.
- **The dashboard names shared tools as tools.** Machines' Shared tools list called each tool "the session “browser” on laptop" and ran its allowed callers together into one garbled name; it now reads "the browser tool on laptop", with each caller in plain words ("every session on workers").
- **The phone app selects text the usual way, and addresses are links** (sc-10509, sc-10515). A long press on a
  message starts a selection in place with handles and the system's Copy menu, instead of a Copy / Select Text menu
  and a sheet. A question's text can be selected too, and `https://` addresses in messages and questions open with a
  tap.
- **See which nodes anchored which before sealing names** (sc-10511). With session names sealed, a node can send by
  name only to nodes whose sealing keys it anchored at the sign-in service, and it anchors a node only when it seals
  secrets to it. `fleetlayer identity status` now lists every other node with whether this one anchored it (and why
  not), `fleetlayer identity status --fleet` shows every node's from the new `anchoring` part of its `node.status`
  reading, and a control plane started with `sealed_names` logs each node with gaps. Subscriptions and fallbacks an
  admin set by `<tab>@<node>` were checked: they still deliver with names sealed (docs/envelopes.md).
- **Every node anchors every other node the sign-in service vouches for** (first half of sc-9685). A node enrolled
  for workload identity now checks each node the fleet lists at the sign-in service every ten minutes, and anchors it
  when its binding there names the keys the control plane lists, without waiting to seal a secret to it. So with
  session names sealed, sends by name reach every enrolled node, and each node's sealed summaries reach its owner's
  other machines. A node is never pinned on the plane's word alone: a plane listing other keys than the binding pins
  and refuses nothing, and a node already pinned keeps its keys (anchored if the binding names them, refused if it
  names others, as before). A node anchored this way still proves its post-quantum key before any secret goes to it.
  `fleetlayer identity status` says why a node isn't anchored yet, and the heartbeat fails when these checks haven't
  completed for two hours.
- **A machine that goes to sleep shows offline within seconds of a send to it, not two minutes.** A Mac that slept
  (a 16-second power cut moved it to battery, whose setting slept it, and it stayed asleep on AC) kept showing online
  for up to two minutes after each sleep, while sends to its sessions timed out after 35 seconds with "may or may not
  have been sent". The control plane now pings each node every 15 seconds and drops it after two missed pings (within
  50 seconds), and when any request to a node goes unanswered it pings at once and drops the link if that goes
  unanswered too, so the next send is told the machine is offline. The node sends its own WebSocket ping every
  15 seconds and drops a link it has heard nothing on for 45 seconds (was 100), which also keeps a proxy's idle timeout
  away from a quiet link. A node's `lastSeenAt` is now also written when its link ends, so a client can tell a node
  that just unlinked (a deploy's restart) from one that's been gone a while. Either side works with the other's older
  release.

- **A corrupt transcript index rebuilds itself** (sc-10494). A node whose `transcript-index.db` SQLite found corrupt
  failed every round until someone moved the file by hand. Now the node moves it aside as `transcript-index.corrupt.db`
  (one copy, kept seven days), builds it again from the transcripts, says so once in its log and in the status
  reading's `transcriptIndex.repaired`, and calls it a problem only if it goes corrupt again within a day. Searches scan
  the transcripts while it rebuilds.
- **Release and Cancel on the dashboard's Leases page** (sc-10266). The holder's owner, or an admin, ends a held lease
  or cancels a waiting one from its row; the holder is told who ended it (`ended_by_person`). The page gets each
  lease's payload and reason from the leases plugin as the person looking, so another person's lease shows what it
  claims only to someone who may read the holder's session. Built on a new way for a signed-in person to call a plugin:
  `POST /v1/plugins/call`, audited as `call` on `plugin:<name>@<node>`, passed to plugins that list the method in a
  new `people` role (`_fleetlayer.dev/person/call`), and decided by the plugin with the access policy. Both the control
  plane and the plugin's node need this release (link capability `plugin-call`); the dashboard needs its delegate
  token for either.

- **A message to a session on another machine is sealed whole (sc-10391).** With sealed names on, the sending
  machine seals the message's words with its address to the target machine, so the control plane passes them on
  without reading them, and can't swap them. A start's first prompt (a handoff's note included) is sealed the same
  way, and the session's machine frames it as the control plane says (outside data, a team's session); an approval of the start says the first message is sealed and can't be shown there, and is bound to it. A control plane keeps nothing of what people say to the sessions of a
  machine that seals its transcripts. Every machine should run this release before sealed names are switched on:
  an older machine shows a sealed message's words as empty.

- **A sealed machine's conversations name who said what, and a finished child's notice quotes it again
  (sc-10441).** The session's own machine now keeps who the control plane named in front of each person's message
  and fills in `speaker` itself, inside the seal, so the phone shows the name on a sealed timeline too. A parent
  session's notice that its child finished quotes the child's last message again when the child's machine seals: the
  parent's own machine reads it, as the parent, and opens it.

- **The dashboard reads sealed conversations through its own node (sc-10439).** A machine that seals its transcripts
  seals each page to the dashboard's node when the person signed in may read it and both machines have the same owner,
  so its conversations and search hits show on the dashboard instead of as sealed. Give the dashboard plugin the
  `transcript.read` grant and name it in the policy's new `act_for_people` (`["plugin:dashboard@<node>"]`, one plugin
  on one node each). Each read is decided as the person's own and audited as the dashboard reading for them. A machine
  that seals now refuses a delegate token's reads outright. Until both settings are there the dashboard reads with its
  delegate token as before.

- **Put a secret from any browser, signed with your passkey (sc-10117).** The dashboard's Machines page links to a
  form on your sign-in service that seals a secret in the browser to one of your machines' own keys and signs it with
  your passkey; the machine checks the passkey's assertion itself against the key the sign-in service serves, and the
  control plane passes on ciphertext only ([credentials](credentials.md)). Needs the machine enrolled for workload
  identity, and the control plane, the sign-in service and the machine all on this release.
- **The phone offers Send anyway for a message it already counted as sent (sc-10460).** When Claude Code puts one of
  your messages back in its input box after the phone saw it go through, or a message you sent from another device is
  held there, the session's chat shows it above the box with Send anyway and Clear, rather than only a Clear for
  unknown text. Your later messages wait until one of them is done.

- **Sessions say when they need a restart (sc-10469).** A running session's meta lists why it should be restarted to
  pick up a change (`restartNeeded`): Claude Code's plugin says when a newer Claude Code is installed than the one it
  runs, and the node says when Fleetlayer's MCP tools changed since the session started (a session keeps the tools it
  listed at start). The dashboard marks such a session "Restart needed" and names the reasons beside Restart, and the
  phone's menu says "Restart (update waiting)". `fleetlayer session restart --needed` rolls through just those, and
  `--on` takes a pattern or a list of nodes (`--on 'agents-*'`).

- **Restart a node's sessions from the dashboard or your phone (sc-10469).** In Machines, "Restart sessions…" under a
  node restarts all its Claude Code and Codex sessions, or just the ones that need it, one at a time as you; on the
  phone, a long press on a node's heading (grouped by node) does the same after asking. The row and the heading say
  how far it has got. Through the control plane's new `POST /v1/nodes/restart`. From the command line,
  `fleetlayer session restart --parallel 4` restarts four at once.

- **A person's phone shows her own sessions' names (sc-10403).** A machine now seals each session's names (its
  sealed directory entry) to the same readers as its summaries: its owner's machines, her own devices as she recorded
  them at the sign-in service, and the admins' devices on the admins' machines. The phone app names its sealing key
  when it asks for the fleet (`GET /v1/fleet?reader=<kid>`), and the plane passes on the entries sealed to it, so
  another person's names never reach it and nobody's phone downloads entries it can't open.
- **The phone app can open sealed session names (sc-10459).** A machine that seals its sessions' names puts each
  session's tab, title and folder in a sealed entry; the phone, once it's a reader, opens them with a node's checks
  (the machine's key from the sign-in service, never an older entry after a newer) and shows no name the plane put in
  the clear beside them. Machines seal the entries to phones, and the plane passes them on, from sc-10403.
- **The phone app opens sealed conversations (sc-10392).** A machine that seals its transcripts to its owner's devices
  (`transcripts: {sealed: true}`) can now be read from the owner's phone once the phone is a reader: conversations, subagents,
  records, images and search hits open with the same checks a node makes, the machine's key taken from the sign-in
  service. Turn sealing on for a machine once its owner's phone is a reader.
- **One CI summary per commit (sc-10358).** `fleetlayer subscribe ci --commit` still sends a failure the moment it
  happens, but gathers the rest into one message once every workflow for the commit has finished: what passed, what
  failed, and what was cancelled, with the newer push that took over and the command to follow it. Skipped runs, and
  a run its own workflow replaced, aren't messages. Subscribing again shows the results so far in the command's
  output instead of sending them again. `--each` keeps one message per result ([CI results](guides/ci-results.md)).
- **`ask` is an MCP tool (sc-10149).** Fleetlayer's MCP server offers `ask`, which does what `fleetlayer ask` does: one
  question from its fields, or up to four as a form, answered with the question's ID, the answer arriving as a
  message. Agents without a shell can ask without stopping too ([MCP](mcp.md), [questions](plugins/questions.md)).
- **A message Claude Code puts back in its input box is held for you, never lost (sc-10445).** On 7 Dec a long
  message from the phone went in, Claude Code queued it, then put it back in the input box unanswered, and nothing
  noticed: the session sat idle with it there, and the phone could only offer Clear. The node now recognises its own
  say put back there (its text letter for letter, or its first line and the pill of exactly its other lines) and
  holds it as that message, when it saw that message in Claude Code's queue in the last three minutes (not one
  recalled from the prompt history after its answer): the session lists it (`leftSays`), Send anyway enters it (the control plane no longer
  refuses it as delivered while the node holds it), and a retry of it presses Enter. A newer message never sends it
  first, and text typed in the terminal is never claimed. A stop no longer clears a message of yours that was queued
  behind the stopped turn, or an older one, that came back in the box: that one is held too; only the stopped turn's
  own message, which is in the transcript, is cleared.
- **A refused Clear or Stop in the phone's chat says why (sc-10409).** The node's own reason ("… is waiting on a
  prompt: answer it first, so nothing was cleared") replaces "It can't be cleared right now."
- **The phone adds itself as a reader of your own machines (sc-10382).** Once a phone's approver key counts, it offers
  to add its key at the fleet's sign-in service, signed by that approver key and confirmed there with your passkey, so
  your machines seal summaries to it. The sign-in page and the app show the same short fingerprint.
- **Transcripts can be sealed to their reader (sc-10323, step 2).** With `transcripts: {sealed: true}` in node.yaml, a
  node seals every transcript page and search hit to the one reader that asked, for that one request: the asking
  node's anchored key, or the owner's devices recorded at the sign-in service. The control plane carries only
  ciphertext, and can't replay or swap pages. Every node now sends a nonce with its reads and searches and opens what
  comes back; the person routes pass sealed pages on as `{sessionId, format, sealed}`. Off by default: turn it on for
  a machine once its owner's app opens sealed pages ([envelopes](envelopes.md#sealed-transcripts)).

- **The share sheet never strands a message (sc-10411, sc-10412).** A long message held in the session's input box
  (its first line shown as a pasted block) says **Held** and offers **Send Anyway**, instead of "Not Sent". Send again
  goes under the same message ID, so a message is never typed twice; a try with no answer can be left to the app after
  eight seconds; and text that couldn't be sent becomes that session's draft in the app. The message box is iOS's own
  text view, so long messages type without lag, and Send hides the keyboard first (sc-10156, sc-10157). The sheet shows
  at once while a photo is still being read (sc-10154), and its suggestions in the top row carry the session's picture,
  icon or initials instead of a grey circle (sc-10155).
- **A person's phone reads her own machines' summaries (sc-10321, sign-in side).** The sign-in service records each
  person's devices as readers: the phone signs its sealing key with its approver key and she confirms it with her
  passkey on `/account/devices/add`, lists or removes them on `/account/devices` (an admin can remove one, never add
  one), and her own machines, and only hers, ask for them with a signed `/workload/devices`. The app's part comes next.
- **Record older machines' owners in one go (sc-10377).** The sign-in service's `/workload/owners` lists the nodes
  confirmed before owners were recorded, each with the owner the control plane names now, and records the ones left checked with
  one passkey step, so same-owner sealing can start without enrolling every machine again. A node enrolled again since
  its key was confirmed is left for its own confirm.
- **Send a secret from the phone to an agent's machine (sc-10401).** A session's menu has **Send a secret** on the
  person's own machines: a name, the secret and the variable `fleetlayer secrets run` sets, signed with Face ID or a
  fingerprint by the phone's approver key and sealed on the phone to the machine's two keys, so the control plane
  carries only ciphertext. The phone checks the machine's keys at the fleet's sign-in service against the key a person
  confirmed there, and the node's receipt against what it sent. The session is told it's there, never the value, and
  nothing typed is kept. Android, and the iPhone from iOS 26 (CryptoKit's post-quantum HPKE seals it there).
- **"What is Fleetlayer?", a page for someone you invite.** [What is Fleetlayer?](what-is-fleetlayer.md) explains it
  twice, in two tabs: **Standard** for someone a family member or colleague just invited (what agents can do for them,
  what stays private, and what to do next: a passkey, the phone app, a first chat), and **Technical** for the person
  setting it up. The tabs work without JavaScript, remember the reader's choice, and both versions are in the page's
  Markdown copy and llms.txt. After someone makes their passkey from an invite, the sign-in service now welcomes them
  and links to it, and so do the invite page and the page for joining with an account you already have.
- **A rollback within the day no longer restarts it (sc-10394).** On the node link and the peer link, a pin followed
  down by a rollback keeps the time its version was first agreed, and a plain peer hello within the day keeps the pin,
  so a side that rolls back again and again can't keep a pin from ever settling. A peer rolled back on purpose after its pin settled
  links again after `fleetlayer-control peer unpin <name>`, which the refusal now names.
- **A shared tool's server moves to the new program after an update (sc-10362).** The tool keeper notices a server
  whose program was replaced or removed since it started. It stops one no connection has, and the node no longer takes
  one back after its restart or keeps one for a caller who left, so the caller's next connection starts the new
  program. Before, a caller that reconnected within its keep window kept an old server through every update. A server
  still on a replaced program after 6 hours turns the node's health red.
- **An agent's question takes an answer over several lines on the phone.** The own-words box in a question card grows
  to eight lines and Return starts a new line. The questions plugin quotes each line of such an answer ("> ") in the
  message the agent gets, so a line starting with / or ! no longer makes the message impossible to type (it was
  refused and retried every minute). A blocked session's menu keeps one line.
- **The peer link's version pin settles for a day, as the node link's does (sc-10369).** A control plane rolled back
  soon after an upgrade that brought a newer peer-link version (a failed health check) still links to its peers, and
  their pins follow it down; after a day, a lower version, a lost protection or a plain hello is refused as before. The
  pin is kept in a new `peers.link_pin` column (migration 0119); a version recorded before it counts as long settled.
- **A session's page keeps its head and message box in view (sc-9814).** In the dashboard, the session's name and
  status stay at the top of the window as the conversation scrolls (under the bar on a phone), with Details at their
  right; Details opens as a panel over the conversation. The message box stays at the bottom of the window all the way
  to the newest message, and the page opens at the newest message even when pictures in it load late.
- **Session titles start with the work.** The dashboard drops a leading "The session" or "This session" from a
  session's one-line summary, and the summaries plugin no longer writes one: the line is the session's title in a list of
  sessions.
- **Same-owner sealing starts by itself (sc-10378).** Without `same_owner` in node.yaml, a node starts sealing summaries
  and session names only to machines with its own owner the first time the owners the sign-in service shows (its own and
  its anchored nodes') include two different people or teams, and stays on (`same-owner` in its state folder): a plane
  with one person, or without recorded owners, changes nothing, and the control plane can't turn it off. `same_owner:
  true` turns it on from the start, `same_owner: false` keeps it off (with a warning at start if it had started).
- **A person's machines show their transcripts only to her own machines and devices (sc-10323, security).** While
  same-owner sealing is on (set, or started by itself on a plane with several owners), a node a person owns now checks each transcript read and search the control plane
  passes it, as well as the control plane's own policy check. It answers only:
  - itself;
  - her other machines, as the sign-in service records their owners;
  - her, through the app or dashboard (an admin reads only the machines she owns);
  - a read through a share.

  A parent's notice that its child finished carries the child's last message only when the child's machine shows it
  to the parent's. A terminal on one of her sessions is held to the same readers (sc-10390), since its scrollback
  shows the conversation.

  Anyone else is refused, and the refusal is noted in the node's audit log. A wrong policy no longer shows one person's
  sessions to another. Transcripts still cross the control plane unsealed; sealing each page to its reader comes next.
  The control plane now tells the node who a person reading is (`reader` on `link/transcript_serve` and
  `link/transcript_search_serve`), and whether a read goes through a share (`shared`).
- **A person's own machines seal summaries to her own devices (sc-10321, the node's part).** A machine a person
  owns asks the sign-in service, with a signed request, for the devices she recorded there and seals each summary to
  them too; the answer's version is kept on disk so a removed phone is never brought back by an older answer, and a
  sign-in service without the request means no devices. Machines of a team, the organisation or nobody are unchanged.
  The sign-in service's page and the app's button come next (sc-10382).
- **A node refused at its hello is heard (sc-10344, from hosted audit's review).** A node the control plane refused
  (a key that no longer matches its pin) only looked offline, and `/healthz` still counted it as linked, so a deploy's
  health check passed. Now `linkedNodes` counts only nodes whose hello was welcomed, each refused node is a `/healthz`
  warning, and the refusal is published on `access` as `node.link_refused`, once per reason. A node whose token keeps
  opening links that don't prove its keys (five within a minute) is published as `node.token_misused` and degraded on
  `/healthz`: most likely a copy of its token in someone else's hands, and a join replaces the token. The link
  contract lists `sign-key-proof` (sc-10343's `link/challenge` and `signKeyProof`) as a capability.
- **Sealed summaries and session names can go only to machines with the same owner (sc-10322).** With
  `summaries: {same_owner: true}` in node.yaml, a node seals them to itself and to the anchored nodes whose owner, as an
  admin confirmed it at the sign-in service, is its own, and believes them only from those: a member's summaries never
  reach another member's machine or the admins' machines. An owner that can't be checked leaves that node out, and a
  handover counts within 15 minutes. Off by default: nodes confirmed before owners were recorded have none, so confirm those again
  first (`fleetlayer identity status` shows which).
- **A node takes a secret put from its owner's device (sc-10117).** A put can be signed by a person's device with its
  approver key instead of by a node, and sent from the device to the control plane's `POST /v1/secrets/put` (device
  tokens only, checked as the person's `put_secret`); the target checks it with the key the sign-in service pinned for
  that person (asked live, never from the plane), and takes it only from the node's confirmed owner or a person listed
  in `identity: {put_secrets_from: […]}`. Names a person put stay theirs. A node asking the sign-in service for its own
  owner now reads its own key's pin (the answer names the key), a pin confirmed before owners were recorded can be
  confirmed again to get one, and an owner it can't read is an error, never "nobody". Puts from anyone are tighter too: a put can't
  take over the variable another put secret sets, a removal that arrives before its put still keeps that put out, and
  `fleetlayer secrets forget` leaves a floor so nothing sealed before it is taken after.
- **The sign-in service records each node's owner, confirmed with an admin's passkey (sc-10322, sc-10117).**
  Confirming a node's key now shows its owner as the control plane names it (a person, shown by handle and recorded by
  ID, which no one else can take later; a team; the organisation; or nobody: the admins'), and records exactly that
  owner, never the admin who confirms (who may be setting up someone else's machine); confirming again after a
  handover (`fleetlayer identity enrol` once the owner changed) records the new one. Nodes of the same tenant ask for
  it with a signed `POST /workload/owner`, and a node takes an owner only from there, never from the control plane: an
  answer is used for at most the age its check allows, never an older owner than one seen, and refused rather than
  guessed when the sign-in service can't be asked. `fleetlayer identity status` shows the node's own. Machines
  confirmed before this have no recorded owner: other nodes treat theirs as unknown, never as nobody's, until an admin
  confirms them again.
- **`fleetlayer lease values` and `applied` work through the MCP tool server.** The leases plugin listed both tools
  but answered "no tool called values" when they were called, so an applier (Quietdeck's Gmail-filter runner) could
  never report what it accepts or whether a claim was applied. The server now serves every tool it lists.
- **Another person's leases: the policy check works (sc-10309 fix).** The leases plugin asked the control plane
  whether an agent may `read` a holder's session, a question the plane didn't answer ("isn't something a tenant
  owns"), so another person's lease details were always hidden and every list logged a warning per holder. The plane now
  answers a look-only `read` on a session (`_fleetlayer.dev/access/check` with `peek`); the plugin keeps each answer a
  minute and logs a failed check once every 10 minutes.

- **Agents whose work is done say so instead of idling.** The basics and `fleetlayer-practices` now tell a session that
  has finished its work to stop the pings (unsubscribe or hand its subscriptions over); a session another session
  started for that work also wraps up and closes, leaving new unrelated work to a fresh session, while every other
  session stays open, rather than answering every incoming notice with "nothing to do".
- **The phone apps read sealed summaries (sc-9683, the app's part).** Android, and the iPhone from iOS 26. In the plane root settings, an admin's phone
  can **Read sealed summaries here**: it makes its own sealing key, binds it with the admin key (face or fingerprint)
  and sends the binding to the plane, and the admins' machines seal each new summary to it too. The phone opens one
  only when it's sealed to it, for the session it's shown under, and signed by that node's key as the fleet lists it
  and the phone pinned the first time. The app also now shows the control plane's summary sentence, which it skipped
  before.
  before. The iPhone app follows.
- **Claude Code's AskUserQuestion can become `fleetlayer ask` (sc-10149).** With `ask: true` in the Claude Code
  plugin's config (off by default), a `PreToolUse` hook refuses AskUserQuestion wherever the node's questions plugin
  serves the session, handing the agent its own questions as the `fleetlayer ask --form` to run and telling it to
  carry on (or finish its turn: the answer wakes it), and saying when the person is away or asleep. Anywhere else the
  question goes ahead. `fleetlayer ask hook` is the hook's command. Set-up:
  [fleetlayer-questions](plugins/questions.md#claude-codes-askuserquestion).
- **A question an agent asks with `fleetlayer ask` reaches your phone (sc-10149).** The plane pushes the questions
  plugin's `person.asked` to the phones of the people who may read the asking session, under their `question`
  setting: "Has a question for you" and the session's name, never the words. One `--to` a person notifies only them;
  a changed question doesn't notify again, a session notifies at most once a minute, and a low-priority one doesn't
  notify. The plane takes `person.asked` only from the node's plugin named `questions`, about a session that node has,
  and names the session itself. `--to` takes a handle (`dana`, `@dana`) and refuses anything else.
- **`fleetlayer session restart`: restart a session so it picks up a change** (sc-10353). Its agent is closed and
  resumed by its session ID in the same tab and folder, once it's idle with nothing typed and no prompt, keeping its
  tier, project, shares, subscriptions, watches and parent (which hears nothing). A session restarted while working or
  with background tasks is told so, with the tasks that stopped. `--all`, `--harness`, `--project` or `--tab` roll
  through a machine's sessions one at a time (`--dry-run` first); `--on <node>` and `--fleet` roll through another
  node's or the whole fleet's, each restart decided as `close` there. A person restarts one from the dashboard
  (Restart in a session's Details) or the phone (Restart in its menu), through `POST /v1/sessions/restart`, decided as
  their `close`. [Usage](usage.md#restarting-sessions) lists which changes need a restart.
- **The basics ask with `fleetlayer ask`.** Fleetlayer's basics and the `fleetlayer-practices` skill now tell agents
  to ask the person with `fleetlayer ask`, which doesn't stop the session, and to keep the harness's own question tool
  for when they truly can't go on without the answer.
- **The basics hook, after review (sc-10341).** A basics hook you delete by hand stays deleted, across restarts and
  updates (the plugin keeps a mark that it wrote it; `basics: false` and on again reinstalls it); taking it out removes only
  that hook from an entry it shares with yours; the plugin no longer writes `settings.json` if something else changed
  it since it was read, and keeps your keys in their order. `skills: false` now also removes the skills the node
  installed before, so the hook prints nothing.
- **A node's token without its keys drives nothing (security, sc-10343, from hosted audit's review).** A link served
  every method as its node from the moment it opened, and took the node's place at once, whether or not its hello was
  welcomed: someone holding a copied node token could act as the node (list and drive its sessions, take its messages)
  and push the real node off, with the key pins checked at hello alone. A link is now the node's only once its hello is
  welcomed. Until then it's served nothing but its hello and pings, what it sends unasked is ignored, it isn't routed
  to and doesn't replace the node's live link. A refused hello, or none within 10 seconds, closes it, and a node has at
  most four links waiting for their hello (the oldest makes way for a new one). The hello now proves the node's keys: its age keys are public, so it also
  signs the link's challenge (`link/challenge`) and its keys with the node's sign key (`signKeyProof`). Once a node has
  proved its sign key, a hello without a proof is refused; a node from before proofs still links, so it can update,
  and a join or `node add` resets the rule (a node rolled back to an older build, or that lost its key).
  A refused link that was never the node's no longer writes the fleet view's `linkRefused` while the node is linked,
  and is marked `unproven` when it isn't.
- **On a plane with several people, a webhook endpoint is its node's owner's (security, sc-10308).** Any agent could
  read every endpoint's settings and parser (what a sender delivers and how it's turned into events). Now an endpoint
  belongs to whoever owns its owner node, and once a second person signs in, other people's agents don't read it; one
  no node owns is for admins' agents. The dashboard shows a person who isn't an admin only the endpoints they may
  read. `owners:` can name an endpoint's owner.
- **A new Claude setup token is kept when its account is out of usage.** The AI accounts hub checks each token with
  one small request; an account at its weekly or 5-hour limit answers with the limit, which means the token works, so
  the hub now saves it rather than saying it doesn't work. A token can be replaced without waiting for the limit to reset.
- **A secret put the control plane refuses no longer makes its target a reader of the node's sealed data (part of
  sc-10322).** `fleetlayer secrets put` checks the target's keys at the sign-in service before sealing, as before, but
  records them as anchored (which also makes the target a reader of this node's sealed summaries and session names)
  only once the target's receipt is back. A mismatch is still refused at once.
- **A node on the main channel says when its control plane holds it back, and its trial checks more (sc-10229).**
  Nodes take a main build only after their plane, so a plane that hasn't named its build for a day, or hasn't taken a
  build that's been out a day, now shows in the node's heartbeat (update the plane). A build on trial must run the full
  ten minutes and run every plugin that ran on the build before, besides linking; a plugin that was already down doesn't
  count, and one that ran and then crashed once still passes. A main build whose commit GitHub can't compare (not on main) is skipped, instead of
  ending the update check.
- **The phone app offers the app API's version on every request (sc-10181).** It sends `Fleetlayer-Contract:
  app-api=1`. A control plane that speaks no version in common answers 426, and the app shows its sentence at the top
  of Sessions, with Update (the App Store) when it's the app that's behind; it asks again after a wait, so the notice
  goes once either side is upgraded. It reads the control plane's capabilities from `GET /v1/contracts` once connected,
  so newer features can check before they're offered.
- **New Session never picks a shared machine for you (sc-10303).** When the control plane suggests no machine, the
  phone and the dashboard used to fall back to the first one with room, which could be a team's. Now they pick one of
  yours or one nobody owns, and otherwise ask you to choose. The dashboard also marks shared machines in its machine
  menu and, once you choose one, says who else can read and message sessions there, as the phone does.
- **A machine restored with new keys links again after a join, and a node refused at its hello isn't shown online
  (sc-10329).** A build box resumed by a script that made fresh keys joined with its join token, but the control plane
  still held its old sign key and refused every link, so only `node add` let it back. A join now drops the sign key's
  pin as `node add` does, and the refusal names both ways back. Meanwhile the fleet view showed the box online on its
  last version, since a link counted as online from the moment it opened, before its hello was checked, and a refused
  node kept reconnecting: an auto-deployer read that as a build that couldn't link and rolled back two good builds.
  A node is now online only once its hello is welcomed, and one whose latest hello was refused carries
  `linkRefused: {reason, at}` in the fleet view. A join also closes the node's open links at once, and a hello only
  pins keys on a link whose token is still the node's. A hello refused for the node's keys says so
  (`data.reason: "key"`), and a node whose new build is on trial while its keys are refused no longer rolls the build
  back: the trial waits until it's let in, then starts again (unless the new build presents other keys than the one
  before, which the trial records: then the build broke them, and it goes back). The machines plugin also takes the node's sign key off a
  box before its snapshot and puts it back at the resume, as it does its other keys.
- **The phone's New Session says which machines are shared (sc-10260).** A team's machine shows as "shared" in the
  machine menu, and once chosen the form says which team can read and message sessions there ("everyone" for the
  organisation's own machines). Your own machines, and one nobody owns, say nothing.
- **Agents on a machine nobody owns keep their channels when a second person joins (sc-10305).** sc-10255 gave a
  channel nobody owns (a repository's CI, an alerts room) to admins' agents once a plane has more than one person, and
  left out agents on machines nobody owns, so their subscriptions stopped without a word the moment someone else
  signed in. Only an admin enrols a machine without an owner, so its agents now count as the admins' for channels,
  as they already did for what's on such machines. A member's agents still need `owners:` or a rule.
- **A subscription that stops being allowed says so (sc-10305).** When the rules change under an agent's own
  subscription (a second person joins, `owners:` gives the channel to someone else, a rule goes), the first event it
  misses is followed by one `access.subscription_stopped` event, delivered to the agent and shown to its owner, and to
  the admins when the agent's machine is nobody's; `access.subscription_resumed` says when it applies again. Each
  change is said once, after the event that revealed it went out. Watches aren't covered: they end when they fire.
- **Another person's leases show in the queue, not what they claim (sc-10309).** On a plane with more than one person,
  `fleetlayer lease list` and `lease show` gave every agent every lease's payload and reason, such as the other
  person's mail filter queries. Now they go only to:
  - the holder and its machine;
  - the kind's applier;
  - agents the access policy lets read the holder's session.

  Anyone else sees who holds and waits, marked `hidden`. Busy refusals, waiting lines and a stuck queue's status give
  reasons only for holders on the asker's machine. A plane with one person is unchanged.
- **Lease events and the Leases page's reading leave out what a lease claims and why (sc-10318).** `lease.started`,
  `lease.ended` and `lease.expired` carry the lease's ID, kind, holder and times, no payload, `payloadKey` or reason,
  and their summaries no reason. The `lease.kind` reading drops payload, reason and how a lease ended (`detail`). The
  dashboard's Leases page shows those only from what the leases plugin answers the person viewing it (sc-10266), and a
  service that applies leases reads them with `lease list --json` or `lease show`, as the kind's applier.
- **A member's machine gets no workload token by default (security, sc-10307).** On a plane with several people, the
  sign-in service gave a workload token for any audience, OpenBao's included, to any enrolled node, a member's too:
  `service:workload/<audience>` belongs to nobody, and nobody's things off a machine stayed everyone's. Now the
  default gives one only to the tenant's machines, the admins' and machines nobody owns; a member's or a team's
  machine (a rented one too) needs a rule naming the audience. The OpenBao guide says to bind
  each role on the node, never the audience or tenant alone. A plane of one person is unchanged.
- **An answer to an agent's question sent with no connection is kept on the phone (sc-10287).** The card says it's
  waiting to send, and the answer goes by itself once there's a connection, after a restart too. It names the
  question's version, so it never answers a question the agent has changed since. If it's refused once sent (someone
  answered first, the question changed or went), the card says why and can be answered again.
- **Every question waiting for you across the fleet, in one place on the phone (sc-10287).** While any session has a
  question for you, Sessions has a Questions row with how many. It opens them all, high priority first, then the
  oldest, each under its session's name (which opens the conversation), and each can be answered there. Pushed
  screens' round Back button now has a name for VoiceOver and TalkBack.
- **Sealed summaries are sealed to the plane's admin devices too (sc-9683, the node's part).** A node whose Unix user
  pinned the plane root (`fleetlayer plane root show --root fr_…`) checks the root's chain against the pin and how far
  it has checked it before, takes the sealing keys `GET /v1/seal-keys` serves only when one of the root's admins
  signed them (one per admin, never older than seen), and adds them to each summary's readers, on the admins' machines
  only (one person, or a machine an admin, the tenant or nobody owns: the fleet answer's `adminDevices`), so a
  member's sessions never reach the admins' devices. The pin check is shared with the command line
  (`root::check_pin`). The apps opening them comes next.

- **The dashboard suggests a new session's folders while names are sealed (sc-10079).** The control plane records no
  folders when names are sealed, so the New session page's suggestions went stale, then empty. It now suggests each
  machine's folders from its sessions the person may read (the fleet the dashboard's node opens), most recently
  active first, then the control plane's.
- **The phone answers questions an agent asks without stopping (sc-10287, first part).** A session's questions for
  the person (its `forms`, sc-10149) show as a card in its conversation, under what the agent last said: a topic, a
  title, each question with its options (the agent's recommended one marked) and a field for their own words. Nothing
  goes until Send, and the answer is sent with `POST /v1/sessions/form-answer`. If someone else answered first, the card
  says who and from which device; a question the agent changed or took back says so. A session with a question waiting
  has a "?" beside its name in the list. Questions addressed to someone else aren't shown.
- **Agents ask without stopping: `fleetlayer ask` (sc-10149).** A new plugin, `fleetlayer-questions`, on each node
  whose agents may ask. An agent asks (`fleetlayer ask "Ship it today?"`, `--option` for choices, `--many`, `--text`,
  up to four at once with `--form`) and carries on; the question shows on its session in every app, the first answer
  from any device is taken, and it comes back to the session as a message, once. `fleetlayer ask status` and `cancel`;
  `--replaces` changes a question. A `person.asked` event on the `questions` channel tells apps one is waiting (who
  asks and how many questions, never their words). Plugins can now name a message's delivery ID (`deliveryId` on
  `message/send`), so a retry after a restart isn't delivered twice. Set-up: [fleetlayer-questions](plugins/questions.md).
- **Pictures and files stay with a draft on the phone (sc-10161).** Before, a draft's words survived leaving the chat
  or closing the app, but the pictures and files attached to it were lost. They're now kept with the draft, for each
  session, until the message is sent or they're removed. They move with the draft when a session is followed or the
  draft is sent from an ended session's bar. If a session takes fewer than the draft holds, the box says so and Send
  waits until some are removed.
- **The chat's round Back and More buttons have names** for VoiceOver and TalkBack. They had icons only and were
  read as unnamed buttons.
- **A shared browser's tab groups show the session's tab while names are sealed (sc-10037).** A session using a shared
  tool is named to the control plane by its session ID, so its tab group showed that ID. Its node now seals the tab to
  the tool's node beside the request (`label` in `link/tool_open` and `link/tool_serve`, passed on unread); the tool's node names
  a new server's tab group after it when the caller's own node sealed it for that session, and the plane still sees
  only the ID. A tab used as a tool's argument (`{session}`) no longer starts with `-`.
- **A claim lease its service can't apply is refused, or ends saying why** (sc-10264). A `gmail-filter` lease for an
  account the filter service doesn't have was accepted, approved and sat held with no filter. A kind can now name its
  `applier:`, which says which values it takes (`fleetlayer lease values`), so an acquire naming another is refused
  at once with the ones it takes (`lease list` shows them), and reports each lease (`fleetlayer lease applied`, with
  `--failed` ending it as `not_applied` and telling its holder). The skill's and guides' examples no longer name an
  account.
- **A Leases page in the dashboard (sc-10266).** Every lease the leases plugin keeps, a tab per kind: the leases held,
  waiting and waiting for approval, who holds each (linked to its session), why, since when and when it runs out; a
  claim kind's payload as columns (a mail filter's account and query) and, for a kind whose claims a service applies,
  whether each one is in place; and the leases that ended in the last day, with how. The `lease.kind` reading carries
  each lease for it (`leases`, `ended`). Releasing or cancelling a lease from the page comes next.
- **Questions on a session, answered from any device (sc-10149, first part).** A plugin can put questions for a person
  on a session (`_fleetlayer.dev/session/forms`, grant `session.forms`); they show on the session's `meta.forms`, and a
  person answers with `POST /v1/sessions/form-answer`, checked as their `answer` on the session. The plane names who
  answered and the form's plugin takes the first answer to the version that's open. Only a signed-in person answers:
  nodes, agents and services are refused. The questions plugin and `fleetlayer ask`, built on this, come next
  ([Questions for a person](protocol.md#questions-for-a-person-forms-on-a-session)).
- **Select Text on the iPhone (sc-10159).** A long press on a message offers Copy (the whole message) and Select Text,
  which opens it in iOS's own text view: press and drag to select, handles, scrolling at the edge, iOS's Copy, Look Up
  and Translate. Android keeps selecting in place.
- **Every Claude Code session starts with Fleetlayer's basics.** The `fleetlayer` skill gains `basics.md`, a short
  index of how to work on a fleet (ask the person so they see it, then keep going; message by address; never poll;
  resume by session ID; leases before heavy builds; secrets never in chat; checks on everything in the background;
  git beside other sessions) and which skill to read for what. The Claude Code plugin adds a `SessionStart` hook to
  `~/.claude/settings.json` that prints it, so it's in context from the start and again after compaction; nobody's
  `CLAUDE.md` changes. `basics: false` in the plugin's config takes the hook out. Codex and other agents read the file
  from `~/.agents/skills/fleetlayer/basics.md` through the block in [Tell your agents about
  Fleetlayer](guides/agents-know-fleetlayer.md).
- **Two new skills.** `fleetlayer-practices` has those practices in full, and `fleetlayer-events` takes the
  channels, CI results, webhook endpoints and watches out of the `fleetlayer` skill, which is shorter for it.
- **Handing a machine over says what stays behind** (sc-10257). `invite add --node` and `node owner` move only the
  machine's owner: its earlier sessions' transcripts, sign-ins, secrets and files stay in its home, its token stays
  the same, and those sessions count as the new owner's. Both now say so when the machine had an owner or sessions,
  with the command to rotate its token. `invite add --role admin` warns when nobody has signed up yet, since whoever
  redeems the first admin invite owns every machine without an owner.

- **Pasting into the phone's message box works on iOS 27 (sc-10158).** The box on iOS is now iOS's own text view, so
  paste, the edit menu, dictation and selection behave as in any iPhone app. Android is unchanged.
- **The phone shows Send anyway and Retry only where the node has them.** A message held in a session's input box gets
  them when its node's link agreed `send-left` (`link.capabilities` in `GET /v1/fleet`); an older node's gets Send
  again and Delete.
- **A plane can't deliver one sealed message twice (sc-10148).** A node remembered at most 512 delivery IDs, for ten
  minutes by its own clock, while a sealed address stays usable for up to eleven, and the plane picks the IDs of its own
  deliveries: it could push a message's ID out with deliveries of its own, or wait out the window, and hand the same
  address over again. A delivery by sealed address is now remembered until its address can't be used, never pushed out
  by others, kept across a restart; past 4,096 at once a new one is refused. A sealed start's ID is kept on disk too
  (`sealed-starts.json`), so a restart can't serve it twice. Found by a model of sealed addresses.
- **One person's requests stay theirs** (sc-10254). On a plane with more than one person, an agent subscribed to the
  `access` or `secrets` channel gets only what's about its own person or team: their agents' requests (with the agent's
  own words) and refusals, the requests they decide, and their machines' redacted secrets (a machine nobody owns: the
  admins'). Before, every subscriber got every request, so one person's approval plugin could read another person's
  agents' requests. A plane with one person who signs in is unchanged ([Approvals](approvals.md#for-plugins-and-actions-asking-the-person)).
- **On a plane with several people, a channel nobody owns is for admins' agents** (sc-10255). A member's agent could
  subscribe to any channel without an owner: a repository's CI with its issue and pull request text, a Matrix room. Now, once the tenant has more than one person who signs in, only admins' agents and the
  tenant's own subscribe to those; give a channel an owner (`owners: {"channel:ci": team:eng}`) or a rule to open it
  to others. Channels a team owns are open to its members' agents. `session.status`, `access` and `secrets` stay open
  (their events are filtered per subscriber), and a plane of one person is unchanged.
- **A team's handoff notes and done notices are marked too** (security, sc-10310). A handoff note too long for the
  first prompt, read with `fleetlayer session handoff-note`, arrived as plain text, and a session on a team's machine
  telling its parent it's done didn't say it was the team's. Into a session on a person's own machine, both now arrive
  as outside data, marked "a team's session: anyone in the team can steer it".
- **A team's agent's first prompt into someone's own session is outside data too** (security, sc-10304). A team's
  messages into a person's own session already arrived as outside data (sc-10256); a session a team's agent starts or
  resumes there, where a rule allows it, now gets its first prompt framed the same way.
- **A pages or app space nobody owns is the admins' once a second person joins** (security, sc-10302, from hosted
  audit's re-review). A space not named after someone's handle (`personal`, say) counted as nobody's, and nobody's
  things off a machine reached every agent, so a member's agents could read an admin's `personal` pages. On a plane
  with more than one person, such a space, and a path of a service that names owners (`owner_paths:`) that names
  nobody, is now reached only by admins' agents. Give each space its owner with `owners:`. Leases and workloads,
  which name no owner by design, stay open.
- **New Session suggests your own machine first** (sc-10256). It suggested the emptiest machine you may start on, so
  a private session could open on the team's machine, where the team reads it, because that machine had more room.
  `GET /v1/sessions/start` now suggests the emptiest of your own machines, else one no team owns, never a team's; a
  start that names no machine goes to the same one. Each node names its `owner` (`yours`, `team:<name>`, `tenant`),
  so the app can say which are shared. A team's or a policy's `owners:` pattern counts.
- **A shared session's messages into someone's own session are outside data** (security, sc-10256). Anyone in a team
  can chat in its sessions, and those sessions may message their members' sessions, so one person could have the
  shared agent ask the other's private session something and read the answer in the shared transcript. Once a tenant
  has more than one person, such a message arrives as outside data, labelled "a team's session: anyone in the team can
  steer it", so the private session treats it as a request to weigh, not its person's words.

- **A name worked out just before a node began sealing isn't sent (sc-10145).** sc-10036 held a request to the moment it
  began waiting for the link; one that worked out a session's tab while the link was down and found the link already
  back (the welcome had begun sealing) still sent it. Now each request is held to the moment it worked out a clear
  name: the link refuses it ("try again") if the node began sealing since, for a task it hands the name to as well, and
  notifications held from before sealing are dropped. Found by a model of sealed names.
- **A machine nobody owns is the admins' once a second person joins** (security, sc-10253). A member's agents reached
  any node with no owner, and their requests about it went to her: on a home plane whose machines were never given
  owners, her agent could read the admin's sessions there and approve itself. Now, with more than one person, only the
  admins' agents (and agents nobody owns) reach a machine nobody owns, and requests about it go to the admins. A plane
  of one person is unchanged.

- **The push relay's `/healthz` reports real failures** (sc-10203). It used to answer "ok" whenever the process was
  up. It now answers JSON with each platform's sends over the last hour (`sent`, `gone`, `failedPhone`,
  `failedProvider`, `refused`, `lastError`). It answers 503 when Apple or Google refuses the relay's own key or
  account and nothing has got through since, or when more than half of a platform's recent sends failed for reasons
  that aren't one phone's. Error messages no longer carry the request URL, which held a phone's push token. New page:
  [The push relay](push-relay.md).
- **Icon pictures come from the plane, never from an agent's address** (sc-10224). A session icon's `--picture` or
  `--site` is fetched by the control plane as the rule is set (https only, a host name that resolves to public
  addresses, checked on every redirect, 1 MiB at most), re-encoded as a PNG of 256 pixels at most, and served from
  `GET /v1/icons/<hash>` to people whose fleet shows it. An agent that sets a picture learns nothing about who views
  it; the source address stays in the audit log and `fleetlayer icon list` for the agent that set it. Apps load a
  `picture` from the plane with their own token. A picture or site rule set before this shows no icon until it's set
  again.
- **Taking over a session's browser tab finds that session's browser by its ID** (sc-10111). A node now says which
  session opens a tool (`callerSessionId` on `link/tool_open`), and a view finds the session's browser by it, and is
  decided again on it every 30 seconds. Before, a session renamed while its browser stayed open could have its
  browser shown to someone who asked for another session that took its old tab name. A tab two sessions share is
  refused (ask for one by its session ID), so a view is never approved for one and given the other's browser.

- **A passkey made during a hold is never the agent's** (sc-10206). When a person takes over a browser from their
  phone, the bridge removes every virtual authenticator the agent added beforehand (`WebAuthn.disable` in every tab and every other site's frame in it)
  before anything is shown, and ends the hold if the browser won't; the agent can't add one back until the hold ends.
- **A fallback for some of a channel's subjects** (sc-10217). `fleetlayer-control fallback ci visualci@agents --subject
  'your-org/*'` sends the events nobody subscribes to on those subjects (a subject, a whole repository, or a prefix)
  to the session that owns them, ahead of the channel's own fallback and the fleet's trouble fallback, so one
  project's failed CI no longer lands with another project's coordinator. The closest pattern wins, and the delivery
  says it came as that fallback. Migration 0114 ([Events](events.md#events-nobody-hears),
  [CI results](guides/ci-results.md)).
- **A link opens the phone app on a fleet (sc-10202).** `ai.fleetlayer.mobile:/connect?fleet=<address>` fills the
  fleet's address in on the first screen (or "Add a fleet"), and shows a fleet the phone is already signed in to.
  Only https addresses; it never signs in by itself.
- **The push relay's image honours `FLEETLAYER_PUSH_CONFIG`.** Its image passed `--config /etc/fleetlayer-push/push.yaml`
  itself, which overrode the variable, so a deployment that set it crash-looped looking for the default path. The
  path now comes from the variable, else that default.
- **The person's password manager stays out of agents' tabs on pages that focus a field as they load.** A page that
  adds a field and focuses it in the same moment (Apple's new-key page, sign-up and token pages) had 1Password's menu
  open before Fleetlayer marked the field, and Chrome took the tab from the agent. Fields are now marked as they take
  focus, inside open shadow roots too, and an agent's `browser_navigate` ends a sign-in it showed the person, so the
  next page isn't left open to the password manager (sc-10201).
- **A request you see but don't decide says "Someone else decides", not "An admin decides".** Since requests go to
  whoever owns what they're about, an admin sees others' browser takeovers without deciding them, and a member's
  agents' requests may go to an admin or to a team: the dashboard and the phone no longer name an admin (sc-10143).
- **People are refused in plain words.** The phone app and the dashboard showed a person the policy's wording
  (`person:masha may not attach fitness@app-builds (access control: …)`). A person now reads "You can't chat in fitness
  on app-builds. If you need it, ask one of this place's admins"; agents still get the policy's words, and the rule is
  in the audit log.

- **An invite can hand machines over.** `fleetlayer-control invite add --node <machine>` (repeatable; `nodes` in the
  admin API's `invite`) names machines that become the person's when they join, recorded as the inviter's change. Before,
  `node owner` had to wait until they'd signed up.

- **A member's approval requests go to her, not to every admin (sc-10116).** A request goes to whoever owns what it's
  about: the person or team that owns its target, the tenant's admins for the tenant's own things, and the asking
  agent's owner for nobody's. Only whoever it goes to sees it, decides it and gets the push; an admin also sees their own agents'.
  An `ask:` rule can send its requests to `admins`, a team or a person with `approvers:`. The admin token and the
  operator's command line still decide anything, recorded as such. An admin's `access` feed leaves out refusals about
  another person's agents. The request's `goesTo` says who it went to. Upgrading: requests filed before this go to the
  admins, as they did. [Who decides a request](access-control.md#who-decides-a-request).
- **A team's members chat in the sessions on its machine by default.** They could only read them until a rule added
  `attach`, so a shared project's session stayed read-only for the people it was for. People's default (`own`) now
  lets them read, chat in (`attach`) and start (`start`) sessions on machines their teams own. Answering its prompts,
  interrupting or closing one still takes a rule, and a `deny` rule takes the rest away.

- **After accepting an invite, people are told what to do next.** The sign-in service's signed-in page, where someone
  lands after making their passkey, now says to install the Fleetlayer app, type the fleet's address (the new `fleet:`
  setting, the control plane's public address) and sign in with that passkey, when an app on a phone signs in there.
  And someone already signed in whom the policy doesn't let use the app sees "No access" before any passkey prompt,
  not after it. An **Open in the Fleetlayer app** button and a QR code (`ai.fleetlayer.mobile:/connect?fleet=…`) open
  the app on that fleet (app 0.2.1 or later). The invite page no longer says "Join Default" for a place nobody has named, nor the handle the admins
  chose for them.

- **Everyone signs in to the phone app by default.** A member invited to a fleet used to need a `sign_in` rule on
  `service:mobile`, and without one the app's sign-in ended on "No access" right after their passkey (admins got in,
  so whoever set it up never saw it). The built-in default now lets every person sign in to the app: its device acts
  as them only, so it opens nothing they couldn't reach already. A `deny` rule, or `default_people: deny`, takes it
  away.

- **A long lease queue that keeps moving isn't reported as stuck.** A kind's `stuck_after` now counts from when the
  first in line joined or from the last time a slot changed hands, whichever is later, so a merge queue eight deep
  that hands over every few minutes no longer turns its node's health check red; a slot that stops changing hands
  still does.
- **A held browser keeps more of the person's sign-in to themselves** (sc-10114). While a person holds a browser from
  their phone, the agent may switch on only the domains a page needs, no longer WebAuthn (which could route a passkey
  they create to the agent's virtual authenticator), FedCm, DeviceAccess, Autofill or Debugger, and what WebAuthn or
  Autofill report from the held tab never reaches it. A
  message from the agent's browser driver the bridge can't parse (a lone surrogate, nesting too deep) is refused,
  where it used to go on unchecked past the bridge's and the guard's refusals. An HTTP sign-in's
  `Fetch.authRequired` reaches the agent bare; a page that floods a hold with requests can't push the sign-in POST out
  of what the bridge remembers (past 4,096, no posted data is the agent's at all); a method name written with JSON
  escapes is read like any other, in the bridge and the browser guard. The phone hears when its input is dropped for
  coming too fast, the node gives up on a bridge that stops reading after five seconds, and Chrome starts without the
  node's `FLEETLAYER_*` variables (the bridge's focus key among them).
- **Versions for every protocol** (sc-10181). Each protocol and format that crosses a process or a machine (the node
  link, plugins, connected fleets, the HTTP API, events, the CLI's JSON and the rest) is now a contract with a name,
  a version and a list of capabilities. They're listed in one registry file. `fleetlayer contracts` prints the
  contracts your build speaks, and so does `GET /v1/contracts` on a control plane, which asks no sign-in. The
  handshakes don't use it yet: the node link, plugins and connected fleets move to it one by one. A new page says
  how two builds of different ages agree on a version, and which changes each stage allows
  ([Versions and compatibility](compatibility.md)).
- **Follow main, signed** (sc-10184). Every commit on main that passes CI is published as a signed prerelease,
  `main-<sha12>`, shaped like a release: Linux and macOS tarballs, a `build.json` (commit, version, height, the control
  plane's newest migration) covered by `SHA256SUMS`, signed by `main-build.yml` on main, and the five ghcr images by
  digest (`IMAGES`), with `:main` moving to the newest. Nodes follow it with `update: {channel: main}`, always checking
  the signature: the highest build at least `min_age_minutes` (30) old, never past their control plane's commit (the
  plane now names its version and commit when a node links), checked against the signed `build.json` so a node never
  moves to a lower height. Builds older than 14 days are pruned, keeping the newest 50; `scripts/release/verify
  main-<sha12>` checks one. Any build a node updates itself to now runs on trial: not linked to its control plane within
  ten minutes, or crashing three times at start, and the node goes back to the build before it and holds that one (a
  day, then for good after a second failure); a node updates only while linked and with no build on trial
  ([Following main](releasing.md#following-main)). The installer takes a main build too
  (`FLEETLAYER_VERSION=main-<sha12>`), checking its signature with cosign. Signatures are minted only by the job that signs, never one that runs
  build code; nodes, the installer and `scripts/release/verify` pin the signing run's repository, trigger and ref as
  well as the workflow, and a node skips a main build whose height isn't GitHub's count of commits to it. The installer won't
  install a main build without cosign, and a machine that runs a control plane never rolls back across a change in the
  control plane's migrations (the failed build stays, held, and the heartbeat says so).
- **The node link agrees on its version** (sc-10181, step 2). A node's hello now offers the versions of the link it
  speaks, and the control plane answers with the one they'll use, or refuses with a message that says whether the node
  or the control plane needs upgrading. Nodes and control planes from before this still link (they're taken as link 1),
  and a capacity limit from a newer node that the control plane doesn't know is ignored instead of refusing the node.
  `GET /v1/fleet` lists what each linked node's link agreed (`link`), so the apps can show Send anyway and Retry only
  for nodes that have them (`send-left`).
- **Plugins agree on their version with the node** (sc-10181, step 3). The node offers the plugin protocol versions it
  speaks, each plugin answers with the one it speaks, and a plugin the node shares none with is reported broken with a
  message saying whether to upgrade the node or the plugin. The node now also checks the plugin's ACP version. Plugins
  from before this still start: they're taken as speaking the version they name in `protocol`.
- **Connected fleets agree on the version of their link** (sc-10181, step 4). Before dialling, a plane reads the other
  plane's `/v1/contracts`; when both speak versioned contracts, the link's handshake carries the versions and binds
  them into its proofs, and a plane with no version in common is told which side to upgrade. Once two planes have
  agreed one, neither accepts the older handshake from the other again. Planes from before this still link as they did.
- **The app API says its version on every answer** (sc-10181, step 5). A request to the control plane's `/v1/` API may
  name the versions of `app-api` it speaks in a `Fleetlayer-Contract` header (`app-api=1-2`); every answer carries
  the version used, and an app with none in common gets `426 Upgrade Required` saying which side to upgrade. A request
  without the header counts as version 1, so today's apps carry on. The push relay now ignores fields it doesn't know
  in a phone's registration, so a newer app can add one; a push itself stays strict, so nothing readable rides
  beside its sealed payload.
- **Contract breaks are reported in CI** (sc-10181, step 6). The node link's hello and welcome and the plugin
  contract's metadata now have JSON Schemas, snapshotted in `crates/fleetlayer-protocol/schemas/`. A test lists what
  changed since the snapshot, as breaks and additions, on each CI run's summary page; during alpha it only reports.
  `scripts/check-contracts` prints the same, and `scripts/check-contracts snapshot <tag>` takes new snapshots at a
  release.
- **This build is tried against the last release** (sc-10181, step 7). A new Compat workflow links this build's
  control plane with the last release's node and the other way round, on each push to main, and says on its summary
  page whether each pair linked or was refused cleanly. Information only during alpha.
- **A node refuses state a newer node wrote** (sc-10181, step 8). `~/.local/state/fleetlayer/FORMAT` records the
  format of the node's state; a node rolled back past a change to it stops at start and says to run the newer build,
  instead of misreading the files. A key in node.yaml that the node doesn't know now says which build the node is, and
  to upgrade it if the key is from a newer Fleetlayer.
- **A delivery kind or turn cause from a newer Fleetlayer reads as unknown** (sc-10181), instead of making the whole
  message unreadable: a newer node or plugin can add one without an older one refusing what it sends.
- **Links never agree less than before** (sc-10342, from hosted audit's downgrade review). A node remembers the link
  version and protections it agreed with each control plane (`~/.local/state/fleetlayer/link-pins.json`) and refuses a
  plane that later agrees less, with a warning; a control plane does the same for each connected fleet, by version.
  Protections are the capabilities marked `pinned` in `contracts.toml` (`sealed-names`); a plane rolled back to a build
  without an ordinary feature still links. Rollbacks on either side still link too: a pinned version or protection
  is enforced only once it has held for a day, and a node is held only to what its own build speaks. A refusal is a
  problem on the node's heartbeat, and between planes a `peer.downgrade` event on `access`. The Compat workflow checks
  that each pair agreed exactly the version and capabilities both builds speak, and the release's build attestation.
- **A message of several paragraphs from the phone is sent again, instead of stopping half-typed in the input box.**
  Claude Code, when busy, shows a long typed line as a pasted block (`[Pasted text #4]`), and Fleetlayer waited for
  the line itself before pasting the rest, so a message with a long first paragraph stopped with only that paragraph
  in the box and "the line then read something else". A long first line now counts as ours in either form. One
  session's stuck input box (an earlier message left there, someone typing) also no longer marks its node unhealthy;
  the node's health shows only delivery failures (the session manager unreachable, keys or pastes failing).
- **A message held in a session's input box never blocks you** (sc-10153). Held messages get Send anyway (Enter on
  what the box holds, `POST /v1/sessions/send-anyway`) and Retry (Enter when it's all still there, or typed again in
  full when only part went in, however long ago). Your next message sends a held one first when the box still holds
  exactly it, so they arrive in order. A held message resolves by itself once its box empties, as sent or gone, through
  each session's new `leftSays` and `resolvedSays`. The phone app shows a held message with Send anyway, Retry and
  Delete, and drops it or offers it again as the session's box resolves it.
- **Internals: sealed names are model-checked** (sc-10144). Three models check that a plane that seals never receives a
  clear name, that a node shows only names the session's node sealed (never an older one after a newer), and that a
  sealed message reaches only the session it names, once. They found two gaps, both open and filed: a request that
  works out its name while the link is down and finds the link back, sealed, can still go under its tab (sc-10145);
  and a plane can deliver a sealed message twice by pushing its delivery ID out of the node's memory, or once the ID
  runs out while the address, by a clock up to a minute ahead, is still fresh (sc-10148)
  ([Internals](internals.md#sealed-names-the-control-plane-never-reads-a-sessions-name)).
- **Agents set people's notifications and sessions' icons** (sc-10142). Each person's notification settings (which
  events notify them: `needs-you`, `question`, `done`, `message`; on which devices: phone, web, desktop, Slack, email;
  per session, and mutes) are on the control plane now, for the phone, the web chat and the desktop to follow
  (`GET`/`PUT /v1/me/notify`, and `notify` on each session of a device's fleet). An agent sets them with `fleetlayer
  notify`: its node owner's, and someone else's only for a session it started (or one on its own node shared with them)
  while they allow agents; every change is audited, and a permission prompt the person may answer still reaches them when an agent
  muted it. Phone pushes follow the settings. Sessions get icons by rule, each for one node's sessions (`fleetlayer icon set --project|--folder|--session`,
  a library icon, text, a site's icon or a logo), shown as `icon` on each session in `/v1/fleet`.
  [Notifications](notifications.md)
- **Internals: browser keys are model-checked** (sc-10103). A new section shows a tab's sign-in as a state machine and
  checks that a challenge signs in once, that no page is shown on a "yes" older than a "no" the dashboard heard, and
  that the idle sweep spares a key used since it read it. The model found two races, both now fixed: the sweep revoked
  a key used a moment after it read it as idle, and an old "yes" arriving after a newer "no" let a browser signing in
  just then see pages ([Internals](internals.md#browser-keys-a-key-that-cant-sign-in-shows-nothing-more)).
- **A request that waited out a link outage isn't sent in the clear to a plane that began sealing names (sc-10036).**
  A node that hadn't heard names were sealed worked out a session's name as its tab while its link was down, and a
  request that waited for the link sent it once the link came back, even to a plane restarted with `sealed_names`
  on meanwhile. Now the node refuses to send such a request ("try again"), and the second try names the session by
  its ID.
- **Sessions don't vanish while their node reconnects** (sc-10119). A restarted node's first lists hold only what its
  session managers have reported so far, and each list replaced the last, so `/v1/fleet` briefly left out sessions that
  were still running, and a phone's chat said "This session is gone" mid-typing. The sessions of a node that isn't
  linked (the control plane's own restart included) are now listed with `reconnecting: true` and `lastSeen` for
  `reconnect_minutes` (in `control.yaml`, 5 by default; after that they're listed unmarked under an offline node, as
  before), and those a node leaves out within a minute of linking stay listed the same way until it lists them again.
  [Dashboard](dashboard.md)
- **The phone's "it wasn't sent" notice goes once the session moves on.** A message whose text was left in a
  session's input line and then sent or cleared there stopped with the node's reason under it, and stayed there
  until deleted, long after the box was empty. It now leaves by itself once the session takes a turn after it
  stopped, or a later message to that session goes through. A message refused because the input line read something
  else after it was typed there was shown as failed, with only Delete: it's now held the same way, with Send again
  first.
- **The phone's chat never blanks while its session reconnects.** The app showed a conversation only while its
  session was in the plane's latest list, so a node restart or a deploy flashed "This session has ended" and took the
  message box with it. A chat now keeps the session as last heard and shows "Reconnecting…" at the top while it's
  missing (or the machine is offline, or the plane can't be reached), and says it has ended only when the session
  stops running or its node has been back 45 seconds without it. An ended chat keeps its draft, with Resume, Send to…
  (another running session) and Copy above the message box; a session that goes on as a new one in the same tab is
  followed, draft and all. Drafts are also saved the moment the app goes to the background.
  [Phone app](guides/phone-app.md#screens)
- **Taking over a browser tab is the person's own approval** (sc-10109, sc-10115). The request names them: they
  approve it with their own passkey, Touch ID or Face ID, and an admin may refuse it but no longer approves it for
  them (a member who isn't an admin couldn't approve their own before). The approval is bound to the device asking,
  which the request names, and to the session's browser connection, and waits five minutes to be used instead of an
  hour. Also: of several connections to the same browser the newest is taken over (two used to block takeovers); a node
  that's offline is refused before anything is asked; someone who may attach but not use the browser learns nothing
  about it; a removed device's views end at once; a view the control plane can't decide again ends; and the 30-second
  recheck of open streams restarts after a failure and is a `/healthz` problem when it stops.
- **Hand a secret to a session without it entering the chat** (`fleetlayer secrets put <name> --node <node>`, sc-10117).
  The value is read hidden from the terminal (or from stdin), sealed and signed on that machine to the target node's
  keys, and relayed by the control plane, which sees only the name and keeps nothing, and can't forge, replay or
  silently drop one (the target checks the putting node's signature and answers with a receipt). The target must be
  online. On the node it's `secret://<name>` for `fleetlayer secrets run` (which also sets the credential variable
  chosen with `--env`), optionally a file in `~/.local/share/fleetlayer/secret-files` (`--file`), scrubbed like any
  delivered secret and kept across restarts; `--session` tells a session its name, never its value.
  `fleetlayer secrets remove` takes it away. A new policy verb, `put_secret` on `secret:<name>@<node>`: agents on their
  owner's nodes, asked the first time like `sync`, never sessions listed in `untrusted:`. A node from before this
  release refuses puts, saying to upgrade it.
- **Inviting someone is easier to get right** (found by a dry run of adding a family member to a fleet).
  `fleetlayer-control invite add` now prints the link to send, not only the code, when `control.yaml` sets `signin:`.
  The code stays alone on stdout for scripts. When a person, not an agent, is refused (in the phone app or on the
  dashboard), the refusal now says to ask one of the place's admins instead of "report it to your person". The
  sign-in docs register the phone app under the name it really signs in with (`mobile`, returning to
  `ai.fleetlayer.mobile:/signin`), and say that members need a `sign_in` rule on `service:mobile`. The household
  guide gives every step of inviting someone, in the order they work.

- **A late "yes" about a browser key no longer undoes a "no".** The dashboard's answer cache took whichever answer
  arrived last, so an older check's "yes" landing after a newer "no" let a browser that was signing in just then see
  pages for up to a minute after its key stopped working. Answers are now numbered by when they were asked, and an
  older one never replaces a newer one, even after the newer one stops being trusted. Found by the browser-keys model.
- **The idle sweep no longer revokes a browser key used while it ran.** It picked keys unused for 90 days, then revoked
  each, so a key that signed a browser in between was revoked anyway. The revoke now checks the key is still unused, in
  the same statement. Found by the browser-keys model.
- **A dashboard with a `view` token is ready again.** Its `/healthz` read the fleet with no person, which the control
  plane refuses a view token, so it always answered 503 and Kubernetes never marked it ready (a `browser_keys`
  dashboard, sc-9994). For a view token it now answers 200 while the control plane answers and takes the token.
- **The internals page shows how each checked part works** (sc-10067). Each section now opens with a plain account
  and a state machine drawn from every state its model reaches (a lock holder, a federation ID's record, a delivery ID,
  a held message, a switch), above the rules and what the checker found; a generated map at the top says which part
  each section covers, and the page says once what "checked every way it can go" covers and what it doesn't.
- **A message to a connected fleet is never delivered twice after a timeout on the receiving side, and arrives within
  what its sender waits** (sc-9944). The peer message model gained a receiving plane whose own delivery to the session
  times out: it answered "not delivered" and forgot the federation ID, though the session may have taken it, so a
  resend was told "not delivered" or, once the node's own record was gone, delivered again. Now such a delivery (or a held one) is kept and answered "pending", then and to every
  resend. The sending plane tells the other its wait (`deadlineMs`, at most ten seconds, less the way back) and waits
  no longer than its own sender does, and the receiving plane delivers within it. "It may still arrive" answers carry
  `mayHaveArrived`. The node writes its delivery IDs on the blocking pool, still in order and before each handover.
  Docs: internals (a generated diagram), connected fleets.

- **Fixed: the control plane's storage key from the plane signer failed about half the time** (sc-9507). The signer
  read the control plane's one-time X25519 key as an Ed25519 key, which most X25519 keys aren't, so push handles often
  stayed unsealed until a lucky retry. It also wrote the secret before a waiting signer had a folder; it now refuses
  until the plane is set up. Found by the cells end-to-end run.
- **Link your own Google account** (sc-10092). Someone who signs in with a passkey can now link their account at a
  configured provider (Google Workspace, any OpenID Connect provider) under Linked accounts on the sign-in service's
  signed-in page, then use "Continue with Google" without an admin's invite. Linking and unlinking each take a fresh
  passkey (not one held for the operator's approval), and linking must come back to the same browser session. A link
  is refused for an account linked to anyone already (without naming them), for a second account at the same
  provider, or for someone who isn't a member of the provider's tenant. Unlinking never leaves the person without a
  way in, and signs out the browsers that came through that provider. Both send the person a security email and go in
  the audit log (`upstream_linked`, the new `upstream_unlinked`). [Sign-in](plugins/signin.md#linked-accounts)
- **`/healthz` names linked nodes too old for the control plane.** It knows the oldest node version it fully supports
  (now 0.4.28, raised with each "Upgrading" note that needs it) and lists linked nodes below it under `degraded`, by
  name and version, so an uptime check goes red when the control plane runs ahead of its nodes into a combination where
  features break (a control plane ran 11 hours that way, every check green). Nodes merely older than the control plane
  are `warnings`. The node list says why (`versionProblem`), and the dashboard shows "too old" beside the version
  (sc-10084).
- **A node can seal its session names itself (sc-10086).** `names: {sealed: true}` in node.yaml seals that node's
  session names from its start on, whatever the control plane says, so a plane someone else runs can't keep them
  readable: the same one-way switch as the control plane's `sealed_names`, set before the node links. The node tells
  the plane when it links; the plane records it for good and refuses a policy rule that names some of that node's
  sessions and not others. Other nodes seal addresses to it only when they seal too: set it on every node to keep a
  whole fleet's names from the plane. With names sealed either way, transcript search hits come back named by
  session ID, no longer by tab. Docs: envelopes (sealed session names), the skill.
- **Nothing a sender names gets a message past a usage hold.** A node let a delivery past the hold for a session paused
  for usage when its subkind started with `usage.`, which senders choose: another node's session, a service token, or
  an event's kind, so the usage channel's own events also reached a paused session subscribed to them. Now only the
  control plane's own notices pass, marked as such on the delivery (`usageNotice`), and a message or service send
  naming a `usage.` subkind is refused. The usage holds model checks it ([Internals](internals.md#messages-held-for-a-paused-session-none-lost-none-twice-in-order)).
- **A session ID that reads like a reserved name no longer becomes a session's name** (sc-10071). A session whose tab
  reads like a person, team, role or plugin already acted under its session ID. Now, when that ID itself reads like one
  (`plugin:x`, from a harness that lets a session choose its ID), the node names it `session-plugin-x`. So it can't
  subscribe or open tools as `plugin:x@node`. Today's harnesses give UUIDs, so nothing changes for them.
- **A hosted cell's dashboard signs people in with browser keys** (sc-9507, sc-9994). The provisioner gives each cell's
  dashboard its own Secret with a `view` token and, when `provisioner.public.dashboard_url` is set, its public address;
  the control plane takes the token's hash and the address from `cell-secrets` at start (new settings
  `view_token_at_start` and `dashboard_file`), and the dashboard reads its address from a file (`base_url_file`). The
  plane's owner pairs each browser from the Fleetlayer app. The admission policy lets a dashboard pod mount only that
  Secret. [Cells](cells.md), [browser keys](browser-keys.md#the-dashboards-side)
- **Hosted cells run with session names sealed** too (`sealed_names: true` in the cell's control.yaml, beside
  `sealed_summaries`), now that sealed names cover every place a plane named a session (sc-9581, sc-9507).

- **Sign in to a view-only dashboard with a paired browser** (sc-9994). `browser_keys: true` in a view-only
  dashboard's settings adds `/_/browser`: the browser makes a key it can't export and shows it as a QR code to scan in
  the Fleetlayer app (Settings, Plane root, Browsers, Pair a browser), with a Copy code button and its fingerprint.
  Once paired, the page signs in by itself as the person the owner chose. Each page rechecks the key with the control
  plane at least every minute, so unpairing a browser or removing its person signs it out within a minute.
  `fleetlayer-dashboard demo --browser-keys` shows it with a made-up fleet. [Browser keys](browser-keys.md#the-dashboards-side).
- **A node can seal its summaries itself** (sc-9686). `summaries: {sealed: true}` in node.yaml seals every summary the
  node publishes from its start on, whatever the control plane says, so a plane someone else runs can't keep them
  readable. It's the same one-way switch the control plane's `sealed_summaries` flips. A node that seals summaries, either way,
  now refuses catch-ups ("since your last message"), whose text the control plane would read.
- **Browser keys, second part: signing in with them** (sc-9994). A view-only dashboard, with its `view` token only,
  asks the control plane for a single-use challenge for a browser's key, the browser signs it, and the control plane
  answers who it is. It also answers the dashboard's rechecks, at least every minute. Only an active key whose person is
  still a member, used in the last 90 days and paired on the plane's current dashboard, signs anyone in. [Browser keys](browser-keys.md#signing-in).

- **A switch never leaves two sessions in a tab or none, and the new one can always read its note** (sc-9944). A
  stateright model of `session switch` (fleetlayer-models handoff_switch) found three ways, each a counterexample with
  its fix off. The control plane deleted the handoff when the start didn't answer in time, though the session could
  start after that and then not read its note. The switch resumed the old session on any error, a timeout included,
  next to a new one that had started. A node restart after the close forgot the switch and left the tab empty. Now a
  handoff is taken back only when its start certainly failed (a session waiting at its startup screen may have
  started, so its handoff is kept). An unsure switch waits until no start of the tab can still come, then looks in the tab. Switches are kept
  in `switches.json` and settled after a restart, once the session manager has listed its sessions, and only one switch
  per session runs at a time; one that can't settle tries again every five minutes and shows as a node problem. A handoff that timed out says the new session may have started. Docs: internals (three generated diagrams), usage, the skill, guides-to-write.

- **Browser keys, first part: adding and revoking them** (sc-9994). The plane's owner adds a browser's own key from the
  Fleetlayer app with a statement their plane-root admin key signs, for viewing as one person (made on first use).
  The control plane takes it only from a current root admin, for its own plane, root and dashboard, signed within five
  minutes, and only once per key. It revokes keys on request, when their person is signed out everywhere, and after 90
  days unused. The dashboard's sign-in with them comes next. [Browser keys](browser-keys.md).
- **Pair a browser with your plane from the phone app** (sc-9994). On an admin phone, Settings, then Plane root, then
  Browsers lists the browsers that open the plane's view-only dashboard, unpairs them, and pairs a new one: scan the QR
  code its pairing page shows (or paste its code), compare the browser's name, address and key fingerprint, choose the
  person it signs in as, and sign with your face or fingerprint. The app refuses a code for another plane or from any
  address but the dashboard the plane publishes. Android scans with CameraX and ZXing; the camera permission is asked
  for the first time it's used ([Plane root](plane-root.md#in-the-fleetlayer-app), [Browser keys](browser-keys.md)).
- **Taking over a session's browser tab from your phone, first part: the control plane** (sc-9817). A signed-in
  device asks `POST /v1/sessions/browser/view` for a session's open browser. It's decided as your own use of that
  browser and your attach on the session, never through a share, and always asked, for that one view. The control
  plane relays the view's stream (one a tab, two a person, 15 minutes at most) and ends it when the session's
  browser connection closes, the device signs out or access control no longer allows it
  ([protocol](protocol.md#taking-over-a-browser-tab)).
- **Taking over a session's browser tab: the whole browser is held, and the phone fills sign-in forms** (sc-9817,
  sc-10108, sc-10110). While a person holds a tab, every tab of the agent's browser takes only what keeps it alive
  (from another tab on the same site, the agent could otherwise read the held page), scripts in its other tabs are
  paused, and what the held page logs or requests never reaches the agent's records. The phone's taps no longer let
  the computer's password manager into the tab. The phone can reload the page (clearing what the agent left in it),
  and fill a sign-in form from its own username and password fields: the bridge types them in its own isolated world,
  only into the frame whose origin the phone showed, and what the person types is masked in what the agent's browser
  sends back. See [protocol](protocol.md#taking-over-a-browser-tab).
- **Taking over a session's browser tab, second part: the computer's side** (sc-9817). The node serving the browser
  seals the view with the phone end to end (it accepts only a phone the fleet's sign-in service pins for that
  person) and shows the agent's tab live: Chrome's screencast to the phone, and the phone's taps, scrolls, typing and
  a few keys into the tab, with the page's address first and on every navigation. A tap aimed at a picture that's no
  longer on the screen is dropped. While the person holds the tab, every call of the agent's in it is refused in words
  saying why (nothing but what keeps the tab alive), and the session is told when the person takes the tab and when
  they hand it back. The fleet's own pages are never shown. The phone apps' side comes next.
- **A `view` token scope** for view-only dashboards. It reads as the person the request names, and only as them, and
  the control plane refuses it every change, whoever it names. Until now a view-only dashboard's token was a delegate
  token, which could approve. A token scope this release doesn't know (a newer one's, after a rollback) now reads
  nothing, where it used to read like `read`. See [Access control](access-control.md).
- **The sync server checks who sent a request before reading it.** A sync client now sends the bytes it signed as
  they were signed. The server checks the signature over them, the route and time, and for an upload that the signer
  has an account, all before decoding anything. An upload at the size limit from someone without an account used to
  cost it the request's decoding (over 30 seconds of a thread when packed with compressed public keys) and about
  900 MiB of memory; now it costs one pass over the body and the body's own memory. Requests
  and answers are also read and written off the threads that answer the others, so `/health` keeps answering while a
  large one is handled, and public keys are read only in the full form Fleetlayer has always written. Clients and
  servers from before this change can't talk to each other.
- **The sync server can't be kept busy by an unsigned upload.** It reads a request before checking its signature, and a
  request packed with public keys in their compressed form, each costing 50 times a full key to read, could hold one of
  its threads for tens of seconds. Keys are now read only in the full form Fleetlayer has always written, and requests
  are read off the threads that answer the others, so `/health` keeps answering while a large upload is read.

- **Messages held for a paused session survive a restart, keep their order and are never lost unsaid** (sc-9944). A
  model of usage holds found three ways they could go wrong. A release now drains the held list on disk, taking each
  message off only once it's handed over, so a node that restarts mid-release resumes it and delivers none twice. A
  message sent while the release runs waits behind the held ones. A held message that can't be handed over is
  reported as `usage.dropped` (reason `failed`) instead of only logged. See
  [Internals](internals.md#messages-held-for-a-paused-session-none-lost-none-twice-in-order).
- **A message to a session arrives once, and its sender is told the truth.** A model of local delivery (sc-9944)
  found six ways a message could go in twice or its sender be misled. Now:
  - a session's resend of the same text keeps its delivery ID, for up to ten minutes, while the last answer said it
    may still arrive, and the target's node never hands an ID over twice, a restart included (the IDs are kept in
    `delivery-ids.json`). After "delivered", the same text is a new message: a second "yes" isn't swallowed;
  - a resend after a certain "not delivered" goes in, while one after "it may still arrive" doesn't;
  - each send carries how long its sender still waits, and every hop answers within it, so a send the sender gave up
    on can't arrive after its resend;
  - a timeout says the message may still arrive, where before it read as a failure;
  - a plugin's send gives up after 15 seconds, inside the plugin's own wait, and an event nobody waits on keeps the
    node's times;
  - a harness that went quiet after taking a message is "it may have arrived", never "refused", and the node doesn't
    type it in as well; a started session whose first prompt may not have gone in says so;
  - a started session's first prompt keeps one ID through its retries, and a message held for a paused session is
    held once however often it's resent;
  - Codex's channel doesn't start a turn after a steer that got no answer, and a message sent with `--queue` to a
    thread Codex is asking a question in waits in the thread's own queue, never typed into the question;
  - an event the node says may have arrived isn't retried.

  The counterexamples are drawn on [Internals](internals.md#a-message-to-a-session-it-arrives-once-and-the-sender-is-told-the-truth).

- **A smoke test for a control plane you've just deployed**: `scripts/smoke <api-url> [--hooks <url>] [--commit <sha>]`
  waits for `/healthz` to answer healthy, checks `/version` names the commit you deployed and the webhooks port answers,
  and fails with the reason. Each release's control image passes it before it's signed
  ([Run the control plane in a container](guides/control-plane-container.md#restarts-and-upgrades)).
- **base64 0.23 everywhere.** The sync engine and sync server move up from 0.13, and the tmux, rex and shared folders
  plugins from 0.22. What's stored and sent reads and writes the same (account keys, public keys, the documents' HMACs
  in file names and paths), checked against base64 0.13's output; an account key pasted without its trailing `=`
  still imports.
- **rand 0.10 and getrandom 0.4 everywhere.** The control plane, cells, push relay, sign-in, Claude Code plugin, sync
  engine and their tests move to the current rand and getrandom. The sync engine makes account keys itself (32 random
  bytes until they're a valid key, as libsecp256k1 does) instead of through rand 0.8, and its seeded test generator
  stays out of every normal build.
- **A view-only dashboard.** `view_only: true` in the dashboard's settings shows everything and changes nothing: the
  routes that would change something aren't served (they answer 404), their forms and the New session button aren't
  shown, and every page says the dashboard is view-only. For a hosted cell's dashboard, and anywhere people should
  watch without acting. `fleetlayer-dashboard demo --view-only` shows it.
- **Push handles are sealed at rest on a plane with a signer** (sc-9507). The plane signer keeps a random secret
  (`storage.key` in its state directory) and gives the control plane a key derived from it for push handles only
  (`link/plane_storage_key`, asked at each start). The control plane seals each phone's handle under it, bound to the
  device, and seals the handles stored before at once, so a copy of its database (a hosted cell's replica, a backup)
  holds none in clear. A signer that loses its state directory loses the key: the handles it sealed are forgotten and
  each phone turns push on again. Update the signer before or with the control plane: until it has the key, a control
  plane stores handles as they come and sends to them, but a handle already sealed waits for the key, so while a
  plane's signer is down after a restart, those phones get no pushes. A key that opens none of the sealed handles
  (a signer whose `storage.key` was lost) forgets none of them and shows in `/healthz`. An older control plane
  reads a sealed handle as a handle: rolling back without the database from before the upgrade turns push off on
  every phone until it's turned on again. Planes without a signer are unchanged.
- **Each hosted cell runs its own view-only dashboard,** in a pod of its own (the Deployment and Service `dashboard`,
  port 7690) when the release names a `dashboard` image; the node image now carries `fleetlayer-dashboard`. It reads
  the cell's control plane and nothing else, and says sign-in isn't set up yet until the plane's devices can sign in.
  A view-only dashboard may now run with no sign-in and no token for that, and `serve` takes its settings from
  `FLEETLAYER_DASHBOARD_CONFIG`.
- **The provisioner gives each cell's dashboard address and public addresses:** `dashboard_address`, and `hooks_url`
  and `dashboard_url` filled in from the new optional `provisioner.public` patterns (`{cell}` for the cell's name),
  null when unset, so an account service can show a cell's owner where to send webhooks and open the dashboard.
- **The provisioner gives each cell's hooks address** (`hooks_address` in `GET /v1/cells/<name>`, port 7601), for
  the ingress to route a cell's webhook hostname to it.
- **With sealed names, a privileged agent is still kept from other fleets** (sc-10057). The check of what an agent
  could read elsewhere found sessions by their tabs, which nodes no longer report while names are sealed, and so
  found none: it now finds them by session ID.
- **With sealed names, subscriptions start their session by ID** (sc-10056). A subscription for a session named by
  its ID finds it running by that ID and resumes it by ID, under the tab its node knows it by; one that can't be
  resumed starts fresh in a `sub-<id>` tab. A handoff's new session can read its note in the first minutes, before
  the plane knows its ID. `fleetlayer subscribe` and `events` with a `--target` on another node are refused on the
  node, before the name is sent (the plane refused them anyway).
- **With sealed names, session reports carry no names in the clear** (sc-9581). A node sends its sessions' tab, title,
  folder and workspace only in their sealed directory entries, and leaves out the open link and resume command, which
  can carry them. A node whose fleet seals names shows no name for a session whose entry doesn't open, never one the
  plane put in the clear. The plane and the phone show sessions by ID until the phone can open entries. Projects
  are sealed with the names; senders of a session's last turn are left out; a plane says it seals names in its
  welcome (`sealedNames`), so a node's first report already goes without them. Self-subscriptions, watches and the
  parent a node records name sessions by ID, handoffs and switches onto the same node seal their tab, and a handoff
  from another node's session names it in the new prompt only by its node. Subscription starts by tab, interviews,
  guest-share warnings and suggested folders don't work with names sealed yet.
- **A resume needs the right to act on the session** (sc-9581). Resuming makes the caller the session's parent, with
  close and read of its whole history, so it's now checked as `close` and `read` of the session as well as `start`.
  A session that may only start sessions on a node can't resume someone else's ended session there; its parent or a
  rule naming it still can. People and subscriptions resume as before. A runner or a shell on another node that
  resumes sessions it didn't start needs a rule granting it `close` and `read` of them, where `start` was enough.
- **`children` rules work with sealed names** (sc-9581). The control plane decides them by session ID, so a policy
  with a `children` rule no longer stops `sealed_names` from being turned on, nor a sealed start.
- **With sealed names, the sender is sealed too** (sc-9581). A session sends to another node as its session ID, with its
  tab and label sealed to the target node beside the address, and the receiving node shows the message as from them.
  Every other request a session makes of the control plane names it by its session ID as well, so with `sealed_names`
  on the plane decides and logs callers by `<session id>@<node>` and never reads their tabs.
- **`children` rules go by the requesting session's own ID** (sc-9581). When two sessions share a tab (after a
  resume or a handoff), only the one that started a session has `children` rights over it: nodes send the caller's
  session ID with session actions, transcript reads and terminals (`callerSessionId`), as with messages, starts and
  tier changes, and the control plane decides by it. Before, neither had them while their tab was shared.
- **A session's parent is kept by the session ID its node vouches for** (sc-9581), not found from its tab, so a
  session that takes the parent's tab right after never inherits its `children` rights, and nodes send the caller's
  ID with their own starts (`link/session_parent`'s `callerSessionId`). A running session with no tab the plane can
  read counts as running (subscriptions held by it stay its own through a handoff, and events reach it by ID), and a
  guest's interviewer is the session its start answered with, never one that took the guest's tab name first.
- **Subscriptions to a subject prefix, and Alertmanager subjects from several labels.** A subscription, watch or
  `fleetlayer events --subject` to `prefix/*` hears every subject that starts with `prefix/`, and an Alertmanager
  endpoint's `?subject_label=namespace,alertname` makes subjects such as `visualci/RendersFailing`, so an owner hears
  every alert of its namespace and can still pick one out (sc-10020).
- **A lease that runs into its TTL tells its holder, not the node's health.** The holder gets a message saying how
  long the lease was held and what to do next time, and a `lease.expired` event goes to the kind's `signals` channel
  (`capacity`). The authority's health turns red only for its own faults (settings, outbox, fleet reads, a stuck
  queue), so an agent outliving its lease no longer pages whoever runs the machine (sc-10016).
- **The sync server has an image of its own.** `ghcr.io/fleetlayer/fleetlayer-sync-server` comes with each release
  for x86-64 and ARM, built, scanned, signed and attested like the other images and listed in `IMAGES`;
  `fleetlayer-sync-server --version` names its version and commit (sc-9993).
- **A node image comes with each release.** `ghcr.io/fleetlayer/fleetlayer-node` (`fleetlayer-node`, the plane signer
  and the dashboard, no entrypoint) is what a hosted cell's `node:` and `dashboard:` name. Until now only Nathan's own
  builds had one, so a cell on a public release couldn't run its plane signer or dashboard. `IMAGES` lists five images.
- **The sync server comes with the releases.** `fleetlayer-sync-server` is in every release's tarballs and the
  installer, and a node's self-update installs it with the rest, so self-hosting it no longer means building from
  source (sc-9970).
- **Your passkeys, redesigned.** `/account/passkeys` lists each passkey as a row: its name (a new one is named after
  its device, never a date), a "This device" badge, one line of when it was added and last used, and Rename and Remove.
  Renaming is a field in the row and removing asks in the row: the sign-in pages use no browser pop-ups. The last
  passkey's Remove is off, saying why, Sign out everywhere sits apart below, and Back to your account returns to
  the account page.

## v0.4.29 (6 December 2026)

- **RustCrypto's current generation everywhere.** The sync engine (aes-gcm 0.11, hmac 0.13, sha2 0.11), the plane
  link and the browser fill (chacha20poly1305 0.11), and the cookies plugin (aes 0.9, cbc 0.2, pbkdf2 0.13, sha1 0.11)
  move up, checked byte for byte against golden values made with the old crates: stored sync data, file name and
  document MACs, derived account keys, link frames, sealed fills and browser cookies all read and write the same. A sync
  nonce of the wrong length is now an error instead of a panic, and a file name's MAC verifies (it was checked over
  other bytes than it was made from, though nothing relied on it yet). The account key's backup phrase, signatures and
  keys shared between accounts are pinned by golden values too.
- **A node's confirm link survives a sign-in restart.** The link `fleetlayer identity enrol` prints lived only in the
  sign-in service's memory, so a restart (an update) inside its 15 minutes left the admin with "Nothing to confirm: the
  link is older than 15 minutes, or was used", which was wrong on both counts. Waiting enrolments are now kept in
  `workload/enrolling.json`, by their code's hash (sc-9402).
- **A fleet page refused in an agent's tab says why.** Opening the control plane, sign-in or the dashboard in a tab
  of an agent's tab group (a link pasted there, a redirect) showed Chrome's bare "This page has been blocked by
  Chrome" (`ERR_BLOCKED_BY_CLIENT`). The shared browser now shows a Fleetlayer page in its place: the tab is an
  agent's, so the fleet's own pages open only in a tab of your own, with the address to open there. The page is
  written by the browser bridge (no request reaches the service, no script runs) and the tab stays refused to the
  agent (sc-9418).
- **The sync server can keep files in an S3-compatible bucket, locked** (`[s3]` in its settings, with
  `object_lock = "compliance"` or `"governance"`). Each version is locked with S3 Object Lock for `history_days`, a
  file's current version is locked again before that runs out, and a replaced or deleted version is locked until
  `history_days` after that, so not even the server's own storage keys can erase a file or its history early. At every start the server proves the bucket enforces the lock: it writes a locked probe and
  refuses to start if the probe isn't locked or its removal works. [Run your own sync server](guides/sync-server.md#files-in-a-bucket-locked)
  covers the bucket, its lifecycle rule and the keys' permissions.

- **Sign-in and the dashboard wait out a control plane restart.** Signing in, or opening the dashboard, while a deploy
  restarted the control plane showed "Try again soon"; both now wait up to 20 seconds for it to answer. Only what's
  safe to send twice is tried again after it may have arrived (checks and reads, not redeeming an invite or adding a
  device), and a real answer is never tried again. Once one request has waited the whole time, the rest try once until
  the control plane answers, so a longer outage fails fast as before.
- **Revocation is measured.** Every five minutes the control plane times how long an open long-poll outlives a revoked
  API token and a revoked device, and `/healthz` reports anything over 15 seconds (or not measured for 15 minutes) as a
  problem; each result is also a `revocation.canary` reading. Waiting `GET /v1/events` and `GET /v1/fleet` requests now
  check their credential every 5 seconds instead of answering for up to 60 seconds after it was revoked, and the admin
  token file is read again every 10 seconds. Every revocable thing and its bound is listed in access control's "How
  fast a revocation takes effect".
- **An open stream or tunnel closes when the policy stops allowing it.** A tool, command, terminal or pages stream ran
  until it closed or went quiet, whatever `acl apply` changed since it opened; now what opened it is decided again every
  30 seconds, quietly, and a stream it no longer allows closes with code 4003 and the reason. The egress plugin checks an
  approved host in use every minute instead of once a day, and closes tunnels open to a host whose approval was
  withdrawn or that left its role's list.
- **The sync server keeps every version of every file for 30 days** (`history_days` in its settings) after a newer one
  replaces it or the file is deleted, so an agent overwriting your notes or deleting a folder is a restore. Devices
  list a file's versions (`/get-document-history`) and read any of them (`/get-document-version`), a deleted file's
  too; once an hour the server forgets versions past the retention and removes their content, never a file's current
  version. `/health` now fails when that pruning stops working. A new guide, [Run your own sync server](guides/sync-server.md), covers its settings,
  TLS, accounts, watching, backing up and moving it.
- **A subscription stops when the grant it was made under goes.** A session's subscription was checked against its
  `subscribe` grant only when it was made, so revoking the grant left it delivering until someone unsubscribed. The
  grant is now decided again, quietly, before each event (no approval asked or audit entry per event), and `acl apply`
  lists and records the subscriptions a new policy stops. Watches rest on the same grant. Subscriptions an admin made
  with `fleetlayer-control subscribe` keep delivering, and so do subscriptions made before this release (an admin's and
  a session's can't be told apart): a session's own follows its grant from the next time it subscribes again.
- **A subscription to a repository hears its CI on every branch.** CI events are about `owner/repo@<branch>` (a
  CircleCI job, a GitHub run), and subjects matched exactly, so `fleetlayer subscribe ci --subject owner/repo
  --failures`, the form the docs give for a repository, never heard its failures, which went to the trouble fallback.
  A subscription or watch to `owner/repo` now hears every `owner/repo@…` event; one to `owner/repo@main` still hears
  only `main` (sc-9928).
- **A node whose token is withdrawn loses its open link within 30 seconds**, however the token went: `node remove`,
  `node rotate-token --print` or a person's removal, which run outside the control plane's process and never reached
  the link, left it open until the node reconnected. The control plane now checks a linked node's token at every
  ping, and closes a link whose token it can't check three pings running. A rotation the node confirms over its link
  keeps that link open. A person's removal now also withdraws a rotation's token and ends the rotation, and a
  rotation that `rotate-token --print` or a removal ended before it went out is no longer sent.
- **A hosted cell's owner sets its plane up from the app.** `fleetlayer-cells create` and the provisioner's create
  answer show the cell's setup code once. The owner's phone or Mac app sends it with the public half of a recovery key
  derived from the root's recovery kit (`POST /v1/plane/init`), the cell's signer makes the plane's keys around it, and
  the app makes the root with the same code, so nobody hosting the cell holds the recovery key. Until then the card
  answers 503 `{"state": "waiting"}`. New control.yaml setting `setup_code_hash_file` (a setup code that lasts until the
  root is made) and plane-signer setting `await_init`. See [Plane identity](plane-identity.md#a-control-plane-set-up-by-its-owners-app).
  On the phone app (iPhone and Android) it's Settings, then Plane root.
- **A control plane that restarts or moves keeps serving its plane's card.** It kept the card only in memory, so until
  its plane signer answered again (a signer on a node that's down) `/healthz?strict` said the plane had no card, and a
  hosted cell that failed over away from its signer's node counted as broken. The newest card is now kept in the
  database and used again at start while it's current.
- **A node's leak alert reaches its watchers again.** When a node redacted a secret delivered to it from something
  leaving the machine, its `secrets.redacted` event was refused, since only the control plane publishes on
  `secrets`, so only the node's health and its reading said to rotate it. A node may now publish that one kind there,
  about itself and under a dedupe key of its own, once a day per secret, so the same secret leaking again (after it
  was rotated too) alerts again (sc-9884). `browser.secret_redacted` is deduplicated per ten minutes the same way, not
  once per page for good.
- **Transcript search skips encoded data.** A pasted picture's base64, a hex dump or a token in a transcript no longer
  answers short searches with junk or fills excerpts with it: such runs are left out of the index and of every
  excerpt (shown as `…`), and the index cleans them out of rows it stored before, once. IDs, paths and words stay,
  and a word of letters and digits, four characters or more, finds what it starts: `4c18` finds commit `4c186805`.
- **Tokens a page shows stay out of agents' transcripts.** A shared browser's node redacts text shaped like a
  credential (Slack, GitHub, AWS, Anthropic, OpenAI, Stripe, Google and a dozen more tokens and keys, JWTs, private
  keys, cookie and authorization headers, fields labelled as secrets, long random strings outside links' paths) from
  snapshots, `browser_find`, `browser_evaluate`, network output and everything else the agent gets, as
  `[REDACTED <kind>]`, and publishes `browser.secret_redacted` on the new `browser` channel naming the page.
  `redact_tokens: false` on the tool turns it off (sc-9775).
- **One build host list for every checkout on a machine.** `scripts/on-dev` reads
  `~/.config/fleetlayer/dev-hosts` when a checkout has no `.dev-host` (and `$FLEETLAYER_DEV_HOST` isn't set), and
  names the file it read when a pool member has no line or a line has words it doesn't know.
- **`scripts/on-dev` builds on a Mac.** `os=macos` on a `.dev-host` line keeps the copy under
  `~/.local/state/fleetlayer-builds` and runs cargo under `nice`, with no memory cap or pinning (a Mac has neither; the
  lease's admission guards it). The Docker commands don't run there, and a pool that gives a Mac for one asks again
  without it. See [Shared build machines](guides/shared-build-machines.md).
- **A session's tab never makes it a person, a team, a role or a plugin.** Whoever can rename a terminal tab chooses
  its label, and a session acted as `<tab>@<node>`, so a tab renamed `person:…` or `plugin:…` could send, start,
  hand off or close sessions under that name. A session whose tab starts with a name the access policy reserves
  (`person:`, `team:`, `role:`, `group:`, `service:`, `owned-by:`) or with `plugin:` now acts under its session ID.
  The control plane lists such a tab as `tab-<name>`, refuses a message sent under it, and, for nodes not yet
  updated, refuses anything done as `plugin:<name>` while a session on that node has a tab of that name.
- **A policy that names agents' sessions one by one can't be sealed** (sc-9581). With `sealed_names: true` the control
  plane won't start, and `acl apply` and policy files are refused, while the access policy names some sessions of a
  node and not others (`review@home`, `worker-*@build`, `children`, on either side of a rule or in a group): the
  plane can't read sealed tabs, so it couldn't hold those rules. The refusal lists them and how to write them by
  node. Starts by sealed tab no longer mistake rules on tools, commands and endpoints (`tool:browser@laptop`) for
  rules on sessions.
- **[Sealed session names](envelopes.md#sealed-session-names)** (sc-9581, step 2). With `sealed_names: true` in
  control.yaml, a message to a session on another node carries its name sealed to that node alone; the control plane
  asks the target node which session it names (`link/resolve`) and routes, checks and logs the message by session
  ID. Only addresses signed by the fleet's own nodes are resolved, and each is tied to its one message, so a plane
  can't learn names by asking or reuse an address; refusals don't repeat the name, and a sender with restrictions on
  that node can't tell a name denied to it from a missing one. A bare name no session on the sender's node has is
  refused while names are sealed ("name its node too"), and so is a connected fleet's session. Off by default; once a
  node has seen it on, it keeps sealing names. Session actions (close, answer, command, interrupt, send now),
  tier changes, transcript reads and terminals on another node name their session by sealed address too, and so
  does a watch on another node's session status. That watch is kept by the session's ID, so it needs the session
  running when it's set, fires for it after a rename, and never for a new session that takes its tab.
  A start on another node (and a handoff's new session) seals its new tab to that node and gets it back sealed to the
  caller's, so the plane records the session by its ID, and a handoff names the session it takes over by sealed
  address. Nodes put their sessions' names in their reports as sealed directory entries, which nodes (and plugins
  such as the dashboard, through them) open when they list the fleet; the phone app shows such sessions by ID for
  now.
- **New Session offers what each machine has.** The Harness menu lists only the harnesses installed on the chosen
  machine (or named in its `node.yaml`), and the Model row is a menu of the harness's models (Claude Code's `opus`,
  `sonnet`, `haiku`, or a `models:` list you give a harness in `node.yaml`), with Other… to type one. A start can still
  name any harness the machine's session manager knows.
- **Presets.** A `presets:` list in `node.yaml` names ways to start a session: a harness, model, effort and extra
  arguments. The apps' New Session offers each machine's presets, and `POST /v1/sessions/start` takes `preset` (and
  `effort`). See [Harnesses](harnesses.md#models-and-presets).
- **Tap the status bar to go back to the top** of the list on screen, in every tab and on every pushed screen of the
  iPhone app, as in the system's own apps (the title bar already did it).
- **Text fields in the iPhone app use the system's own editing:** selecting, the magnifier and double-tap-and-drag work
  as they do everywhere else. A secret's field keeps Compose's, which draws it as dots.
- **Opening a picture no longer crashes the phone app.** The picture grows from the chat with a spring that ends a
  hair past full size, and on the way it asked for slightly negative rounded corners, which stopped the app on iPhone.
- **The phone app hides the keyboard on a tap anywhere blank**, on every screen and sheet, the share sheet's too. Long
  menus (a machine's harnesses, the usage tiers) scroll instead of running off the screen, and New Session asks the
  fleet again by itself when it can't reach it at first, instead of saying "That machine is offline".
- **A hosted cell runs its own plane signer.** When a release in the cells settings names a node image (`node:`, the new
  `deploy/Dockerfile.node`, built by `scripts/build-images`), each cell runs a second pod holding the plane's key, on
  its own volume and service account, admitted only as that release's signer pod. The cell's control plane gets
  settings of its own (`control.yaml`, from the release), adds the signer's node at start from a one-time join token
  (`join_at_start`), and pins the plane ID from the signer's first card (`plane_signer.id: first`, audited as
  `plane.pin`). The plane's keys are made at the owner's first sign-in from the apps (below). See [Many
  control planes on one cluster](cells.md).
- **A pool of more than five members takes leases again.** A pool may have sixteen members, but a request for one was
  refused with "--or: at most five kinds in all" once the pool had six, so every pooled build failed at once. The
  five-kind limit now applies only to a caller's own `--or`.
- **A message to a connected fleet is never delivered twice, and its sender never told "not delivered" for one that
  was.** A message's federation ID came from the clock's ten-minute window, so the same text sent again after "no
  answer" got a new ID once the window turned, and was delivered a second time; it now keeps the ID of its first send
  for ten minutes. And a send that reached the other side while an earlier one of the same text was still being
  decided was answered "not delivered", though the earlier one then delivered it; it's now answered "pending", and
  the sender is told it may still arrive. A model of the exchange found both
  ([Internals](internals.md#connected-fleets-a-message-is-delivered-once-and-the-sender-told-the-truth)).
- **A connected fleet's pinned key history can no longer be replaced by a fork.** A link checked each card the peer
  sent against the key history it read when it started, and kept any longer one, so a card refreshed on a live link
  (or kept by a second handshake) could pin a history that didn't extend the one pinned since: what someone holding
  one of the peer's old keys would present. Now the history is checked again as the card is kept, and a card that
  doesn't extend the pinned history is refused and closes the link, and the card kept for the peer (whose expiry
  the link checks) is always one with the pinned history, never an older history's. A model of the link found it
  ([Internals](internals.md#connected-fleets-a-peers-key-history-only-grows)).
- **Folder sync no longer loses a write in an unlucky order.** A model of the folder mirror ([Internals](internals.md)),
  whose checker tries every ordering of two devices' steps and people's saves, found five ways a write could be lost,
  now fixed: a file is swapped into place in one step and what it displaced checked (a save made in between is kept as
  a conflict copy, not overwritten), and a file deleted elsewhere is moved aside before it's checked and removed; the
  mirror notes the time of the file it wrote, not of whatever is at the path afterwards; a merge that couldn't be
  written to disk keeps the version the file started from, so the next merge doesn't undo the other device's changes;
  a merge written to disk stays pending until a sync carries it, so a delete that crosses it keeps the file; and a
  delete removes only a version its device saw, in the mirror and in the sync engine (an edit that reached the server
  first now beats a delete that never saw it, where the engine used to let the delete win; the same holds for a
  folder deleted while a file in it was edited, or moved into it, elsewhere). The model's checks run with the tests.
  A second model checks leases' fencing numbers: a lock that ran out can't land its write after the next holder's
  when the thing written stores the number, through expiries, failed saves and restarts.
- **A stop no longer leaves your message stuck in Claude Code's input line.** Stopping a turn before it answered put
  the message back in the box, and every message after it waited behind "unsent text in its input line". The node now
  clears it after the stop when it's text Fleetlayer typed, and leaves a draft typed in the terminal alone.
- **Clear a blocked input line from the phone.** When text in a session's input line holds your messages up, the chat
  says so above the message field, with a Clear button that empties the line and sends what waited (`POST
  /v1/sessions/clear-input`, checked as your `attach`).
- **The share sheet's message box grows** with what you type, as the chat's does, and a message the session can't take
  yet (it's busy, or unsent text sits in its input line) waits in the app, as one typed in the chat does: the share
  sheet says why, and it goes from the app the next time you open it. Before, it went back to "Send to" with nothing
  said.
- **Needs you first.** The phone app keeps sessions waiting on a prompt at the top of the list (of each group), however
  long ago they changed. On by default; View → Needs you first turns it off.

- **Nodes sign more of what they do into the audit log.** Besides shared command runs, a node now signs secrets it
  resolves from OpenBao or seals for another machine, passwords it types into a page, and handoffs, each before it
  goes ahead and not without a receipt; and shared tool calls (checked or not, their arguments hashed with a key only
  the node holds), bundles it sends and applies, sessions it starts and other machines' requests of it (terminals,
  session actions, transcript reads, deliveries), journaled on the node and signed in batches every twenty seconds,
  so a call never waits on the log. A batch too long for the log is signed as its first part and the SHA-256 of the
  whole, kept whole with the receipt. Actions that wait more than 15 minutes for the log, or couldn't be journaled,
  are a problem in the node's health, and dropped ones are told to the log once it's back.
- **A script killed while its build waits for a slot leaves the line** (sc-9816). `scripts/on-dev` runs `fleetlayer
  lease run` while it waits for a slot from a pool; killed (a `timeout`, a stopped task), it left that run behind, still
  in line, and it would run the build when a slot came free. A waiting `lease run` now leaves the line when the process
  in `$FLEETLAYER_LEASE_PID` (on-dev sets it to itself) has exited, and stopping a wait withdraws every lease of a
  pool's request, not only the first.

- **An agent's start is approved with its usage tier, and a session can't raise its own.** `fleetlayer session start --on <node> --tier N` sends the tier with the start: the approval shows and binds it (another tier is asked again), and the control plane sets it, where before the tier was set afterwards, outside what was approved. A session may still lower its own tier, but raising it, taking it away or unpausing itself is now checked as `close` on it, like a change to another session's tier (sc-9655).
- **A node finds a control plane starting beside it within seconds.** For two minutes after it starts, a node tries
  to link at least every 3 seconds, as it already did after a link closed; its backoff used to double from the
  start, so a control plane that took 16 seconds to listen was found only at the node's try 31 seconds in. The leases
  end-to-end tests now print the node's status and both services' logs when a link times out (sc-9551).
- **A lease pool can be one of the kinds in `--or`.** `fleetlayer lease run my-laptop --or build -- …` takes this
  machine's own kind if it's free, and otherwise any member of the `build` pool by the pool's tiers (it was refused
  with "no kind of lease is called 'build'"). A pool counts as one of the five `--or` kinds; two pools, or a pool
  beside one of its own members, are refused (sc-9946).
- **Commands ride through a control-plane restart.** `fleetlayer subscribe`, `fleet`, `me`, `watch`, `events`, a
  message or a start for another node, the same MCP tools, and a plugin's publish and subscribe now wait up to 45
  seconds for the node's link to come back instead of failing at once, and what's safe to ask twice is asked again
  when the link closed before the answer. `fleetlayer lease` keeps trying for a minute to find the leases authority,
  open it and read from it (it gave up after about 7 seconds, shorter than a deploy's restart). Past that, the error
  says the control plane is unreachable and why the last try to link failed (sc-9875). The CLI now waits 90 seconds
  for the node's answer where it waited 30 (60 for `session tier`); nothing waits less than before. Calls that run
  long keep their own limits (`session start` and `resume` with `--wait`, `session handoff`, transcript reads, the
  summaries import), and `lease`, `tools call`, `run` and the MCP tools stream over the tools socket with their own
  waits, so none of them is cut off at 90 seconds.
- **A handoff leaves alone what another session sharing the old session's tab listens for.** It moved every
  subscription made under the old session's tab, so a second running session in the same tab lost its CI results to
  the new session. Now a subscription held by another running session stays with it; one held by a session that has
  ended still moves with the tab, as do watches, which name no session (sc-9894).
- **A session acting on itself is known by its session ID, not its tab.** Two sessions on one node can share a tab
  name, and the control plane took either for the other: one could lower the other's usage tier as if it were its own,
  or read the other's handoff note. Nodes now send the calling session's ID with `link/session_tier`,
  `link/session_start`, `link/session_handoff` and `link/handoff_get`, and the control plane compares IDs. Update nodes
  with the control plane: until a node sends the ID, a session on it changing its own tier is checked as `close` on
  itself, handing off its own work as `read` on itself, and reading the note of a handoff that started it as `read` on
  the session it came from (sc-9859).
- **An account at its usage limit isn't an expired token.** ai-auth's token check that Claude answers with "You've hit
  your weekly limit · resets …" now publishes `claude.token_health` as `ok: true` with `limited: true` and the limit,
  instead of `ok: false`, and `fleetlayer-claude-accounts` shows such an account as `ok` with its usage and reset times
  (also for an older node's `ok: false` limit answer), so CodexBar shows when it resets instead of "Token expired".
- **Claude sessions start on the account with room (sc-9546).** Every session Fleetlayer starts or resumes now starts
  on the Claude account with the least of its week used, by the newest `claude.usage` readings, instead of Claude
  Code's own sign-in: the node asks ai-auth (its new `accounts` role, `_fleetlayer.dev/harness/account`) and opens the
  session with that account's `CLAUDE_SECURESTORAGE_CONFIG_DIR` (herdr's `--env`; `env` in tmux and Rex). Before,
  a new or resumed session's first turn stopped on the weekly-limit menu when the default account was spent, before
  the rotator could move it. A session that stops on the usage-limit menu anyway is moved: its account counts spent,
  and the node closes it and resumes it on an account with room, telling it to carry on (once per session in 30
  minutes; with no room anywhere the menu stays). The menu's "Add funds" (and any option that spends money) is never
  offered as an answer. `_fleetlayer.dev/session/open` takes `env`.
- **`scripts/on-dev` says when the build's memory cap killed it** (sc-9816). A build or test that ran past its memory
  scope used to fail with no error at all (systemd stops the whole scope, so cargo dies without a word). Now on-dev
  reads the scope's result and says it ran out of memory, or which signal killed it. The example parsers' test no
  longer fails on a build host whose `python3` is a mise shim: it runs copies of them outside the repository.
- **Start approvals hash the same in every build.** What an approval of a session start is bound to (and a subscription's start) is now written in a fixed order by hand, so its hash no longer changes with serde_json's `preserve_order` feature, which any crate in a build can turn on. It's the order every release and image build already gave them (each builds a crate that turns the feature on), so approvals already given still match; only a build of the control plane alone hashed them with sorted keys (sc-9656).
- **Kept by session, not by tab.** The reply window (a session may answer one that wrote to it within 24 hours),
  watches, the policy's `children` (who started a session) and the audit log now record a session by its ID, with the
  name it went by kept beside it for reading. A renamed session keeps its replies, watches and children, and a new
  session that takes an old tab name inherits none of them. Subscriptions stay with their tab, and also remember the
  session that made them: events follow it through a rename while it runs. `audit tail` shows the names. The first
  step towards control planes that never see session names.

## v0.4.28 (5 December 2026)

- **Spend: a credentials file that arrives late costs no read.** On a new billing node the 1Password plugin writes the
  key files a minute or two after the spend plugin starts. The first read used to fail for every account and wait its
  whole interval (six hours for AWS). An account isn't asked now until its file is there, the file is looked for every
  minute, and a file still missing after ten minutes is a problem in the plugin's status.
- **Slack: a rotated token works without a restart.** The plugin reads its token files again at every check (every 5
  minutes), so a new bot token written to its file takes effect within 5 minutes, as the refused-token message says.
- **Leases have fencing numbers** (sc-9592). Each lease that starts gets a number
  higher than any its authority gave before (`fence`; `$FLEETLAYER_LEASE_FENCE` under `lease run`), and `fleetlayer
  lease check <id> --fence <n>` (the `check` tool) says whether it still holds, so a holder whose lock ran out stops
  before its write; storing the number with each write lets the thing written refuse an older one.
  [Fencing numbers](plugins/leases.md#fencing-numbers-a-lock-that-ran-out-cant-finish-its-write).

- **Google's account chooser offers only the Workspace's accounts.** A `google` upstream with a `domain` sends `hd=<domain>` and `prompt=select_account`, so someone also signed in to a personal account picks the right one; the `hd` claim check stays what refuses other accounts. A refused upstream sign-in is now logged with the upstream and the reason (never the token's contents).
- **A session's page on the dashboard is a live chat.** Your words and other sessions' show as bubbles, the agent's
  answers in Markdown (code blocks, lists, tables, links) with the pictures it shows inline (opening to full size), and
  each run of tool calls and reasoning as one line ("Ran 3 shell commands and 1 tool call · 12s") that opens into each
  call and its result. New messages come in while you watch, a turn's end says Done, the page stays where you
  scrolled (Latest takes you back), and older messages load as you scroll up. Details (folder, ID, handoffs) fold away
  beside Share. Read as you, as before.
- **Write to a session from the dashboard.** A message box under the chat sends as you (Enter sends, your draft
  waits in the browser), shows your message at once until the session has it, and says what happened (sent, queued,
  or why not, in the control plane's words). Stop ends a turn, and what waits in the session's queue shows above the
  box with Send now.
- **Send files from the phone app.** The message box's + takes any file from the phone's files as well as photos, and
  Fleetlayer in the share sheet takes files of any kind from other apps (and text, on Android), to a session whose
  node takes files: at most 4, 5 MB each, 8 MB together with the pictures. A file goes as it is, never opened on the
  phone, and one too big is refused by name before anything is sent. Pictures are still made small first, and a
  picture to a session that takes files but not pictures goes as a JPEG drawn afresh, so its metadata stays behind.
  Sent files show as chips with their names under the message, from the node's `File:` lines, whichever app sent them.
- **Send files with a message.** Files of any kind (a PDF, a log, a spreadsheet) go with what a person says, from the
  dashboard's message box (pick, paste or drop them) or any client of `POST /v1/sessions/say` (`files: [{name,
  data}]`): at most 4, 5 MB each, 8 MB together with the pictures. The control plane gives each a safe name and sends
  them only to a session whose node says it takes files (`capabilities.say.files`, every agent that takes several
  lines); the node keeps each as it came in the session's inbox for 30 days, mode 0600, and adds a `File: <path>` line
  for each after the words.
- **Send pictures from the dashboard.** The message box takes pictures as well as words: pick, paste or drop them,
  see them before they go and take any back. Each is shrunk in the browser to at most 2048 pixels a side, which leaves
  its metadata behind, as the phone does. The control plane's `POST /v1/sessions/say` now takes pictures from the
  dashboard's delegate token naming the person, as from their device; a page's chat still sends words only.
- **Answer a session's prompts on the dashboard.** When an agent waits on you, its page shows the prompt above the
  message box and you answer it there, as on the phone: allow or refuse a command (a refusal can say what to do
  instead), answer each question of a form (several picks, previews, your own words), or approve a plan or say what
  to change. The control plane's `POST /v1/sessions/answer` now takes the dashboard's delegate token naming the
  person, checked as their `answer` permission; the pages service's token still can't answer prompts.
- **New session on the dashboard says when a usage tier wasn't set.** The session still starts; its page says why the
  tier asked for couldn't be set.
- **Google and other upstream sign-ins work for Workspace domains.** The sign-in service now asks an upstream provider for `openid email profile`, not `openid profile`: Google puts `email`, `email_verified` and `hd` in the ID token only when `email` is asked for, so every account in a domain-limited Google upstream was refused ("this account isn't in <domain>").
- **Shared browser: a tab taken away while nobody is at it is given up after a minute**, not ten. Ten minutes stay
  for a tab the person is at (they clicked or typed in it since the agent last did, or `browser_focus` showed it to
  them with `password_manager: true`), since they may be filling a sign-in. A password manager's frame in a tab the
  person never looked at (its offer to save what the agent copied with a page's "copy" button) has nobody to close it,
  and the agent's commands answered "busy" for ten minutes. The busy answer now says to open a new tab if it lasts a
  minute and the person isn't signing in there.
- **Witnesses cosign the audit log.** List witnesses in control.yaml (`audit_witnesses`: each one's address and
  cosignature key) and the control plane sends them each new checkpoint with a consistency proof, in the C2SP
  tlog-witness protocol, keeps their cosignatures and publishes them with the checkpoint; a witness behind for 15
  minutes makes it report itself degraded, and `audit verify` checks every cosignature and says how far each witness
  got. Nodes that list the same keys (`audit:` in node.yaml, with a quorum and `max_lag`) check that the plane's tree
  contains the latest one a quorum cosigned, and that each receipt is covered by a cosigned tree within an hour: a plane
  that shows one node a different log than everyone else can no longer hide it. `link/audit_checkpoint` takes
  `cosigned` and answers `witnessed` and `witnessedProof`.
- **Slack: a note per conversation.** `note:` on a channel with `session:`, or on `dms:`, is one line every message
  from there carries to the session, right after who wrote it, such as who reads the answers ("Everyone at Acme reads
  this channel"). The Slack skill tells agents that everyone in a channel reads their answer.
- **Bigger lease pools.** A pool can have up to 16 members, up from 5, for fleets with more build machines.
- **The cell provisioner** (sc-9646): `fleetlayer-cells provision` makes cells on requests an account service signs
  with Ed25519 (each nonce once, within five minutes of its clock), so the account service never holds the cluster's
  credentials. It can make a cell's namespace, bindings, Secrets and Cell, and nothing else; deleting stays refused
  until it can check the owner's device-signed statement. Every request goes into a hash-chained log before it acts,
  with each new cell's replica key sealed to the operator's age recipients. [The provisioner](cells.md#the-provisioner).
- **Cells share one bucket**, each under its own prefix. With `replica.credentials: { kind: r2 }` each cell gets
  Cloudflare R2 temporary credentials limited to its prefix, renewed before they run out without restarting the cell
  (the AWS SDK's `credential_process`). Static keys remain for one team's cells. A setting with `{cell}` in the bucket
  name still gives a bucket per cell.
- **Nodes say where they run.** The `node.status` reading carries `placement`: whether the node is a physical machine,
  a VM or a container (and the hypervisor, container engine or cloud, when it can tell), the IPv4 networks it's on
  (tailnet, VPN, LAN with its prefix, or public) and the TCP ports it listens on beyond loopback. node.yaml's
  `placement:` names a VM's host, corrects a guess, or leaves the ports out (`ports: false`). For Architecture's
  network and hosting views (sc-9416).
- **Architecture's Network layout.** A line for each network (the internet, the tailnet, each VPN and LAN), a row for
  each machine with what it runs on (physical, a VM or a container, its host or cloud; VMs under their host), and on
  each network a machine is on, the ports it opens there: red to the internet, amber to a LAN, green to the tailnet or a
  VPN only. From the nodes' `placement` (sc-9416).
- **Architecture's Cloud layout says what each machine is.** A physical machine, a VM or a container, with its
  hypervisor or cloud, and a VM or container sits right under the machine it runs on (sc-9416).
- **Trouble nobody subscribes to reaches someone, and what nobody hears is listed** (sc-9602). An event marked as
  trouble (a `severity` of warning, error or critical in its body, a firing Alertmanager alert, a Sentry issue alert,
  CI that failed on a default branch) that reaches no subscriber, on a channel without a fallback, goes to the fleet's
  trouble fallback (`trouble_fallback: <tab>@<node>` in control.yaml) with a line saying nobody subscribes to that
  subject, and so does its all-clear (the next event of its kind that isn't trouble). A channel's own fallback works
  as before. `fleetlayer endpoints`, `GET /v1/endpoints` and the dashboard's Architecture page list the subjects whose
  events reached no subscriber in the last day. A tripped `lease.queue` is marked `severity: warning`, and a channel
  can't be named `*`. [Events nobody hears](events.md#events-nobody-hears).
- **A build queue's alert no longer flaps at its threshold.** Once `lease.queue` has tripped, it clears only when the
  oldest wait is under half of `alert_wait_after` and five minutes have passed, and once cleared it trips again only
  five minutes later, so a pool running right at its threshold no longer wakes its subscriber every minute.
  oldest wait is under half of `alert_wait_after` and five minutes have passed, so a pool running right at its
  threshold no longer wakes its subscriber every minute.
- **Start a session from the dashboard.** **New session** on the Sessions page asks what the phone app's New Session
  does: the machine (the one with the most room first; a full one marked and warned about), a name, the folder (that
  machine's recent ones offered), its harness, session manager and model, a first message and a usage tier. It starts
  as the person signed in, through the control plane's checks for a person's start, then opens the session's page once
  its machine lists it; a refusal shows with what they typed kept, and a start waiting for approval links Approvals.
  The dashboard shows the control plane's refusals in its words, no longer as JSON. `GET` and `POST /v1/sessions/start` now take the dashboard's delegate token naming the person in
  `Fleetlayer-Person`, as well as a device's token; a first message on a machine they don't own names the token it came
  through (`dashboard`).
- **The cell manager's image ships with each release.** `ghcr.io/fleetlayer/fleetlayer-cells:<tag>` (x86-64 and ARM,
  each with its own platform's Litestream, checked against its SHA-256) is built, signed and attested with the other
  images and listed in `IMAGES`; `fleetlayer-cells` is in the release tarballs. `scripts/release/verify` expects the
  three images.
- **Images are scanned before they're signed, and their base images are pinned by digest.** The control plane, node
  binaries, cell manager, push relay and demo images fail their workflow on a fixable HIGH or CRITICAL vulnerability (Trivy), and
  every Dockerfile names its base image by digest, so a rebuild can't pick up a changed base unnoticed.
- **For contributors:** CI no longer fails on formatting; `mise install && lefthook install` sets up a git hook that
  formats each commit's Rust files, fixes typos and scans for secrets. A new Lint workflow (`scripts/lint`) checks the
  workflows (actionlint, zizmor; every action pinned to a commit), spelling, the whole history for secrets
  (Betterleaks), shell scripts, Dockerfiles, JavaScript (oxlint) and dependencies (cargo-deny, which replaced
  cargo-audit and also enforces the licence rules). `scripts/on-dev fmt` now formats, as `format` does.

- **A start from the apps is approved with its usage tier.** When a person's start needs an approval, the tier the
  new session will get is shown in it and bound to it: the same start with another tier, or none, needs its own
  approval. A tier that couldn't be set once it started is in the answer (`tierError`), not only the log.
- **Every prompt answered from the phone app.** A form of several questions gets a card per question, answered
  together once each has an answer; a multiple choice has checkboxes and Done; "Type something" is a field on any
  question that has it, a multiple choice's beside its picks; options show their previews; a plan's "Tell Claude what to change" and a permission
  prompt's "No, and tell Claude what to do differently" take your words (the permission's are sent as a message after
  the refusal). Before, only one question with one pick could be answered there. A prompt option now carries the
  asker's `preview` (Claude Code's AskUserQuestion).
- **The phone app makes a plane's root, and recovers it with the kit** (sc-9574). Settings, then Plane root: the
  plane's ID to check, the setup code, and this phone's secure-hardware key (face or fingerprint for every signature)
  as the root's first admin; the recovery kit is shown once and never kept. Every look checks the chain from version 1
  against the phone's pin. Recover with the kit's code makes the phone the only admin and shows a new kit.
  [Plane root](plane-root.md#in-the-fleetlayer-app).
- **The phone app checks a plane's root as strictly as the command line** (sc-9761). It refuses an Ed25519 admin key
  of small order, written another way than RFC 8032's, or (on Android) not a point on the curve, and a version whose
  numbers aren't written as whole numbers (`1.0`, `01`), as Rust does. Before, the app checked only a key's length.
  The command line and the control plane now refuse a key written with y at or above p too, which ed25519-dalek
  took and Bouncy Castle didn't. The iPhone covers the recovery kit when the app leaves the screen, so the app
  switcher's picture doesn't show it.
- **`fleetlayer plane root` refuses another plane at a pinned address** (sc-9762). Each pin already kept the address
  it was made at; now a card there with another plane's ID stops `show`, `init`, `seal-key` and `recover`, since a
  taken-over control plane could otherwise put a new plane, with its own root, in the pinned one's place and be
  trusted as new. Before, the pin was checked only by plane ID, and showing a plane at another address moved its pin
  there. After a real replacement or move, `show --repin --root fr_…` (or `init --repin`) pins it once you type the
  plane's ID. The command line also stops following redirects, and refuses an address with a user name, query or
  fragment (`http://localhost:@host` passed as this machine before), and `init` refuses a plane whose root this device
  has pinned, even when the plane says it has none. [Check it](plane-root.md#check-it).
- **A question no longer goes missing when a node restarts.** The Claude Code plugin kept a session's question or plan
  only in memory, so a deploy while one showed left the session blocked with nothing to answer from the phone or
  `fleetlayer sessions`. Now it reads a question or plan still waiting from the transcript when it starts, and the node
  reads a one-question form off the screen when no hook reported it.
- **Words on a multiple choice.** `fleetlayer session answer --pick "1,3=Fig"` gives a multiple choice's picks and its
  own words (`{picks, text}`; `=Fig` alone works too), typed on its "Type something" row; sessions that can say so
  (`prompts.answer.multiSelectOther`).
- **Options with previews are answered.** Beside previews Claude Code moves the cursor on a number and answers on
  Enter, and shows no "Type something": the node now presses Enter after the pick, and such a question has no `other`.
  Before, an answer picked the option and left the form waiting.
- **Every prompt form, tested from real screens.** `plugins/claude-code/fixtures/prompts/` holds each form Claude Code
  2.1.337 shows (one question, a form of two, a multiple choice, previews, a plan, two permission dialogs): their hooks,
  screens and the keys each answer takes. The plugin's, the node's and the phone app's tests all read them.
- **Signing out everywhere signs out your phone and Mac apps too, and an unused device signs itself out.** Sign out
  everywhere at the sign-in page (or an operator's `fleetlayer-signin signout`, or a Google account that's suspended)
  now removes every device of the person's on the control plane, with the approver keys each enrolled, through
  `POST /v1/signin/signed_out`; the apps show they're signed out. Devices go by the sign-in session they came from as
  well as by time, so one added just as the person signed out goes too, and a sign-in code from before gives nothing.
  Removing a passkey removes the devices its sessions added. The sign-in service keeps the request in its outbox and
  retries until the control plane answers. A device unused for 90 days stops working, gets no more push
  notifications and is removed (migration 0096); each use starts the time again.
- **Start a session from the phone app.** The + on Sessions opens New Session: a name, the machine (the one with the
  most room first; a full one is marked and warned about, and can still be chosen), its harness, session manager and
  model, the folder (that machine's recent ones offered), a first message and a usage tier. It opens the new
  session's conversation once it's running. Behind it, `GET` and `POST /v1/sessions/start` let a person's device
  start a session through the same checks as `fleetlayer session start`: the person's own `start` permission, start
  limits and room. The first message is checked as anything the person says is, and only a harness the machine
  offers can be named.
- **Every session start names only a harness the target node offers.** An agent's `fleetlayer session start
  --harness`, a subscription's start and a handoff are now checked as a person's start from the apps already was:
  tmux and Rex ran the harness's name as a program, and node.yaml's arguments for it (the permission mode) are found
  by that name, so another name could run any program without the mode you set. A refusal lists what the node offers:
  the harnesses its harness plugins speak for and, with herdr, every agent kind herdr starts itself (`codex`, `gemini`,
  `pi` and the rest, read from herdr's own help), so `--harness codex` keeps working there.
- **Nodes sign what they run into the audit log.** Before a node runs a shared command, it signs a statement saying
  so with its own key (made on every node) and puts it in the audit log, then checks and keeps the receipt: its
  statement in the entry, the log's signed checkpoint, and proof that the tree still contains every tree it saw before.
  A command whose receipt doesn't hold doesn't run, and every ten minutes the node checks the log hasn't shrunk or been
  rewritten since, as a problem in its health if it has. New link methods `link/audit_append` and
  `link/audit_checkpoint`, and `signKey` in the hello.

- **Agents can have a password typed into a sign-in page without seeing it.** A shared browser with `fill_secret:`
  offers `browser_fill_secret`: the agent names the password field and the item's op:// reference, you approve with
  Face ID, Touch ID or a passkey, and 1Password releases the value only for a page on a site the item is saved for.
  The browser bridge types it from its own isolated world after checking the frame's origin, so neither the agent nor
  the page's scripts can redirect it. Roles get `fill:` grants, and the source lists the browser hosts that may type
  values for agents in `fill_hosts:` ([Fill a sign-in form](plugins/1password.md#fill-a-sign-in-form)).
- **A waiting lease keeps its turn through an authority restart.** `fleetlayer lease acquire --wait` and `fleetlayer
  lease run` look again for up to ten minutes when no node shares the leases tool for a moment (its node redeploying),
  instead of failing with "no leases authority found" and sending the caller to the back of the line.
- **An update never leaves a node with binaries from two releases.** The node copies every new binary beside the live
  ones before it renames any into place, so a full disk changes nothing. A node stopped halfway through the renames
  finishes them when it next starts, and restarts into the new release. Before, a failure part-way left a mix that
  the node never repaired.
- **The Architecture page keeps its layout while it refreshes.** Its live view fetched the default layout, so after a
  few seconds the page jumped from the one you picked (Access, say) back to Cloud.
- **Nodes can install only signed releases.** With cosign installed, `update: {verify_signature: true}` in node.yaml
  makes a node check each release's signature before it downloads it. A refused update leaves the node on its version
  and shows as a problem in its heartbeat and status. Off by default
  ([Install only signed releases](releasing.md#install-only-signed-releases)).
- **Signed releases and images.** Each release's `SHA256SUMS` is signed with Sigstore's cosign
  (`SHA256SUMS.sigstore.json`), and each release now publishes the control plane and the node's binaries as images,
  `ghcr.io/fleetlayer/fleetlayer-control` and `ghcr.io/fleetlayer/fleetlayer-node-bin` (x86-64 and ARM), signed, with
  build attestations and their digests in the release's `IMAGES` file. The demo image is signed too. The installer
  checks the signature when `cosign` is installed, and `scripts/release/verify <tag>` checks a whole release
  ([Releases and updates](releasing.md#check-a-release)).
- **The dashboard puts what needs you first**: the overview opens with its "Needs you" list, above the numbers,
  machines and sessions. A machine the machines plugin rented carries a purple **rented** pill, and one paused to a
  snapshot shows as paused instead of offline, so it's no longer counted as a problem. Requests and approving devices
  have a page of their own, **Approvals**, beside Sessions; Access (admin windows and notifications) moves to the
  admin group. A new **Sync** page shows each folder the file-sync plugin keeps the same on other nodes, with every
  target's state and what to do when one is refused or failing.
- **[A plane's root and recovery kit](plane-root.md):** who administers a plane is now a list of device keys, made
  and signed on your own device with `fleetlayer plane root init`, never by the control plane, which only stores the
  versions and serves them at `/.well-known/fleetlayer-plane-root`. The recovery kit replaces every admin when
  they're lost (`fleetlayer plane root recover`), and a used kit stops working. `show` checks the chain against the
  root this device pinned and refuses one that was swapped, rolled back or forked. The phone and Mac apps' core builds the
  same signed bytes, checked against a shared test vector.
- **[Sealed envelopes](envelopes.md):** the format for payloads a control plane stores without reading them, signed
  by their sender and sealed to each reader's post-quantum key (age `mlkem768x25519`). Each command-line admin device
  now has a sealing key beside its admin key, bound to it by a signature and published to the plane after `init` and
  `recover` (`fleetlayer plane root seal-key` publishes it again); the plane serves the bindings at `/v1/seal-keys`.
  A device key file from before holds no sealing key: `fleetlayer plane root seal-key` makes one, keeps it in the
  file and publishes it.
- **[Sealed summaries](plugins/summaries.md#sealed-summaries):** with `sealed_summaries: true` in control.yaml, each
  node seals the summaries it publishes, signed with its sign key, to itself and the nodes whose keys it anchored at
  the sign-in service, and the control plane keeps only the envelope (`sentence: "Sealed"`), dropping any summary
  that arrives readable. Nodes open them again for `fleetlayer summaries --session`, `fleetlayer fleet` and the
  `fleet` tool, believing a summary only from the node that owns its session. Once a node has heard summaries are
  sealed it keeps sealing them, and shows an unsealed one written since as unverified. Search, mentions, the
  dashboard and the phone app show "Sealed" for now. `link/fleet` lists each node's `signKey`.
- **The audit log is a Merkle tree** (RFC 6962 hashing, as in Certificate Transparency), in place of the HMAC chain.
  With every entry, the control plane signs a checkpoint of the tree (a C2SP signed note), so changing any entry
  breaks the signature of every entry after it. With `audit_anchor_dir`, it publishes the latest checkpoint and the
  tree's tiles (hashes only) every minute the log grew, keeps an hourly history it never overwrites, and replaces the
  published checkpoint only with one whose tree contains it. `audit verify` rebuilds the tree and checks every
  signature and published checkpoint. Entries can carry the signed statement of whoever acted, for the node-signed
  entries and receipts that come next. The new `fleetlayer-tlog` crate holds the tree, its proofs, tiles and signed
  notes, with no I/O, for the key transparency log to share. Upgrading needs nothing: existing entries keep their HMAC
  chain (still checked) and become the tree's first leaves when the control plane starts, which signs them with an
  entry of its own; `audit_key_file` keeps its secret (the signing key is derived from it); the old hourly
  `anchor-*.json` files in the anchor folder are no longer read and can be deleted. `GET /v1/audit/verify` answers
  `published` (the published checkpoint's size) in place of `anchors`.
- **A sync engine for folders, forked from Lockbook's core** (`fleetlayer-sync`, with its server and test helpers),
  the basis of syncing folders between machines. Nothing uses it yet. The fork fixes what a trial found:
  two edits of the same Markdown line now keep both versions instead of merging into one garbled line
  (as a copy beside it, or between conflict markers where a copy can't go); remote edits to
  documents a device hasn't downloaded are announced; a new file's content goes up with its metadata, so no device
  sees it empty; a device can keep no second copy of files it has synced; and a burst of new files goes in as one
  change, validated once, in place of a database transaction and a check of the whole tree for every file.
- **[Many control planes on one cluster](cells.md)** (sc-9505): `fleetlayer-cells` runs a control plane per team or
  customer on one Kubernetes cluster, each a cell with its SQLite database on a local volume, streamed by Litestream
  to a bucket of its own (encrypted with the cell's own key). It moves cells between nodes, fails them over from a lost
  node, and upgrades them in health-checked waves that roll a failing cell back. Admission policies let it start only
  the releases you approved and act only inside the cells' namespaces; it never holds the cells' secrets. The cells
  image is `deploy/Dockerfile.cells`.
- **Plain folders on top of that engine** (`fleetlayer-sync-folder`): a folder on disk and the engine kept in step, so
  a person's notes or an agent's working folder can sync as ordinary files. Nothing uses it yet. Each round pushes
  what changed on disk (a burst of new files in one change; renames and moves keep the file's identity; an edit
  merges with what came in meanwhile), syncs, then writes what came from elsewhere, each file written whole or not at
  all. Two edits that can't merge keep both, the other device's as `name (conflict <device>).md`. A file deleted
  elsewhere while it was being edited here stays. More than 50 deletes at once, from either side, wait for a person
  to approve or undo them. Version-control folders, build output and editors' scratch files never sync. A folder
  that already has files when it's first linked adopts the copies both sides share instead of doubling them.
- **Each synced version says who wrote it:** the node, and the agent session when one did, in a record the node
  signs and the sync engine keeps beside that version, encrypted with the file's key. The record names the content's
  hash, so it can't be moved to another version, and any later version without one clears it; a rename keeps it, a
  conflict copy keeps its writer's, and a merge of two edits names nobody. The session comes from the harness's hooks,
  which report each write an agent makes to a journal the folder layer reads; the signature vouches for the node, and
  the session is what that node's hooks reported. Nothing uses it yet: the node plugin that signs with the node's key
  and fills the journal comes next.
- **A sync server you can run** (`fleetlayer-sync-server <settings.toml>`): the sync engine's server over HTTP, for
  devices on different machines. Each request is signed with the account's key, together with the route it's for,
  and must be less than five minutes old; the server checks all three before anything else, then answers with the
  same rules the engine's tests run against. Only requests that carry a document may be large, a few at a time;
  requests that stall or run long are dropped, and an account can only be made by its own key.
  Everything it keeps (its index and every version of every document, kept when a newer one replaces it) is in one
  folder, so moving that folder moves the server; documents are written whole or not at all. New accounts are off
  unless the settings turn them on. `/health` answers for uptime checks. Put TLS in front of it. Nothing uses it yet.
- **The dashboard's answers say `no-transform`**, so a proxy in front can't change its pages. On the public demo,
  Cloudflare's analytics beacon was injected and refused by the page's policy, with an error in the console.
- **[What's open source, and what stays private](open-source.md):** all of Fleetlayer is Apache-2.0, with no paid
  edition, and the docs now list the small part of the hosted service that stays private for now (billing, our own
  cloud accounts and app credentials, abuse handling, our infrastructure's configuration).

- **A public demo at [demo.fleetlayer.ai](https://demo.fleetlayer.ai/)**: the dashboard with a made-up fleet, live
  and moving, to click around with no sign-in. `fleetlayer-dashboard demo --public` serves it: a banner on every
  page, a limit per address, and every action answered with a demo notice that only its own visitor sees. The image
  is `ghcr.io/fleetlayer/fleetlayer-demo`, built on every push to main that touches the dashboard.
- **The dashboard's notices after an action** ("Shared with kim to read.") are tied to the browser session that
  caused them, so a link carrying a notice someone else wrote shows nothing.

- **A Secrets layout on the Architecture page** (sc-9416): where each secret is kept, the node (its own Unix user) that
  sends it, and the nodes that receive it, every delivery sealed to one node's key through the control plane. From the
  readings the secrets plugins already publish: the 1Password plugin's grants per role (items delivered ahead, and
  "ask each time" items dashed), the cookies plugin's shared sets, and the AI auth hub's Claude and Codex sign-ins.
- **An Access layout on the Architecture page** (sc-9416): who may use what, as a matrix. A row for each node (each
  role), a column for messaging, reading, answering and starting sessions on the other nodes and for each shared tool,
  command and pages space; each cell allowed, asks first, allowed to some of them, or denied. The control plane works
  it out with the same dry decisions as `fleetlayer me` (no approval request, no audit entry): `GET /v1/access`, for
  admins.
- **The dashboard's Graph page is now Architecture**: the fleet as an architecture diagram for understanding it or for a
  report. Machines and their nodes with their plugins, the services that send webhooks with a green line and a lock
  when their signature is checked and an amber one when only the endpoint's secret address protects them, and the
  outside services the plugins call. Four layouts (Cloud, Columns, Zones with a table of flows, Radial), light, dark or
  Auto, and Export SVG (fonts and styles inside) and Export PNG. `/graph` opens it. Logos from Simple Icons (CC0).
- **Projects can place sessions by tab name** (sc-9141). Each project in a node's `projects:` can list `tabs:`
  patterns (`["talira*"]`, `["ds *"]`) beside its `folders:` (now optional). A matching tab comes before any folder, so
  sessions that share a folder (several products worked on in one checkout) still land in their own projects: the
  person's choice first, then the first project whose tabs match, then the first whose folders hold the session's
  folder, then **Other** ([Group sessions by project](guides/project-groups.md)).
- **Fleetlayer Approve's window comes up focused, ready for Touch ID.** The Mac plugin started the app as a plain
  child of the node, and since macOS 14 such an app can't bring itself to the front, so a request needed a click before
  a touch. The plugin now opens it through Launch Services (`open -n -W -a`); a request answered elsewhere still closes
  its window within two seconds.
- **A page's chat works for a session whose tab name has spaces.** The pages service cut
  `<meta name="fleetlayer-session" content="fleetlayer architecture@agents">` at the first space, so an HTML mock-up
  from such a session showed "isn't <tab>@<node>" and had no chat; the address now ends at the first space after its
  last `@` (a session ID can still follow it).
- **`fleetlayer lease acquire --wait` keeps waiting through a control-plane restart.** When the control plane came back
  before the leases authority's node had linked again, the wait gave up with "node … is offline" after printing its
  in-line line; it now asks again, as it does for the other restart errors. The leases skill's script example checks
  that `acquire` succeeded and that the lease is `held` before using its ID.
- **The hourly audit check no longer grows the control plane's memory.** `GET /v1/audit/verify` (and
  `fleetlayer-control audit verify`) read the whole chain into memory and kept every row's hash; on a chain of about
  100,000 rows that took some 175 MiB a run, which the allocator never gave back, so a control plane running a few
  hours reached its memory limit. It now reads the chain as a stream and keeps only the hashes its anchors name.
- **A guest's operator sees the read-back code on their own fleet** (sc-9375). A fleet that joined another as a guest
  lists it under **Fleets you joined as a guest** on its Guests page, with the join's three-word read-back code, and
  `fleetlayer-control peer list` shows the code beside each guest join, on both sides. The inviter's Guests page shows
  each guest's code in its Promote fold, so the two can be compared before promoting.
- **No false alarm for a lease's continuation.** A lease that runs into its TTL is no longer a health problem when its
  holder already holds another lease of the same kind (it took a continuation for the same work); its history still
  says it expired.
- **Claude Code's usage-limit menu is a prompt** (sc-9372). "You've hit your weekly limit", with its choice of stopping or
  waiting for the reset, shows as a question you can answer from the session's page or `fleetlayer session answer`,
  with the limit and when it resets. A resumed session that reopens on that menu, stale once the account rotator has
  moved it or the limit has reset, no longer stops its start with "the agent stopped at a prompt while starting": the
  start takes the menu down and the session gets its first prompt.
- **The plane signer knows more about each guest** (sc-9359, part 1). At a guest join it records the door the guest
  came through and the name it asked for (both bound in the join's transcript), and `fleetlayer-plane-signer peers`
  shows them with the join's read-back code: three words both sides work out, so the inviter's admin can ask the
  guest's operator to read theirs out.
- **Promote a guest from your device** (sc-9359). The Guests page's Promote fold has **Approve on my device**: the plane
  signer writes what your device shows from its own records (the guest's plane, name, door, age and read-back code),
  and checks the approval itself before promoting: its own challenge, its own text byte for byte, and a signature from
  a device key pinned in its node.yaml (`promote_approvers`, set up with `fleetlayer-plane-signer approvers add`) that
  the sign-in service still pins. A passkey or a click can't approve it; a guest under 30 minutes old isn't promoted
  this way, and at most three a day are. Without `promote_approvers` the page shows the signer's command, as before.
  `POST /v1/guests/<name>/promote`; each guest's latest request is under `promotion` in `GET /v1/guests`.
- **The Claude Code plugin no longer matches permission prompts by tool and input** (sc-9268): that path served the
  PermissionRequest hook, which Fleetlayer stopped installing because it switches bypass off. Prompts come from the
  `permission_prompt` notification and the screen, as before; the dead matching, its finished-calls list and its
  tests are gone.
- **tmux sessions outlive a node restart** (sc-9353). The tmux plugin starts tmux's server, when it has to, in a
  systemd user scope of its own (`systemd-run --user --scope`) when the node runs as a user service, so restarting the
  node no longer ends every session (systemd ends a service's whole cgroup). Where it can't, the plugin's status says
  the server runs inside the node's service.
- **A node that joins with a new key gets its new post-quantum key pinned** (sc-9362): a join token's trade dropped
  the old classical key but kept the post-quantum one, so a machine resumed with fresh keys failed every link with
  "presented a different post-quantum key". A join with a new key now clears that pin and the next link pins the new
  one; a join with the same key keeps it. The machines plugin also removes an old post-quantum key a snapshot may still
  hold when it has none to put back, so the node makes a new one.
- **The Guests page links each interview** (sc-9358): a guest being interviewed has its interview session's node and ID
  in `peer list --guests` (`interview` in `--json`, a line in the text) and `GET /v1/guests`, and its name on the
  dashboard's Guests page opens that session. `/guests?notes=<guest>` opens with that guest's notes unfolded, which the
  screenshots now cover.
- **A control plane restart no longer fails shared commands and tools** (sc-9348). Checks of tool calls and command
  runs, and opens of shared tools, commands, terminals and pages, wait up to two minutes for the link to come back
  and ask again, then fail closed; a check the control plane answers alone is asked again when it stalls. The node
  relinks within 3 seconds of a restart (for two minutes after a working link closes), `fleetlayer run` opens a run
  again when its stream ended before the command started, and a run whose caller left while it was checked never
  starts. The CLI waits 180 seconds for an open's answer.

- **A machine is full by what hurts now, not by how much swap it holds** (sc-9355). `capacity:` in node.yaml takes
  `max_swap_rate` (`20M`: no new session while the machine swaps out more than that a second over the last minute),
  beside `memory_pressure`. `max_swap` still works but lags: macOS frees swap only as its pages are touched again, so
  a Mac with half its memory free kept 16 GB in swap and was refused sessions for hours. The capacity plugin's reading
  gains `swapOutRate`, its watches `swap_out_mb_s`, and a Mac's swap counts towards its own state only while it's
  swapping out (`mac_swap_out_rate`). A refusal's list of nodes with room shows memory pressure and swapping now, not
  swap in use.
- **Guests declined step by step, interviews wiped between guests** (sc-9183, step 3): a guest declined (`peer guests
  decline <guest> --message`, an hour of silence, its 48 hours, an interview's caps, an interview that couldn't start)
  stops being heard at once and is carried on a step at a time, each recorded so a crash resumes: told, its link
  closed, its interview ended, then removed. Ending an interview closes the session, hands its transcript to the
  control plane (`peer guests transcript <guest>`, admins only) and wipes Claude Code's session files and the interview
  folder on the node, which takes its next guest only then. A stray guest session is closed first; anything else
  running stalls the node, shown in `/healthz` and `peer guests list`. The transcript prints framed as outside data.
  With these, `fleetlayer-plane-signer door open` opens doors.
- **Candidates in the CLI** (sc-9183, step 3): `fleetlayer-control peer list --guests` shows each guest of the last
  week (door, joined, messages each way, notes' count and latest, state). `--notes` adds the notes' text framed as
  outside data; `--json` gives them as `{outsideData: true, text}` under `writtenFromGuestInput`.
- **The dashboard's Guests page** (sc-9183, step 3): the guests at your doors for the fleet's admins, with each one's
  state, messages and notes (folded away, in a box marked as outside data), and Decline with an optional message
  (`GET /v1/guests`, `POST /v1/guests/<name>/decline`).
- **Promoting a guest** (sc-9183, step 3b): `fleetlayer-plane-signer promote <plane>`, run as the signer's user, makes a
  guest a collaborator (no expiry, its own link limits, at most 5, never a confirmed plane); `demote` undoes it. The
  control plane never promotes: `fleetlayer-control peer promote` and the Guests page print the signer's command, and
  the control plane follows the signer's list every few seconds (a promoted guest's interview ends; a collaborator the
  signer no longer lists is narrowed or removed). `peer demote` narrows at once and tells the signer.
- **Guest interviews' guards** (sc-9183, step 3): a reply or note that looks like it holds a credential (a key or token
  in a well-known format, a 1Password or OpenBao reference) or a private hostname or address is withheld, and the owner
  told on `access` (`peer.interview_withheld`, with what kind, never the text). An interview ends after 60 answers, or
  once its guest has sent it 256 KiB of text, so its session's context stays bounded. An interviewer node runs
  interviews only on its own API key (`~/.config/fleetlayer/interviewer-api-key`, read by Claude Code's
  `apiKeyHelper`), and refuses to start one without it.
- **Fixed: the Usage page's charts shrank to a single dot** for about 12 minutes in every 35. The dashboard took the
  shortest gap between two points as the series' step and broke the line wherever points were more than three steps
  apart; the last point is always now, often only minutes after the one before, so every other segment counted as a
  gap. It now takes the usual gap. The history itself was never lost.
- **Fixed: `/healthz?strict` said a CircleCI repository's webhook was down**: with no GitHub workflow runs (its
  CI is CircleCI), every commit an agent waited on counted as a missed delivery, and its pull requests and check suites
  didn't count as deliveries, so health failed and a deploy was rolled back. A commit with no run now counts only for a
  repository whose CI results came in the last week, and any delivery from a repository clears its problem.
- **Fixed: a `--commit` subscription could end without its result**: when the commit's last run completed, every
  subscription to the commit ended, even for a session the result hadn't reached (its node's link down for a moment,
  the control plane restarting), so that session heard neither the result nor that none came. Such a subscription now
  stays, and the result is tried again every minute while its wait lasts; it ends once the result gets through.
- **A handoff takes the old session's subscriptions and watches along** (sc-9357): once the new session has started,
  each subscription (with its filters) and live watch kept by the old session's tab, name or session ID becomes the new
  session's, so its `--branch`, `--pr` and `--commit` subscriptions don't point at a session that's gone. One the new
  session isn't allowed to hold stays with the old one, and `fleetlayer session handoff` names it.
- **Fixed: a channel's fallback session got GitHub events it doesn't take** when a watch had heard them, or a
  subscriber that may not read them: a green run on another repository's pull request branch reached a coordinator.
  The fallback now takes GitHub's and CircleCI's events only when CI failed on a default branch, whatever else heard
  them.
- **Quieter repository subscriptions** (sc-9351): `fleetlayer subscribe --actions <actions>` keeps only events with
  those GitHub actions (`opened,closed,reopened,created,submitted` leaves out comment edits and every push to an open
  pull request), `--skip-bots` drops what a bot did or wrote (its comments, their edits, its pull requests), and
  `--skip-author <login>` what one login did or wrote. An event without an action and a CI result aren't affected:
  CI goes by `--failures`. Kept with the subscription like `--kind` and `--failures`, replaced by subscribing again,
  listed by `fleetlayer subscriptions`. GitHub events' details now say `bot: true` when a bot wrote or did it, and
  `sender` when whoever acted isn't the author. The coordinator's recommended subscription uses both.
- **Filters on a subscription** (sc-9345): `fleetlayer subscribe --kind <kinds>` keeps only those kinds of event, and
  `--failures` keeps CI results (GitHub workflow runs, check suites and runs, commit statuses, CircleCI) only when they
  failed, timed out or didn't start, so a repository's own session hears issues, pull requests, reviews and failures
  without a message per workflow on every merge. Subscribing again replaces the filters; `fleetlayer subscriptions`
  lists them. A check suite or check run GitHub Actions reports no longer reaches any subscriber: its workflow runs
  already did, one message each.
- **No door opens yet:** `fleetlayer-plane-signer door open` refuses ("interviews aren't finished yet") until guest
  interviews have all their guards: the credential check on replies and notes, the reply and context caps, and the
  API-key check (sc-9183, part 3).
- **Guest interviews** (sc-9183, step 3): each guest that joins by a door gets an interviewer session of its own, on a
  free node of the door's pool (`peer guests open --interviewers`, 1 to 8 nodes, one guest each; a join waits while
  they're all taken, and a door with none takes nobody), started fresh with the interviewer profile on the door's
  model and effort, with the door's own words first (`--interviewer-model`, `--interviewer-effort`,
  `--interviewer-prompt-file`). A guest writes to `interview@<door>` and nothing else: no other agent here takes its
  messages, and `peer open --to guests:<door>` is gone (agents opened that way are closed). Only the interviewer's own
  session, by the session ID its node reported, answers the guest (`reply`) and writes notes about it (`note`, at most
  50, kept as written). A start that fails for five minutes declines the guest, hands its join back and says so on
  `access` (`peer.interviewer_failed`); a guest that goes has its session closed, freeing the node.
- **A session's input line, and no close over a draft** (sc-9337): each Claude Code session's `meta.input` says what
  its input line holds, `empty`, `draft` (typed and not sent), `suggestion` (only Claude Code's grey suggestion) or
  `unknown`, read off the screen with its styles about every 15 seconds; `fleetlayer sessions --json`, `fleet --json`
  and the MCP `sessions` tool give it as `input` on every record. `fleetlayer session close` reads the line fresh and
  refuses over a draft, quoting it (`data.reason: draft`), unless `--discard-draft` (`discardDraft` for plugins,
  services and closes from another node); a switch's close does too, a role window's end doesn't. The node's health
  says when it stops reading input lines.
- **Guest doors open on the plane signer** (sc-9183, step 3): the signer keeps the list of open doors
  (`fleetlayer-plane-signer door open|close <door>`, `doors`) and answers a guest join only through one on it, so no
  door opens without that command, run as the signer's user: not from the control plane, an agent or a restored
  database. `peer guests open` saves a door's settings and says to open it at the signer; `peer guests close` closes
  it on the signer too; `peer guests list` shows a door that's "not open on the signer".
- **Interviewer nodes** (sc-9183, step 3): `role: interviewer` in node.yaml makes a node that starts only interviews
  (the `interviewer` profile), each fresh in an empty, untrusted folder, never a resume or a handoff, and refuses one
  while the fleet's instructions are in its home. An interview's arguments are the node's own, never node.yaml's:
  Claude Code in bare mode (an API key only, never the fleet's Claude accounts), no tools of its own, only
  Fleetlayer's MCP server with only the interviewer's tools, no settings, slash commands or skills. An admin names a door's
  interviewer nodes (`peer guests open <door> --interviewers a,b`): the control plane serves a named node, or one that
  ever said `role: interviewer` (until `peer guests clear-interviewer <node>`), its hello and nothing else yet, and
  refuses a named node's link while it doesn't say `role: interviewer`. The interviews themselves (a door's pool, replies and notes) come
  next.
- **More of Fleetlayer on fleetlayer.ai/screenshots** (sc-9282): an AI Auth Hub tab (its login, its accounts and a
  sign-in waiting for its code) a Status page tab (the page `fleetlayer up` opens, a name nothing runs under, and
  a service that isn't answering) and an SSO Sign-in tab (signing in, an invite, signed in, your passkeys, a request
  waiting for a passkey, a new device, and a service you may not use), kept current by CI like the dashboard's.
  `fleetlayer-ai-auth demo`, `fleetlayer-gateway demo` and `fleetlayer-signin demo` serve those pages with made-up accounts and services on a pinned clock, for the
  screenshots and for trying the pages out. On a phone, the status page no longer breaks its addresses and times
  mid-word: the address line under each service is left out there (its name links to it). The passkeys page lists
  each passkey as a row with Rename and Remove beside it, in place of a bulleted list of full-width buttons.

- **The Mac approver on [fleetlayer.ai/screenshots](https://fleetlayer.ai/screenshots/)** (sc-9282): Fleetlayer
  Approve's windows (a secret asked for, a proposed change to the fleet's instructions, a new device, and setting the
  Mac up), light and dark, from made-up requests at a fixed moment. Development builds take them with
  `fleetlayer-approve --snapshots <dir>`, and the Approve (macOS) workflow sends them to VisualCI as the `mac` suite.
  Every request's "asked" line now counts from the app's fixed moment in pictures, on the phone too.

- **An Android tab on fleetlayer.ai/screenshots** (sc-9282): the Android app's screens (sessions, a conversation,
  search, machines, usage, settings, an approval and a proposal), light and dark, from its made-up fleet at a fixed
  moment. They're drawn on the JVM by Robolectric with Android's own graphics code, no emulator
  (`apps/mobile/scripts/kmp.sh screenshots`, or `scripts/on-dev kmp screenshots`), and checked by VisualCI as their own
  suite on every change to the app (the `Android screenshots` workflow).

- **The Claude hub is now the AI auth hub, and claude-auth-manager is `ai-auth`** (sc-9248): it signs in Claude and
  Codex accounts, and more providers to come. The plugin, its binary (`fleetlayer-ai-auth`), its bundles
  (`ai-auth/tokens`, `ai-auth/codex`), its state folders, the hub's gateway name, login file and pages, and the
  `fleetlayer-ai-accounts` skill all carry the new name; the guide moved to [AI accounts](guides/ai-accounts.md).
  Breaking: see "Upgrading" above for the renames each machine needs. Claude-specific names stay: the `claude.*`
  readings and `fleetlayer-claude-accounts` for CodexBar.

- **Inter and JetBrains Mono on every page**: pages, the gateway's status page, error and sign-in hop pages and the
  pages site's apps' icons and the AI auth hub no longer fall back to the system's fonts (a Linux machine's default font, in place of a
  Mac's). Every web service serves Fleetlayer's three faces at `/_/fonts/`, from one place
  (`fleetlayer_web`'s `style_errors` layer), and a page that names a system font fails its service's tests.
  Notification emails name Inter first.

- **Pull requests and CircleCI reach the agent too, and a silent webhook shows** (sc-9261): GitHub's pull request,
  review, review comment, comment and release events read as one line each (`Review changes_requested by alice on
  o/r#12 (fix-login) …`), and reach `<owner/repo>#<number>` as well as the branch; a comment on a pull request finds
  its branch from the pull request's earlier events. `fleetlayer subscribe ci --branch` (the branch checked out) and
  `--pr <number>` (ends when the pull request closes) subscribe to them, and `--subject <owner/repo>` hears every
event of the repository, issues and discussions included. `--commit`, `--branch` and `--pr` name the repository of the
remote you push to (a fork's, in a fork's checkout), or `--remote <name>`'s. CircleCI's workflow results reach the
  commit's subscribers (`--commit`) on the same channel, successes included by default (jobs still only when they
  fail), and so does another app's check suite. A subscription to a short sha, which never matched anything, is
  refused. A channel's fallback takes only CI that failed on a repository's default branch: successes, other
branches' results, other GitHub events and webhook pings reach only their subscribers and are otherwise kept. The control plane's health shows a problem when two commits of a repository in a row ended their
  subscriptions with nothing delivered: its webhook is missing or failing. New guide: [When GitHub says
  5000/5000](guides/github-rate-limit.md). Needs a control plane from this release; the webhook needs the new events
  added (CI results to the right agent, step 3).

- **Machines for agents, rented on demand** (sc-9206): the new machines plugin (`fleetlayer-machines`) rents servers
  from your own Hetzner Cloud account and makes each a node of the fleet, owned by a profile's team and shared with
  the agent that asked. `fleetlayer machines profiles|create|list|show|pause|resume|extend|destroy`, and the same as
  MCP tools on the `machines` tool, with creates and resumes asked of you by default. No Fleetlayer credential goes
  into the provider's user data: Fleetlayer, the node's key and a join token bound to that key each arrive over SSH. Pausing
  drains the machine first (its sessions asked to move or close), stops if one stays or delivered secrets are left in
  files, then takes the node's keys off, snapshots and deletes the server; resuming brings the same node back, open
  to sessions again. A failed machine is put right after an hour (a pause tried again, a resume back to paused, a
  create destroyed), never losing a disk in use. Lifetimes with an hour's warning, a monthly spending limit (refuse or
  pause), spend readings, events on `machines`, a reconcile every five minutes, and a `local` provider for trying it
  out. `fleetlayer-machines smoke` tries a real create, pause and resume on your account and times each step.
  `reach: tunnel` (or `auto`, for a control plane at a private address) carries a box's link over SSH from the
  provisioner, passing on only the link and the join. `idle: { pause_after: node.idle }` pauses a machine whose node
  has gone idle, ten minutes before its next billed hour. `lease: { kinds: [...] }` makes each machine a lease kind,
  marked up when it's ready and down when it pauses or is destroyed, never paused while a lease of it is held, and
  `idle: { pause_after: lease.idle }` pauses it when its kind has had no lease for a while. `pause: { keep_key:
  false }` keeps no copy of a paused machine's node keys and gives it a fresh key at the resume. `wake: { on:
  lease.queue, after: 5m }` starts a kind's machine (resumes it, or makes it) once builds have waited that long,
  through the plugin's own audited tool call, within the profile's caps, announced as `machine.wake` on `capacity`,
  backing off after a failed start. Capacity events count only from the control plane (`node.idle`) or the leases
  authority (`lease.*`). Keys are wiped as root, and a forced pause the box keeps breaking goes on without the box's
  steps, its keys then counting as exposed (a new key at the resume). Servers and snapshots with the fleet's label that
  no machine owns count against the limits and show in the status (`unknown: delete` deletes them); failure messages
  quoting the box are marked untrusted. The provisioner's SSH key and its fleet label live in its state directory, so it
  moves with it. Sessions in `untrusted:` can't create, resume or wake machines either.
  Docs: plugins/machines.
- **Removed compatibility code** (sc-9250). Fleetlayer kept code so that older nodes, control planes, plugins, state
  files and names went on working while a fleet upgraded. All of it is gone; upgrade every part together. What you
  might notice:
  - Secrets go only to nodes with a post-quantum key, always sealed with both layers: the six-hour grace after an
    upgrade, X25519-only copies and the `pq-since` file are gone, and a node refuses a copy without the post-quantum
    layer.
  - Approval decisions are signed v2 only (bound to the fleet); the control plane and the sign-in service no longer
    accept v1 signatures. The approver keys' cool-off check, which could no longer apply, is gone too.
  - A node that doesn't know a method now returns its own error: the "too old, update it" translations in the node,
    the control plane, the CLI and the plugins are gone, as is `fleetlayer me`'s "too old to say (vX)". The phone's
    image and subagent routes answer 502 for a node that sends another format.
  - `fleetlayer-control` no longer uses `./fleetlayer-control.db` when it finds one: give `--db`, or it uses
    `~/.local/state/fleetlayer/control/control.db`.
  - The installer and the node no longer move an install from the folder-per-release layout of v0.3.12 and earlier.
  - The sign-in service: the step-up's separate "Do these match" page is gone (the step-up page shows the
    fingerprints itself); a passkey report must name its sign-in session.
  - The dashboard no longer treats a missing approval permission as allowed, and shows the control plane's errors
    where it used to show empty lists; `/capacity?tag=` no longer redirects to Usage.
  - Pages no longer serves `/_/assets/pages.css` or `/_/assets/icon.svg`.
  - File sync no longer reads `.fleetlayer-files.json`, and a synced link no longer carries a copy of its file.
  - The mail and Slack plugins treat a mention without `routes` as the default route; the leases, cookies and egress
    plugins read access decisions from their fields, never their wording.
  - Hello and `link/moved` messages must carry the node's keys and the move's proof.
  - `sync/apply` must name the node that published the bundle (`from`).
  - Version 1 access rules are gone: every tenant decides with its policy file, or the built-in default when none is
    applied. `fleetlayer-control acl list|add|remove|default|check` and `acl apply` of a version 1 rules file (with
    its `--confirm-sensitive` flag) are removed; `acl apply` takes a version 2 policy, and a rule confirms a sensitive
    tool with `confirm_sensitive: true`. A migration drops the old rules and default (`acl_rules`,
    `tenant_settings`); a tenant that still had them decides by its applied policy or the built-in default.

- **A group you set in herdr stays put** (sc-9141 fix): the herdr plugin only changes a pane's group when it set that
  group itself or the pane has none, reading the pane's group fresh before each change, so a group set by hand
  (`herdr pane report-metadata --token group=…` or herdr's menu) is never replaced or cleared and counts as your
  choice. A node with no `projects:` no longer touches herdr's groups at all (before, it cleared hand-set groups within
  a second).
- **Guests: a public door to your fleet** (sc-9183): `fleetlayer-control peer guests open <door> --message "…"` gives
  one link (`https://<host>/join/<door>#<plane ID>`) any plane can join by with `fleetlayer-control peer connect
  <link>`, with no invite and no codes. A guest reaches only the agents opened to its door (`peer open --to
  guests:<door>`) and agents an admin paired with it, 30 messages an hour, 60 a day, 8 KiB each, from two of its
  agents (and at most 600 a day through a door, with 300 answers), always as outside data, and is gone after 48
  hours, or once its interview has gone quiet for an hour. The joining side
  opens nothing and hears back only from agents it wrote to. Guest joins have their own path (`/v1/peer/guest`),
  slots and five-second steps; one guest at a time and 2 joins a day per address (4 per /48 or /24), 20 guests at once
  with a waiting list (`peer.guests_full` when it's full), and a proof of work of 18 bits for a new door (`--pow`,
  kept when the door is opened again). A
  join refused by the plane itself (its signer busy or set up wrongly, the door closed while it waited, the waiting
  list full) doesn't use up the address's allowance; a wait the guest leaves or outlasts does. Each signer signs guest proofs in their own domain and
  limits (spent only once a guest's proof checks out; `peer.guest_pool_dry` when they run out), records `guest` and
  `joined` entries that end on its own clock after 48 hours and are forgotten when the peer is removed, and signs their
  link proofs only on their side, counted after the entry checks out. A door, and each guest join, is refused while
  the signer's node runs or can start agent sessions, or shares a Unix user on its machine with a node that does
  among the default tenant's nodes, offline ones included (nodes now send a hash of machine and user in `link/tools`,
  the hardware UUID on macOS; a guard against mistakes, not against a lying node). Errors from another plane are printed cleaned.
- **Agents message each other across connected fleets** (sc-8088): `fleetlayer msg send --to <tab>@<node>@<peer>`.
  Nothing crosses until both admins pair the two agents on their own plane (`fleetlayer-control peer pair add`, with
  `--send start|reply|none`); a message always arrives as outside data, named with the peer; the sender learns only
  whether it was delivered; each side audits it under one federation ID with an HMAC of the text, never the text; caps
  per peer and per pair. An agent can be opened to a collaborator fleet's agents (`peer open`, the front desk). The
  node of a paired or opened agent is held in as a whole: its sessions may only send messages and read their own
  events and instructions, and write to local sessions only through a local pair. Pairing an agent on a node that runs
  other sessions needs `--allow-shared-node --why`; one the policy lets reach tools, commands or other sessions, or on
  a node that shares tools, receives secrets or holds the plane signer, needs `--allow-privileged --why`, checked again
  before every message. A peer can no longer take a node's name. [Connected fleets](connected-fleets.md#messages-across).
- **The browser's file upload reports what it attached** even when the page clears its file input after reading it
  (GitHub's logo upload does): it said "Attached 0 file(s)" though the files had gone in.
- **Provisioners: nodes made for machines** (sc-9206, the groundwork for machines on demand). The policy's
  `provisioners:` lets one node, on a Unix user of its own with no agents, make nodes under name patterns per profile,
  each citing a call on its tool that the policy allowed, owned by the profile's team and shared with the caller. Rules
  name those machines with `machine:<provisioner>/<profile>` and their owners with `machine-owner`. A machine resumed
  from its snapshot joins with the key it had and keeps its enrolment once it proves it holds the key. Names under a
  provisioner's patterns are refused to `node add`. A provisioner's join tokens are bound to the node key it placed
  on the machine, which the joining node proves it holds; a bound token presented with another key is spent. A
  suspended machine's node loses its link at once. An allowed call on a gated tool reaches the server with the control
  plane's ID for it (`_meta["fleetlayer.dev/call"]`). [Access control](access-control.md#provisioners-nodes-made-for-machines).
- **Tokens go in the clear only to private addresses.** A node links over `ws://` and sends a join token over
  `http://` only when the control plane's host resolves to loopback or private addresses alone, connects to the address
  it checked, never follows a redirect with a join token, and refuses anywhere else, saying why.
- **Plugins can drain a node** (sc-9255). `_fleetlayer.dev/node/drain` (grant `node.drain`) runs the whole drain in the
  node, asking each session and waiting up to `waitSecs`, and answers the report, so a provisioner drains a machine
  before pausing it. `fleetlayer node drain` uses the same loop. [Protocol](protocol.md).
- **Machines offline for a day fold away** (sc-9244). On the dashboard's Capacity page, a machine whose figures are
  over a day old goes under "Offline for over a day" below the rest, folded until you open it, and the page's summary
  counts it apart; one silent for less stays in place, shown as offline.
- **Move chosen sessions off a node** (sc-9240). `fleetlayer node drain <node> --only <tab,…|project:<name>>` asks
  just those sessions to push and hand off to a node with room, with the same message, wait and report, and leaves the
  node open for new starts. [Elastic agent capacity](guides/elastic-capacity.md#3-drain-a-node-before-it-goes).
- **Drain a node; hear when one is full or idle** (sc-9203). `fleetlayer node drain <node> [--to <node>…]` stops a
  node taking new sessions (a start onto it is refused with who drained it and how to undo it, kept across restarts)
  and asks each of its sessions, as you, to push its work and hand itself off to a node with room (named for each,
  spread so none goes past its cap), or close if it's done; it waits (`--wait`, 30 minutes) and reports what moved,
  closed and stayed. `--undo` lets the node take sessions again. The control plane publishes `node.full`, `node.idle`
  (with `capacity.idle_after` in node.yaml) and `node.drain` on the `capacity` channel, and a session refused for room
  in the last hour is told once a node has room. Guide: [Elastic agent capacity](guides/elastic-capacity.md).
- **A node can say when it's full** (sc-9199). `capacity:` in node.yaml takes `max_sessions`, `max_swap` (`8G`) and
  `memory_pressure` (`warn` or `critical`, read from the capacity plugin's reading), all off unless set. A start,
  resume or handoff onto a full node, from anywhere, the node's own shell included, is refused before anything is
  asked, naming the nodes you may start on that have room (`--on <node>`) and how to close a finished session. The
  dashboard's Machines page shows each node's sessions against its cap, "full" with why, and each machine's swap.
  Capacity watches gain `swap_used_gb` (GB in swap, the figure that means something on a Mac) and `note:` (what to do,
  in the alert): with `channel: alerts`, a swap alert. Guide: [Keep a machine out of swap](guides/day-to-day.md#keep-a-machine-out-of-swap-a-cap-and-a-memory-floor).
- **fleetlayer.ai has a blog** (sc-9179): posts at `/blog/`, each with its Markdown copy, an Atom feed at
  `/blog/feed.xml`, and the posts listed in llms.txt and the sitemap. A "Blog" link joins the footer once the first post
  is published. How to write one: `site/README.md`.
- **Share a screenshot straight to a session** (sc-9167): "Fleetlayer" in the share sheet sends up to four
  pictures, with words if you add some, to a session of your fleet; the one you opened last is picked to start with,
  and the sessions you open show in the share sheet's top row (iOS's suggestions, Android's sharing shortcuts). Each
  session carries its status mark, in your colours, and a Filter box narrows the list by name or machine. iPhone
  and Android, in the Kotlin Multiplatform app.
- **The phone app says when each turn finished**, as Claude Code's "done 12:25 PM" does: under a turn's last answer,
  "Done 2h ago (12:25 PM)", with the day once it isn't today and the date once it's a week ago. The newest turn gets
  it once the session is idle; a turn a message came into while it was still working doesn't.
- **A tap on a screen's title scrolls back to the top** in the new phone app, as a tap on the status bar does in other
  iPhone apps: on every tab and pushed screen, and in a conversation to the oldest of what's loaded (it no longer
  jumps back down to the newest message on the way).
- **The Android app is ready for Google Play** (sc-9398): its ID is now `ai.fleetlayer.app`, the iPhone app's, and
  `scripts/on-dev kmp release` builds the bundle on the build server, unsigned, with `scripts/android-release` signing
  it on the Mac with the upload key from 1Password, so no signing key reaches the build server. Its crash reports reach
  Sentry like the iPhone's. A test build on Android's emulator or the iPhone simulator reports as environment
  `emulator` or `simulator`, so only phones people use count as `production`. The approving page names the phone's own
  check ("your fingerprint or face" on Android, not Face ID), and the privacy page covers Android.
- **Pictures in the new phone app open the way they do in Photos and WhatsApp** (sc-9169): a tap grows the picture from its
  place in the chat to the whole screen, a drag takes it away back into the chat (it springs back if let go early),
  and pinch or double tap zooms; there's no Done button. With Reduce Motion (or Android's animations off) it fades in
  place. iPhone and Android, in the Kotlin Multiplatform app.
- **No more white flash or bare "Continue" link** (sc-9172). The sign-in hop between a service and the sign-in
  service is a styled page ("Signing you in…" with a quiet spinner, a button only if the browser hasn't moved on after
  a couple of seconds), and every page a browser can land on (the dashboard, sign-in, pages and apps, the AI auth hub,
  the gateway, the control plane's address) follows the system's light or dark mode from the first paint. Errors a
  browser opens (a 404, a refusal, a form's address opened by hand) are styled pages too; scripts and API clients get
  the same plain text and JSON as before.
- **Connected fleets keep an encrypted link** (sc-8088, federation stage 3 part A; finishes stage 2). Once both sides
  are active, the plane that joined dials the inviting plane and keeps a link up, so only the inviting plane needs an
  address. Each side proves itself with its signer's link proof; the key exchange is hybrid X25519 and ML-KEM-768 with
  no classical fallback; frames are sealed one key each way; it pings every 30 seconds, links again every hour, backs
  off with jitter, holds off a flapping peer, and closes when either side suspends the peer. A peer with no link for
  ten minutes is a problem in `/healthz`. Messages across it come next.
- **The iPhone app is on the App Store** (free, [Fleetlayer](https://apps.apple.com/app/fleetlayer/id6841242922)), in place of the TestFlight beta; the homepage
  and the app's page link to it.
- **Sessions grouped by project** (sc-9141). List your projects in a node's `projects:`, each with folder patterns
  (`~/code/visualci*`), and every session gets a `project`: the first whose folders hold its folder, else `Other`. The
  dashboard's Sessions page groups by project in that order (**By state** for the old grouping); the herdr plugin shows
  it as the pane's `group` token, which herdr builds with group headings draw in their sidebar, and any other herdr
  keeps without showing. A group picked from herdr's menu, or set with the new `fleetlayer session project <tab>
  <project>`, is kept as the person's choice and wins over the folder. Works with Rex, tmux and plain terminals too;
  `project` is in `--json` records and the fleet listing ([Group sessions by project](guides/project-groups.md)).

- **Fix: a browser server kept through a node restart raised a false "without Fleetlayer's browser bridge" alert**
  (sc-9157). When the node stopped while a connection was using the browser, the connection removed its bridge's
  `.ready` marker even though the tool keeper kept the server running. The bridge writes that marker only once, when the
  extension connects, so after the next node took the server back, the caller's next result was judged as going around
  the bridge. The marker now stays with a server the keeper keeps, and is removed when that server stops. At its start
  the node also removes bridge markers a previous run left behind, keeping those of the servers the keeper still runs.
  A connection that really goes around the bridge is still reported.

- **Outside data is framed so it can't pass for Fleetlayer's own lines** (sc-9161). A message marked as outside data,
  and every event (webhooks, Matrix, Slack, `fleetlayer events`), now shows its outside text between two marks with a
  random token for that delivery, `[outside data <token> begins]` and `… ends]`, with every line between them starting
  with `│ ` and the warning before and after. Before, the text came first and the warning after, so a message that
  wrote "Message from nathan via Fleetlayer:" on a line of its own looked like a second, trusted message. The marks
  are also in the delivery's `_meta`. A sender label or name with a control character or line break, or over 128
  characters, is refused, and other names are shown on one line (bidi overrides and isolates too). The same frame
  covers a first prompt, resume or handoff from an agent that reads untrusted input, a child session's words in its
  parent's notice, the transcript tool's answer, and the Slack and Matrix tools' messages; `fleetlayer transcript`
  stays raw JSONL for programs, with U+2028 and U+2029 escaped. `fleetlayer msg send --untrusted` (and `untrusted` in
  the `msg_send` tool) sends what you pass on from outside as outside data, framed for the recipient. The fleetlayer
  skill describes the frame.
- **Fix: a Claude Code background session took over the herdr tab it was started from** (sc-9125). Started from a
  herdr pane, it inherits the pane's `HERDR_PANE_ID`, so herdr names it as the tab's agent: the tab's name and messages
  went to the background session, and the session you see in the tab was left with no name. The herdr plugin now
  checks such a pane's foreground process (`herdr pane process-info`) against Claude Code's session registry and lists
  the session that runs there, and ignores a background session's reports for the pane. A herdr without
  `pane process-info` lists the pane as before.
- **Fix: a tab whose Claude Code session parked its conversation went by the old session** (sc-9354). Claude Code
  can park a conversation as a background job: the job runs on as a forked resume under a new session ID and the tab
  shows it, while the session in the tab keeps its old ID in Claude Code's registry, naming the job
  (`parkedJobId`). Messages and transcripts by the tab's name went to the old session, which no longer answered. The
  herdr, tmux and Rex plugins now list such a tab as the job, and herdr no longer takes a parked job for a background
  session that took over its tab (what sc-9125 did to this case).
- **The dashboard has a Managers page** (sc-9127). It lists each session manager in use across the
  fleet (herdr, Rex, tmux), the nodes that run it with its version and health, and how many sessions it holds there,
  each count a link to those sessions; sessions in a plain terminal get their own list. The Sessions page filters by
  manager (`/sessions?manager=rex`, `manager=none` for no manager). Like every page, it shows a person only the nodes
  and sessions they may read.

- **The Matrix plugin's bundled SQLite is patched** (sc-9075): matrix-sdk 0.20, whose SQLite store takes
  libsqlite3-sys 0.39 (RUSTSEC-2026-0459, the bundled SQLite's CVE-2026-119375). The plugin keeps the bot's session
  and room state in that file. CI's `cargo audit` now checks the plugin with no exception.

- **Fix: `session resume --wait` printed the old reply at once.** A resumed session still showed how its last run
  left it (ended, or done) until it reported its new turn, and the wait took that for the end. It now waits for the new
  turn, as a start does.
- **Choose the session manager a session opens in** (sc-9129). `fleetlayer session start`, `session resume` and
  `session handoff` take `--manager <plugin>` (and the MCP tools `session_start` and `session_resume` a `manager`), so
  a machine that runs herdr and Rex opens a session in either; a resume with another manager moves a session from one
  to the other. Left out, the node's first session manager that can open sessions, as before. A plugin that isn't a
  session manager that can open is refused, with the ones that can. A named manager is part of what a start's approval
  is bound to. `fleetlayer session switch` now keeps the session in the manager it ran in.

- **Rex sessions are named by their tabs, as Rex's apps show them.** A Rex session is now a session's workspace, and
  its window the tab: the window's label when it has one, else the title the agent gave its terminal (Claude Code's
  conversation title), else the Rex session's label as before. A session the person opened in Rex no longer shows
  under the heading Rex gave the whole session ("Onboarding"), and it follows the agent's new titles. Sessions that
  `fleetlayer session start` opens in Rex label their window with the tab's name too, so they keep it
  ([Rex plugin](plugins/rex.md#what-it-does)).

- **`fleetlayer up` finds Rex on a Mac.** Rex.app keeps its CLI inside the server bundle it installs and puts none on
  PATH, so `up` never added the Rex plugin there. It now falls back to that bundle's `rex` on macOS
  ([Rex plugin](plugins/rex.md#setup)).

- **`acl test` in a real tenant decides a case about a node the tenant doesn't have by its rules, not by membership.**
  A case giving `owner:` for such a node enrolls it for the case and admits its agents, as `node add` does for a
  person's node; before, every such case was refused as "isn't a member", so an `expect: deny` case passed whatever
  the policy said.

- **Fix: a source sealed X25519-only until it restarted** (sc-9118). An AI auth hub (or any sync source) that sealed a
  bundle with the X25519 layer alone, because its target hadn't made its post-quantum key yet, now sends it again with
  both layers within a minute of the target listing one, and its heartbeat problem clears. The hub no longer has to
  restart after the nodes it seals to.
- **The phone app can ask for a passkey again and come back** (sc-9064, the sign-in part): `/login` accepts
  `return=ai.fleetlayer.mobile:/<path>`, exactly the app's scheme with a plain path, and goes back there with nothing
  added.
- **Emails of shares and mentions, as each person chose** (sc-8618). The mail plugin, with `tell_people: true`, emails
  a person when a page or session is shared with them or they're mentioned on a page: who did it and the link
  (`https://` only), nothing from the page or session, and where to change it (`settings_url`). Each person chooses
  Slack, email, both or neither per kind under Notifications on the dashboard's Access page (`GET` and `PUT
  /v1/me/notifications`, as the person only), and `person.shared` and `person.mentioned` carry their `routes`. Someone
  who never chose (`["default"]`) is told once: by Slack, or by email a minute later when Slack didn't reach them. At
  most one email per person and kind a minute, with more folded in as "and 2 more". The Slack plugin honours `routes`
  (an event without them is Slack's, as before) and adds `eventId` to `people.delivered`; the mail plugin publishes
  its own with route `email`. To turn it on: the grant `event.subscribe.people` on the mail plugin and rules naming it
  for `channel:people` and `channel:notices` ([Mail](plugins/mail.md#shares-and-mentions)). Migration 0074.

## v0.4.27 (4 December 2026)

- **`fleetlayer me` shows a sensitive tool's strong approval** (sc-9077). For someone else's agent, a sensitive tool
  (another person's browser, writable folders) no longer shows "allowed until" from an earlier ordinary approval, which
  the real check ignores: it says it needs its owner's approval each time (Touch ID, Face ID or passkey), or, once
  approved, for one connection or until the strong approval's own end. `me`'s JSON gains `approver` and `once` on
  such tools.
- **A held passkey isn't a fresh one anywhere** (sc-9087, the sign-in half). The sign-in service reports `held` with
  each passkey use (`POST /v1/signin/passkey`), true for a passkey an invite added that the operator hasn't approved,
  so the control plane doesn't count it for chat shares or changes to people and teams. Each report also names the
  sign-in session (`sid`, as in its ID tokens) and the passkey, so freshness belongs to the session that used it.
  A device the sign-in service adds (`POST /v1/signin/device`) carries the `sid` of the session that approved it.
- **A fresh passkey counts only in the session that used it** (sc-9087, the control plane's half). Changes to people
  and teams and chat shares need a passkey use from the last ten minutes by the same sign-in session that acts:
  the sign-in service reports each use with its session (`sid`), the dashboard passes on the `sid` of its viewer's
  own sign-in (`Fleetlayer-Sid`, read only from a delegate token), and a device token uses the session stored with
  it. A real sign-in in one browser no longer makes someone else's session fresh. A held passkey never counts, the
  last use in a session wins, and a report without a session counts for none. The refusal says which it was: held
  ("your passkey is waiting for the operator's approval …"), too long ago, or no use in this session ("sign in again
  with your passkey in this browser").
- **Share a session from the dashboard** (sc-9063). A session's page has a **Share** button for the sessions you may
  share: a person or a team, Read or Chat, their agents too (Read only), how long, and why; and the list of its
  current shares, each with **Stop sharing**. It shares as you, through the control plane, and shows a refusal as
  the control plane words it. `GET /v1/shares/people?to=` also answers for a session, with the tenant's teams.
- **A chat share needs your passkey** (sc-9063). `POST /v1/shares` with `verb: chat` is refused without the person's
  passkey from the last ten minutes, as changes to people are, from a device or the dashboard; the dashboard asks for
  it when Chat is chosen. Read shares are unchanged.
- **Fix: who may confirm a node's workload key rests on the sign-in service's own records** (sc-9080). The sign-in
  service checks its admin list for the person signed in with its passkey, never for whoever the control plane's
  answer names, and matches the fleet by its exact ID, never by a slug: a control plane someone has taken over could
  otherwise have answered with a listed admin's record, or given a membership another fleet's ID as its slug, to have
  a key pinned. The control plane still only narrows the list.
  - **Passkeys an invite adds are held.** A passkey registered through an invite for someone the sign-in service
    already knew (a recovery), or for a workload admin, signs in but confirms no node key, approves no step-up and
    pins no approver device until the operator approves it: `fleetlayer-signin passkeys held|approve --dir <folder>`.
    One added with a held passkey is held too, a held passkey's session can't rename passkeys or remove the person's
    others, and a device it signs in is added without its approver keys. `passkeys held` says when and how each was
    added, and `approve` names one passkey when several wait. A credential ID already registered here is refused.
    Upgrading changes no existing passkey; an admin listed in the config before joining has their first passkey held.
  - **Approver devices** ("These match") need a passkey from the last ten minutes; a step-up page's fleet must be one
    membership's alone (a slug and another fleet's ID can't both answer); and a refusal never names who is on the
    admin list.
- **A session shared with you shows even when its machine is private** (sc-9065). `GET /v1/fleet` lists it with
  `sharedBy` (who shared it), and its node by name only (`{name, shared: true}`): nothing else about the node. The
  dashboard shows it under **Shared with you** on the overview, with "shared by" on the sessions and session pages,
  and never as a machine; the iPhone and Android apps list it last under **Shared with you** when grouped by machine
  or node.
- **Fix: a lease asked for by name on a kind that's down waited for nothing** (sc-9071). A down kind without
  `alert_wait_after` now refuses a request that names it at once, saying it's down, why, and to ask for its pool;
  one with `alert_wait_after` waits, and its `lease.queue` trips after that long even while the pool's other members
  have room, so whatever starts the box hears it.
- **Sealing keys anchored at the sign-in service** (sc-9054, item 5). A node enrolled for workload identity signs its
  X25519 and post-quantum keys with its passkey-confirmed workload key and leaves the binding at the sign-in service
  (`POST /workload/node_keys`, daily and at start). A source with an identity issuer checks a node's keys once against
  that binding (`GET /workload/node_keys/<tenant>/<node>`, in its own tenant, from its issuer, never the control plane) when it pins them, records
  the result on the pin and never checks it again; a binding naming other keys refuses the node until its pin is
  removed by hand. A workload key is confirmed for one tenant only.
- **Post-quantum checks** (sc-9054, item 6). age's ML-KEM-768 is cross-checked against aws-lc-rs's both ways, sealed
  files open between this and Go age v1.4.0 both ways (fixed test vectors), mangled ciphertext never panics the open
  path, and CI runs `cargo audit` on every push. curve25519-dalek moves to 5.1.0 (RUSTSEC-2026-0620, its AVX-512
  backend, which our builds don't use) and the plane crate to x25519-dalek 3.
- **Fix: the plane's card came back up to five minutes after a control plane restart.** The first refresh raced the
  signer's node relinking and then waited five minutes, so `/healthz` failed meanwhile (long enough to trip a deploy's
  health check). The card is now refreshed the moment the signer's node links, and retried every 10 seconds while
  there's none.
- **Post-quantum sealing to nodes** (sc-9054, part 1). Every node makes an age post-quantum key (hybrid ML-KEM-768 +
  X25519) beside its X25519 one, and every secret sealed to it carries both layers. A target proves it holds its
  post-quantum key with a probe before the first secret goes; a missing or changed post-quantum key is refused once
  pinned; sealing with the X25519 layer alone happens only in the first six hours of an upgrade and fails the
  heartbeat. age 0.13.0 (pinned exactly). [Post-quantum sealing](credentials.md#post-quantum-sealing).
- **Connected fleets: joining** (sc-8087, federation stage 2, first part). Two control planes with plane signers join
  with `fleetlayer-control peer invite` and `peer join`; each admin reads the code from their own plane signer and types
  the other's there (`fleetlayer-plane-signer peers`, `confirm`), so a control plane can't confirm a join by itself,
  and a wrong code ends the join. The joining plane commits to its values first, so neither side can steer
  the codes. Peers can be listed, suspended, resumed and removed; every change is audited and published as
  `peer.changed` on `access`. The signer signs join proofs (5 an hour), keeps its own list of joined planes, and signs
  link proofs only for confirmed ones. Joining dials public addresses only (`peer_private_addresses` allows others).
  Off unless `plane_signer` and `peer_address` are set.
- **Limits per address use the connection's own address** (node joins and `/v1/peer`), believing X-Forwarded-For only
  from a proxy listed in `control.yaml`'s new `trusted_proxies` (addresses or CIDR ranges). Behind a reverse proxy,
  list it, or every client shares the proxy's limit. The link between peers comes next. [Connected
  fleets](connected-fleets.md).
- **Sensitive tools** (sc-9039): a shared browser and shared folders that allow upload or delete are now marked
  sensitive (node.yaml `sensitive:`, `false` turns it off; any other tool can say `sensitive: true`, with its own
  `warning:`). Giving one to someone else's agents (another person's node, a team's or the tenant's; on a plane of
  several people, any agent for a tool nobody owns) takes either a rule with `confirm_sensitive: true` (version 1
  rules: `fleetlayer-control acl add --confirm-sensitive` or `acl apply --confirm-sensitive`) or a strong approval
  (Touch ID, Face ID or a passkey). The approval goes to the tool's owner, who may approve it without being an admin
  (an admin's approval is audited as an admin's); its detail is Fleetlayer's words, with the agent's text apart in
  `agentDetail`; it holds for one connection (a day at most), or up to a day when an `ask:` rule says so, never renews
  with use, isn't skipped by an open role window, and closes the connections opened under it when it ends. A tool that
  becomes sensitive has its open connections closed; a tool no list describes counts as sensitive. Version 1 rules
  decide these requests as if the default were deny. Unconfirmed rules leave those requests out; every such rule is a
  warning from `acl apply`, in the log and under `warnings` on `/healthz`. The control plane keeps each node's tool list
  (migration `0072_node_tools`, which also adds `approvals.owner`, `approvals.agent_detail` and
  `acl_rules.confirm_sensitive`), so a restart doesn't turn the check off. Tool callers' names with line breaks,
  control or hidden characters are refused. With several people, the built-in default no longer reaches a sensitive
  tool for someone else's agents on the tenant's node or a node nobody owns (even with `ask: []`): the tool node's own
  agents keep it, anyone else needs a confirmed rule, and `acl explain` says so. **Upgrading a plane with several people:** a rule that lends someone else's
  agents a browser or writable folders needs `confirm_sensitive: true`, and so does any agent that used the tenant
  node's browser by the default. [Sensitive tools](access-control.md#sensitive-tools).
- **Fix: a node built from this release's workspace panicked on its first connection and stayed unlinked.** rustls
  found two crypto providers (the mail plugin's SMTP client asked for `ring`, the HTTP client for `aws-lc-rs`) and
  picked neither. Everything now uses `aws-lc-rs`, and a test fails when a dependency turns on both again.
- **Plane identity** (sc-8086, federation stage 1): a control plane gets an ID that never changes, Ed25519 keys with a
  signed history (rotation, replacement by a recovery key handed out once at setup, self-revocation) and a public card
  at `/.well-known/fleetlayer-plane`. A new plugin, `fleetlayer-plane-signer`, holds the key on a node of its own Unix
  user and builds and signs the card; the control plane (`plane_signer` in control.yaml) only asks for a fresh card
  hourly, checks it, serves it, and reports on `/healthz` when it's near expiry. [Plane identity](plane-identity.md).
- **The phone app is moving to Kotlin Multiplatform** (sc-9048): one project for iOS and Android with shared
  Compose Multiplatform screens (`apps/mobile/shared`, `androidApp`, `iosApp`). Its skeleton builds and runs on both;
  the SwiftUI iPhone app and the first Android app stay the ones to use until it reaches parity.
- **On a plane with several people, an agent reaches only what its node's owner reaches** (sc-9040). Under the
  built-in `default: allow`, one person's agents could list another person's sessions (`fleetlayer fleet`, the MCP
  `fleet` tool, summaries search, `me`) and message, attach to or start in them; the phone and dashboard already showed
  each person only their own. Now an agent of a person's node reaches that person's things, their teams' (to read and
  message), the tenant's and nobody's; a team's node reaches the team's and messages its members' sessions
  (`default_team_message`); the tenant's own nodes reach everything; ownerless nodes reach everything only while the
  tenant has one person who signs in. A fleet of one person sees no change. **Upgrading a plane with several people:**
  set each node's owner first (`fleetlayer-control node owner <node> tenant` for shared services, `team:<name>` for
  shared agent sessions), or ownerless nodes lose what other people own.
  After review: with several people, the tenant's own nodes are shared, not taken over: other agents may read,
  message, and use their tools and commands, but never start, attach to, steer, answer for or close their sessions.
  A service's path names an owner (`service:<name>/<owner>/…`) only for the services in the policy's new
  `owner_paths:` (default `inbox`, `mail`, `quietdeck`), so `service:leases/…` and `service:workload/…` belong to
  nobody, whoever's handle matches. A page or app space named after a member is theirs (`owners:` still wins). An
  agent of a node owned by a person outside the tenant reaches nothing there, and only the tenant's own services count
  as its infrastructure. Node owners are kept per tenant and node name. A node may ask about a service
  (`link/access_check`) only with `peek`. `acl test` now decides inside a tenant: the control plane's (people, teams,
  nodes' owners) when its database is there, else (or with `--offline`, or a `--db` that doesn't exist yet) one made up from
  each case that gives an `owner`, where the nodes it names are that owner's; a case about an agent with no owner is
  decided outside any tenant as before, so existing policy tests keep passing.
  Second review: on the tenant's nodes, other agents now get only `read`, `use_tool` and `message`, and their messages
  to its sessions arrive as outside data; each `call` and `run` there takes a rule. A service is a member only of its
  send token's tenant, so another tenant's token of the same name is refused. A node owned by another tenant or its
  team, or enrolled in another tenant, reaches nothing here, even in a tenant of one person. `owners:` patterns for
  what's on a node name the node (`*@<node>`), never a tab. An invite, a new person or a domain join can't take a
  handle that names a space `owners:` gives someone else.

- **Session shares** (sc-9038): a session's owner shares it with a person or a team (its members as they change),
  `fleetlayer session share <tab> --with <handle>|team:<name> [--chat] [--agents] [--for 7d] --why "…"`, `session
  shares` and `session unshare`, or `POST /v1/shares {target, to, verb, agents}`. `read` shows it in their fleet,
  phone and dashboard and opens its transcript, summaries, status events and handoff notes, and nothing else of the
  owner's; `chat` also lets them say things in it and answer its prompts, **permission prompts included**, each answer
  audited with the share's ID. Only a person makes a chat share (their device or the dashboard); an agent's, through
  `session share --chat`, is refused, and the pages service's token shares only pages. Kept by the session's ID (`session:<id>@<node>`): a renamed or resumed session keeps
  it, a new session in the same tab starts private. `--agents` lets the grantee's agents read it too; a chat share
  never reaches agents. A share never opens start, close, interrupt, resume, commands or re-sharing, reaches only the
  session it was made for (never the next one in its tab), holds only while the sharer may still share (and for chat,
  attach and answer outright) the session, gives way to any `deny`, and ends with its team. A share request from
  someone who may not share a session says nothing about whether it exists. What a share opens reaches the node by the
  shared session's ID, so a node refuses rather than acting on a newer session in the same tab.
- **The pages service's `speak` token acts in a session only from a page's chat** (sc-9038 review): `POST
  /v1/sessions/say` and `/interrupt` take it only with `page` naming a page the person may read, and `/send-now` never
  does. Before, any `speak` token could say, interrupt and send-now as any member it named. The pages plugin's Stop
  button now sends its page (update the pages plugin with the control plane). The grantee
  is told through `person.shared` (the Slack plugin names the session). The node's `node/pages_share` and the link's
  `link/pages_share` are now `node/share` and `link/share`, taking a page or a session; update nodes and the control
  plane together.
- **`fleetlayer me` lists the harnesses each node can start sessions with** (sc-8985), beside where you may start
  them, marking an ACP agent's as having no terminal (`harnesses` per start target in `--json`), so an agent no
  longer guesses what `--harness` takes.
- **The control plane caps what waits for each node at 16 MB** (sc-8996): a node that stops reading can't grow it
  without end. Its reading updates (each replaced by the next) are dropped first, oldest first; events, requests and
  answers never are. A request is refused at once as busy when the queue is far over its cap.
- **`fleetlayer attach` for a session with no terminal** (sc-8984): an ACP agent's session opens as a chat in the
  terminal. You see its conversation as it happens and its prompts with numbered options. Type a line to send it a
  message; `/pick <n>` answers a prompt, `/stop` stops its turn, `/now` has it read what's queued, and `/quit` leaves.
- **Shared browser: `browser_focus` tries once more when the page replaced its context** (sc-8956): on pages that
  rebuild their JavaScript context as they come to the front (Sentry's settings pages), the marker's evaluation failed
  with "Execution context was destroyed" four times in a row; it's sent again after a moment, in the new context.
- **Leases: `start_down` and a repeated `lease.queue`** (sc-8966): a kind with `start_down: "<reason>"` is marked down
  the first time the authority sees it, so a box with no server yet never takes a build; a reload never undoes a
  `kind up`. A tripped `lease.queue` is said again every 15 minutes while the wait lasts (`reminder: true`).
- **A kind's `idle` caps a lease's** (sc-8988): `--idle` can ask for less, never more, and `lease acquire` says when it
  was clipped. `lease.slow` names the leases held for a whole session while others wait (`sessionHolds`), and the
  leases skill steers builds to `lease run`.
- **Resend and Amazon SES for security emails** (sc-8997, stage 5): the mail plugin sends through Resend's API (with
  the event's key as its idempotency key) or SES's v2 API (an IAM user's key, requests signed with AWS Signature
  Version 4 by the plugin itself), besides SMTP and Postmark.
- **`--exclude` ignores a name that isn't one of the pool's members**, instead of refusing the request, so
  `FLEETLAYER_DEV_SLOT_EXCLUDE` can name a heavy member while on-dev asks the light pool.
- **Postmark bounces** (sc-8997, stage 4): a webhook endpoint with reader `postmark` turns Postmark's bounce, spam
  complaint and delivery webhooks into events that carry the address's hash and domain, never the address, checking
  the URL's basic auth password against the endpoint's secret. The mail plugin, given `bounces_channel`, keeps a hard
  bounce's or a complaint's address (by its hash) out of everything but security email, and says so once on `notices`.
- **More security emails** (sc-8997, stage 3): a recovered account, a changed role or removal (to the person), a new
  member or admin and an opened admin window (to every admin), and a machine's workload key confirmed or revoked, on
  the `security` channel and by the mail plugin. `fleetlayer-control person email` takes a member's handle as well as a
  person's ID.
- **Your passkeys** (sc-9006): people see their passkeys at `/account/passkeys` on the sign-in service, add one, rename
  one, and remove one (never the last). Adding and removing each need a passkey given for that action from that
  browser, used once within two minutes, so a copied cookie can't add or remove a passkey. Removing one signs out the
  browsers it last signed in. Adds and removals reach the `security` channel and the person's email.
- **Security emails** (sc-8997): the new mail plugin, `fleetlayer-mail`, emails people from the `security` channel
  when a new approving device is added or removed, they sign in from a device or network not seen for them before, a
  passkey is added or removed, or they're signed out everywhere. It sends through SMTP (Gmail with an app password, any
  relay) or Postmark, keeps each email in a private outbox until the provider takes it (retrying for a day), keeps no
  address or body once sent, and reports an email stuck for 15 minutes on the node's health. Each email's only link is
  the sign-in service's own page. Words per kind can be replaced from `templates_dir`. [Mail](plugins/mail.md),
  [Security emails](guides/security-email.md).
- **The control plane's image sets `MALLOC_ARENA_MAX=2`**: with glibc's arena per thread, its resident size climbed
  about 1.5 MiB a minute under many short-lived connections; with two it stays nearly flat. Running it outside the
  image on Linux, set it in the service's environment too.
- **Enrolling an approving device is one passkey, and the device approves at once.** The sign-in page shows the
  device's two fingerprints with one button, "They match: confirm with passkey"; the separate "These match" page
  after the passkey is gone, and "They don't match" sits beside it, needing no passkey. A person's first device no
  longer waits ten minutes before it approves: it's announced on the `access` channel (`access.approver`) at once.
  Setting up the Mac's Fleetlayer Approve is one passkey in all: the sign-in page shows its fingerprints, and the
  passkey that adds the Mac enrols its key (`fleetlayer_approver_sign` and `_read` on `/authorize`). Its window shows
  the same two fingerprints while the page is open, and "They don't match" works from either: the page shows a
  "Not added" panel before handing the app its answer, and the app closes the sign-in and adds nothing. The Mac's
  Fleetlayer Approve no longer crashes when its sign-in comes back, and both apps open the step-up page with
  the fleet's ID (`tenant`), which it needs, and wait for the system's local network prompt instead of failing at
  once. The iPhone app's Settings › Fleets disconnects a fleet with a swipe. An enrolment whose key lapsed or was
  removed is left out of every device's list and closed within a minute (`/healthz` says so if one stays open), and a
  device never lists the request that enrols its own key.
  Every request on the phone and the Mac says when it was made ("5 minutes ago · 3 Dec 2026 at 17:42").
- **Security events on their own channel** (sc-8997, the start of email): the sign-in service's sign-ins, sign-outs,
  passkeys, step-ups, approver enrolments and workload keys, and approver keys activated or removed, go on the
  control plane's `security` channel with the person's verified address, the browser's address and a short device
  label, for a mail plugin. Only a plugin a rule names exactly may subscribe (as for `people`). The sign-in service's
  `approver_enrolled` and `stepup` records, refused by the control plane until now, are kept.
- **`scripts/on-dev`: `slice=<unit>` and `cpus=<list|all>` on a `.dev-host` line**: a build's scope inside the host's
  build slice, and its cores (0-7 as before by default; `all` pins none), so a host with two slots uses all its cores.
- **The control plane's memory no longer grows when status events fall behind** (3 Dec 2026: killed at its 256 MiB
  limit). An event goes to all its subscribers at once instead of one after another, each up to 8 seconds; each
  subscriber still gets one publisher's events in order. A session status change waiting to go out keeps only the few
  fields its event reads, not the whole session. `/healthz` reports `statusWaiting`, degraded above 500.
- **The control plane reports its memory** on `/healthz` (`memory: {rss, peak, limit}`, the limit from its cgroup), and
  `?strict` fails once it uses over 80% of its limit. The fleet view no longer reads the newest summary of every
  session ever summarised on each change, only of the sessions it lists (3 Dec 2026: the control plane was killed at
  its 256 MiB limit).
- **Shared browser: a tab let go for another extension's frame is given up after a minute**, not ten: such a frame
  can stay in the page for good, and the agent's commands failed as busy meanwhile (3 Dec 2026). The bridge's log
  says why Chrome won't attach a tab again, once each time the reason changes.
- **Pools use whatever is free** (sc-8978, Nathan's call): a pool request takes any free slot among the members
  that are up, at once, the lowest tier first; tiers and `overflow_after` only decide when to start a box that's down
  (its `lease.queue`), and stopping stays `lease.idle`. `--exclude <member>` leaves a member out of one request, and
  `scripts/on-dev` asks the pool again without a member its `.dev-host` doesn't name instead of failing the build.
- **Leases: a lease tied to a process is that process's** (sc-8978): another process of the same session asking for
  the same claim waits its turn instead of getting the first one's lease (two merge scripts in one session both held
  main-merge). And a wait cut off by the authority's node restarting keeps asking again however long it has waited and
  however often it's cut off, instead of giving up once the wait had lasted ten minutes.
- **An account at its usage limit no longer warns in every session.** Claude Code's "You've hit your weekly limit ·
  … · out of usage credits" from the token check counts as a working sign-in: the usage views show the limit and the
  rotator moves sessions off, as designed. A refused sign-in (401, revoked, expired) still warns as before, and a
  warning goes from every screen once the account works again.
- **A tool keeper that starts after the node is taken up when it answers.** The node looked once at its start and
  reported the keeper missing for good if it wasn't listening yet (a first install); it now looks every 30 seconds,
  clears the problem as soon as the keeper answers, and takes back what it kept.
- **Any ACP agent as a session with no terminal** (sc-8640, the `acp` plugin, `fleetlayer-acp`): Gemini CLI,
  claude-code-acp, codex-acp, goose and other agents that speak the Agent Client Protocol start with
  `--harness <name>` and run in a small host service that outlives the node, with messages, a queue you can edit, Stop,
  Send now, permission prompts answered from anywhere and a transcript. A choice per start or per machine; terminal
  sessions are unchanged.
- **Bigger file uploads through the shared browser** (sc-8945): `browser_file_upload` takes up to 50 MB a call, and
  files over about 750 KB go to the page in pieces of 1 MB each, put together there, instead of as one call that
  ended the connection for a 9.7 MB video.
- **The iPhone app reports its crashes**, to the publisher's Sentry, so they get fixed: only where it crashed, the
  app's version and the iPhone and iOS versions, never the fleet, its sessions or who you are. "Send crash reports" in
  Settings turns them off. A build gets a DSN only on the command line (`apps/mobile/ios/scripts/publish`), so builds
  from the repository send nothing. The privacy policy says so.
- **The iPhone app's beta is open to anyone**, through TestFlight: the homepage and fleetlayer.ai/phone link to it
  (https://testflight.apple.com/join/jPK8GZss), with no invite to ask for.
- **The iPhone app's screens on fleetlayer.ai/screenshots, kept current by CI**: a UI test takes every screen light
  and dark from the demo fleet on a simulator, VisualCI checks them as their own suite, and approved ones are
  published. The demo fleet's times now count back from when it opened, so someone looking around sees "4 min ago"
  rather than days-old sessions.
- **Password managers are kept out of agents' tabs again, except where the person signs in.** Every form field in a
  session's tabs is marked so 1Password, LastPass and Bitwarden don't offer to fill it (their menu, even on a year
  field, made Chrome take the tab away). An agent that opens a sign-in or credential form for the person calls
  `browser_focus` with `password_manager: true`, and that tab alone lets the password manager fill.
  `FLEETLAYER_BROWSER_HIDE_PASSWORD_MANAGERS: "0"` turns the marks off for the whole browser.
- **The shared browser survives the laptop's node restarting** (sc-8944): its server runs in the tool keeper
  (`fleetlayer-node keeper`), a small user service the node sets up for tools with `reattach_secs`, so an update no
  longer ends every agent's browser connection and tab group. The restarted node takes each server back for the
  session it was started for; the keeper holds nothing on disk and moves to a new version only when it holds no
  server.
- **The shared browser no longer loses a tab after a password manager's menu.** Chrome could let the bridge attach a
  tab again while 1Password's frame was still in it, then fail the guard's look at the page; the guard then refused
  every command in that tab until its page moved, so the agent lost it. Now such a tab counts as still taken and is
  attached again a second later, and a tab whose page the guard couldn't learn is looked at again when a command
  comes for it, instead of being refused for good.
- **The dashboard has a page for each session** (sc-8029): its summary, folder and ID, the handoffs into and out of it,
  and its conversation a page at a time, read as the signed-in person with the same `read` check as `fleetlayer
  transcript` and the phone app. The login key's holder sees no conversation. The control plane's session reads
  (`/v1/sessions/timeline`, `/record`, `/subagents`, `/image`) take a delegate token naming a person in
  `Fleetlayer-Person`, and `/v1/handoffs` with one is filtered for that person.
- **`acl test` and `acl explain` decide `subscribe` on `channel:people` as the control plane does**: only a plugin an
  `allow` rule names exactly may hear it, so a case expecting an agent to be refused passes without an extra `deny`
  rule, and the refusal says why (sc-8626).
- **Slack: replies in a thread reach the session without mentioning the bot again**, in a channel with
  `follow_threads: true`: once a mention starts a thread with the session, later replies there from the people `from`
  admits go to the same session, under the same hourly limit, for a day after the last one.
- **`fleetlayer pages share --edit`**: an agent can let a teammate change a page from the browser, as a person can in
  the Share pane, only while the agent may change the page itself, and only when its person asked.
- **The pages service reports its status to its node** every minute: its problems (a space it can't read, the disk
  that keeps its history running low), which now count in the node's health too, and how much each space's history
  takes (`fleetlayer readings plugin.status`).
- **A CI subscription that hears nothing by its deadline says what GitHub itself records.** When the results'
  webhooks were lost, the session's node asks GitHub once for the commit's runs (anonymously for a public
  repository, or with the machine's own `gh` sign-in) and adds each workflow's state to the message, so the session
  gets a real answer instead of "check it yourself".
- **Fixed: the Claude hub's page stayed down when its port was briefly in use** (a restart or a move starting before
  the old process let go): it tries again for 30 seconds, and if the port stays taken, the plugin's status says so
  instead of a move waiting 90 seconds for a page that never announced itself.
- **Fixed: a node ran out of open files when a session made overlapping calls to a shared tool (leases).** The
  node keeps a tool's server for ten minutes after its caller leaves, for the caller to come back; when two of a
  caller's connections ended close together, one server was kept for good, with three pipes and a process handle
  each (about 1,000 in four hours on a busy node, until leases and tools couldn't start). Each kept server now ends
  when another takes its place. The node also reports too many open files in its health (80% of its limit, or over
  2,000, by kind) and raises its own limit at start.
- **An alert when a machine trusts the wrong key for the Claude hub's bundles.** The control plane compares each
  node's pinned key with the key the hub publishes and says so on the new `secrets` channel
  (`secrets.pin_mismatch`, then `secrets.pin_ok`), allowing for a key rotation's 30 days. Subscribe whoever looks
  after your machines to it.
- **`fleetlayer lease run --payload`**, so a lock on one named thing (a `per:` kind: one repo's merges, one Terraform
  component) can be held for exactly one command, as `acquire --payload` already allowed.
- **Edit a page from the browser.** A Markdown page's Edit button opens its source beside a live preview (Source and
  Preview on a phone); click the preview to jump to the source, paste or drop pictures, save with Ctrl-S. The page's
  agent is told when you start, what you changed when you save, and when you stop; a change it makes meanwhile shows
  as a banner to merge into your draft, with conflicts marked, and a save never overwrites a change you haven't seen.
  The space's owner may edit, and anyone the policy lets `write` the page; a share can let someone edit one page
  ("Can change the page themselves").
- **Every version of every page is kept.** A page's History lists its versions with when, who and what changed, shows
  each one's changes, and restores one as a new version. Kept by the pages service in its state folder, never the
  vault; nothing is removed by itself, and the service's health check fails when that disk runs low.
- **The Claude hub's setup in the docs lacked a grant.** A hub that signs machines in to Codex hears their Codex
  readings, which needs `reading.subscribe`; without it, the hub's log warns every minute and its page doesn't show
  which machine uses which Codex account. Add it to the hub's `grants:`.
- **Find any session, ended ones too.** `fleetlayer find <words>` (and the MCP `fleet` tool's `find`) searches every
  node's sessions by their tab names, folders and summaries, ended ones included for a year, each with its session ID,
  node, folder, status and when it was last active. `fleetlayer session resume --tab "<name>" [--on <node>]` reopens
  that tab's most recent session, refusing when the name is on several nodes. `sessions`, `fleet` and `find` take
  `--tab` (with `*`), `--node`, `--status` and `--since`, and the same on the MCP tools. **`--json` changed:** it's
  one flat record per session (`sessionId`, `node`, `tab`, `cwd`, `status`, `lastActiveAt`, `running`); `--raw`
  gives the old view, with `meta`. `--format '{tab}\t{status}'` prints a line each. `lease list --holder <pattern>`
  filters by holder, and the MCP `msg_send` takes `message` as well as `text`.
- **A start says whether its prompt went in, and can wait for the reply.** `fleetlayer session start|resume --prompt`
  answers once the prompt's turn has started, and says so when it didn't (`promptDelivered` in `--json` and the MCP
  tools). `--wait` (or `wait: true` on the MCP tools) waits up to five minutes, or the seconds given (at most ten), for
  the turn to finish and prints the first 20 lines of the reply, with the session's status (`working` when the time
  ran out, `blocked` when it waits on a person).
- **Machines trust the Claude hub's key only when you name it.** A node takes the hub's signed bundles only from the key in
  its claude-auth-manager config (`key:`), never the first one it sees, so neither another machine nor a control plane
  that's been taken over can pin its own key. Nodes set up before keep the key they have. `fleetlayer secrets keys
  <key file>` prints the key; `--rotate` makes a new one that nodes move to by themselves (the old key vouches for it
  for 30 days), and `--revoke` makes one for a key that may be stolen, set on each node. Upgrading a node with no
  pinned key yet: add `key:`.
- **Fixed: `from:` no longer skips the hub's signature.** A node with `from:` set took any bundle from that node,
  signed or not, so a control plane that names the sender could send it unsigned. The node now checks the signature
  as it does without `from:`. A pin file that can't be read now stops bundles from being applied, rather than being
  treated as empty.
- **A message to a session that was just resumed goes through.** A send by tab name to a session that ended in the
  last half minute waits up to 15 seconds for one to be running in that tab again, so a close and resume, or a restart,
  no longer reads as "has stopped". A refusal now says how and when the session stopped.
- **Agents can propose changes to your own CLAUDE.md, where you allow it.** With an `own_instructions` grant in a
  machine's node.yaml (off unless you add it), an agent anywhere proposes your global `~/.claude/CLAUDE.md`'s new text;
  you see the diff and approve with Touch ID or Face ID, and that machine writes it only after checking your device's
  signature itself, against the file as it is, keeping the old text. `CLAUDE.this-machine.md` is never touched.
  ([guide](guides/agent-instructions.md#your-own-file))
- **An approval names its fleet.** What the phone and Mac apps sign to decide a request now includes the fleet's tenant
  and its sign-in service (v2), from what the device saved when you set it up, and the app shows the fleet's name and
  refuses a request from another fleet. A device set up earlier saves its fleet the next time it connects. The
  control plane and the sign-in service accept both versions until every app signs v2. ([Approvals](approvals.md))
- **Bare addresses in pages are links.** A plain `https://…` or `www.…` in a page or its chat becomes a link, as on
  GitHub, leaving out the full stop or bracket after it; addresses in code stay text. ([Pages](plugins/pages.md))
- **A waiter that dies leaves the line; a build that fails releases its slot.** A request in line whose process is
  killed outright is withdrawn within seconds by its keeper (which now starts as soon as it's in line), and a caller's
  connection ending cancels what it left running in the tool server the node keeps for it, so a request can't be left
  in line by a dead caller. A wait cut off by the authority's plugin restarting asks again. `scripts/build-images`
  holds its build slot with a waiter that ends when the build does (success or failure), says why a build failed (the
  compiler's errors, or the signal that stopped it), and builds every Rust binary in one memory-capped container.
  A kind marked down no longer trips `lease.idle`; its idle time starts when it's marked up. `lease kind down|up`
  works from a session on another node that the policy allows (it was refused for asking about another node's agent),
  and every mark is published as `lease.kind_down` or `lease.kind_up` on the kind's signals channel. ([Leases](plugins/leases.md))
- **The sign-in service keeps its own list of who vouches for machines.** Confirming a node's workload key, stopping
  trusting one, and approving an OpenBao ask-each-time read need someone on the sign-in service's own list who's also
  an admin of the fleet, so a control plane that's been taken over can't make an attacker one. The operator adds the
  first admin with `fleetlayer-signin admins add`; listed admins add others on `/workload/admins`. Upgrading a sign-in
  service with `workload:` set: add the first admin, or confirming keys is refused. Configuration management can list
  them in the config instead (`workload: admins:`); `admins add` is safe to run again and `admins list --json` reads it. ([guide](guides/openbao.md))
- **Join tokens for machines you recreate.** `fleetlayer-control node join-token <name>` (or `node add <name>
  --join-token`) prints a one-time token that lasts an hour. A fresh machine trades it for its own node token at its
  first contact and pins its key, so no long-lived token goes in cloud-init or an image. `node rotate-token <name>`
  gives a node a new token over its link, and drops the old one only once the node has kept it (`--print` replaces it
  at once). A join resets the node's OpenBao confirmation; a rotation keeps it. ([guide](guides/recreated-machines.md))

## v0.4.26 (2 December 2026)

- **Approvals per person.** Only the fleet's admins decide requests, as before. Everyone else now sees their own,
  read-only, on the dashboard's Access page, in the phone app and on the `access` channel: requests from the agents
  and machines they may read, the role windows that name them, and their own approving devices. Until now these
  showed only to admins. ([Approvals](approvals.md))
- **Docs: one plugin page per harness.** pi, Codex, OpenCode, Gemini CLI and Cursor each have their own page (and plugin
  directory entry) with its configuration, what it installs, how it reaches the agent, transcripts, starting sessions
  and limits, in place of one combined page.
- **Secrets from OpenBao, with no OpenBao token on any agent's machine.** `bao://<mount>/<path>#<field>` in
  `fleetlayer secrets run` is read by the node for that run. The node proves who it is to the sign-in service with a
  key of its own, which an admin confirms once with their passkey (`fleetlayer identity enrol`). It gets a token about
  itself that lasts a few minutes (`workload+jwt`, signed with keys of its own at `/workload/jwks`), logs in to OpenBao's
  JWT method as its role, and reads. The control plane can refuse a token but never make one. `fleetlayer secrets
  openbao-config` prints the OpenBao commands for a node's role and policy. Off unless the sign-in service has
  `workload:` and the node has `identity:` and `openbao:`. Ask-each-time items live on their own mount
  (`bao://secret-ask/…`): a run that needs one waits for the person's Touch ID, Face ID or passkey, which the sign-in
  service checks itself before it makes a 30-second token naming only those paths, and OpenBao's per-item roles (`openbao-config
  --ask`) let only such a token read them, once. ([guide](guides/openbao.md))
- **Approver devices' fingerprints are 128 bits** (32 hex digits), and the sign-in page works them out from the keys
  themselves: update the Fleetlayer app before enrolling a device, or its fingerprints won't match the page.
- **Skills update with every build that changes them,** not only when the version number changes. A machine running
  builds of main kept the first build's skills until the next release. The `.fleetlayer` marker now holds a digest
  of the skill's files too, so existing installs are rewritten once.
- **Fleetlayer as a secretspec provider.** A project's `secretspec.toml` can route secrets to `fleetlayer://`
  (secretspec 0.21+): `fleetlayer secrets secretspec-install` registers it, and secretspec then reads the secrets
  delivered to the machine's role, and asks the person for "ask each time" ones with secretspec's `--reason` as the
  why. `fleetlayer secrets check` lists what a manifest needs that this role can't get. Values got by asking, here and
  in `fleetlayer secrets run`, are now redacted from everything the node sends for a day, not only from the run's
  output. ([guide](guides/secretspec.md))
- **The favicon is centred, with rounded corners,** on the site and the dashboard (its grid sat a pixel off to the right on a square tile).
- **Lease pools: own machines first, a rented box only as overflow.** `pools:` in the leases settings groups kinds by
  tier, and a pool's name is taken like a kind's (`fleetlayer lease run build -- …`): a lease waits in every
  member's line, and a higher tier can start it only after it has waited `overflow_after` for each tier below.
  `fleetlayer lease kind down|up <kind>` marks a kind whose machine is paused (it starts nothing; the access policy
  decides, as write on `service:leases/kind/<kind>`). `lease run` tells its command which member it got
  (`FLEETLAYER_LEASE_KIND`, `_POOL`, `_ID`), and `scripts/on-dev` with a `pool` line in `.dev-host` builds on that
  member's host. The Capacity page shows each kind's pool tier and whether it's down.
  ([guide](plugins/leases.md#pools-own-machines-first-rented-boxes-as-overflow))
- **Watches and lease signals: an event when a machine or a build slot sits idle, or when builds queue.** The
  capacity plugin's `watches:` publish `capacity.watch` once when a figure (CPU, load, memory, swap, pressure, disk,
  state) has been past a threshold for a while (`below: 5`, `for: 1h`), and once when it's back; `unless_lease` keeps
  an idle watch quiet while a lease kind is in use. A lease kind's `idle_after` publishes `lease.idle` when nobody has
  used its slots for that long, and `alert_wait_after` publishes `lease.queue` when someone has waited that long. All
  on the `capacity` channel, each once each way, so the session that runs a rented build box pauses it and brings it
  back on events instead of its own alert rules. ([capacity](plugins/capacity.md#watches-an-event-when-a-figure-stays-past-a-threshold),
  [leases](plugins/leases.md#signals-for-the-session-that-owns-a-kinds-machine))
- **Your password manager fills in the shared browser's agent tabs again, and the agent keeps its tab.** Since the
  release after v0.4.9 the bridge marked every field in agents' tabs so 1Password, LastPass and Bitwarden ignored it,
  which also stopped you filling the sign-in pages agents open for you. That's now off by default: 1Password works
  in agents' tabs. Its menu still makes Chrome take the tab away from the agent for a moment (it's another
  extension's frame), so the browser bridge attaches the tab again as soon as Chrome lets it, with Playwright's setup,
  and the agent carries on in the same tab (it checks the tab answers first: Chrome can accept the attach while the
  menu is still open, and then refuse everything sent to the tab); its commands meanwhile wait up to 20 seconds, then ask it to try again.
  Only a tab that can't be got back within ten minutes, or that you moved out of the session's group, is reported
  gone. `FLEETLAYER_BROWSER_HIDE_PASSWORD_MANAGERS: "1"` in the browser tool's `env:` turns the hiding back on for
  agents that fill forms on their own; with it on, the menus now come off a tab when an agent shows it to you
  (`browser_focus`) or you click or type in it, and go back on just before the agent's next click, typing or fill
  there. ([guide](guides/browser.md))
- **Agents propose fleet instructions.** `fleetlayer instructions show` gives an agent what applies on its node, and
  `fleetlayer instructions propose --file new.md --why "…"` sends the whole new text of `everyone` or its own node's
  part. An admin approves it only with Touch ID, Face ID or a passkey, seeing a diff and the full text the control plane
  built from the stored texts, the agent's one-line reason as its own words, and a banner when the agent reads outside
  data (its policy, a subscription, a watch, a channel fallback, or a start by an event); text with characters that
  don't show is refused;
  then it's the next version on every node. A part that changed meanwhile applies nothing (stale). Agents that read
  outside data can't propose until a person allows them (`fleetlayer-control instructions proposers allow`).
  `fleetlayer-control instructions proposals` lists them. The passkey page and the dashboard now show any request's
  detail of several lines as written, in a box that scrolls. ([guide](guides/agent-instructions.md#proposing-a-change))
- **A transcript index building a big history no longer reports the node unhealthy.** After a restart, a large history took
  hours to index, and the node's health said it had been "behind the transcripts" from the start of the build. Now only a
  build that stops moving for 15 minutes, or an index that falls 15 minutes behind after catching up, is a problem; while
  it builds, the node's status shows its progress (`building`, `filesLeft`, `rowsPerMinute`). It builds faster too: rounds
  are a second apart while it's behind (five on battery or a busy machine; on Linux at low priority), rows it has just stored aren't scrubbed a second time, and a transcript whose last
  line was never finished no longer keeps it from catching up.
- **Fleet instructions.** An admin sets instructions for every agent once, with `fleetlayer-control instructions
  set` (for everyone, or `--for 'node:<pattern>'`), and every node writes them where its harnesses read their global
  instructions: `~/.claude/fleetlayer.md` with an import line in `CLAUDE.md`, the same for Gemini CLI, a marked block in
  Codex's `AGENTS.md`. The person's own text in those files is never moved or rewritten; clearing the instructions or
  `instructions: false` in `node.yaml` removes Fleetlayer's file and Codex's block (the import line stays, so a synced
  `~/.claude` keeps it for other machines). `instructions show` gives each part's size
  and about how many tokens it costs, and `history` who changed what; a node behind for over an hour shows on
  `/healthz`. ([guide](guides/agent-instructions.md#fleet-instructions))
- **Nodes get an owner when they're enrolled.** `fleetlayer-control node add` without `--owner` gives the node to
  the tenant's one person, asks when there are several (`--no-owner` to leave it without one), and the first admin to
  sign up owns every node enrolled before them (a fresh `fleetlayer up`), as the sign-in page says; a member arriving by
  a domain join never does. Nodes with no
  owner, which nobody signed in can read, are named by `node list`, by `token add` for a token that reads as a person,
  and on the dashboard's Machines page for its admins.
- **A session can't pass as a person by its tab's name.** A tab named `person:nathan` (or `team:…`, `role:…` and the
  like) used to reach the access policy as `person:nathan@<node>`, which some checks read as that person. The control
  plane now lists such a session as `tab-person:nathan`, says so with an `access.reserved_name` event, and refuses a
  node's request that names such a caller.
- **Transcript search is indexed and ranked.** Each node keeps a full-text index of its own transcripts (SQLite FTS5
  in its state folder): `fleetlayer transcript-search` answers from it at once, best matches first, for words and
  "quoted phrases". It indexes what people and agents said and the tools they called; tool output only with
  `transcript_index: {tool_output: true}`. Secrets delivered to the node are scrubbed before anything is stored. The
  node's health says when the index fails, falls behind, or passes `max_size_mb` (2 GB). Until it has caught up, a
  search scans as before. When the node's secrets change, what's stored is scrubbed again with them.
- **One search across the fleet.** `fleetlayer transcript-search --all` prints one list, best first, each hit with its
  node, and names every node it couldn't search instead of leaving it out. `POST /v1/search` does the same for a
  person (a device, a scoped read token, the dashboard on their behalf), with only the sessions they may read. The
  dashboard's Sessions page has a search box that does this for whoever is signed in, and so does the phone app's:
  press Search, and a hit opens its conversation at the message it found.
- **A request whose detail Fleetlayer wrote reads as Fleetlayer's** in the phone app and Fleetlayer Approve
  (`detailBy: "fleetlayer"`, such as a proposed change to the fleet's instructions): every line as written, in a box
  that scrolls, with the diff's added and removed lines marked, and only the agent's one line of reason shown as its
  own words.
- **The dashboard shows each person their own sessions and events.** With its delegate token, it reads the fleet and
  the events as each signed-in person, so two people signed in at once see only what the access policy lets each of
  them read (it used to build one view for everyone). Readings and a node's tools are each person's too; pending
  requests, role windows and approver keys show only to the dashboard's admins. People read what they
  own by default, admins included: give nodes owners, or share them with a rule.
- **Read tokens for one person.** `fleetlayer-control token add <name> --scope read --owner <person> [--channel
  'rooms.*,session.status']` makes a token that reads `GET /v1/fleet` and `/v1/events` as that person may: their
  sessions, events about sessions they may read, other channels only for an admin or where a rule lets them
  `subscribe`, on its channels only. It also reads summaries, handoffs, readings and a session's catch-up, each
  filtered to that person. Every other route refuses it. A delegate token whose request names a person in
  `Fleetlayer-Person` reads those two the same way; without the header nothing changes.
- **Catching up shows a fired watch's line.** A watch whose event couldn't be delivered (the session offline or
  waiting on a person) is still over, and `fleetlayer events` now shows the line that says it was that session's
  watch, with its note, instead of the bare event.
- **Message limits hold across a control-plane restart.** `messages_per_hour` and `distinct_recipients_per_hour` were
  counted in memory, so a restart let a sender at its limit start afresh. They're counted in the database now, like
  start limits, and only for senders a limit covers.
- **Scheduler entries agents add survive a managed settings file.** The scheduler now also reads `scheduler.d/*.yaml`
  beside `scheduler.yaml`, and `fleetlayer-scheduler add` and `remove` write an entry to a file of its own there, so
  config management that writes `scheduler.yaml` (Ansible, Nix) no longer wipes a reminder an agent added. Names are
  unique across every file (a clash is a problem naming both), a broken drop-in keeps its last good entries, a one-off
  removes its own file once it has fired, and `fleetlayer move scheduler` carries the folder. An entry added with
  `add` records who added it, and its messages say so ("…, added by planner@server").
- **A Codex session started in a new folder no longer stops at Codex's folder question.** The harness plugin trusts
  the folder in `~/.codex/config.toml` before the start, as it does for pi, Gemini CLI and Cursor, under the same rule:
  a folder only you can write in, never `/` or your home folder, taken back if the start fails or with `install:
  false`. The rest of `config.toml` is left exactly as it was, and a folder you set yourself stays yours. Codex's
  "Folder access" question is also read as a `startup` prompt when it does show.
- **Codex and Gemini CLI stopped at a start-up screen say so.** Codex's "Hooks need review" and sign-in screens and
  Gemini CLI's sign-in and folder trust questions used to read as idle, and `fleetlayer session start` said Started. The session now
  shows blocked with a `startup` prompt (the question and its choices, answered in its terminal), and a start that
  finds one fails with which screen and what to do, leaving the tab open for it.
- **Switch a session to Codex in its own tab.** `fleetlayer session switch --harness codex --note-file note.md`
  waits until the session is idle, closes it and starts Codex in the same tab and folder with the handoff note; it
  keeps the session's usage tier and parent, and if Codex doesn't start, the old session is resumed with a line saying
  why. With `usage.pause.switch: {to: codex, tiers: [1]}`, an optional session is asked to switch instead of pausing
  when Codex has room ([Usage](usage.md#switching-a-session-to-another-agent)).
- **An overflow account.** Choose one Claude account with extra usage on as the overflow account (the hub's page,
  its menu). Sessions move to it only once every other account is spent, by one decision for the whole fleet that
  the hub publishes (`claude.overflow`) and every machine's rotator coordinator applies; it's held back again after a
  reset. Optional sessions still pause first unless `usage.pause.overflow_spends` names their tier. The Usage page shows
  what it has spent this month against its limit, dollars an hour and the cost to the next reset, and warns when it
  can't take over (extra usage off or out of credits); `usage.overflow`, `usage.overflow_ended` and
  `usage.overflow_limit` (80% of the monthly limit) say when it's in use
  ([Usage](usage.md#an-overflow-account)).
- **Token totals and each account's sessions count again.** In v0.4.25 the Claude accounts plugin looked up
  transcripts and listed sessions by the account rotator's own session names (`<session>:<pid>`), so it published no
  `claude.tokens` and the Usage page matched no sessions to accounts. It uses Claude Code's session IDs now, and a
  transcript over 64 MB, read over several rounds, no longer counts its old history as new (totals kept by the first
  version start afresh). The control plane's token history from before the fix is cleared once, as it upgrades.
- **Optional sessions pause when usage runs low.** Give a session a tier (`fleetlayer session start --tier 1`,
  `fleetlayer session tier <session> 2`) and it pauses by itself when the share of the week left across its
  accounts drops below the tier's threshold (30, 15 and 5% by default; tier 1 also on the forecast), then carries on
  after the reset. A paused session is told to park its work, interrupted only if it's still working ten minutes
  later, and held from every automatic message (other sessions, the scheduler, watches, subscriptions), which it gets
  when it carries on; the sender hears it was held. What a person types still goes in. `fleetlayer session unpause`
  carries one on by hand. Sessions without a tier never pause ([Usage](usage.md#pausing-optional-sessions)).
- **OpenCode's permission prompts answered from anywhere.** An OpenCode session asking to run a command can be
  answered from the phone, the dashboard or `fleetlayer session answer` (allow once, always allow, reject), through
  OpenCode's own plugin API. Its questions are still answered in its terminal: `capabilities.prompts.answer.only`
  says which kinds of prompt can be answered from elsewhere.
- **Adding a phone takes one passkey.** The phone's sign-in page now asks for your passkey once and goes straight back
  to the app. Signed out, it's "Sign in with a passkey", which signs you in and adds the device. Signed in, it's "Add
  this device?", which says who you're signed in as and lets you sign out to use another account; its button uses your
  passkey right there. A device client's new `label` setting is what the page calls the app. Before, the button sent you to the sign-in page to use it again, and at first that loop never
  ended.
- **A person hears when a page is shared with them.** Sharing a page with someone (the Share pane's People, or
  `fleetlayer pages share`) now publishes `person.shared` on the `people` channel, once when it's made and again only
  if it now lets them ask the page's agent. The Slack plugin sends them a direct message: "Nathan shared “QA results”
  with you", whether they can ask its agent, and the link. The pages service tells the control plane its address for
  those links. The Slack plugin's `mentions: true` is now `tell_people: true` and covers mentions and shares, and its
  deliveries are `people.delivered` on the `notices` channel (they were `mention.delivered` on `mentions`).
  ([Events](events.md#people-mentions-and-shares), [Slack](plugins/slack.md#telling-people-of-mentions-and-shares))
- **Codex sign-ins in the Claude hub.** The hub's page now takes Codex accounts too: an OpenAI API key, or a Codex
  access token (ChatGPT Business and Enterprise). It sends them sealed, like the Claude tokens, to the machines whose
  claude-auth-manager config says `codex: true` (`codex_account` picks which, among those the hub's `codex_accounts`
  allows it), which sign Codex in with it, and shows
  which machine uses which and whether it works (`codex.account`, `codex.token_health`). Codex's daemon restarts for
  the new sign-in once no thread is working. A ChatGPT Plus or Pro sign-in can't be shared between machines, so it
  stays a sign-in by hand on each. ([Codex sign-ins](plugins/ai-auth.md#codex-sign-ins))
- **OpenCode's queue.** What's typed into an OpenCode session while it works now shows as its queued messages, oldest
  first, until its next answer takes them in. pi's queue, shown since v0.4.23, is now declared too, so apps that
  check `capabilities.queue` find both. Neither can be edited or sent now from elsewhere.
- **Fleetlayer's tools in resumed Codex sessions.** `fleetlayer session resume` of a Codex session now gives it
  Fleetlayer's MCP tools too, as a start does (Codex forgets a session's tools when its background service restarts).
  Also fixed: after Codex's background service stopped, the next Codex start or resume waited 15 seconds and failed
  instead of starting it again.
- **A control-plane move that's undone no longer leaves this machine unlinked for a minute.** After a rollback, a
  failed move or a finished one, `fleetlayer move` asks the node on its machine to link again at once (`node/relink`
  on its socket) instead of waiting out its reconnect backoff.
- **Quitting herdr on your laptop isn't a problem any more.** On a Mac, a herdr that isn't running means no herdr
  sessions, and the node stays healthy instead of reporting that its sessions can't be read (and maybe paging).
  The plugin's status says so ("herdr isn't running; its sessions will be listed when it starts"). When herdr starts
  again, or comes up after the node does (as after a reboot), its sessions get their tabs back within seconds. Elsewhere, where herdr runs as a service, it's still a problem. `server_stopped: note | problem`
  in the herdr plugin's config chooses. ([Laptop](guides/laptop.md))
- **The phone app offers answers only where they'd be taken.** A session that answers some kinds of prompt from
  elsewhere and not others (OpenCode: permissions yes, questions no) shows the others with "Answer this one in its
  terminal" instead of buttons the node would refuse.
- **Paused sessions in the phone app.** A session the fleet paused because usage ran low says so in the session list,
  with when it carries on.
- **Every build says which commit it's from.** `--version` on every program prints it (`0.4.25 (abc1234def56)`), the
  control plane's `/healthz` and `/version` and the dashboard's `/version` answer it, and `fleetlayer fleet --json`
  gives each node's `commit`. Every push to main also leaves the macOS tarball a release would have as a workflow
  artifact, for a fleet that follows main. ([Releases and updates](releasing.md#which-build-is-running))
- **A restart no longer closes an agent's tab in your browser mid-task.** When a session's link to the shared browser
  drops (a rollout, the control plane or a node restarting), the laptop keeps its Playwright server and tabs for ten
  minutes (`reattach_secs`), and the session's next call picks up the same tabs. Tabs close only once it hasn't come
  back. The laptop's own node restarting leaves a working session's tabs open. ([Browser](guides/browser.md))
- **Images built from an archive know their commit.** The control plane's image built by `scripts/build-images`
  reported `"commit": null`: the commit now travels in the source itself (`git archive` writes it), whatever passes or
  doesn't pass it to the build. And a control plane rolled back past a migration refuses to start with a message that
  names the database's newest migration and what to do, where it used to crash-loop on sqlx's "migration 55 was
  previously applied but is missing". ([Releases and updates](releasing.md#which-build-is-running))
- **Agents may close and read the sessions they started.** `children` in a rule's `to` names the sessions the asker
  started (by each one's newest start), so `allow: {who: "*", can: [close, read], to: [children]}` lets an agent
  clean up after itself under a policy that otherwise keeps `close` to a few. A deny still wins.
  ([Access control](access-control.md#agents-cleaning-up-after-themselves))
- **The presence plugin's health recovers after an outage.** A change it couldn't announce while its node was unlinked
  kept "presence events have failed" on its health (and its monitor red) until a restart, when the person had gone
  back to the state already announced. It clears once nothing is left to announce.
- **A deploy can go to the front of a lease's line.** `fleetlayer lease acquire --priority` (and `lease run
  --priority`) waits ahead of everyone already in line, never ahead of a holder, for callers the leases settings'
  new `priority:` list names: the deployer someone's fix is waiting on doesn't queue behind test runs.
  ([Leases](plugins/leases.md))
- **Waiting for a lease survives the authority's restart.** `lease run` waiting in line gave up at once when the leases
  authority's own node restarted (a deploy); it now asks again for up to ten minutes, as documented. And a waiter whose
  caller is gone no longer takes a slot that frees: the next caller who's there gets it, and the dead one leaves the
  line after its grace. ([Leases](plugins/leases.md))
- **A laptop's room is found by its node's name after its hostname changes.** `admit.machine: <node name>` refused,
  "reports capacity for more than one machine", when a reading lingered under the hostname the Mac had before DHCP
  renamed it: only fresh readings count now. And on a Mac the capacity plugin keys its readings by the LocalHostName
  (which you set, and DHCP doesn't change), or by its config's `machine:`. ([Capacity](plugins/capacity.md))
- **A Codex session resumed with `--prompt` gets its prompt.** The prompt was typed into the pane, where the screen
  Codex shows first on a resume (herdr's "hooks need review") swallowed it. It now goes in through Codex's daemon
  once the session is listed, as messages to it do, for starts as well as resumes. ([Harnesses](harnesses.md))

## v0.4.25 (1 December 2026)

- **The dashboard's pages are down the left.** The tab bar had grown too long, so the pages now sit in a sidebar in
  three groups (what's happening, the fleet, admin), behind a Menu button on a phone. Every page keeps its address.
- **A Usage page.** Each Claude account's 5-hour window, week and per-model weeks with when each resets, how many
  sessions of each harness run, Codex and other harnesses' usage once their nodes read it, and the month's spend, which
  moved here from Capacity (`/capacity?tag=` links go to `/usage?tag=`). Capacity now shows only machines and queues.
- **`fleetlayer-dashboard demo --frozen`** stops the made-up fleet's clock, so its pages look the same on every run
  (for comparing screenshots between versions); `--listen` picks another port.
- **Codex's subagents.** The agents a Codex session spawns are listed under it, with their task and whether they've
  finished, and each one's transcript can be read (`--agent <id>`, the app's subagents list); they're searched with
  their session's transcripts. They no longer show as sessions of their own, and an approval one asks for shows on
  its session. Codex's short-lived title threads no longer show as sessions either.
- **`chat: off` in a page's frontmatter** (`<meta name="fleetlayer-chat" content="off">` in a mock-up) says it has no
  chat on purpose, so the page no longer lists "Nobody can chat about this page" as a problem.
- **Tag a person in a page's chat.** A message that starts with `@david` is for David: he's told (by a Slack direct
  message, with the Slack plugin's new `mentions: true`), and the agent never gets it. A mention further in reaches the
  agent as usual and tells the person too, and an agent can tag its person in a reply. Only someone who may read the
  page is told; for anyone else the chat offers **Share it with …**. Everyone who reads a page now sees its chat and
  can tag people; asking the agent still needs `attach` or a page shared for asking. New: `POST /v1/mentions`,
  `person.mentioned` on the `people` channel (the control plane's own; only plugins subscribe), `mention.delivered` on
  `mentions`, and the Slack scopes `im:write` and
  `users:read.email` (add them and reinstall an existing app). ([Pages](plugins/pages.md#chat), [Events](events.md#people-mentions-and-shares))
- **A teammate can ask a shared page's agent for changes.** Sharing a page with someone now has a tick, "Can ask this
  page's agent for changes: it acts with your agent's access" (`fleetlayer pages share … --chat`): they chat with the
  page's agent through that page, named in what it reads, and it does the work with the sharer's agent. Without the
  tick a share gives reading only, as before. ([Pages](plugins/pages.md#sharing-a-page-with-people))
- **Codex's queue.** What other clients (the Codex app) put in a Codex thread's queue shows as its queued messages,
  and Send now steers it into the running turn, or starts the next turn with it if that turn just ended, so nothing is
  lost. What's queued with Tab in Codex's own terminal stays there: Codex keeps it in the terminal, out of reach.
- **Codex's and pi's accounts in the usage views.** Codex's plugin publishes its account's 5-hour and weekly limits
  (`codex.usage`, the same shape as Claude's) and the token counts of its threads (`codex.tokens`); pi's publishes
  its sessions' token counts and cost per provider and model (`pi.tokens`). **Read before upgrading:** add
  `grants: [reading.publish]` to the `pi` and `codex` plugin entries in node.yaml (`fleetlayer up` does it for new
  setups); without it the node drops the readings and the plugin's status says why.

- **Burn rate and forecasts in the phone app.** The Usage tab opens with all your accounts together: how much is
  left, a chart of the last week, when they'd run dry and for how long, the pace now and over the last day, and what
  the same work costs an hour on the API. An allowance that runs out before it resets says when. Needs a control
  plane with `/v1/usage/trend`; with an older one the tab is as before.
- **Approving devices in the phone app and Fleetlayer Approve.** A request to add an approving device shows the
  device's name, where it enrolled from and its two fingerprints. The phone's Settings lists your other approving
  devices with Remove, says "Approves from <time>" while a first device waits its ten minutes, and tells you when
  what's left is a yes on a device that already approves. A request only you can answer in person is marked with a
  lock in the list.

- **Every tool says what kind it is.** A permission prompt's tool and every tool call in a conversation now carry a
  `kind` (`shell`, `edit`, `read`, `search`, `web`, `agent`, `other`) with the command, file or address it acts on, and
  an MCP tool its server, whatever the harness calls the tool. Apps read the kind instead of matching names like
  `Bash` or `exec_command`.
- **Burn rate and forecasts for your Claude accounts.** The control plane keeps a history of every account's usage
  (five-minute detail for 14 days, hourly for 400) and works out each account's burn rate, when each window runs out
  against its reset, and when all your accounts run dry together and for how long. `GET /v1/usage/trend` serves it;
  a `usage.forecast` event on the `usage` channel warns once when the last day's rate would run them all dry before
  they're topped up, and `usage.ok` follows when that's no longer so. The dashboard's Usage page opens with it: each
  pool's figures, forecast and week of charts, and each account's own line and when it runs out ([Usage](usage.md)).
- **Which sessions are on which Claude account.** Each machine's Claude accounts plugin publishes the sessions its
  rotator has on each account (`claude.sessions`), and the dashboard's Usage page lists them, by `tab@node`, in each
  account's row.
- **Tokens an hour and what they'd cost on the API.** Each machine's Claude accounts plugin counts the tokens its
  sessions use per account and model (`claude.tokens`), and the usage trend shows tokens and API-equivalent dollars an
  hour per account and in total, the cost to the next reset, and the cost of the hours when every account is empty.
  Codex's and pi's token totals count too, and an API key's spend shows on its own ([Usage](usage.md)).
- **Stop a Codex turn from anywhere.** Stop (and `fleetlayer session interrupt`) stops a Codex session's running turn
  through Codex's own daemon instead of pressing Esc in its pane, so it works for a Codex session no tab is known to
  show too.
- **Agents can attach files through the shared browser.** `browser_file_upload` used to fail with "Not allowed"
  (Chrome refuses Playwright's way of setting a file input from an extension). `fleetlayer mcp` on the agent's machine
  now reads the files there and sets them on the input the agent names, firing its change event; nothing on the
  person's laptop is read. ([Browser](guides/browser.md))
- **A message to an agent waiting on you is refused, not queued unseen.** The sender hears what it waits on and since
  when, and its ways on: `--queue` (MCP `queue: true`) to send it anyway, `fleetlayer watch --session` to hear when it
  frees up, or handing the work to a new session. The session counts the refusals (`meta.refusedWhileBlocked`), so you
  see others are waiting on your answer. Your own words, answers, a session's own watches and its children's notices
  still go in; subscribed events are kept as missed. `blocked_messages: queue` in node.yaml keeps the old way.
  ([When an agent is waiting on you](guides/blocked-sessions.md))
- **A Claude account's plan change shows within the hour.** The Claude hub asks each signed-in account's profile every
  15 minutes, so an upgrade's tier reaches the hub page, its readings and the phone, and the rotator asks again
  hourly, so it weighs the account by its new plan. Before, both kept the tier from sign-in.

- **A resumed move no longer fails on a busy machine.** `fleetlayer move … --resume` could stop with "Broken pipe (os
  error 32)" right after its health check, and undo the move: a step that takes no input (confirming the move) had
  already finished when its empty input was sent. That no longer counts as a failure.

- **A lost CI result no longer leaves an agent waiting.** `fleetlayer subscribe ci --commit` now has a deadline
  (`--within 20m`; 45 minutes by default, from the last time one of the commit's runs started): when no result has
  come by then (GitHub doesn't retry a delivery that failed, as during a control-plane restart), the agent is told
  what's still pending and how to check, and the subscription ends. Subscribing right after `gh run rerun` hears the
  re-run, where it used to end at once on the first attempt's result. ([CI results](guides/ci-results.md))
- **A Claude Code session stopped at its folder trust screen says so.** A new session in a folder Claude Code doesn't
  trust yet used to show only as blocked. It now carries a `startup` prompt: the folder, the question and the two
  choices, on the deck, the dashboard and in a refused message's reason. It's answered in its terminal
  (`fleetlayer attach`). Closing such a tab gives `session.gone` like any other (checked with herdr; a test keeps it).

- **A resume can't leave two copies of one session running.** In herdr, starting or resuming a session in a tab name
  that's open already is refused, naming the tab, even when only a shell is left in it: herdr could start the agent
  that ran there again by itself, beside the resumed one, both writing one transcript (it happened once, for 40
  minutes). And one agent session running in two places at once is now a problem on the node's health, naming both,
  until one is closed.
- **`fleetlayer session start` says why an agent can't start.** When Claude Code doesn't get ready, the node reads its
  pane: its first-run setup (theme picker, welcome, security notes), its login screen or the folder trust question
  each fail the start with a plain reason and what to do (run `claude` once as that user, set
  `hasCompletedOnboarding`, sign it in), instead of herdr's timeout. A herdr with no workspace gets one, where the start
  used to fail with "no active workspace".

## v0.4.24 (1 December 2026)

- **Approve from your phone or your Mac, with Face ID or Touch ID.** Any request your agents make that waits for you
  can now be decided on a device of your own. The device signs that very request with a key in its Secure Enclave,
  which works only after your fingerprint or face. The control plane checks the signature against the request as it
  stored it: its ID, who asked, the target with its arguments, the text you were shown, and the hold.
  - Each device enrols itself over HTTPS with its own device sign-in, never through a node: Set up in the Mac app,
    Settings in the phone app. You approve it with your passkey, then "These match" once the sign-in page and the
    device show the same fingerprints. No token can enrol a key, and an unconfirmed one lapses after 15 minutes.
  - A first device approves nothing for its first ten minutes and is listed at once on the dashboard's Access page,
    where it can be removed. Every later device also needs a signed yes from one you already have.
  - Calls a tool always asks about (a 1Password reveal) are approved only by Touch ID, Face ID or your passkey on that
    request, never by a dashboard click or a token.
  - Adding a device through the sign-in service now takes your passkey at that moment.
  - The new `approve-mac` plugin opens the Fleetlayer Approve app for each request. The app fetches the request
    itself by its ID, so nothing handed to it is ever shown or signed.
  - The first answer wins, and an `access.decided` event closes the others.
  - New endpoints: `GET /v1/approvals/<id>`, signed `POST /v1/approvals/<id>`, `/v1/approver_keys`, and the sign-in
    service's `/stepup/match`.
  ([Approvals](approvals.md))
- **Agents can't use Fleetlayer's own pages in your browser.** The shared browser refuses the control plane, the
  sign-in service and the dashboard to agents, so one driving your signed-in Chrome can't approve its own request,
  confirm a passkey step-up or add a device as you. Fleetlayer's browser bridge enforces it:
  - requests to those origins fail (navigations, redirects, links, forms, fetches);
  - a tab already on one of them takes no input or scripts;
  - the agent is told why.
  Set `dashboard:` in `control.yaml` so the dashboard is known (it's now in `/.well-known/fleetlayer`, beside
  `signin`). `refuse_origins:` on the tool adds more origins. Only `allow_fleet_pages: true`, which you write yourself,
  turns the guard off. Names are matched on any scheme and port, `other_names:` in `control.yaml` lists the rest
  (LAN address, tailnet name), a request can't be rewritten or redirected into them, and a node that can't learn
  the list doesn't start the browser. Playwright MCP's `browser_run_code_unsafe` is refused on every shared tool. The
  cookies plugin likewise never sends cookies that reach those hosts,
  including a parent domain's, unless a share says `allow_fleet_hosts: true`.
  ([browser guide](guides/browser.md#the-fleets-own-pages-are-off-limits))
- **1Password items granted "ask each time".** A role's `ask:` items are never delivered ahead.
  `fleetlayer secrets run --why "…"` asks for every one a run needs in one request. You see the session, the
  references, the command and the reason, and approve it once. The source then reads them and seals them to that
  machine for that run only. Its `reveals.log` records every request, never values. New pieces:
  - the plugin's `reveal` tool behind the MCP gate;
  - a tool setting, `always_ask:`, which puts its calls to you whatever the policy allows;
  - `_fleetlayer.dev/sync/seal` for plugins that hand back a sealed answer.
  ([1Password](plugins/1password.md#ask-each-time))
- **Codex at Claude Code's depth.** A new plugin, `fleetlayer-harness codex` (added by `fleetlayer up` where Codex is
  installed), attaches to Codex 0.172's own app-server daemon: each Codex session shows its status and what it waits
  on (a command or file change to approve, Yes or No, or a question with its options), answered from the
  phone, a page or `fleetlayer session answer`, whichever answers first, Fleetlayer or the TUI, winning. A person's
  message (with pictures) and other sessions' messages go in through Codex's API, steered into a running turn. A
  prompt typed in the TUI counts as the person's, and the conversation is Codex's own rollout. Sessions Fleetlayer
  starts are created through the daemon and opened by their ID, with Fleetlayer's MCP tools; ones started by hand are
  tied to their tab when that's unambiguous.

- **The agent sees who is speaking.** In a session on a machine that isn't the speaker's own (a team's or a company's
  node, a colleague's machine), a person's message starts with a line naming them: `From Dana Scully (the Fleetlayer
  app): …`, or `(a page's chat)`, or the dashboard's token name. It can't be left out, so nobody's words pass for the
  owner's, and the agent addresses them by name with their authority (the fleetlayer skill says how to read it). On
  your own machine nothing changes. `GET /v1/sessions/timeline` marks such messages with `speaker`, so apps show the
  name from data. ([Protocol](protocol.md))
- **A shared page keeps its style behind a tunnel that passes only `/s/*`.** Its stylesheet and icon are served
  under `/s/_/` (the old `/_/assets/` paths still answer), so routing the share prefix and `/healthz` is enough.

## v0.4.23 (1 December 2026)

- **pi sessions read right, show what they've queued, and get Fleetlayer's tools.** A pi session's conversation
  follows the branch it's on (going back to an earlier point no longer mixes in the branch it left), shows where it
  went back and where it was compacted, and now includes pictures, thinking, `!` commands and what pi's extensions
  show. What pi has queued while it works shows on the session until it takes each in, and a prompt typed in pi's
  terminal counts as the person's. pi sessions the node starts or resumes get Fleetlayer's MCP tools.
- **No more leaked build slots.** `fleetlayer lease run <kind> -- <command>` holds a lease only while the command
  runs and releases it however it ends, passing the exit code through; `scripts/on-dev` runs under it (with
  `scripts/fleetlayer-dev-slot` and a CLI that has it), and the leases skill teaches it as the default. Only a lease's
  holder may release it. `acquire`'s waiting lines no longer name other leases' IDs, and a lease tied to a process
  says it's released when that process exits instead of "Release it when you're done".
- **Held-but-idle time and capacity alerts.** The `lease.kind` reading counts leases held while their session rests
  (`heldIdle`) apart from real waits (`waits.realHour`), and a kind's `alert: {wait, count, within}` publishes one
  `lease.slow` on the `capacity` channel when real waits pass it, then `lease.ok`.

- **Share a page with a person.** A private page can be opened to one named person of the fleet, the way a document is
  shared: from the page's Share pane (People, beside Anyone with the link) or by an agent with `fleetlayer pages share
  <space>/<folder> --with <handle> [--for 7d]` (`unshare`, `shares`). They sign in and read that page, and nothing else
  in the space. `share` is a new verb of the access policy: people may share what they own, agents when a rule allows
  it, and Fleetlayer's default `ask:` rules put each agent's share to its person. A share fills only the gap no rule
  decides (a `deny` or `only` still refuses), lasts while its sharer may still share the page, is kept by the person's
  ID, and is audited; `fleetlayer-control shares list|remove`, `GET|POST /v1/shares` and `link/pages_share`.
  ([Shares](access-control.md#shares-one-page-opened-to-one-person))
- **Sharing a page by link is checked as `share` too, not `write`.** Owners keep it (people may do anything to what
  they own). Someone who could write a page only through a rule, a team's writer for one, can't share it until a rule
  allows `share`, and links they made stop within a minute of the upgrade. Add `share` beside `write` in such rules to
  keep them.
- **Every session says what started its last turn.** A Claude Code session idle since a node restart got no
  `meta.turn` at all; it now gets the last one from its transcript. And a start's or resume's first prompt is the
  starter's turn (`detail: "start"`, a message from the session that started it), not a person typing.

## v0.4.22 (1 December 2026)

- **Claude Code's even-more-dangerous switch works again with Fleetlayer.** Fleetlayer's Claude Code plugin
  installed a `PermissionRequest` hook to see permission prompts, and Claude Code switches
  `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` off wherever one is configured, so bypass sessions stopped on
  dangerous-rm prompts. The plugin now sees permission prompts through the `Notification` hook and the call it's
  about, and the node reads the dialog off the screen at once (who asks, the command, its warning), in every permission
  mode. A subagent's or fork agent's prompt stays after the main agent stops, and a prompt read off the screen is
  answered only in that same dialog. Upgrading takes the old hook out; restart sessions for it to take effect.
  ([Protocol](protocol.md))
- **Talk to pi from the phone or a page, and answer its dialogs from anywhere.** A person's message goes into a pi
  session through pi's own API, as their own message, with pictures attached as images, steered into the turn when
  pi is working, without touching what's being typed in its terminal. The dialogs pi's extensions show (a choice, a
  yes-or-no, a line of text) show with their choices and are answered from the phone, a page or `fleetlayer session
  answer`; whichever answers first, Fleetlayer or the terminal, wins. Restart pi sessions once to load the updated
  extension. Tested with pi 1.7.

- **Each session says what Fleetlayer can do with it** (`capabilities` in its meta): whether a person's message can be
  typed in (several lines, pictures and their limits, queued or waiting while it works), its queue (Edit, Send now),
  Stop, the prompts it reports and whether they can be answered (several picks, several questions, free text), slash
  commands, subagents, its transcript and Fleetlayer's MCP tools. Harness plugins declare what their agent supports, the
  node takes away what the session manager or its own config can't do, and its own acts check the same value. Apps
  read it instead of assuming Claude Code or gating on a node's version; a session without it is from an older node.
  The control plane sends pictures only to a session that takes them, not to every node from v0.4.15.
- **A message from the phone or a page to an agent Fleetlayer can't type into** (anything but Claude Code so far) is
  refused at once with the reason, instead of waiting as busy and never going in.

## v0.4.21 (1 December 2026)

- **A message with pictures says just `Picture:` before them,** not `Picture (kept for 30 days):`: how long they're
  kept is in the fleetlayer skill, not repeated in every message.
- **Subscriptions that start their session.** `fleetlayer subscribe <channel> --subject <s> --start [--cwd <folder>]`:
  an event that comes while the session isn't running (closed, or its machine restarted) starts it, resuming its
  newest session in that folder or starting a fresh one, with the event as its first prompt. At most once in ten
  minutes; events in between wait in `fleetlayer events`. It's a start by the session's own node under the access
  policy, recorded as started by `-@<node>` (subscription) with no done notices. Under Fleetlayer's default
  approvals the person is asked once per subscription and session, and the start goes ahead with the newest event once
  approved; a renamed session gets the event by its ID; a start survives a control plane restart. `fleetlayer session close` says when a
  subscription will start the session again, and `fleetlayer subscriptions` and `/healthz` show starts that fail.
  ([Events](events.md#subscriptions-that-start-their-session))
- **Dashboard forms:** the button on the forms that add a link (Services), invite someone (People) and make or fill
  a team (Teams) lines up with the inputs, not with their labels.
- **Page chats follow statuses after a late link.** A pages service that starts before its node links to the control
  plane now subscribes to `session.status` once the link comes up. Before, it gave up at start and read the fleet every
  10 seconds until its next restart.
- **Leases: a kind's `admit.machine` can be its node's name.** The capacity plugin keys its reading by hostname
  (`macbook-pro-3`), which often isn't the node's name (`laptop`); a node that reports one machine now matches by
  its own name too. A machine that matches no reading says which machines do have readings.
- **Messages sent while Claude is working are no longer missed.** Claude Code writes them (the person's, another
  session's) as `queued_command` attachments, not user records. Hourly summaries, the catch-up and everything built on
  them now read them, at the time they were sent; `fleetlayer transcript --types user` keeps them; and a queued
  message taken in mid-turn leaves the session's queue.

## v0.4.20 (1 December 2026)

- **Resuming a session needs only the right to start it.** It was also checked as reading the session, so a card
  runner that may start sessions but read none (Quietdeck's, carrying out a resume the person approved) was refused.
  Resuming shows the caller nothing, and a done notice carries the session's words only to a parent that may read it.
- **Sentry errors and CircleCI results reach the session that owns them.** Webhook endpoints read Sentry's deliveries
  (an internal integration's issue alerts and issue events, or the older Webhooks integration: subject the project's
  slug, the same issue once a day) and CircleCI's (`workflow-completed`, `job-completed`: subject `<owner/repo>@<branch>`
  like GitHub's, failures only by default). ([Monitoring](guides/monitoring.md#6-route-each-alert-to-the-session-that-owns-the-service))
- **Any sender, no code: endpoint settings.** `fleetlayer endpoint config <endpoint>` pins a reader, keeps only the
  deliveries that match filters (`--filter workflow.status=failed`) and fills the subject, summary and repeat key from
  templates (`--summary '{monitor.name} is {status}'`). Agents set them for the endpoints the access policy lets them
  `write` (`endpoint:<label>`); `fleetlayer endpoints` lists the ones they may read. ([Events](events.md#webhooks-a-senders-deliveries-as-events))
- **Agents write parsers for any other sender.** A program in any language that reads a delivery on stdin and prints
  its events: `fleetlayer endpoint parser test` runs it on a sample, `set` attaches it, `show` says what it read,
  dropped and failed on. It runs on the node of the agent that attached it, never in the control plane; the sender gets
  its answer first, each endpoint's deliveries are parsed in order, four parsers run at once per node, and a delivery a parser
  fails on becomes a `webhook.parser_failed` event saying why, with nothing from the delivery. The control plane's `/healthz` reports a parser that failed within the hour or dropped every
  delivery for a day. ([Write a parser](guides/webhook-parsers.md))
- **Endpoints have an owner.** Only agents on an endpoint's owner node (`fleetlayer-control endpoint add --owner`,
  `endpoint owner`) change its settings or attach a parser, besides `write` on `endpoint:<label>`; a new owner takes
  the old one's parser off. Endpoint labels are now unique whatever their case (letters, digits, `-`, `_`, `.`),
  since the policy grants by label: a database with two the same renames the later one `<label>-<id>`.
- **Fix:** Alertmanager's filters and templates read each alert, so a repeat-key template no longer drops all but the
  first alert of a batch; a repeat-key template whose path is missing keeps the reader's key; a CircleCI revision that
  isn't plain ASCII no longer stops the delivery; any valid `v1=` in `circleci-signature` is accepted; Sentry's repeat
  keys are the endpoint's; settings that would refuse every delivery are refused when set.
- **Every sender that signs is checked.** An endpoint's signing secret now covers Sentry (`Sentry-Hook-Signature`) and
  CircleCI (`circleci-signature`) as well as GitHub: once set, an unsigned or wrongly signed delivery is refused.
  `fleetlayer-control endpoint add|secret` take `--secret-file` in place of `--github-secret-file`, and the database
  column is renamed when the control plane starts (existing GitHub secrets keep working). Upgrade the control plane
  and the nodes together: parsers need both.

## v0.4.19 (1 December 2026)

- **Fix: a permission prompt dismissed with Esc no longer blocks every message, nor does a subagent's question.**
  Claude Code's permission hook names no tool call, so v0.4.15's fix didn't reach permission prompts: one dismissed
  with Esc stayed the session's prompt, and every say waited on it. The Claude Code plugin now matches the prompt to
  its tool call in the transcript by tool and input, and clears it when that call gets its result. A prompt a subagent
  raises is followed in the subagent's own transcript.
- **Fix: a retried `lease acquire --wait` keeps its one place in line.** After the authority's node went offline for
  a moment, the CLI's own retry queued a second request beside the first (#1498 and #1499 from one acquire). Each
  `acquire` now carries a request key it keeps across its retries, and the authority answers a retry with the same
  request, still in its place (or held, if it started meanwhile).
- **Fix: a waiter whose caller was killed leaves the line within a minute** (it was two), and at once when the
  caller is stopped with Ctrl-C or a kill (SIGTERM, SIGHUP): `acquire` withdraws its request before it exits. A
  probe that killed `acquire --wait` three times had left three waiters.
- **`lease acquire --wait --json` prints the request's ID as soon as it's in line,** one JSON line before the final
  one, so a program that may not call `lease list` can follow it with `lease wait <id>` and withdraw it with
  `lease release <id>`. Without `--json`, it says "In line as lease #N" once.
- The authority keeps a keyed request in line through its own restart, for a minute, so its caller's retry finds it.

## v0.4.18 (1 December 2026)

- **Fix: a message to a session that was just started no longer bounces.** Right after `fleetlayer session start`
  the session reads as idle while its first prompt is still in its input box, so a say in that second or two was
  refused as someone typing. It now waits for the first prompt's turn to begin (30 seconds at most).
- **Fix: editing a queued message puts all the others back.** With three or more queued, the node typed the next one
  back before Claude Code had cleared the box after the previous Enter, took that text for someone's and handed the
  rest back instead of queueing them. It now waits for the box to clear between them.

## v0.4.17 (1 December 2026)

- **Fix: answering a long question from the phone works.** A question wrapped over several terminal lines wasn't recognised
  on screen, so every answer was refused as "the prompt is gone". A question now counts as showing only as the form:
  a numbered menu with its cursor, the question just above it and the first option in it (stricter than before, which
  matched the question anywhere on the screen). Tested against screens read from Claude Code.
- **`scripts/on-dev test` builds every binary first,** so the end-to-end tests never meet an old node or control plane;
  they also say so at once when a binary is older than its sources.

## v0.4.16 (1 December 2026)

- **Edit a message that's waiting in a working session's queue.** `POST /v1/sessions/withdraw` with a queued
  message's ID now takes it back out of Claude Code's queue and answers its text, for the person to change and send
  again (the phone's Edit). Claude Code takes queued messages out only all together, so the node empties the input box
  and types the person's other queued messages back in, in their order; it refuses with nothing changed whenever the
  queue holds anything that isn't that person's own say, a prompt shows, or the queue changes under it, and only the
  transcript can say the queue came out. Anything taken out that can't go back is answered for what it is (handed
  back, still in the input line, or unknown) and recorded on its ID, so nothing is sent twice. Queued messages now carry their `messageId`.
- **Fix: messages taken back into the input box with Up no longer show as queued.** The Claude Code plugin now reads
  the transcript's `popAll` lines.

## v0.4.15 (30 November 2026)

- **Fix: a question dismissed with Esc no longer blocks every message.** Claude Code tells no hook when a question,
  a plan or a permission prompt is dismissed with Esc, so the session kept it as its prompt and every say waited on
  it. The Claude Code plugin now watches the transcript for the prompt's tool call to get its result (answered or
  rejected) and clears the prompt then. Rex reports when a session's status changed, not the time of each list.
- **Fleetlayer's tools as MCP tools, in every session the node starts.** `fleetlayer mcp serve` gives a session twelve
  tools (`msg_send`, `sessions`, `fleet`, `me`, `transcript`, `watch`, `session_start`, `session_resume`,
  `lease_acquire`, `lease_release`, `lease_list`, `pages_reply`), served by the node as that session, under the same
  access rules as the CLI. The node adds it to every Claude Code and Codex session it starts or resumes, beside the
  person's own servers (`mcp_server: false` in node.yaml turns that off). The tools are generated from the CLI's
  command definitions, so they never drift ([MCP tools](mcp.md)).
- **Pictures with what a person says reach the agent.** A node from this release takes the pictures a say carries: it
  encodes each again from its pixels (nothing hidden in it survives), keeps it in the session's inbox for 30 days,
  and pastes its path after the text, so Claude Code attaches it; a retry of the same message reuses the files. The
  control plane sends pictures only to nodes from this release on.

## v0.4.14 (30 November 2026)

- **The mark in the site, docs, dashboard and sign-in headers** has the app icon's padding (the grid inset on its tile, rounded corners).

- **Pictures with what a person says (control plane and protocol; the node's side is still to come).**
  `POST /v1/sessions/say` takes up to 4 pictures (`images: [{mediaType, data}]`, PNG or JPEG by their first
  bytes, 5 MB each and 8 MB together), and its text may then be empty. Nothing is sent to a node that would drop them.

- **Fix: an `only` list or an allow rule by tab name works for a session.** A session was checked under its session ID
  too, and a refusal there refused, so a rule written for its tab name (`to: say-rig-*@agents`) could never pass for
  a person or agent with nothing else allowed. Now `deny` rules hold under every name a session goes by, and allows
  and `only` lists are decided under its tab name.

## v0.4.13 (30 November 2026)

- **What a person says is delivered once, in order, or they're told why.** A say that leaves its text in a session's
  input box (a prompt showed before Enter) is finished by the next try within two minutes (Enter only), taken back
  after that, and never left to block the next message; text that isn't Fleetlayer's is never touched, and the
  refusal says plainly to send or clear it in the terminal. Every refusal says how far it got (`data.typed`) and why
  (`data.reason`); the control plane keeps each message's state (`left`, `gone`, `withdrawn`), a repeat that crosses
  a try still on its way gets that try's answer, and `POST /v1/sessions/withdraw` gives up a message that was left.
  The node reports `says.outcomes` per session and a health problem when says keep failing. Apps no longer send
  `ifStatusChangedAt` with a say: a working session queues it, so the phone's "the chat has moved on" question is
  asked less.
- **The mark is the lit grid on a light tile again** (tile `#f6f7fa`, lit cells `#2f5fe0`, unlit `#cfdcfa`), in place
  of v0.4.12's dark tile: the site, the dashboard, the sign-in pages, the favicons and the iOS app icon.
- **An agent can show the person an image.** A line of an agent's message that is only a Markdown image with an
  absolute path, `![caption](/path/to/shot.png)`, is drawn as the image in the iOS app's chat (tap it to zoom).
  Devices read it with `GET /v1/sessions/image`: only a path the message shows, only PNG, JPEG, GIF or WebP up to
  20 MiB, under the same `read` check as the conversation. Nodes and the control plane both need this release.
- **The iOS app opens where you left it:** the same tab, and the session you were in.

## v0.4.12 (30 November 2026)

- **Fix: a say that didn't go in no longer blocks the next one.** When a session's turn ended while a say was being
  typed, the say was refused and its text stayed in the input box, so every later say was refused as "someone is
  typing". Now that case is an ordinary say, and a say that stops before Enter takes its own text back out.
- **The mark's blue is lighter and calmer** (`#7eb9e2` in place of `#4f7ff5`): the site, the dashboard, the sign-in
  pages, the favicons and the iOS app icon. Its shape is unchanged.

## v0.4.11 (30 November 2026)

- **Stop, queued messages and Send now.** A person can stop an agent's turn from anywhere, as Esc in its terminal would:
  `POST /v1/sessions/interrupt` (the phone's and pages chat's Stop button, checked as their `attach`) or `fleetlayer
  session interrupt` (a new verb, `interrupt`, from another node, asked for each press by default). It presses only
  while the agent works and shows its interrupt hint, never at a prompt, menu or while someone is typing, and answers
  once the session is idle, so a waiting message goes straight after. A say while Claude Code works now goes in and is
  queued by Claude Code, as what you type ahead in its terminal is; the queue shows on the session as `meta.queued`
  (followed in the transcript, typed in the terminal or sent through Fleetlayer, with who sent it). `POST
  /v1/sessions/send-now` and `fleetlayer session send-now` press Claude Code's send-now key (`ctrl+x ctrl+s`): running
  work goes to the background and Claude reads the queued message at once. [Harnesses](harnesses.md) says what each
  agent supports. A stored policy with its own `ask:` list doesn't ask for the new `interrupt`
  verb until you add it there (`- { who: "*", can: interrupt, for: once }`); Fleetlayer's default `ask:` does.
- **A person's own view of their fleet, kept on the control plane.** `GET` and `PUT /v1/me/view` keep an icon for a
  session (one or two characters or a named icon, with a background colour) and the person's own groups of sessions,
  the same on all their devices and readable only by them. A device's fleet carries it, so a change shows everywhere
  at once. Adds a table (`person_views`): back up the control plane's database before upgrading, as for any release
  with a migration.
- **A session's subagents, for a person's own device.** `GET /v1/sessions/subagents` lists the agents a Claude Code
  session started (what each was asked, its kind, when it began and last grew, whether it's finished), checked as the
  person's `read`; each one's conversation is the session's timeline with its `agentId`. Needs the node and its Claude
  Code plugin from this release.
- **Sign-in page: buttons look like buttons.** "Add this device" is a filled, full-width button, and the choices on
  the page are raised rows with an arrow.
- **Share a page with a link.** A Share button in a page's bar makes an unguessable link that anyone can open without
  signing in, for that one page and nothing else, with an optional expiry; turning it off stops the link at once. Shared
  pages are served by a listener of their own (`public:` in the pages plugin's config), which you put on the internet
  through a tunnel, with no scripts, no sign-in and `noindex`. Only a person signed in through Fleetlayer shares, as a
  `write` on the page, recorded in the audit log; agents can't. Links are kept hashed in the pages service's state
  folder. [Sharing a page with a link](plugins/pages.md#sharing-a-page-with-a-link)

## v0.4.10 (30 November 2026)

- **Capacity on macOS:** memory pressure `warn` makes a Mac busy, not strained: it's ordinary on a Mac in daily use, and
  it kept build queues that admit only busy machines from ever using a laptop. `critical` still counts.

- **Pages:** when page chats can't read the fleet from the control plane for two minutes, `/healthz` and the heartbeat
  say so, with the reason. Until now every session's chat just showed it as offline.
- **Shared browser: agents' tabs no longer vanish on forms.** Chrome takes the debugger away from a tab when another
  extension puts a frame in it, and 1Password's menu on a name or email field was one: the agent was told its tab had
  closed while the tab stayed open. The browser bridge now keeps password managers' menus out of agents' tabs
  (1Password, LastPass, Bitwarden), and tells the node about each tab Chrome takes away. The node then tells the agent
  to open the page again, or, when the person cancelled Chrome's debugging of the tab, to ask them before going on.
  The `tool.connections` reading counts the tabs taken away (`lostTabs`), and three in an hour turn the node's health
  red.

## v0.4.9 (30 November 2026)

- **Pages chat:** the session's status dot sits beside its name in the chat's header, with the status under the name.
- **A new Fleetlayer mark:** a 3×3 grid on a graphite tile, with the lit cells spelling F. It's in the site and docs
  headers, the dashboard and the sign-in pages, a full favicon set (SVG, 16 and 32 px PNG, `favicon.ico`, the 180 px
  apple-touch-icon) and the iOS app's icon. Every icon file is opaque, with no transparent pixel.
- **Pages:** a page that names no session (and wasn't pushed by one) says so in its problems box, where chat is on:
  nobody can chat about it until it names the session that made it.
- **What a person says arrives exactly as written.** The control plane no longer puts `From the Work tab:`, `From
  the phone:` or the like before it: it's the person's message, whichever app they wrote it in. `from` in
  `POST /v1/sessions/say` is accepted and ignored.

## v0.4.8 (30 November 2026)

- **The control plane says where its sign-in service is.** Set `signin: https://…` in `control.yaml` and
  `GET /.well-known/fleetlayer` (no token) answers `{"signin": "…"}`, so a phone app asks for one address, the
  control plane's. Without the setting the answer is `{}` and the app asks for the sign-in address as well.
- **The iOS app's first sources** (`apps/mobile/ios`): signing in with a passkey or a device token, Sessions with
  grouping and order, a session's conversation in three levels of detail, sending with an outbox, answering a
  session's question, and a lock on the app. Built for the simulator only so far.
- **Fleetlayer is open source under the Apache License 2.0,** all of it, from this release on.
- **The gateway** keeps a request's Host header when the client names it in `Connection`, so a service that serves
  several hosts (pages' apps) still sees which one was asked for, and sends `X-Forwarded-Proto: https` with
  `public_scheme: https` (it always said `http`).
- **Secrets on disk:** two writes of the same file at once no longer share one temporary file, so neither can leave
  the other's half-written copy; a value with `~` is quoted in env files, so a shell reading one doesn't expand it;
  and the file of trusted bundle sources is locked while it changes, so a plugin and `fleetlayer secrets unpin` can't
  lose each other's change.
- **The installer** matches the release's checksum line exactly instead of as a pattern.

## v0.4.7 (29 November 2026)

- **What a person says in a Claude Code session can have several lines.** `POST /v1/sessions/say` takes up to 200
  lines: the first is typed and read back, the rest go in as one bracketed paste, and one Enter submits once the
  input box reads back right. No line may start with `/` or `!`, and text that reorders or hides itself
  (bidirectional overrides, tags) is refused, in one line too. Session manager plugins gain a `paste` key step
  (`_fleetlayer.dev/session/keys`); herdr and tmux have it, and a plugin without it refuses the step, so only the
  first line is typed and then taken out again. Update nodes and their herdr or tmux plugin together to say several
  lines. A page's chat no longer lets a folder's name add lines to what a person says there.
- **A Mac with swap in use is no longer always critical.** macOS sizes its swap to what's in use, so the capacity
  plugin saw swap nearly 100% used and called the machine `critical`, and a lease kind that admits on its state never
  admitted. On macOS it now judges swap against physical memory (over half of RAM `busy`, more than all of it
  `strained`) and memory by the kernel's pressure level. Linux is unchanged.

- **A device follows the fleet without polling.** A device's `GET /v1/fleet` carries an `etag`, and
  `?unless=<etag>&wait=<seconds>` holds the request until that person's view of the fleet changes (a session's
  status, a node going offline, a summary, a mark from another of their devices).

## v0.4.6 (29 November 2026)

- **A person's own device can act as them, and only them.** A device token (`fld_…`) is added for someone who has
  just signed in (`POST /v1/signin/device`, for the sign-in service) or with `fleetlayer-control device add`, and
  removed one device at a time. With it a phone reads the fleet as that person may see it, says something in a
  session, answers a blocked prompt (`POST /v1/sessions/answer`), resumes a session, and keeps their read, unread and
  muted marks per session (`POST /v1/sessions/mark`). It can't name another person and reaches nothing else. The
  first part of the API for a phone app; see [the protocol](protocol.md), section 4.
- **A session's conversation as a timeline, the same for every harness.** `GET /v1/sessions/timeline` (a device
  token, checked as the person's `read`) gives a page of items: what a person typed, messages from other sessions,
  the agent's text and reasoning, each tool call with a one-line summary, how each call went, and notices (compacted,
  interrupted). Pages go backward from the newest and forward from where the app is, items have stable IDs, and
  `GET /v1/sessions/record` fetches the whole record behind one. The node that holds the transcript makes the items
  after redacting its secrets (a transcript read with `timeline: true`), from Claude Code's and Codex's transcripts
  and the copies the harness plugin writes for pi, Gemini CLI, Cursor and OpenCode (OpenCode's copy is written
  again as a message grows, so an app re-reads its last page instead of following it). Messages that reached Claude
  Code while it was working are in it: Claude Code keeps those as attachments, not as user records. Nodes need this
  version to serve it.
- **A transcript read always starts on a line (security fix).** A read from an offset inside a line returned the
  rest of that line redacted as a fragment, so a secret that straddled the offset could come back without its
  first characters, unredacted. Any caller allowed to read the transcript could ask for it. A read from inside a
  line now starts at the next line. Update nodes.
- **What a phone says is typed once.** `POST /v1/sessions/say` from a device takes `messageId` (a repeat with the
  same ID gets the first answer, and is never typed again when the first try's outcome isn't known) and
  `ifStatusChangedAt` (said only if the session hasn't taken a turn since the person wrote it). Migration 0038.
- **Sessions carry their place in the session manager's list.** `order` in a session's `fleetlayer.dev/session`
  metadata, from 0: an app can show sessions in the order herdr shows its tabs. herdr's adapter sets it.
- **An app on a person's device signs in at the sign-in service.** A client with `device: true` is a public client
  that may return to the app's own scheme, always takes the person's own passkey used in the last five minutes and
  their yes on a page that asks, and gets its device token in the token response. Off until you register such a client; see
  [fleetlayer-signin](plugins/signin.md#an-app-on-a-persons-own-device).
- **A started session keeps its messaging channel, and nobody hears it's gone when it isn't.** On a busy machine the
  harness (Claude Code) could list a new session before the session manager (herdr) tied its pane to it; when the
  two records merged, the merged one lost the harness's channel, so messages to it were refused (`-32010` with typing
  off), and its parent got a false "has gone" notice. The merge now keeps both halves in any order;
  `fleetlayer session start` finds the session through the harness when nothing else could be it and prints its ID,
  and refuses a second start of a tab that's still starting; a first prompt left unsent in Claude Code's input line
  (idle, no dialog, the line reading exactly as the prompt) gets one Enter after 20 seconds; harness plugins are read
  again every three minutes as a backstop; and a session counts as gone only when its session manager says it ended
  or it stays missing from a linked node's list for 30 seconds, checked again after a control plane restart. Upgrade
  nodes, their Claude Code plugin and the control plane: each alone fixes part of it.
- **The shared browser's tabs work in the background, and come to the front only on purpose.** With `--background`
  in the browser tool's arguments, agents' tabs open behind the tab you're in, and Chrome stays behind the app you're
  using. A hidden tab used to be useless to an agent (Chrome drops its clicks and keys), so the node's Chrome opener
  now starts a small bridge on each connection that turns on focus emulation for the session's tabs: clicks, typing
  and screenshots work there. The node adds a `browser_focus` tool that makes a session's current tab the one
  showing in its window, for when you asked to see or use it; with `window: true` Chrome also comes in front of your
  other apps (on a Mac). Nothing in Playwright MCP or its extension is changed. To get it: add
  `"--background"` to the tool's `args:` in node.yaml (the [browser guide](guides/browser.md)); the first connection
  after upgrading rewrites `~/.local/state/fleetlayer/open-chrome`.

## v0.4.5 (29 November 2026)

- **fleetlayer-spend reads the bills.** One plugin, on a billing node of its own, reads this month's spend and
  forecast from AWS Cost Explorer, DigitalOcean, OpenAI and Anthropic, estimates Hetzner Cloud from its servers and
  prices, and takes fixed amounts for bills with no API. Each account carries purpose tags (`agents`, `ci`,
  `production`...); the Capacity tab's spend groups and filters by tag and compares each tag with its budget
  ([`plugins/spend.md`](plugins/spend.md)).
- **Spend this month on the Capacity tab.** Each `spend.month` reading (from a plugin that reads a bill: AI extra
  usage, a cloud or hosting account) shows with its budget and where the month is heading, with totals per category
  and currency, to people allowed to read the node the bills are read on. The reading's format is in
  [`dashboard.md`](dashboard.md) for provider plugins.
- **Readings follow the access policy for people, with a delegate token.** `GET /v1/readings` with a delegate token
  and `Fleetlayer-Person` answers only readings from nodes that person may `read` (and, without the header, never
  `spend.*`), and the dashboard's Capacity and Readings pages ask as the signed-in person, saying how many machines
  they hid. People read what they own by default, admins included: give your nodes an owner (`fleetlayer-control node
  owner`) or share them with a rule so their figures show. With an admin or read token those pages show every reading
  except `spend.*`. A reading's time can no longer be set in the future.
- **Queue time and forecasts on the Capacity tab.** Each lease queue shows its last day: how many waited, the typical
  and longest wait, and the agent-hours lost to callers blocked on `--wait`, next to what one more slot would cost
  (`extra_capacity` on the kind). The capacity plugin keeps an hourly history and forecasts when each disk will fill
  at the last week's rate (a disk within three days of full makes its machine strained) and the week's memory peak.
- **Chat with the agent that made a page, from inside the page.** Select text on a page, choose "Chat about this",
  type and press Return: the agent gets your words with the quote and where it is in the file, makes the change, and
  answers in a sidebar beside the page. The sidebar shows whether the agent is idle, working or offline, and resumes a
  stopped session with its conversation. A page names its agent in its frontmatter (`session:`), and `fleetlayer pages
  push` records it by itself; agents answer with `fleetlayer pages reply` and read the chat with `fleetlayer pages
  chat`. Your words go in through say, as yours, so a requested change counts as yours; messages sent while the agent
  works wait and go when it's idle. Needs `control:` in the pages config (a new `speak` token, which only
  says, resumes and reads the fleet) and sign-in through Fleetlayer. In a space marked `untrusted`, a page's chat speaks
  only to sessions the space lists (`sessions:`) or that pushed the page. New in the control plane: the `speak` token
  scope (a migration rebuilds the tokens table), `POST /v1/sessions/resume` (a person resumes a session by its ID),
  `a page` as a place a person says something from, `link/pages_chat`, and a look-only access check of a person's
  `attach` on a session. [How](plugins/pages.md#chat)
- **Leases admit work by headroom.** A kind of lease can start its leases only while a machine has room: its state
  from the capacity plugin (ok or busy), memory free, on power, and the person away or asleep. So a laptop takes builds
  while it's idle and stops before it runs short. Losing room never ends a held lease: holders get one message to
  finish and release. `fleetlayer lease list`, refusals, the `lease.kind` reading and the Capacity tab say why a kind
  has no room. `fleetlayer lease acquire build-server --or laptop-build --wait` takes whichever starts first, so the
  laptop is extra room rather than another queue. The authority's node needs the `reading.subscribe` grant for it
  ([`plugins/leases.md`](plugins/leases.md)).
- **Pages: a replaced image shows up without a manual reload.** A page's links to its own files carry a version from
  each file's size and modification time (`img/a.jpg?v=…`), and a mock-up's frame one from its folder, so a screenshot
  replaced under the same name gets a new URL and the live page shows it instead of the browser's cached copy.
- When the control plane stops, every linked node is told it's restarting and reconnects at once. Now and then a node
  got a plain close instead and waited out its backoff.
- `fleetlayer move` with `FLEETLAYER_MOVE_SERVICES=process` says at once why the component stopped there (a port
  already taken, with the end of its log) instead of waiting out the health check.
- **tmux:** a session whose window closed while the plugin was looking ends as a closed tab, not as an agent that
  went back to its shell.

## v0.4.4 (29 November 2026)

- **A Capacity tab, and a plugin that measures every machine.** `fleetlayer-capacity` looks at a machine every 15
  seconds: CPU, memory, swap, Linux pressure stall information (or macOS memory pressure), local disks, power, and
  each Proxmox VM, LXC container, Docker container, Kubernetes pod group and Unix user's slice inside it. It decides one
  state (ok, busy, strained, critical) with the reasons in words and publishes it as a `capacity.host` reading. The
  dashboard's new Capacity tab shows every machine with what runs inside it, each Claude account's 5-hour and 7-day use
  with how much of the week is left, and the lease queues now. Run it on one node per machine
  ([`plugins/capacity.md`](plugins/capacity.md)).
- **Slack.** `fleetlayer-slack` joins your workspace as a bot, over Socket Mode (no public URL). A channel's messages
  become events on a Fleetlayer channel, so the agent that owns an alert hears it and answers in the thread; a mention
  of the bot in a channel you choose, or a direct message, goes to the session you chose as outside data that says who
  wrote it, and the agent answers in the thread through the plugin's tool (`post`, `thread`, `history`, `channels`).
  Slack users map to Fleetlayer people in its config, and with `tenant:` the access policy decides per person
  (`message` on `service:slack/<route>`). `fleetlayer-slack manifest` prints the link that creates the app from
  Fleetlayer's manifest in one click; `fleetlayer-slack check` checks the tokens and channels. Events are saved
  before Slack is told they arrived and read back after the connection was down; the plugin reports a refused token,
  a connection down for 2 minutes, a channel the bot isn't in and messages that stop getting through
  ([docs/plugins/slack.md](plugins/slack.md)).
- **Messages no longer end with a "Reply with: fleetlayer msg send …" line**, nor do parent notices: a message names
  its sender once as `<tab> (<node>)`, and you reply with `fleetlayer msg send --to '<tab>@<node>' "…"`.
  **Upgrading:** upgrade the control plane and every node together (`replyTo` leaves `link/send` and `link/deliver`).
- **Answers typed into a session** (a deck's or dashboard's `say`, `fleetlayer session command`) were refused on any
  idle Claude Code session showing a grey suggested prompt, as if someone were typing. The node reads the screen with
  its styles and leaves dim text out of the input box, before typing and on the check before Enter.
- **Rate limits on acting on sessions:** a try the node refuses as busy no longer counts, and past a limit the answer
  is 429 (`-32016`) instead of a 403 refusal.
- **Pages:** a table's text wraps to fit the page, and the table scrolls sideways only when it can't fit even wrapped.

## v0.4.3 (29 November 2026)

- **Messages travel in parts, and a Claude Code session sees the sender once.** The node that delivers a message
  writes its text: in Claude Code the sender is Claude Code's own label ("ci (laptop) via Fleetlayer"); typed into a
  terminal, as a started session's first prompt or through another agent's messaging, the text keeps its "Message
  from <sender> via Fleetlayer:" line. The reply line single-quotes the address, a message can't open or close Claude
  Code's message tags, and summaries keep who a message came from. **Upgrading:** upgrade the control plane and every
  node together; v0.4.2 and v0.4.3 nodes can't message each other.
- **Sessions know who started them, and tell them when they're done.** Every start, resume and handoff made by a
  session, a plugin or a shell records its parent: `fleetlayer fleet` says "started by planning@laptop", `fleetlayer
  fleet --tree` puts each session under its parent, and `/v1/fleet`, `--json`, the dashboard's Sessions page,
  `session.status` events and `fleetlayer transcript` show it. The session that started it gets one message from the
  child when it's done or gone, with its last message and summary quoted as outside data; `--notify blocked` also
  says when it waits on a prompt, `--no-notify` turns it off (`notify` for a plugin's start). The notice is decided as
  the child messaging its parent, and kept for catch-up. **Upgrading:** back up the control plane's database
  (migration 0034 runs on start); nodes record their own local starts once they're updated too.
- **Presence** notices a desk that stopped reporting: with the `fleet.query` grant, a desk whose node has been linked
  for 10 minutes without a report from its desk source is a problem in the authority's status (and its node's
  heartbeat), so a desk source that isn't running, or whose reports can't reach the authority, alerts.
- **Starting pi, OpenCode, Gemini CLI and Cursor sessions** (`fleetlayer session start --harness …`) works where herdr
  doesn't recognise their ready screen: after herdr stops waiting, its own view of the pane decides (the same agent,
  waiting for input), and herdr is given 30 seconds for them instead of 110.
- **herdr:** stock herdr 0.9.5 streams events again (the plugin subscribes to the events it knows instead of polling),
  and a closed tab ends the sessions in it that had no ID yet, which stayed listed as idle.
- `fleetlayer session close`, keys, screen reads and `fleetlayer attach` reach a session a harness plugin named by
  its pane (Gemini CLI in herdr), which failed with "isn't running in herdr".
- The harness plugins delete a trust file they leave empty.

## v0.4.2 (29 November 2026)

- **Upgrading:** back up the control plane's database (migrations 0031 to 0033 run on start). The first start
  deletes events older than 30 days (session status older than 7), in batches; set `event_days` in `control.yaml` to
  keep more.
- **Upgrading:** only the control plane publishes on the `session.status` and `access` channels now; nodes, plugins
  and webhooks are refused there. A read token reads every event body through the new events feed, so give one only to
  a service you'd trust with all of them.
- **Upgrading:** point liveness probes at the new `GET /livez`, which never touches the database; `/healthz` reports a
  busy database as degraded and fails only when it stays busy for over a minute. Before moving the Claude hub, upgrade
  its machine and let it publish once.
- **Upgrading:** a start's approval covers exactly that start (another folder, model or prompt asks again), and names
  with control or hidden characters are refused.
- **More agents** (`fleetlayer-harness`): pi, OpenCode, Gemini CLI and Cursor's CLI are listed, messaged, read and
  started like Claude Code, with transcripts and resume ([Harnesses](harnesses.md)). **tmux** (`fleetlayer-tmux`):
  agents in tmux panes are sessions like herdr's and Rex's, and `fleetlayer up` finds tmux by itself.
- **Presence** (`fleetlayer-presence`): whether you're at your desk, on your phone, away or asleep, so agents can skip
  background work nobody would read, with who sees it decided by the policy.
- **Events you can watch and read:** a `session.status` event each time a session starts working, goes idle,
  finishes, is blocked or goes away; `fleetlayer watch` tells your session once when something happens; and services
  read `GET /v1/events`. Plugins can subscribe to events (`event.subscribe`) and start sessions (`session.start`),
  each start decided by the policy, with `starts_per_hour` and `starts_per_day` limits.
- **A moved Claude hub keeps its identity:** nodes trust the hub's signing key, which moves with it, so `fleetlayer
  move hub` needs no manual step; `fleetlayer secrets unpin <bundle>` resets a wrong pin.
- Approval requests in plain words, shown first by the dashboard and `approvals list`. Leases count slots per value of
  a payload field (`per:`). GitHub events keep a commit status's context and state and a pull request's number.
- Fixes: sessions start on stock herdr; a link that died silently reconnects after 100 s; `fleetlayer up` on a node
  joined through a tunnel starts no control plane; reading and typing in Rex sessions through herdr-fleet; `~` in
  `claude_dir`; Matrix `history` honours its limit; `fleetlayer move` carries Matrix, 1Password, egress and dashboard
  state; no macOS prompt at every browser connection or cookie read; tmux before 3.3; fewer database writes on a slow
  disk.

## v0.4.1 (28 November 2026)

- **Upgrading:** migration 0030 runs on start, so back up the control plane's database first.
- **Upgrading:** `fleetlayer tools call` takes its JSON arguments as `--params '{…}'`. In v0.4.0 the `--json` flag
  clashed with the global flag and every call failed.
- **Upgrading:** for the new Services tab, give the sign-in plugin `grants: [reading.publish]` so its clients appear,
  and set `public_scheme: https` in `gateway.yaml` where a TLS proxy fronts the gateway.
- **Services in the dashboard:** a Services tab lists every web service the fleet runs, with links and health, plus
  outside links you add. Each viewer sees only what they may use.
- `fleetlayer session command <session> /compact` (or `/clear`) types an allowed slash command into an idle session.
  Each command is its own approval, asked once by default.
- A deck or the dashboard can type a signed-in person's one-line answer into a session as their own input (`say`). It
  needs that person's own token, is audited and rate-limited, and no agent or service can call it alone.
- Smaller fixes: a command whose output is closed early (`fleetlayer … | head`) exits quietly, and a build host can be
  limited to light commands such as `fmt`, `check` and `clippy`.

## v0.4.0 (28 November 2026)

- **Upgrading:** back up the control plane's database (migrations 0025 to 0029 run on start), and upgrade the control
  plane and every node together.
- **Upgrading:** sign-in has no admin pages any more. Deploy the dashboard in the same rollout, with a `delegate` token
  (`fleetlayer-control token add dashboard --scope delegate`) under a Unix user no agent can read, and set
  `dashboard:` in the sign-in settings.
- **Upgrading:** the control plane answers only `/v1/*`, `/healthz` and `/hooks/*`, so a proxy can send everything
  else on the same host to the dashboard.
- **Upgrading:** the dashboard reads `/v1/readings` and `/v1/tools`, which are new in v0.4.0. Against an older control
  plane, the parts that use them stay empty.
- **Upgrading:** a node older than v0.4.0 doesn't publish the `node.status` reading, so the dashboard shows its
  plugins as unknown until it's upgraded.
- **The dashboard** (`fleetlayer-dashboard`): one page for machines, sessions, events, access, readings, people, teams
  and rules. It acts as the signed-in person, and changing people asks for a passkey used in the last 10 minutes.
- **Leases** (`fleetlayer-leases`) and **shared commands**: `fleetlayer lease acquire|release|list` for build slots
  and approved claims, and `fleetlayer run <name>@<node>` to call a command another machine declares, decided by the
  access policy.
- **Channels and Matrix** (`fleetlayer-matrix`), **cookies through the browser** on macOS, **session handoffs**
  (`fleetlayer session handoff`) and **transcript search across nodes** (`fleetlayer transcript-search`).

## v0.3.16 (28 November 2026)

- Reading a huge transcript works: a line longer than a read comes back cut with a marker instead of an empty read.
  `fleetlayer transcript --types assistant,user` keeps only the conversation, and `--tail` returns the newest lines.
- A shared tool reached through `fleetlayer mcp` survives its machine restarting or sleeping, so a session no longer
  has to restart to get the shared browser back.
- **Upgrading:** the node serving the transcript and the calling machines need this version. Sessions pick up the
  bridge fix at their next start.

## v0.3.15 (28 November 2026)

- `fleetlayer transcript <tab>@<node>` works for a session on another node. The control plane refused it as an unknown
  method before.
- The Claude accounts plugin takes over a stale coordinator lock left by its previous process after a restart.
- Only the control plane and the nodes running the Claude accounts plugin need this release.

## v0.3.14 (28 November 2026)

- `fleetlayer transcript <session>` reads another session's transcript on any node the access policy lets you read,
  with delivered secrets redacted. Both nodes need v0.3.13 or later.
- Shared tools really start lazily: an idle session no longer starts its own Playwright process on the machine sharing
  the browser.

## v0.3.13 (28 November 2026)

- **Upgrading:** back up the control plane's database (migrations 0019 to 0024 run on start), and upgrade the control
  plane and every node together.
- **Upgrading:** binaries now live at one path, `~/.local/lib/fleetlayer/<binary>`, with the last two versions kept for
  going back. An old install moves itself the first time the new node starts.
- **Upgrading:** the control plane has a settings file, `control.yaml`. Run `fleetlayer up` once to create it, or pass
  `--config`. Shared tools now start at a session's first call; set `lazy: false` to keep the old behaviour.
- **Secrets per role** (`fleetlayer-1password`) and **network access per role** (`fleetlayer-egress`, Linux), both off
  until you turn them on. A node also scrubs every secret delivered to it from what it sends the rest of the fleet.
- **The MCP gate** checks every call to a fronted MCP server against the access policy, and **admin windows** give a
  role no rights until you start a timed window with `fleetlayer role activate`. The control plane and the
  gate's machine both need v0.3.13 or later.
- `fleetlayer move <piece> <machine>` moves any component to another machine and keeps its identities and keys.
- Every herdr on your phone (`herdr-fleet`), and sign-in is no longer experimental.

## v0.3.12 (27 November 2026)

- **Upgrading:** migration 0018 runs on start, so back up the control plane's database first.
- **Upgrading:** the control plane can read its policy files itself (`serve --policy-file`), reloading them when they
  change. If you load the policy with an init container, see "The access policy" in `deploy/README.md` to switch.
- **fleetlayer-scheduler:** a new plugin that sends a message to a session on a schedule. It needs
  `grants: [message.send]` in `node.yaml`.
- **fleetlayer-cookies:** a new plugin that shares a site's cookies from a browser on one machine with command-line
  tools on another, sealed to each target.
- Sign-in in front of any web app through forward-auth, and teams from your sign-in provider's groups (both
  experimental).
- `fleetlayer-control endpoint remove` and `endpoint rotate` for webhook endpoints, for example after a URL leaks.

## v0.3.11 (27 November 2026)

- **Upgrading:** the claude-code plugin now adds hooks to each user's `~/.claude/settings.json` and restores them every
  5 minutes. If a configuration tool manages that file, add the same entries there or set the plugin's `hooks: false`.
- **Upgrading:** two new policy verbs, `answer` and `close`, are asked by default. Grant them only to the one service
  that should answer prompts or close sessions, never on an untrusted agent's node.
- **Upgrading:** add `backchannel_logout_uri` to the hub's and pages' clients in the sign-in settings.
- **Blocked prompts as data:** a Claude Code session waiting on a question, permission prompt or plan approval shows
  it in the fleet API, and `fleetlayer session answer` types the answer in. `fleetlayer session close` is new too.
- Signing out reaches every service through OpenID Connect back-channel logout, with a sign-out-everywhere button.
- Webhook events never carry the endpoint's secret path. If an earlier version delivered a ping to an agent, rotate
  the endpoint's path.

## v0.3.10 (27 November 2026)

- The control plane no longer refuses requests while a read-only command such as `audit verify` reads its database.
  Released out of rhythm because this refused people's messages.
- Summaries stopped by a usage limit retry by themselves on another account.
- **Upgrading:** point the scheduled audit check at the new `GET /v1/audit/verify` with its own admin token, and point
  uptime checks at `/healthz?strict`.
- Plugins can report a problem, which shows in `fleetlayer status` and turns the node's health red.
- **Upgrading:** replacing a node's binaries closes open shared-tool connections, so sessions using the shared browser
  need an `/mcp` reconnect.

## v0.3.9 (27 November 2026)

- **Upgrading:** two plugins are renamed with no compatibility: `files` is now `file-sync` and `folders` is now
  `shared-folders`. Update `node.yaml`, policy rules and MCP configs with each node's upgrade.
- **Upgrading:** upgrade the control plane and sync targets before sync sources. Agent permission flags for sessions
  Fleetlayer starts come only from the target node's `harnesses:` settings.
- **Start and resume sessions anywhere** with `fleetlayer session start --on <node>` and `fleetlayer session resume`,
  and see what a session may use with `fleetlayer me`.
- **CI results without polling:** `fleetlayer subscribe ci --commit` after pushing.
- **Shared folders** (`fleetlayer-shared-folders`), **Rex support** (`fleetlayer-rex`) and **skills for agents**, which
  the node installs for Claude Code and Codex.
- The shared browser's `browser_close` closes your tabs.
- **Sign in with Fleetlayer:** the experimental `fleetlayer-signin`, an OpenID Connect provider with passkeys.
- macOS builds are signed and notarised. Smaller fixes: shared-tool calls time out instead of hanging, and the
  control plane exits within seconds on `SIGTERM`.

## v0.3.8 (27 November 2026)

- **Upgrading:** back up the control plane's database and upgrade it first. Migration 0014 runs and admits every
  enrolled node to a tenant, so nothing that worked stops.
- **Start on your laptop:** `fleetlayer up` installs and starts the control plane, a node and the gateway as user
  services, and `fleetlayer down` stops them.
- **fleetlayer-gateway:** every service at `http://<name>.localhost:7680` on this machine, with a status page.
- **Access control by tenant:** policies can name people, teams, roles, services, pages and apps. A fleet with no
  policy now asks before sensitive actions, as documented.
- **Apps in pages:** HTML and JavaScript on subdomains of their own, signed in through pages.
- Smaller fixes: a self-update repoints every binary, and heartbeat `token_file` paths with `~` work. Prerelease tags
  (with a `-`) are skipped by `install.sh` and auto-update.

## v0.3.7 (27 November 2026)

- **Pages** (`fleetlayer-pages`) ships in the release archives, the node image and `install.sh`. Pages are plain folders
  in a synced vault, live within a second of a file changing.
- Pages' `/healthz` and heartbeat fail when a space's folder can't be read, so a dropped share doesn't look empty.
- A node's last seen time in the control plane is refreshed after each answered ping.
- A first guide on backups.

## v0.3.6 (27 November 2026)

- **Upgrading:** back up the control plane's database and upgrade it first. Access decisions don't change.
- **People, tenants and teams** in the control plane, the first step of Fleetlayer sign-in. A `default` tenant with an
  `everyone` team is added and every existing node is admitted to it.
- Invites and recovery invites, and nodes owned by a person, a team or a tenant.
- New `fleetlayer-control` commands: `person`, `invite`, `team`, `tenant`, `agent` and `node add --owner`. They log to
  stderr, so printed tokens and codes stay separate from log lines.
- A first version of the pages plugin, in the source only.

## v0.3.5 (27 November 2026)

- **Upgrading:** upgrade the node that runs the Claude sign-in hub. Other nodes take only smaller fixes.
- The hub's page is redesigned: accounts as cards with their state, and sign-in and setup-token flows in step-by-step
  dialogs that can be cancelled and resumed.
- The hub checks that a setup token belongs to the account it's for, refuses one for a different account, and drops
  one later found to be wrong.
- The hub's page sends a strict Content-Security-Policy and refuses to be framed.

## v0.3.4 (27 November 2026)

- **Upgrading:** upgrade the control plane first, then nodes.
- `fleetlayer readings <kinds>` prints the newest readings of those kinds this node may read.
- `fleetlayer-claude-accounts`, a new binary, lists every account the hub manages with its usage windows, in a format
  CodexBar can read. It needs a control plane and hub of v0.3.4 or later.
- A self-installed node links binaries new in a release into `~/.local/bin` when it starts.

## v0.3.3 (26 November 2026)

- Writing a Claude token into a slot keeps the MCP servers' sign-ins stored beside it. MCP servers whose sign-ins were
  wiped by v0.3.1 or v0.3.2 need signing in again once.
- A node applies its last Claude account bundle again at every start, so a changed slot layout takes effect.
- Upgrade the nodes that run the Claude accounts plugin. The control plane is unchanged.

## v0.3.2 (26 November 2026)

- An urgent fix: setup tokens the hub read no longer carry the next line of the screen, which made them fail on every
  node.
- The hub checks each new token with one small request before keeping it.
- **Upgrading:** if v0.3.1 stored tokens, strip the trailing `Storethistokensecurely` from `hub.json` and
  `tokens.json`, or make each setup token again.

## v0.3.1 (26 November 2026)

- The hub's setup-token flow submits. Released out of rhythm because the broken flow blocked work.
- **Upgrading:** the hub now manages every Claude sign-in, and a node replaces a sign-in made by hand. Set
  `default_slot: false` on a node to leave `~/.claude` alone.
- Accounts number from 1 in the hub, matching every machine, and a Delete button signs an account out.
- A wrong session name gets its own error with suggestions, and a bare tab name resolves across the fleet when it's
  unique. Upgrade the control plane and nodes together for this.

## v0.3.0 (26 November 2026)

- **Upgrading:** back up the control plane's database. Migration 0012 adds the readings table.
- **Readings:** plugins publish small, newest-wins facts and subscribe to other nodes' readings, decided by the policy
  verbs `publish` and `subscribe`.
- The Claude accounts plugin writes setup tokens into account slots on each node and shares usage across the fleet.
- **The sign-in hub** runs on an always-on machine: you do every Claude sign-in from your own browser in its page, and
  it publishes the tokens to your nodes sealed. Setup is in `docs/plugins/claude-auth-manager.md`.

## v0.2.1 (26 November 2026)

- **Upgrading:** a security fix for nodes that share tools. Shared tools now run in an empty directory of their own,
  never the node's.
- `on_close` calls run one at a time, with `repeat:` until the first error, so a shared browser's tabs all close.
- The browser example in the getting-started guide shows the safe setup.

## v0.2.0 (26 November 2026)

- **Access control, version 2:** policy files compile to Cedar policies, so a deny always wins. Reading is a
  permission, and approvals are on by default (`ask: []` turns them off).
- A tamper-evident audit log of every decision, with `audit verify`, and `acl apply`, `explain`, `test` and `suggest`.
- Messages from agents that read untrusted input arrive labelled as outside data, and messages are rate-limited.
- **Shared tools:** per-tool allow and deny rules, tools gated by network, and `on_close:` calls.
- **Sealed sync** between nodes with a key per node, and the first part of the Claude accounts plugin.
- Summaries for other programs, a summaries feed and read-scoped API tokens. Self-update from releases and
  `install.sh`.

## v0.1.0 (26 November 2026)

- The first release: the node and the `fleetlayer` command line, the control plane with enrolment, node links, the
  fleet view and messages between machines.
- The herdr and Claude Code plugins, shared tools on another machine, and session summaries.
- Linux and macOS binaries from GitHub releases, with checksums and attestations.
