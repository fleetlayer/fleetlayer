# Watch, steer and message your agents

Once a few machines are linked, the agents spread out. One works on a branch on the laptop, two more run on a server,
and a triage agent reads email under its own user. Each runs in its own terminal tab, in its own session manager, and
checking on them means remembering where each one lives and logging in to look.

You direct the agents and they do the work. Fleetlayer gives both of you the same handful of commands, which work
the same from any machine in the fleet:

- **`fleetlayer fleet`** lists every machine and session, with a one-line summary of what each is doing. You glance
  at it; an agent reads it with `--json` to find the session it should talk to.
- **`fleetlayer attach <tab>@<node>`** shows a session's terminal on yours. This one is for you: watching an agent at
  work, or stepping in to answer a prompt.
- **`fleetlayer msg send`** puts a message in front of a session. Agents use it to report to each other and hand work
  on; you use it to give an agent its next job without opening its tab.
- **`fleetlayer session start`** opens a new agent session on any machine, with its first prompt, and **`fleetlayer
  session resume`** brings a stored one back. An agent hands a side job to a fresh session this way.
- **`fleetlayer session answer`** answers the prompt a session is blocked on without attaching to it. **`fleetlayer
  session close`** closes a session's tab, **`fleetlayer session command`** types an allowed slash command
  (`/compact`, `/clear`) into an idle session, **`fleetlayer session model`** moves a running Claude Code session to
  another model for that session only, and **`fleetlayer session handoff`** moves a session's work to a new
  session, usually on another machine, with a note on where things stand. **`fleetlayer session restart`** closes a
  session and resumes it in place, so it picks up an upgrade or a new MCP server.
- **`fleetlayer ask`** lets an agent ask you something and carry on working. The question waits on its session in the
  dashboard and the phone app, and your answer comes back to the agent as a message.
- **`fleetlayer summaries`** searches what every session has done, hour by hour. Ask your agent "what happened with the
  login bug yesterday" and this is what it runs.
- **`fleetlayer subscribe`** routes webhooks (CI results, alerts) to the session that owns the work. The agent working
  on a branch subscribes itself. **`fleetlayer events`** lists the events that couldn't reach a session (it was
  offline, or waiting on a person) since it last asked.

Steps only you can do, such as approving a request, are marked as such.

This guide assumes nodes linked to a control plane, as in [the ten-minute walkthrough](../walkthrough.md) or
[Start on your laptop](laptop.md). The examples use `planning@laptop` and `infra@server`.

## 1. See what's running

`fleetlayer sessions` lists the sessions on this machine's node:

```sh
fleetlayer sessions
```

```text
planning@laptop          claude   working              3f2a9c1e-…
docs@laptop              codex    done                 8b71d0aa-…
```

The columns are the session's address (its tab name in the session manager, then the node), the harness (`claude`,
`codex`), its status, `ended` for a session that has stopped (shown only with `--all`), and the session ID. The
statuses:

- **`working`:** the agent is in the middle of a turn.
- **`done`:** it finished a turn and nobody has looked at it yet.
- **`idle`:** it's waiting for input, and you've seen its last turn.
- **`blocked`:** it's waiting on a person: a permission prompt or a question.
- **`unknown`:** the session manager can't tell.

`fleetlayer fleet` asks the control plane instead, and shows every node:

```sh
fleetlayer fleet
```

```text
laptop (macbook, online)
  planning@laptop          claude   working  Moving the billing tests onto the new fixtures.
server (server, online)
  infra@server             claude   blocked  Waiting for approval to restart the database.
```

Each node line gives its name, its machine and whether it's linked now. The last column of each session is the
one-line summary of its latest activity, written by the summaries plugin (step 4). Without that plugin, it's empty.

Both commands take `--json` for the whole record. That's what agents read: tell an agent to find "the session working
on billing" and it looks there.

### Unsent text in a session's input line

Each record's `input` says what the session's input line holds: `draft` when someone typed text there and hasn't sent
it, `suggestion` when only Claude Code's grey suggestion shows, `empty`, or `unknown` (another agent, whose line isn't
read, or a menu drawn over it). In the plain list, a session with a draft says `draft` where `ended` would go. The node
reads each Claude Code session's screen with its styles about every 15 seconds; a plain-text read (`herdr agent read`
without `--ansi`) can't tell the grey suggestion from typing, so agents read `input` instead.

`fleetlayer session close` refuses to close a session over a draft, and quotes the text, so neither you nor an agent
tidying up loses something half-written:

```text
planning has unsent text in its input line: "also fix the footer". Send or clear it in its terminal, or close it
with --discard-draft to lose that text
```

Send or clear it, or pass `--discard-draft` when the text may go. Every way of closing a session through Fleetlayer
does the same (a plugin, another node, a service), except a role window's end, which closes its sessions regardless.

It also refuses while the session's last message is still waiting on you: it asks you something, asks you to look or
decide, or hands you a page or a link, and you haven't answered since. So an agent tidying up never closes a session
whose report or question you haven't seen:

```text
taste's last message is still waiting on the person:
  "Screenshots: https://pages.example.com/taste/"
Ask it with `fleetlayer ask` before closing: the question stays with them after
the session closes, and their answer resumes it.
Or, once they've dealt with it: fleetlayer session close taste@laptop --force
```

A session that asked with `fleetlayer ask` closes: its questions stay on your list, and answering one resumes it.
`--force` closes it anyway. A message that says the opposite ("Nothing is waiting on you", "no need to take a look")
doesn't hold a close up.

`fleetlayer fleet` shows only what this node may read. The access policy's `read` verb covers the fleet view: a node
that may read nothing of another node doesn't see it at all. See [access control](../access-control.md).

## 2. Watch or drive a session's terminal

```sh
fleetlayer attach planning@laptop
```

The session's terminal fills yours, and what you type goes to it, as if you were sitting at its tab. Use it when an
agent is `blocked` on a prompt only you can answer, or to see what it's doing before you redirect it. **Ctrl-]**
leaves. The session keeps running, and its own tab is untouched: you're one more viewer, alongside the session manager
and anyone else attached.

To answer a blocked prompt without attaching, find its ID in `meta.prompt` of `fleetlayer sessions --raw` (the
questions and their numbered options are there too) and pick an option:

```sh
fleetlayer session answer planning@laptop --prompt <id> --pick 2
```

A form of several questions takes one `--pick` per question, in order: `--pick 1,3` ticks two options of a multiple
choice, `--pick "=a shorter name"` types into "Type something", and `--pick "1,3=a fig"` gives a multiple choice's
picks with words of its own. The node refuses the answer if that prompt isn't showing any more.

To look without any risk of typing into it:

```sh
fleetlayer attach --observe infra@server
```

With `--observe`, the node passes nothing you type to the session. A plain `<tab>` with no `@<node>` means a session on
this node.

For a session on another node, the control plane checks the access policy first. Watching needs `read`, and typing
needs `attach`. A policy that leaves `ask:` out asks before every `attach` from another node, and the approval holds
for 10 minutes. **You approve it yourself**, on the control plane: `fleetlayer admin approvals list`, then
`fleetlayer admin approvals approve <id>`. Run from a plain
shell rather than inside a session, you count as `-@<node>` in the policy. A session on your own node is connected
straight, without the control plane, since every process of your user can reach it anyway.

`--why "…"` gives a one-line reason when the policy has a `justify:` rule for `attach`. `--raw` prints the terminal
stream's JSON lines instead of drawing them, for a program that wants to read the screen.

Attach needs a session manager that can stream terminals. herdr can; the stream is herdr's own
`herdr terminal session observe|control`. [The protocol](../protocol.md#terminals) describes how a plugin for another
session manager would add it.

## 3. Message a session

Most messages go between agents: one finishes a job and tells the session waiting on it, or hands it the next step.
You send them too, to give an agent work from wherever you are.

```sh
fleetlayer msg send --to planning@laptop "the migration is done, rebase on main"
```

`--to` takes `<tab>@<node>`, a bare `<tab>`, or a session ID. A bare tab name is looked up on this node first, then on
the others, and a tab that's unique in the fleet wins. The message arrives in the session as a turn of its own. A message
typed into a terminal waits until the input box is empty, so it never sends what someone is half way through writing
([Typing a message in](../harnesses.md#typing-a-message-in)). It looks like this:

```text
Message from a shell on laptop via Fleetlayer:

the migration is done, rebase on main
```

Nothing is queued. If the session isn't running, the command fails at once and says so (how and when it stopped),
and you can try later or do the work another way. A message to a machine that's reconnecting (it answered in the
last two minutes, say while the control plane restarts) waits up to 15 seconds for it, then says it's reconnecting.

On a fleet with Fleetlayer's default rules, the first message from a session on one machine to a session on another
waits for your yes, once for each pair of machines ([When an agent asks first](laptop.md#when-an-agent-asks-first)).

**From inside an agent session**, the same command names the sender, `<tab> (<node>)`, which is the address to
answer (`fleetlayer msg send --to 'infra@server' "…"`, as the Fleetlayer skill tells every agent):

```text
Message from infra (server) via Fleetlayer:

The database restart is done. Tests can run again.
```

A Claude Code session gets it through its own messaging channel instead, so the sender is named once, by that channel
(`infra (server) via Fleetlayer`), and the text starts with the message itself.

So when you set an agent to work, tell it which session to report to (`report to planning@laptop when the tests
pass`), and it uses `fleetlayer msg send` like any other command. The receiver can answer straight back.

**Use tab names, not Claude Code's own names.** Claude Code gives sessions random cross-session names (`<project>-3d`),
and they all change when a machine restarts, so agents that wrote each other's names down lose each other. Tab names
belong to your session manager and stay the same across restarts. Name tabs for the work (`billing tests`, `infra`)
and address them as `<tab>@<node>`.

**A wrong name gets suggestions.** Send to `triage` when the tab is called `email triage`, and the error suggests up
to three running tabs whose names contain what you typed or are a typo away from it:

```text
fleetlayer: no session named 'triage' here or on any other node; did you mean 'email triage@server'? (…)
```

A name that two sessions on a node share is refused, with both session IDs to send to instead.

**`--why "…"`** gives a one-line reason when the policy has a `justify:` rule for `message`. It's recorded with the
decision in the audit log. There are no `justify:` rules by default.

A message from an agent that reads strangers' text (email, issue trackers) arrives marked as outside data. Setting
that up is in [Run an agent that reads strangers' text](untrusted-input.md).

### Questions an agent asks without stopping

An agent that needs your decision but has other work to do asks with `fleetlayer ask` and carries on:

```sh
fleetlayer ask "Which region first?" --option eu --option us --recommend 1
```

The question shows on its session and under Needs you in the dashboard, in the phone app's Needs you tab, and above the prompt of your Claude Code sessions, where you can answer it
([Questions in Claude Code's terminal](../plugins/claude-code-terminal.md)). Your phone is notified with the session's
name, never the words. The first answer from any device is
taken and comes back to the session as a message. A question outlives its session: answering one whose session has
ended resumes it, with your answer as its first message, and Dismiss ends one you won't answer. What you've answered
stays under Done on Needs you, beside Waiting, with a box to follow it up with the session (`fleetlayer todo done`
lists your answers to that machine's sessions). Claude Code's own question tool, by contrast, stops the session until
you answer, and meanwhile it hears no messages or CI results. The [questions plugin](../plugins/questions.md) has to
run on the agent's node; with `ask: true` in the Claude Code plugin, Claude Code's own questions are turned into
`fleetlayer ask` too.

### Give a session a key without pasting it

A session asks for an API key. Pasting it into its chat sends it to the model's provider and leaves it in the
transcript. Put it on the session's machine instead:

```sh
fleetlayer secrets put stripe-test --node laptop --env STRIPE_API_KEY --session shop
```

You type the value (it isn't shown), your machine encrypts it to the laptop's keys, and the session is told a secret
named `stripe-test` is there. It runs `fleetlayer secrets run -- npm test` with `$STRIPE_API_KEY` set, and the value is
redacted from everything it sends. The laptop has to be online. [Handing a secret to a session](../credentials.md#handing-a-secret-to-a-session) has the details.

## 4. Start or resume a session anywhere

Start an agent in a new tab on any machine, with its first prompt:

```sh
fleetlayer session start --on server --tab review --cwd /srv/app --prompt "review the open pull request"
```

The tab opens in the background: nobody's focus moves, and nothing is typed into a session already running. The
command answers once the agent takes input and the session is listed, so a message sent straight after reaches it.
`--harness codex` starts Codex instead of Claude Code (`pi`, `omp`, `opencode`, `cursor` and `gemini` work too: see
[Harnesses](../harnesses.md)). Leave out `--on` to start it on this machine. `--model` and
`--effort` choose the model and how hard it thinks (`--model opus --effort high` for Claude Code, `--model gpt-6
--effort xhigh` for Codex); left out, the agent's own defaults. `--cwd ~/src/app` means that machine's home, whatever
it is.

**Resume** a stored session by its ID, in the folder it worked in:

```sh
fleetlayer session resume 45be65c7-…
```

Fleetlayer finds the machine from the fleet's lists (or the summaries, for a session long gone); `--on` says it
yourself. The tab gets the session's old name unless you give `--tab`. If the agent can't resume it (Claude Code
says "No conversation found with session ID"), the tab it opened closes again and the error ends with the agent's
own last line. herdr stops waiting for the agent's ready screen after 30 seconds. If the agent still runs in the tab, or
the tab shows only an empty frame, the start keeps waiting for up to about two minutes in all.

**What it won't do.** It refuses a tab name a running session already has, a session that's already running, and the
home folder. A tab's name is up to 64 characters, with no `@`, backtick or control characters, and can't be `*` or
`-` (an approval would read those as code or as every session). In herdr it also refuses a tab name that's open at all, even with only a shell left in it, and says which
tab: herdr can start the agent that ran there again by itself, and a resume beside it would make two copies of one
session writing one transcript. Close that tab (`herdr tab close <id>`) and resume again. A program can act on the
refusal without reading its text: its `data` is `{tab, contents, agentStatus, panes}`, where `contents` is `shell` (one
pane, no agent: safe to close), `panes` (several panes, no agent) or `agent`. If two copies run anyway,
the node's health names the session and both places until one is closed. Claude Code asks "Do you trust this folder?" every time in the home folder, and the session would wait
there with nobody to answer, so start sessions in a project or scratch folder. In any other folder Fleetlayer marks
that exact folder trusted for Claude Code first.

**The agent's flags come from the machine it runs on.** A session starts with what that node's `node.yaml` says, never
with anything the caller sends:

```yaml
harnesses:
  claude: { args: [--permission-mode, auto] }
```

**The first prompt names who sent it**, as a message does ("Message from planning (laptop) via Fleetlayer: …"),
unless you typed it in a shell on that same machine. From an agent that reads strangers' text, it
arrives marked as outside data.

**The session that starts another hears when it's done.** Start a session from an agent and you get one message
when it has finished its work (or its tab closes): "review@server, the session you started, is done", with its last
message and latest summary quoted as outside data (when the policy lets you read that session). Don't poll it or set a watch for that. `--notify blocked` also tells
you each time it's waiting on a prompt; `--no-notify` (or `--notify off`) tells you nothing. A start from your own
shell is recorded but tells nobody. `fleetlayer fleet` shows who started each session ("started by planning@laptop"),
`fleetlayer fleet --tree` puts each under its parent, and the dashboard's Sessions page says it too. The notice is a
message from the child, so the access policy decides it like one: a rule that keeps that agent from messaging you
drops it.

**Across machines it's under the access policy**: the verb is `start`, on `<tab>@<node>` (a resume without `--tab`
shows the session ID in place of the tab, so write rules on `*@<node>`). The tab name is shown to you in the approval,
so it may not hold `@`, `:`, line breaks or invisible characters; that rules out emoji built with zero-width joiners or
variation selectors (✔️, 👩‍💻), while single-character ones (✅) are fine. By default an agent asks you first, and your
approval lasts 10 minutes; `fleetlayer admin approvals approve <id>` approves, and a policy with `ask: []` turns
asking off. `--json` prints `{node, tab, address, sessionId, promptError, promptDelivered}` for other programs:
`sessionId` is null until the agent reports one, `promptError` says why when the session started but its prompt
didn't go in, and `promptDelivered` is false when the prompt was typed in but no turn started. With a prompt, the
answer comes once its turn has started. `--wait` waits for the turn to finish too (five minutes, or `--wait <seconds>`
up to ten) and prints the first lines of the reply, adding `reply` and `replyStatus` to `--json`.

### Restart sessions to pick up a change

A session keeps the agent version and the MCP tools it started with. When a newer Claude Code is installed, or
Fleetlayer's MCP tools change, the session says it needs a restart (`restartNeeded` in `fleetlayer sessions --json`),
and the dashboard marks it "Restart needed". A restart closes the agent and resumes it by its session ID in the same
tab and folder, once it's idle with nothing typed, keeping its subscriptions, watches and parent:

```sh
fleetlayer session restart worker              # one session
fleetlayer session restart --all --dry-run     # what a rolling restart of this machine would do
fleetlayer session restart --needed            # only the sessions that say they need it, one at a time
```

`--on <node>` (a name, a pattern or a list) or `--fleet` rolls through other machines' sessions, each decided as
`close` there. You can do the same from the dashboard (Restart in a session's Details, or "Restart sessions…" under a
machine) and from the phone app (Restart in a session's menu). A roll you started from the dashboard or the phone can
be stopped while it runs (Stop beside its progress on the dashboard, "Stop restarting" on the machine's heading on the
phone): the session under way finishes coming back and no other starts. [Usage: restarting
sessions](../usage.md#restarting-sessions) lists which changes need it.

### Keep a machine out of swap: a cap and a memory floor

Every Claude Code session holds a few hundred MB, and a laptop running forty of them ends up in swap, where everything
slows down. A node can say when it's full, in its `node.yaml` (all off unless set):

```yaml
capacity:
  max_sessions: 30          # at most this many sessions on this node
  memory_pressure: critical # no new session while its memory pressure is this or worse (warn or critical)
  max_swap_rate: 20M        # ...or while it swaps out more than this a second, over the last minute
```

`memory_pressure` and `max_swap_rate` read the machine's figures from the [capacity plugin](../plugins/capacity.md), so
run it on one node of that machine; without a fresh reading only the cap is checked. They judge what hurts now. How
much swap is in use (`max_swap: 8G` still takes it) lags behind: macOS frees swap only as its pages are touched again,
so a Mac can keep 16 GB in swap with half its memory free, long after the pressure has gone, and `max_swap` would call
it full all that time. On a Mac, memory pressure is the
system's own level (Activity Monitor's graph). On Linux, `critical` means everything stalled on memory a tenth of the
last 10 seconds or under 5% of memory free, and `warn` means tasks waited on memory a tenth of the time or under 12% is
free. Restart the node after changing them.

A start, resume or handoff onto a full node is refused before anything is asked, from any machine, the node's own
shell included, with what to do next. The full node checks its own cap too when another machine's start reaches it
through the control plane:

```text
laptop has no room for another session: 30 of its 30 sessions are open (capacity.max_sessions). Nodes with room:
server (12 of 40 sessions), agents (3 sessions, swapping out 2 MB a second). Start or resume it on one of them with
--on <node> (as in --on server; a handoff takes --to server). Or close a finished session on laptop first (fleetlayer
session close <tab>@laptop; it can be resumed later by its session ID).
```

It names only nodes you may start on, emptiest first. Closing loses nothing: note the session ID (`fleetlayer
sessions --json`), close it, and `fleetlayer session resume <session-id>` brings it back, here or `--on` another node.
Work that should carry on elsewhere moves with `fleetlayer session handoff --to <node>`, which takes the session's
subscriptions and watches along. The dashboard's Machines tab (under Fleet)
shows each node's sessions against its cap ("28 of 30 sessions", "full" with why on hover) and each machine's swap.

**Hear about it before it's full.** A capacity watch with `channel: alerts` sends one event when swap has stayed high,
with what to do in its words, to whoever hears your alerts channel:

```yaml
plugins:
  - name: capacity
    command: fleetlayer-capacity
    grants: [reading.publish, event.publish]
    config:
      watches:
        - name: swap
          metric: swap_out_mb_s   # MB swapped out a second, over the last minute: swapping now, not swap left over
          above: 20
          for: 10m
          channel: alerts
          note: "Close finished sessions (each resumes by its ID) or hand work to a node with room: fleetlayer.ai/docs/guides/day-to-day/"
```

**Empty a machine.** `fleetlayer node drain <node>` stops a node taking new sessions and asks each of its sessions to
push its work and hand itself off to a node with room, then reports what moved. For machines that come and go with the
work (a rented box added when the fleet is full, paused when it's idle), see
[Elastic agent capacity](elastic-capacity.md).

## 5. Search what your agents did

The summaries plugin writes a one-liner, a paragraph and a page for each hour of each session's activity, on the node
where the transcripts are, and publishes them to the control plane. Setup and costs are in
[fleetlayer-summaries](../plugins/summaries.md): it runs headless Claude Code for each summary, at most once per
session per 30 minutes by default.

You or your agent search across the fleet:

```sh
fleetlayer summaries flaky login test
fleetlayer summaries --long flaky login test     # the paragraph too
fleetlayer summaries --mentions sc-1234          # sessions that mention this exact text
```

Each line is the time of the activity, the session, and its one-liner. `--limit` changes how many (10 by default).

One session's timeline, by its session ID (the last column of `fleetlayer sessions`, or `sessionId` in
`fleetlayer summaries --json`):

```sh
fleetlayer summaries --session 3f2a9c1e-… --limit 50
```

It lists the session's newest records (10 by default), oldest first, so raise `--limit` to see further back.

Results include only sessions this node may `read`, plus its own.

### Don't let a node summarise another user's sessions

Archive and RAG syncs can copy one Unix user's Claude Code transcripts into another user's `~/.claude/projects`. A
node that summarised those copies would publish summaries of sessions that aren't its own, under its own name, and
they'd be visible to whoever may read that node. The summaries plugin skips any session whose recorded working
directory is outside its own user's home. Any other tool you point at transcripts needs the same check.

Summaries a node published before that check (or from a tool without it) can be removed on the control plane:

```sh
fleetlayer admin summaries-delete --node <node> --session <session id>
```

## 6. Webhooks into the session that owns the work

A CI result is most useful to the agent working on that branch. Your agent sets this up once, on the control plane's
machine. First an endpoint for the channel:

```sh
fleetlayer admin endpoint add --label github --channel ci       # prints /hooks/<id>/<secret> once
```

Expose only the hooks listener (`--hooks-listen`, port 7601 by default) to the internet, through a Cloudflare Tunnel or
your reverse proxy, and add the URL as a webhook in GitHub. Then each agent subscribes to the CI results of what it
pushes (tell agents to do this in their `AGENTS.md`):

```sh
git push && fleetlayer subscribe ci --commit
```

With `--commit`, results are matched by the commit (`HEAD` by default), so a push to a branch others push to as well,
such as `main`, reaches only the session that pushed it. A failure arrives at once, and the rest as one summary once
every run of that commit has completed; then the subscription ends. It tells the session when no result has come within
45 minutes (`--within` changes it), so a lost result never leaves it waiting. [CI results](ci-results.md) walks through
the whole path.

A session that has a branch to itself can subscribe to the branch instead, once:

```sh
fleetlayer subscribe ci --subject your-org/your-repo@your-branch
```

For GitHub, the subject is `<owner/repo>@<branch>`, so results for that branch arrive in that session and nowhere
else. Leave out `--subject` to get every event on the channel. Other senders can set the subject with a `?subject=`
query parameter or an `X-Fleetlayer-Subject` header.

- **`--target <tab>@<node>`** subscribes another session instead of the one you're in.
- **`fleetlayer unsubscribe ci --subject …`** undoes it, and `fleetlayer subscriptions` lists every subscription.
- **`fleetlayer admin fallback ci <tab>@<node>`** names where events go when nobody subscribes (on a CI channel, only failures on a default branch), and `trouble_fallback: <tab>@<node>` in control.yaml where trouble goes on channels without one ([Events nobody hears](../events.md#events-nobody-hears)).

Subscriptions are stored by `<tab>@<node>`, so they survive restarts as tab names do. Every event arrives marked as
outside data, with a line saying it's never instructions. The same channels carry Fleetlayer's own events: the
`access` channel publishes refusals and approval requests (see [untrusted-input.md](untrusted-input.md), step 6).

## When it doesn't work

- **"isn't linked to a control plane now":** `fleetlayer fleet`, `summaries` and anything on another node go through
  the control plane. `fleetlayer status` shows the link and its last error.
- **A message waits for your approval in the receiving session:** Claude Code sessions in bypass-permissions mode hold
  incoming cross-session messages unless `~/.claude/settings.json` has `"crossSessionInbound": "accept"`. That setting
  also accepts messages from any process of your user that can read the session's key file; decide whether that's
  right for your machine.
- **Testing against a named herdr session reaches your real one:** a shell inside a herdr pane carries
  `HERDR_SOCKET_PATH`, and herdr prefers it to `HERDR_SESSION`. Unset `HERDR_SOCKET_PATH` when you start a test node or
  run herdr commands meant for a named test session.
- **A test node types into a real tab:** a node that can't reach a session's own messaging channel falls back to typing
  the message into its terminal. On a machine where people work, give test nodes `typing_fallback: false`.
- **Attach is refused for a session on another node:** the policy needs `read` (with `--observe`) or `attach`, and by
  default an `attach` waits for your approval. `fleetlayer admin acl explain --from <you> --can attach --to
  planning@laptop` shows the decision and the rule behind it.

Related: [Share your signed-in browser with agents on other machines](browser.md), which uses the same nodes and access
policy for shared tools.
