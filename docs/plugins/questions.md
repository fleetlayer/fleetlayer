# fleetlayer-questions

Questions an agent asks its person without stopping. The agent runs `fleetlayer ask "Ship it today?"` and carries on
with whatever doesn't depend on the answer. The question shows on its session in the person's phone app, with a mark
of its own beside a session that's still working, and in the app's list of every question waiting for them; the
[dashboard](../dashboard.md) shows it on the session's page and on its Needs you page. The person answers from
whichever device they have, and the answer comes back to the session as a message:

```
Your question q_3 ("The release") was answered by alice from iPhone:
- Ship it today? → Yes
- Which region first? → in their own words: eu, but tell me first
```

Own words over several lines come quoted under the question, each line after "> ", so none of them reads as a command
when the message is typed into the session:

```
- Which region first? → in their own words:
  > eu first
  > /tmp can go
```

A harness's own question tool (Claude Code's AskUserQuestion) stops the session until it's answered, and while it
waits it hears no messages or CI results. A question asked this way stops nothing.

## What a question can be

Up to four questions in one form, each one of:

- **yes or no** (`fleetlayer ask "Ship it today?"`);
- **one of several options** (`--option eu --option us`, up to eight, with `--recommend <n>`, counted from 1, for the one
  the agent recommends);
- **any of several** (`--many`);
- **the person's own words** (`--text`);
- **a step for the person to do** (`fleetlayer ask --done "Create the deploy key and paste it into …"`): one click
  on Done when it's done, or their own words instead, never a yes or no. Its first line leads, and each line after
  it is a step, numbered on the dashboard. The agent reads `→ Done`, or `→ not done yet; in their own words: …`. In a
  form of several questions, a step's Done is a box to tick, sent with the rest (and may carry words: `→ Done; in their
  own words: …`). An app from before this kind shows it as a choice of Done, or words instead.

The person may answer any question in their own words too: every question has a box for them, and no agent can turn
it off, since it's how the person redirects an agent. A form can have a title,
a priority (low, normal, high) and `--to <handle>`, when only one person on a shared fleet may answer. Up to four
questions at once go in as JSON (`--form`); `fleetlayer ask --help` has the shape. There, the option the agent
recommends is marked on the option itself (`{"label": "eu", "recommended": true}`), never numbered: a numbered
`recommended` is refused, with how to write it. There's no secret field: answers are
stored and shown on every device, so a question never asks for a password or a key.

An agent with Fleetlayer's MCP tools can ask with the `ask` tool instead ([MCP](../mcp.md)): the same fields, or the
form as a JSON object, answered with the question's ID, as `fleetlayer ask` is. It works the same for a harness with no
shell.

## Notifications

Each question reaches the phones of the people who may read the asking session, under their `question` setting
([Notifications](../notifications.md)): "Has a question for you" with the session's name, never the question's words
(the app shows those once opened). A question `--to` one person (by handle) notifies only them, if they may read the
session. A changed question updates in the apps without notifying again, a session notifies at most once a minute,
and a `--priority low` question doesn't notify: it waits in the apps. The control plane takes this event only from
the node's plugin named `questions`, about a session that node has, named as the control plane knows it.

## Answering

- **On the dashboard.** Questions, under Sessions in the sidebar with the number waiting, lists every question for
  you, high priority and stopped sessions first, then the oldest: each under its session, with when it was asked,
  its options (the recommended one chosen to start with) and a box for your own words, sent with Send, never on a
  click. Sessions stopped on a harness prompt are there too, answered as on the session's page. What you answered on
  the dashboard in the last day is under Answered recently. The dashboard answers with its delegate token, as you
  ([The dashboard](../dashboard.md)).
- **The first answer wins.** Several devices may show the same question; the first answer taken is the answer, and
  every other device is told who answered and from where.
- **A changed question.** The agent can replace a question it asked (`--replaces q_3`). An answer to the old version
  is refused, and the device shows the new one.
- **Withdrawn.** The agent can withdraw a question it no longer needs (`fleetlayer ask cancel q_3`); it leaves the
  person's screens.
- **Never a stray word.** `fleetlayer ask` refuses a question that's one word with no question mark, which is
  almost always a mistyped subcommand (`fleetlayer ask ls`), and names the real ones instead of asking it. `fleetlayer
  ask list` is the same as `fleetlayer ask status`.
- **Dismissed.** The person can dismiss a question they won't answer: Dismiss on the dashboard and in the phone app,
  or the band's dismiss key in a Claude Code terminal. It leaves every screen, and the agent gets a message saying who
  dismissed it ("…: they won't answer it. Ask again if you still need it."). Withdrawing and dismissing are the only
  ways a question ends without an answer.
- **A question outlives its session.** When the asking session ends (its tab closed, `fleetlayer session close`, its
  agent exited) or its node restarts or deploys, the question stays open, on the session, marked "This session has
  ended: answering resumes it." The node keeps listing an ended session while it has a question, and lists one again,
  ended, after a restart. Answering it resumes the session by its ID on its node, as `fleetlayer session resume`
  does, with the answer as its first message, framed as a delivered answer is. If it can't be resumed (its node
  doesn't know where it worked, access control refuses the resume), the answer is kept, the person is told why in the
  answer's reply, and `fleetlayer ask status` shows it; it's sent as a message if the session comes back.
- **In a Claude Code terminal.** The question shows above the prompt of this session's terminal, and every other
  session's are a line away ([Questions in Claude Code's terminal](claude-code-terminal.md)). An answer there is taken
  as a message from that terminal's session: it goes through where that session may `message` the asking one, named
  "from this session's terminal" or "from the terminal of web@laptop".
- **Who answers.** A signed-in person from their own device or an app acting for them is checked as their `answer` on
  the session, as a blocked prompt's answer is; a terminal, as above. Nothing else can answer one, whatever it claims
  about who answered. A question isn't a security event (an agent could skip asking): what needs the person's own word
  is an [approval](../approvals.md). A question with `--to` is answered only by that person.
- **Delivered once.** The answer is written to disk before the device is told it was taken, and it's sent to the
  session with the question's own delivery ID, which the node remembers for ten minutes: a restart in between neither
  loses it nor sends it twice. A session paused for usage gets it when it carries on. When the node can't say whether
  it arrived, it isn't sent again (`fleetlayer ask status` still shows the answer). An answer the node refused for now
  is tried again every minute. A resume that carries an answer counts as its send, noted before it's asked, so a
  restart in between never resumes twice or sends it again.

These rules are checked by a model (`fleetlayer-models`, `questions`: one answer, taken stays taken, the right
version, delivered once, ended unanswered only by the agent or a person, and an answer taken never dropped, even when
its session has ended or its node restarted). [Questions for a person](../protocol.md#questions-for-a-person-forms-on-a-session) in the
protocol has the API apps use.

## Claude Code's AskUserQuestion

Agents trained on Claude Code reach for its own question tool. With `ask: true` in the Claude Code plugin's config, a
hook turns that tool into `fleetlayer ask` wherever the node's questions plugin serves the session: the call is refused
with the agent's own questions written as the form to pass (`fleetlayer ask --form - <<'EOF' … EOF`), and the agent
is told to carry on with other work, or to finish its turn and wait, since the answer wakes it. When the presence
plugin says the person is away or asleep, the refusal says so too ("alice is asleep since 23:00, until 08:00… Your
question reaches them when they're back: meanwhile help other agents or move to work that doesn't need them").

```yaml
plugins:
  - name: claude-code
    command: fleetlayer-claude-code
    config:
      ask: true          # off by default
```

On a node without the questions plugin, or when the hook can't reach the node, the question goes ahead as usual. It's
per node, so a role whose agents should keep the tool (or a person who prefers it) leaves it off there. Like the basics
hook, one taken out of `~/.claude/settings.json` by hand stays out; `ask: false` and then `true` puts it back.

## Setup

On each node whose agents may ask, in `node.yaml`:

```yaml
plugins:
  - name: questions
    command: fleetlayer-questions
    grants: [session.forms, sessions.query, message.send, event.publish, session.start]

tools:
  - name: questions
    command: fleetlayer-questions
    args: [serve, --caller, "{caller}"]
    allow: ["*@<this node>"]                   # this node's own sessions
    check_calls: true
```

What each grant is for: `session.forms` to show questions on sessions, `sessions.query` to find the asking session,
`message.send` for the answer, `event.publish` for the `person.asked` event apps notify on (on the `questions`
channel: who asks and how many questions, never their words), and `session.start` to resume a session that ended
with the answer to its question. Without `session.start`, such an answer is kept and the person is told it couldn't
be resumed.

The resume goes through the control plane as `plugin:questions@<node>`, decided like any resume: a start of that
session, plus its `close` and `read` ([access control](../access-control.md)). A policy that doesn't allow by default
needs a rule for it, limited to the node's own sessions:

```yaml
allow:
  - { who: "plugin:questions@laptop", can: [start, close, read], to: "*@laptop" }
```

It has no settings. Its state is one directory, `~/.local/state/fleetlayer/questions` (`questions.json`, and the
socket its tool's server uses); moving the node moves it.

The plugin runs under the node's own Unix user, like the agents on it, so it trusts that node as the boundary: a
process of that user can reach its socket directly and ask or withdraw questions as any session on the node. Answers
come only from the control plane: a signed-in person's, or a terminal's checked as its session's message.

## Health

The plugin reports a problem (shown by `fleetlayer status`, and failing the node's heartbeat) while an answer it took
couldn't be handed to its session for a reason other than a pause (access control refused the message, the node was
busy, the node isn't linked to the control plane for a resume), with why. An answer kept because its ended session
couldn't be resumed isn't one: it waits for that session, and `fleetlayer ask status` says why.
