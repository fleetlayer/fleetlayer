# Questions in Claude Code's terminal

When your agents [ask you something without stopping](questions.md), the question reaches your phone and the
dashboard. If you spend your day in Claude Code's terminal, it shows there too: a small Claude Code plugin,
`fleetlayer-terminal`, draws the questions waiting for you in the band above the prompt, and you answer them there.

```
╭──────────────────────────────────────────────────────────────────────────────╮
│ Your question · The release                                    q_3 · 4m      │
│ Ship it today?                                                               │
│ 1: Yes (recommended)                                                         │
│ 2: No                                                                        │
│ Or in your own words ▏                                                       │
│ 3 questions waiting in other sessions ▸                                      │
╰──────────────────────────────────────────────────────────────────────────────╯
```

- **This session's question** is a card: the agent's title and question, its options on number keys (a digit typed
  into an empty prompt picks one), and a box for your own words. A form of
  several questions goes one at a time ("1 of 2"); "any of these" questions tick options and send with `s`. A step to do is one key: `d` for
  Done, with the box for anything else beside it.
- **`x` dismisses the question** shown in the card, for everyone: it leaves every screen and the asking session is
  told who dismissed it. The first press asks ("Dismiss it for everyone? Press x again"), the second sends.
- **A question outlives its session.** When the asking session has ended (closed, or its machine restarted), its
  question stays, and the card says "This session has ended: answering resumes it." Answering resumes that session
  with your answer as its first message, and the band says so under the card ("Its session had ended: answering
  resumed it …"). Only the agent withdrawing it, or a person dismissing it, takes a question away unanswered.
- **Every other session's questions** are one line under it. With the band focused (ctrl+x tab, or a click), `o`
  opens the list by session: pick one and it takes the card, answered the same way; `b` goes back to this session's.
  A session with no question of its own shows only that line.
- **It updates as it happens.** A question asked, answered on your phone, changed or withdrawn shows or goes at
  once, in every terminal. Nothing polls: the plugin runs `fleetlayer ask pending --follow --json`, which the
  control plane answers when the questions change (or every 20 seconds with nothing new).
- Claude Code's own band controls work on it: ctrl+x ctrl+a or `[-]` folds it, and a survey or a question of Claude
  Code's own takes the band while it's up.

## Who answers

The asking session hears the answer as usual, named as typed in a terminal:

```
Your question q_3 ("The release") was answered by alice from the terminal of api@laptop:
- Ship it today? → Yes
```

`alice` is whoever owns the machine (`someone` on one nobody owns), and "this session's terminal" when it was the
asking session's own. An answer from a terminal is taken as a message from that terminal's session would be: it goes
through when that session may `message` the asking one under your [access policy](../access-control.md), which is
checked and audited by the control plane.

That's deliberate. The plugin runs inside the agent's own Claude Code, as its machine's user, so an agent could send
the same answer itself. That's fine for a question, which isn't a security event: an agent that wanted to skip your
answer could simply not ask, just as with Claude Code's own question prompt. Anything that needs your own word, a
deploy or a secret, is an [approval](../approvals.md), which only your Touch ID, Face ID or passkey on your own device
gives, and no terminal can.

A question asked `--to` one person is still answered only as them: the node refuses an answer from a terminal whose
machine is someone else's.

## Setup

Nothing to install. The plugin ships in Fleetlayer's release with the [skills](../guides/agents-know-fleetlayer.md),
and the node puts it in `~/.claude/skills/fleetlayer-terminal`, where Claude Code loads it as a plugin in every new
session (`skills: false` in `node.yaml` leaves it out with the skills). It needs:

- the [questions plugin](questions.md) on the node, so there's something to show;
- `fleetlayer` on the `PATH` of Claude Code's process (the installer puts it in `~/.local/bin`).

When the node or the control plane can't be reached, the band says so in a dim line ("Fleetlayer: …") and the plugin
tries again, waiting up to a minute between tries.

## Codex and other terminals

Codex's terminal app (0.174) has no plugin API that draws in its interface: its plugins bundle skills, MCP servers and
hooks, an experimental status-line extension shows one line, and an MCP server can ask a question only while one of
its tools is running. So Codex sessions' questions show on the phone, the dashboard and Claude Code terminals for now.
`fleetlayer ask pending` and `fleetlayer ask answer` are plain commands, so any terminal tool can show the same list.

## The commands

- `fleetlayer ask pending [--follow] [--json]`: every question waiting on the sessions this node may see, this
  session's first, then high priority, then the oldest. With `--json`, one line `{questions: [{sessionId, node, tab,
  address, mine, ended?, form}], nodes: [{node, online, questions, error?, state?, reason?}], unreachable: [{node,
  error, state, reason?}]}` (each node, whether it's linked now and how many of the questions are its own, so a
  linked node with none is told apart from an offline one; `unreachable` lists the linked nodes whose questions
  can't be read now, and why: their questions are missing, not answered), again on each change with `--follow`, and
  `{error}` while the node or the control plane can't be reached, or when the control plane's view lists no nodes at
  all (without `--follow`, that prints the questions with `nodes: null` and exits non-zero: no list is never shown
  as an empty one). `state` is `silent` (it stopped reporting), `restarting`, `stopped` (it won't start again until
  Fleetlayer restarts on that machine) or `problem`, and `reason` the plugin's own (an exit code) where it gave one.
  The plain list says "Questions on <node> can't be read right now: <why>." for each, adding "They show once it's
  back." where they come back by themselves. `ended` is when the asking session ended, on a question whose session has (the plain list
  marks it "(session ended: answering resumes it)").
- `fleetlayer ask answer <session> <question ID> --version <n> --answers '<json>'`: answer from this session's
  terminal, one answer per question (`[{"chosen": [0]}, {"text": "eu first"}]`, options counted from 0). It prints
  whether the answer was taken, or why not (answered already, changed, withdrawn, dismissed), and what you should know
  about a taken one (its session had ended and was resumed with your answer); `--json` adds `said`, that line.
- `fleetlayer ask answer <session> <question ID> --dismiss`: dismiss the question instead (no `--answers`;
  `--version` optional). It prints "Dismissed.", and the asking session is told who dismissed it.

[Questions for a person](../protocol.md#questions-for-a-person-forms-on-a-session) in the protocol has the methods
behind them.
