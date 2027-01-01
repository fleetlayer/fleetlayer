# Harnesses: Claude Code, Codex, pi, OpenCode, Antigravity CLI, Gemini CLI, Cursor, Aider

A harness is the agent program in a session: Claude Code, Codex, pi and the rest. Fleetlayer works with a session in
two layers:

- **The session manager** (herdr, tmux, Rex, herdr-core, Orca, T3 Code) knows where the session runs. Through it Fleetlayer lists the session
  with its status, opens and closes tabs, types into the terminal and shows the terminal elsewhere. That part works
  for every agent your session manager recognises.
- **A harness plugin** knows the agent from the inside. Through it a message arrives through the agent's own API
  instead of being typed into the person's terminal, Fleetlayer can read the transcript, see what the session waits on
  (a permission prompt, a question), and start or resume sessions with the right flags.

## What works with each

| Harness | Messages arrive | Status | Waiting on a person | Transcript | Start and resume | How |
|---|---|---|---|---|---|---|
| **Claude Code** | its own messaging channel | yes | permission prompts, questions and plans, answered from anywhere | yes, with subagents | yes, `--model`, `--effort` | `fleetlayer-claude-code`, Claude Code's hooks |
| **Codex** | its own API, through its app-server daemon, steered into a running turn | yes | approvals and questions, with their choices, answered from anywhere | yes (its rollout), with subagents | yes, `--model`, `--effort` | `fleetlayer-harness codex`, Codex's app-server daemon |
| **pi** | its own API (`sendUserMessage`), steered into a running turn | yes | an extension's dialogs (select, confirm, input), answered from anywhere | yes: the branch it's on, with its compactions | yes, `--model`, `--effort` (pi's thinking level) | `fleetlayer-harness pi`, a pi extension |
| **OpenCode** | its own API (`session.promptAsync`), shown in the TUI | yes | permissions (answered from anywhere, through its plugin API: allow once, always allow, reject) and questions (answered in its terminal), with the command | yes | yes, `--model` | `fleetlayer-harness opencode`, an OpenCode plugin |
| **Antigravity CLI** | through its Stop hook while it works; an idle session is typed into where the node allows typing, and otherwise keeps the message for its next turn; `agy-acp` takes messages at any time ([below](#how-each-is-reached)) | yes | from the screen | yes | yes, `--model`, `--effort` | `fleetlayer-harness agy`, agy's hooks |
| **Gemini CLI** (replaced by the Antigravity CLI) | not yet: Fleetlayer can't read its input box, so it doesn't type in ([below](#typing-a-message-in)) | yes | permission prompts, with the command | yes | yes, `--model` | `fleetlayer-harness gemini`, Gemini CLI's hooks |
| **Cursor's CLI** | not yet, as Gemini CLI | yes | from the screen | yes | yes, `--model` | `fleetlayer-harness cursor`, Cursor's hooks |
| **oh-my-pi** | not yet, as Gemini CLI | yes | from the screen | no | yes, `--model`, `--effort` | the session manager |
| **Aider** | not yet | not yet | not yet | not yet | not yet | see [below](#aider) |

"Status" is working, idle, done or blocked, from the session manager (herdr reads it off the screen or from the
agent's own integration). For Codex the agent's own app-server says whether it works, and that wins over the screen,
except for a prompt the screen shows. Answering a blocked prompt from elsewhere (`fleetlayer session answer`) works for Claude
Code, pi and Codex, and for OpenCode's permission prompts; for the others you see what it waits on and answer in the
terminal, or from anywhere with `fleetlayer attach`.

A start-up screen that waits for a person shows as blocked, with a `startup` prompt answered in the terminal: Claude
Code's first-run setup, its sign-in and its folder trust, Codex's "Hooks need review" (a hook new or changed since it was trusted), its folder access
question, its sign-in and its "Update available" prompt, and
Gemini CLI's sign-in and folder trust questions. `fleetlayer session start` that finds one fails with which screen and what to do,
leaving the tab open for it. A start, resume or restart passes Codex `-c check_for_update_on_startup=false`, so Codex's own update
prompt doesn't stop it; Codex still updates as it's set to (`codex update`). A tool that resumes Codex on its own (a
session manager restoring its panes) doesn't pass it: set `check_for_update_on_startup = false` in `~/.codex/config.toml`
on a machine whose agents run unattended. Codex 0.177.1 also opens its status panel when it starts, though nothing asked for it:
a start or resume closes it with Esc, once, before any prompt goes in. Both checks read the session's screen through
its pane until the harness plugin lists it, which can take a while for a long Codex thread.

A Claude Code session starts and resumes on the account with the most room, by the newest usage readings, when the
node runs ai-auth ([Claude accounts](guides/ai-accounts.md)): the node passes that account to the agent as it opens
the tab, so its first request never meets a spent account's limit. The account rotator still moves it later.

Claude Code's usage-limit menu ("You've hit your weekly limit · resets …", then "Stop and wait for limit to reset" or
"Wait here, then continue automatically") shows as a question with those two options and the limit as its warning,
answered from anywhere like any other. An option that spends money ("Add funds", extra usage, an upgrade) is never
offered. When another account has room, the node doesn't wait for anyone: it counts the session's account spent, takes
the menu down, closes the session and resumes it by its ID on that account, with a line telling it to carry on. A
resume that fails is tried once more 15 seconds later. If that fails too, the session stays closed, and the node
publishes `accounts.resume_failed` on the `accounts` channel as trouble, so a subscriber or the fleet's trouble
fallback hears it. It names the session and gives the command that resumes it (`fleetlayer session resume <id>`). It
moves a session once in 30 minutes. With no account left with room, the session waits on the menu and the node tries
again every five minutes. That menu isn't a Needs you item and sends no notification: Overview and Sessions say when
usage is back ([When every account is spent](usage.md#when-every-account-is-spent)). Just after the node
restarts, the account plugin doesn't know which account each session is on until the session registers again. A menu
that was already up then waits up to three minutes for that before the session moves, because without its account the
node can't tell a stale menu from a fresh one. A menu that first
showed before the account's limit reset is stale. If a reading taken since shows the account has room again, the node
doesn't count it spent. It picks "Stop and wait" to take the menu down, and tells the session to carry on where it is.
The node also reads when the menu says its limit resets. A menu whose reset time is none of the session's account's
reset times was drawn for another account, so the session's account isn't counted spent, and the session moves to the
account with the most room. A menu already up when the node starts has no known first-shown time: the node doesn't
take it for one that just appeared. A resumed session
can also reopen on the menu its last turn ended at, often stale by then: the start picks "Stop and wait", which only
takes the menu down, and the session takes its first prompt. A big old session can also open on Claude Code's question
of how to resume it ("Resume from summary" or "Resume full session as-is"): the start picks the summary, the cheaper
choice Claude Code recommends, and the first prompt goes in once the session takes input.

Each session says what Fleetlayer can do with it in its `capabilities` ([protocol](protocol.md#what-a-session-can-do-capabilities)):
whether a person's message can be typed in (with several lines, with pictures, and what happens while it works), its
queue, Stop, its prompts and whether they can be answered, slash commands, subagents, its transcript and the MCP
tools. The node works it out from the harness plugin, the session manager and its own config, and the apps and the
dashboard read it instead of assuming Claude Code. A person's message from the phone or a page reaches Claude Code
(typed into its input box), pi and Codex (through their own API, as the person's message, with its pictures attached). The
node reads only the input boxes of Claude Code and Codex, so it can't check what it would type into another agent
before pressing Enter: in the others, type in the terminal or with `fleetlayer attach`.

### Typing ahead, Stop and Send now

Each agent handles a message that arrives while it works in its own way, and Fleetlayer uses what each has. Stop
(`fleetlayer session interrupt`, the Stop button) presses the agent's own interrupt key, only while it shows that key
on screen. A say while the agent works goes in only where the agent queues it; elsewhere it waits until the agent is
idle. Send now presses Claude Code's send-now key, and steers what waits in Codex's daemon queue into its turn.
When a stop puts the message Claude Code was answering back in its input box, Fleetlayer clears it, so the next
message isn't held up; text someone typed in the terminal is left alone, and the phone's Clear empties it on request.

| Harness | Message while it works | Stop | Send now | Queued messages shown | Edit a queued message |
|---|---|---|---|---|---|
| **Claude Code** | queued, taken in at the next tool result or the turn's end | Esc (`esc to interrupt`); what's queued is read at once | `ctrl+x ctrl+s` (also `ctrl+enter`): running work goes to the background | yes, from its transcript (`meta.queued`) | yes: Up takes the whole queue into the box, and the others are typed back in |
| **Codex** | steered into the running turn through its daemon (`turn/steer`), as its Enter does | through its daemon (`turn/interrupt`), with or without a pane; without the plugin, Esc (`esc to interrupt`) | steers what waits in its daemon's queue into the running turn (`thread/queue/delete`, then `turn/steer`; a new turn if it ended meanwhile) | what other clients (the Codex app) put in its daemon's queue (`thread/queue/list`, `meta.queued`); never its TUI's Tab queue, which only the TUI holds | no: a say steers, so none of a person's Fleetlayer messages waits there |
| **pi** | its own API steers it, a person's message too: taken in after the tool calls running now | Esc (`esc to interrupt`); queued messages go back to its editor | none | yes, from its extension (`meta.queued`) | no: pi's extension API can't change its queue |
| **OpenCode** | its own API (messages from sessions); a person's waits until idle | Esc twice (`esc interrupt`); queued prompts stay parked | none (Enter on an empty prompt steers the first queued one) | yes, from its plugin (`meta.queued`): the messages that came while it worked, until the next answer takes them in | no |
| **Antigravity CLI** | kept, and handed over by its Stop hook when the turn ends | Esc (`esc to cancel`) | none | yes, from its plugin (`meta.queued`): what waits for the Stop hook | no |
| **Gemini CLI** | waits until idle (in its terminal, Enter queues) | Esc (`esc to cancel`); the queue is kept and sent when idle | none | no: it shows only in its terminal ("Queued (press ↑ to edit)"); no hook or file has it until it runs | no |
| **Cursor, oh-my-pi** | waits until idle | Esc, where its screen offers it | none | no | no |

Any agent that can run a shell command can also use Fleetlayer itself, whatever its harness: `fleetlayer msg send`,
`fleetlayer mcp browser@laptop`, `fleetlayer secrets run`, pages. The table is about what Fleetlayer can see and do *to*
a session.

Codex has two queues. Its daemon keeps one per thread, which any client can read and change, and the plugin reports
it. Its TUI keeps the messages typed with Tab to itself, out of the daemon's reach, so nothing outside that terminal can
see them: they show only on its screen. Each queue ignores the other, so the TUI doesn't draw what waits in the
daemon's queue either.

### Fleetlayer's tools as MCP tools

A session the node starts or resumes gets Fleetlayer's own MCP tools (messages, sessions, transcripts, watches,
leases: [MCP tools](mcp.md)) where its harness takes an MCP server for one session from the command line, added to the
person's own servers and never written into their config.

| Harness | Gets the tools | How |
|---|---|---|
| **Claude Code** | yes | `--mcp-config` with the server inline, on every start and resume (a resume doesn't keep it) |
| **Codex** | yes | with its plugin, the start creates the thread through Codex's daemon with the server in its config (`FLEETLAYER_SESSION_ID` names the session, since the daemon starts it without the tab's environment) and opens it with `codex resume <id>`; a resume first gives the thread the server again through the daemon (`thread/resume` with it in the config: Codex keeps a thread's config only while its daemon runs), since a `-c` flag would take Codex off its daemon. Without the plugin: `-c mcp_servers.fleetlayer.command=…`, `.args`, `.env_vars` and `.tool_timeout_sec=900`, on every start and resume |
| **OpenCode** | not yet | it takes servers from the `OPENCODE_CONFIG_CONTENT` environment variable, which a start can't set yet |
| **pi** | yes | `-e` with a small extension the node writes (`~/.local/state/fleetlayer/harness/pi-mcp.ts`) that calls `registerMcpServer` and passes on the session's address and the node's socket (pi gives a server only a minimal environment), on every start and resume |
| **oh-my-pi** | not yet | a plugin folder with a `.mcp.json` (`omp --plugin-dir <folder>`) |
| **Antigravity CLI** | no | no flag adds a server for one session; add `fleetlayer mcp serve` to `~/.gemini/config/mcp_config.json` yourself |
| **Gemini CLI** | no | no flag or variable adds a server for one session; add `fleetlayer mcp serve` to its settings yourself |
| **Cursor's CLI** | no | no flag or variable adds a server for one session |

A session herdr brings back by itself after a restart, or one resumed by hand, doesn't get the server: resume through
Fleetlayer to keep it. A session you start yourself gets the tools once you add the server to the agent's own config: `claude mcp add
fleetlayer -- fleetlayer mcp serve`, or the same command in any agent's MCP settings. `mcp_server: false` in node.yaml
stops the node adding it.

## Setting them up

`fleetlayer up` adds a plugin for each harness it finds installed. To add one by hand, put it in
`~/.config/fleetlayer/node.yaml` and restart the node:

```yaml
plugins:
  - name: pi
    command: fleetlayer-harness
    args: [pi]
    grants: [reading.publish]   # its accounts' token counts
  - name: codex
    command: fleetlayer-harness
    args: [codex]
    grants: [reading.publish]   # its account's usage and token counts
  - name: opencode
    command: fleetlayer-harness
    args: [opencode]
  - name: agy
    command: fleetlayer-harness
    args: [agy]
    grants: [reading.publish]   # its account's usage
  - name: gemini
    command: fleetlayer-harness
    args: [gemini]
  - name: cursor
    command: fleetlayer-harness
    args: [cursor]
```

Each is its own plugin process; add only the harnesses you use. A machine that runs sessions of a harness without
its plugin says so: its health names the missing plugin, so the Machines page shows it, and each such session
explains it in the phone app and on the dashboard. Without the plugin, Fleetlayer can't read the session's transcript,
get messages to it through the agent's own channel, or answer its approvals from elsewhere. What each one installs, and how to take it out
again, is on each one's page: [pi](plugins/pi.md), [Codex](plugins/codex.md), [OpenCode](plugins/opencode.md),
[Antigravity CLI](plugins/agy.md), [Gemini CLI](plugins/gemini.md) and [Cursor](plugins/cursor.md). Start a session with one:

```sh
fleetlayer session start --tab review --cwd ~/src/app --harness opencode --model anthropic/claude-sonnet-5-5 --prompt "…"
fleetlayer session start --tab notes --cwd ~/src/app --harness pi --model sonnet --effort high
fleetlayer session resume <session-id>      # finds the harness, folder and old tab name itself
```

A start may name only a harness the target node offers (`fleetlayer me` lists them); any other name is refused with
the list, whoever asks (an agent, a subscription, a handoff or a person's app), since a session manager runs the
harness's name as a program and the node finds its arguments by that name. A node offers the harnesses its harness
plugins speak for (Claude Code's plugin: `claude`) and, with herdr, every agent kind herdr itself starts (`codex`,
`gemini`, `pi` and the rest, read from `herdr agent start --help`, so they follow herdr's version). tmux and Rex add
none of their own: they run the name they're given, so there a start names only what a harness plugin offers.

The node adds the arguments you give each harness in `harnesses:` in `node.yaml` (a permission mode, say), then the
session's name and the session to resume. With herdr, the agent must be one herdr can start (`herdr tab create --agent
<harness>`).

The apps' New Session offers only the harnesses installed on the machine. A herdr agent kind is offered when its
program is on the node's `PATH`, in the places installers usually put one (`~/.local/bin`, `~/.bun/bin`, npm's and nvm's
global folders, `~/.cargo/bin`, mise's shims, Homebrew), or named under `harnesses:` in `node.yaml`. A start can still
name a kind that isn't found (`fleetlayer session start --harness`), since a program can live somewhere else. Name it
under `harnesses:` (even with nothing set, `gemini: {}`) to offer it in the apps too.

### Typing a message in

A session with no messaging channel can still get a message typed into its terminal's input box. Fleetlayer types
only into a box it can read: Claude Code's and the Antigravity CLI's. Before it types, it reads the box. When the
person has text there, or a menu or prompt covers the box, the message is held and the sender hears that it is.
The node looks again every few seconds and types the held messages in once the box is empty. After typing, it reads
the box back and presses Enter only when the box holds exactly the message. If anything else shows up there (someone
started typing in the same moment), it takes its own text back out and holds the message. A held message is kept
until it goes in, across node restarts too.

In a harness whose box Fleetlayer can't read (Gemini CLI, Cursor's CLI, oh-my-pi, Codex without its daemon), a
message with no channel isn't delivered, and the sender is told why.

This is how it works in herdr, tmux and Rex, whose plugins read the screen and press keys for the node. Orca, T3 Code
and herdr-core deliver a message through their own API instead ([Orca](plugins/orca.md), [T3 Code](plugins/t3code.md),
[herdr-core](plugins/herdr-core.md)). herdr-core waits for an unsent draft only until 60 seconds after the last key.

A machine where people work in the agents' tabs may turn typing off altogether (`typing_fallback: false`), so a
message to a session with no messaging channel fails. A harness's `typing:` overrides that for its own sessions,
either way:

```yaml
typing_fallback: false
harnesses:
  agy:
    typing: true    # no messaging channel yet: type messages in
```

### Changing a running session's model

Each Claude Code session says which model it's on (`Opus 5.5`), in the phone app, on its page in the dashboard, in
`--json` from `fleetlayer sessions`, `fleet` and `find` (`model`) and in `--raw` (`meta.model`), and it follows a change you make in its terminal. You can move a running
session to another model from the phone (its … menu, Model) or the dashboard (Details on its page, Model): for when
one model's limits run low and another has plenty left. It works while the session is idle and while it's working
(the reply being written finishes on the model it started on), and it changes that session only: the default for new
sessions stays as it is. When Fleetlayer itself closes and resumes that session later (a restart, a move to another
account), it comes back on the model you chose, unless you've changed it again in its terminal since. An agent can
do it too, with `fleetlayer session model review@server opus`: a coordinator moving its sessions off a model whose
limits are running out, say. The access policy decides that as a close of the session, so a session's starter and
whoever may close it may move it (asked first under the default policy). To move several at once, or every session
on a model, use the dashboard's Sessions page: its Models tab counts the sessions on each model beside each account's
allowance for it, and Change settings moves the ones you tick ([Dashboard](dashboard.md#the-pages)). How it's done, and what it won't do for
you, is in [Driving Claude Code](guides/driving-claude-code.md#changing-a-sessions-model). Other harnesses: start or
resume the session with another model.

### Models and presets

New Session's Model menu lists the models a harness may choose: Claude Code's `opus`, `fable`, `sonnet` and `haiku`,
which always mean its newest of each kind, or the list you give a harness in `node.yaml`. Other… types any other name. A
harness with no list gets a text field.

A preset is a named way to start a session, with its harness, model, effort and extra arguments. The apps offer each
machine's presets, and its harness and model come with it:

```yaml
harnesses:
  claude:
    args: [--permission-mode, auto]
  codex:
    models: [gpt-6, gpt-6-mini]
presets:
  - name: Long review
    harness: claude
    model: opus
    effort: high
    args: [--append-system-prompt, "Review only: don't change files."]
```

A preset's `args` come after the harness's own and before Fleetlayer's, and stay on the machine: the apps see its name,
harness, model and effort. A harness whose sessions its plugin makes (Codex, through its daemon) takes a preset's model
and effort but not its `args`, which only reach a command line.

## How each is reached

**pi.** The plugin installs a small extension (`~/.pi/agent/extensions/fleetlayer.ts`). Inside each pi process it
opens a Unix socket that only your user can use, and the plugin delivers a message through pi's
`sendUserMessage`: as a new turn when pi is idle, steered into the turn when it's working. A person's message from the
phone or a page goes the same way, as their own user message with any pictures attached as images (a retry of the same
message is taken once), and doesn't touch what someone may be typing in pi's editor. The extension also takes over
the dialogs pi's extensions show (`select`, `confirm`, `input`): each shows as a prompt with its choices (a confirm as
a permission, Yes or No; an input takes free text), and an answer from Fleetlayer closes pi's dialog and hands the
extension the choice, as picking it in the terminal would. Whichever answers first wins. An editor or custom screen
shows as waiting, to answer in the terminal. If a pi version doesn't let the extension take over its dialogs, they
still show, without choices, and the plugin's status says so. A pi started before the extension was updated takes
neither until it restarts. It also follows what pi queues while it works (typed ahead, steered in, a follow-up),
shown on the session until pi takes each in, and reports a prompt typed in pi's own terminal as the person's turn.
It publishes the token counts and cost of pi's sessions per provider and model (`pi.tokens`; pi has no rate-limit
windows to report). Transcripts come from pi's own session files. pi keeps a session as a tree (going back to an earlier point with
`/tree` or a fork leaves the other branch in the same file), so Fleetlayer shows the branch the session is on now, as
pi does, with a line where it went back, and a compaction where it happened. Tested with pi 1.7
(`@earendil-works/pi-coding-agent`; earlier releases were `@mariozechner/pi-coding-agent`), with an end-to-end check
in `plugins/harness/e2e/pi/run`.

**Codex.** Codex 0.172 runs its agent in a shared app-server daemon of your Unix user; its TUI is a client of that
daemon, over a socket only you can open (`~/.codex/app-server-control/app-server-control.sock`). The plugin installs
nothing: it attaches to the same daemon as one more client (never a daemon of another user), follows your threads, and
through Codex's own API:

- shows each thread's status and what it waits on: a command or a file change to approve (with the command; Yes or No,
  the choices the TUI always has; its others, such as "don't ask again", stay in the TUI) or a question with its options. These are human approvals, so the
  plugin says it shows them (`requiredHumanApproval`), and an answer from your phone, a page or `fleetlayer session
  answer` is yours, through the same path and policy as Claude Code's permission prompts. Whichever answers first,
  Fleetlayer or the TUI, wins. MCP tools' approvals and MCP servers' forms and links are answered the same way; wider
  permission grants and device checks show, to answer in Codex;
- takes your words (and pictures) as a new turn when it's idle, steered into the running turn when it works, and
  delivers other sessions' messages the same way;
- stops a running turn (Stop, `fleetlayer session interrupt`) through the daemon, so it works even for a thread no
  pane is known to show;
- reports a prompt typed in the TUI as your turn, and hands the node Codex's own rollout as the transcript;
- publishes the account's usage (`codex.usage`: its 5-hour and weekly windows, the plan) and its token counts
  (`codex.tokens`), like Claude accounts' usage, for the usage views and their history.

A session Fleetlayer starts is created through the daemon and opened with `codex resume <id> --remote unix://`, so it's
tied to its tab from the start, and the TUI always joins the daemon. Left to find the daemon itself, a TUI whose quick
check of the socket timed out (the daemon busy starting other threads, or a TUI of another version) would run an
embedded server of its own, which can't write a thread the daemon holds: the tab said "This conversation is open in
another app" and took no input. Pointed at the daemon, a TUI that can't reach it says so and exits. Its first prompt (`--prompt`, on a start or a resume) goes in through the daemon too, once the
session is listed, rather than typed into the pane, where a screen Codex shows first would swallow it. One you start yourself is tied to its tab only when nothing else could be meant (one Codex pane
and one active thread in that folder); otherwise it shows as a session of its own, which you can still message and
answer, beside the pane. A Codex started by hand without the daemon is listed too, from the rollout file it holds
open ([Codex](plugins/codex.md)). herdr's own Codex integration can't tell which thread a pane shows since Codex moved to its
daemon, and it stops each new Codex TUI at a "hooks need review" screen until you trust its hook once. Codex keeps
threads loaded after their TUI closes. The plugin lists a thread that a running Codex TUI shows (`codex resume
<id>`, as every Fleetlayer start and resume opens it), however long it has been quiet. Otherwise it lists only threads
with activity in the last 12 hours or a prompt waiting. A thread resumed through Fleetlayer is listed straight away. Tested with Codex 0.172, with an end-to-end check in `plugins/harness/e2e/codex/run`. Before a start, the harness plugin trusts the folder in Codex's `config.toml`, as it
does for the other agents, so a new folder doesn't stop at Codex's "Folder access" question.

**OpenCode.** The plugin installs an OpenCode plugin (`~/.config/opencode/plugins/fleetlayer.js`) that does the same
inside each OpenCode process, through OpenCode's own `session.promptAsync`, so the message appears in the TUI like any
other. It reports permission requests (with the command) and questions as they happen. OpenCode makes a session only
at its first prompt, and its TUI takes no prompt from a plugin, so a message to an OpenCode tab that hasn't had one
yet isn't delivered (Fleetlayer can't read OpenCode's input box to type it in safely); every message after that
arrives through the API. OpenCode keeps sessions in
SQLite; the plugin reads them with `opencode export`. Tested with OpenCode 1.19; OpenCode 2 (in beta) has a new plugin
API that the shim doesn't speak yet.

**Antigravity CLI.** agy is Google's agent CLI, and it replaces Gemini CLI. The plugin adds a set of hooks to
`~/.gemini/config/hooks.json`: they report each conversation, its folder, its turns and its transcript. agy takes no
message from outside its terminal, but its Stop hook can tell it to carry on. So a message that comes while it works
is kept and handed over when the turn ends, and agy answers it in the same turn. A message to an idle session is typed
in to wake it where the node allows typing for agy, once its input box is empty ([below](#typing-a-message-in)); where
it doesn't, the message is kept for that session's next
turn, and the sender is told so. For sessions that must take messages at
any time, run agy through the [ACP plugin](plugins/acp.md) (`agy-acp`, below): `agy --conversation <id>` opens such a
conversation in agy's terminal later. The plugin also reads agy's quotas (`agy usage`) into an `agy.usage` reading.

**Gemini CLI.** Google is replacing Gemini CLI with the Antigravity CLI. The plugin keeps working for people still on
it. Gemini CLI has hooks like Claude Code's, and the plugin adds a few to `~/.gemini/settings.json`:
they report each session, its transcript and its permission prompts. Gemini CLI takes no message into a running
session from outside, and Fleetlayer can't read its input box to type a message in safely, so messages don't reach
it yet. herdr doesn't recognise Gemini CLI's process on every system
(it runs as `node`), and then shows no agent in that pane at all. For such a pane the hooks report the session's state
to herdr through herdr's own reporting API (`herdr pane report-agent`), so the person's sidebar shows it working,
idle or blocked and Fleetlayer lists it under its own ID.

**Cursor's CLI.** Cursor's hooks (`~/.cursor/hooks.json`) report each session and its transcript. Like Gemini CLI it
takes no message from outside, and its input box isn't one Fleetlayer reads, so messages don't reach it yet. Cursor's CLI is closed source; the plugin uses only its
documented hooks and the files it documents.

### ACP

Fleetlayer's plugin protocol is built on the [Agent Client Protocol](https://agentclientprotocol.com), and OpenCode
(`opencode acp`), the Antigravity CLI (`agy acp`), Gemini CLI (`gemini --acp`), Cursor's CLI (`agent acp`) and oh-my-pi (`omp acp`) all speak it as
agents. ACP gives a session to the program that started it, over that program's stdin: it can't reach a session a
person runs in their terminal. So ACP fits sessions with no terminal at all, started and driven by the node itself:
that's the [ACP plugin](plugins/acp.md), which runs any such agent as a session (`--harness gemini-acp`), in a host
that outlives the node, with messages, a queue, Stop, Send now, permission prompts and a transcript. It's a choice per
start or per machine; the agents' terminal sessions keep working through their own plugins. Sessions stored that way
stay the harness's own: the Antigravity CLI, Gemini CLI and OpenCode resume them in their TUI.

### Aider

Aider has no session IDs, no way to take a message into a running session and no hooks (only a bell or a command
when it wants input), and its last release was in February 2026. herdr doesn't recognise it either; the tmux and Rex
plugins list an Aider pane as a session with its status unknown, and type nothing into it. A plugin would
need a wrapper that starts Aider with a chat history file per session and reports its state to the session manager.
Not planned until someone asks.

## Licences

Fleetlayer's plugins use each harness's public interfaces only: its CLI flags, hooks, plugin or extension API and the
files it documents. pi, OpenCode and oh-my-pi are MIT, Gemini CLI and Aider Apache-2.0, Codex Apache-2.0; the Antigravity
CLI, Claude Code and Cursor's CLI are closed source.
