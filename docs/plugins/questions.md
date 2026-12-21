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

- **a page to look at** (`fleetlayer ask --page design/onboarding "Review the onboarding screens"`): a Done step that
  carries a page (`<space>/<folder>`, one made with the `pages` skill), ticked once the person has looked.

Each question can say **where the person can do it**: `--where anywhere`, `--where desk` (their computer, not the
phone) or `--where machine:<node>`, and **what it needs**: `--needs touch-id,1password,passkey,browser` (any of them).
Left out, both are read from the words: Touch ID, 1Password, a passkey and the browser are needs, and Touch ID, the
browser, "your Mac", "your laptop" or a terminal mean the desk. 1Password and passkeys don't: the phone has both. It
decides only what folds away while the person is away from their desk and what the filters show
([Needs you](#needs-you)). `fleetlayer_protocol::forms::needs_of` and `place_of` read them, so every app shows the same.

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

- **On the dashboard.** Needs you, in the sidebar with the number waiting, lists every question for you with
  everything else waiting on you, in the order it was asked ([Needs you](#needs-you)). The open item shows beside the
  list: its options (the recommended one chosen to start with) and a box for your own words, sent with Send, never on a
  click. Sessions stopped on a harness prompt are there too, answered as on the session's page. A question you answer
  leaves the list, and the next one opens. A filter box narrows the list to what has every word you type, Done beside
  Waiting lists what you've answered ([What you answered](#what-you-answered)), and with nothing waiting the page says
  "All caught up"; the phone's Needs you has the same Waiting | Done and "All caught up". The dashboard answers with
  its delegate token, as you ([The dashboard](../dashboard.md)).
- **The first answer wins.** Several devices may show the same question; the first answer taken is the answer, and
  every other device is told who answered and from where.
- **A changed question.** The agent can replace a question it asked (`--replaces q_3`). An answer to the old version
  is refused, and the device shows the new one.
- **Withdrawn.** The agent can withdraw a question it no longer needs (`fleetlayer ask cancel q_3`); it leaves the
  person's screens. One withdrawn while they're typing an answer stays, with their words, and offers to send them to
  the session as a message, copy them or discard them. When they answered it on another device while typing, the
  dashboard's card says where ("You answered this from your phone.") and shows that answer.
- **Never a stray word.** `fleetlayer ask` refuses a question that's one word with no question mark, which is
  almost always a mistyped subcommand (`fleetlayer ask ls`), and names the real ones instead of asking it. `fleetlayer
  ask list` is the same as `fleetlayer ask status`.
- **Dismissed.** The person can dismiss a question they won't answer: Dismiss on the dashboard and in the phone app,
  or the band's dismiss key in a Claude Code terminal. It leaves every screen, and the agent gets a message saying who
  dismissed it ("…: they won't answer it. Ask again if you still need it."). Withdrawing and dismissing are the only
  ways a question ends without an answer.
- **A note.** The person can send the asking session a note on a question without answering it ("A note on your
  question q_3 (…): …"): their words, deciding nothing. A session that has ended takes its answer, not a note.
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

## Needs you

A session that waits on you without asking doesn't show here. The [summaries plugin](summaries.md#sessions-waiting-on-you-without-asking)
notices such a turn and nudges the session once to ask.

The phone's Needs you tab and the dashboard's Needs you page are one list of everything waiting for the person: approvals
they may decide, questions, `--done` tasks, pages to look at and sessions stopped on a harness prompt, in the order
they were asked. Claude Code's usage-limit menu isn't one: nobody has to answer it ([When every account is
spent](../usage.md#when-every-account-is-spent)). It's the same list on every device, read from `GET /v1/todo`. When a linked machine's questions
can't be read (its questions plugin is restarting, broken or reports a problem, or the machine has stopped
reporting), the dashboard's page says so in one quiet line above the list, so a missing question isn't taken for an
answered one; `fleetlayer ask pending` says the same. With nothing else waiting, the page then reads "Nothing waiting
from your other machines", its squares grey, never "All caught up".

```json
{"rev": "…", "count": 3, "presence": "away",
 "items": [{"id": "form:workers:9be4:q_3", "kind": "task", "title": "Rotate the webhook secret",
            "from": {"session": "deploy@workers", "node": "workers", "sessionId": "9be4"},
            "where": "desk", "needs": ["touch-id"], "askedAt": 1796700000000, "snooze": null, "ended": false, "done": "answer",
            "form": {"id": "q_3", "version": 1, "…": "…"}}]}
```

- **kind** is `approval`, `question`, `task` (every question a Done step), `page`, `prompt` or `limits`. The item carries its
  `form`, `approval` or `prompt`, and a page its `page` (`{space, folder}`, with its `url` when the fleet has a pages service). `done` says what Done does: `answer`
  (ticks the task's Done) or `looked` (a page), and is null where there's no Done.
- **limits** (`limits:<harness>`) lists the sessions stopped at their usage limit that the overflow account's extra
  usage could pay for, to the organisation's admins only, on a fleet that chooses which sessions may use it
  ([An overflow account](../usage.md#an-overflow-account)). It has no `from`. Its `limits` is `{harness, roomAt,
  account, currency, perHour, left, limit, sessions: [{node, sessionId, tab, chosen}]}`; `title` is the status line's
  words, with the time in UTC.
- **where** and **needs** are about doing the thing, not answering: an approval or a prompt is always `anywhere`, with
  no needs, since a phone can decide it.
- **title** is the asker's title, else the first question's header when it's longer than three characters, else the
  first line, cut at about 90 characters on a word.
- **presence** is `desk`, `away` or `unknown`, from the [presence](presence.md) authority's reading: present is the
  desk, semi-present, away and asleep are away, and no reading, or one older than 15 minutes, is unknown. The apps fold
  the desk items into one row only when it's `away`.
- **count** is everything listed except items snoozed until a time: the one number for the phone's badge and the
  dashboard's sidebar. It covers only what that caller sees: a phone lists approvals once it's set up to approve (it
  signs the read with its approver key, `*`, as for `GET /v1/approvals`), and only those the person may decide.
- `unless=<rev>&wait=<s>` answers once the list changes (a form, a prompt, an approval, a snooze), up to 60 seconds.

The actions, each as the person, safe to repeat (Done on an item that's gone answers ok):

| | |
|---|---|
| `POST /v1/todo/<id>/snooze` `{"until": <ms>}` or `{"desk": true}` | out of the way until then, or until they're at their desk (it moves to the desk row and still counts); the session is told nothing. `DELETE` the same path wakes it. |
| `POST /v1/todo/<id>/note` `{"text", "key"}` | the person's words to the owning session, deciding nothing; a retry with the same `key` arrives once. The apps and the dashboard send `{"sealed", "messageId", "key"}` instead: the whole note (the item's `notePrefix`, then the words), encrypted to the session's machine, which the plane passes on unread ([Envelopes](../envelopes.md)) |
| `POST /v1/todo/<id>/done` `{"text"?}` | a task's or a page's Done, with their words: the apps answer tasks here |
| `POST /v1/todo/limits:<harness>/overflow` `{"node", "sessionId", "on"}` | ticks (or unticks) a session the `limits` item lists for the overflow account, as `fleetlayer session overflow` does. Only from an admin's own device or the dashboard signed in as them, never an agent's token. A session the item no longer lists is refused (409) |

Questions are answered through `POST /v1/sessions/form-answer`, approvals decided through `POST /v1/approvals/<id>`,
prompts answered through the session's prompt route, as before. A snooze is the only state Needs you keeps (each person's,
on the control plane), so an item leaves every device the moment its question, prompt or approval goes.

### What you answered

Nothing you answer disappears. Every question you answered or dismissed, task you ticked done, prompt you answered
and request you approved or refused is kept in your history, with what was asked and what you said, where and from
which device. It's kept for good: nothing prunes it. Open any of it and there's still a box: what you write goes to
that session as a follow-up in your own words ("A follow-up on your question q_7 ("Which database?"), answered 10 Dec
2026 09:00 UTC: …"), and a session that has ended is resumed, as you, with it as its first message.

| Call (as the person) | What it does |
|---|---|
| `GET /v1/todo/done?limit=100&before=<doneAt>&q=<words>` | `{items}`, newest first, only yours: `id`, `kind` (question, task, page, prompt, approval), `item` (the Needs you ID it was), `title`, `asked`, `answer`, `answerText`, `askedAt`, `doneAt` (milliseconds), `via` (phone, dashboard, terminal), `session {node, sessionId, name, ended}`. `q` matches the title, the answer and the session's name |
| `POST /v1/todo/done/<id>/note` `{"text", "key"}` | the follow-up; `done: "resumed"` when it resumed an ended session. A retry with the same `key` is sent once. Encrypted (`{"sealed", "messageId", "key"}`, the row's `followUpPrefix` then the words), it's passed on unread, and refused with 409 `ended` when the session has ended: resuming would make the words its first prompt, which the plane reads, so the client sends them in the clear only when the person chooses to resume |
| `POST /v1/sessions/form-typing` `{"to", "formId"}` | the signed-in person is typing an answer to that question: no words, nothing recorded, passed to the session's node (sc-12196). Needs you's cards send it every 20 seconds or so while someone types |

**Why an item left the list.** A question that's gone from `/v1/todo` was answered or dismissed by you (a row in
`/v1/todo/done` whose `item` is its `id`, with `via` and `doneAt`: "answered on your phone"), withdrawn by its asker
(no such row), or is still there replaced (the same `id`, with a higher `form.version`). An answer someone else gave
isn't in your history: the card's own answer is refused with who answered first.

**Someone typing holds off a withdrawal.** While a person types an answer, the asking session's `fleetlayer ask cancel`
and `--replaces` on that question are refused for two minutes after the last keystroke: "Sam is typing an answer to
q_3 right now. Wait for it (it's on its way), or withdraw it anyway with --force: they keep what they typed and can
send it to you as a message." The MCP tools' refusal says `force: true` instead. The words never leave the browser
until they press Send.

From a terminal, `fleetlayer todo done [-q words]` lists your answers to that machine's own sessions, on a machine you
own: every agent there can run it, so it shows nothing from elsewhere.

On a fleet that encrypts what sessions say end to end (`sealed_summaries` or `sealed_names`), the control plane keeps no question or
answer in the clear: such a row has `sealed: true` and only its kind, its session's ID (no name) and times, and a follow-up still works.
Encrypting its words to your devices, so the apps can show them, is still to come.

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

## Codex's questions

Codex can ask a multiple-choice question while its agent keeps working (its terminal shows "? 1 question"). Fleetlayer
shows it like any other question, with its options and a box for your own words, and your answer goes into the session
as your message ([Codex](codex.md#answering-its-prompts)).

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

The resume goes through the control plane as `plugin:questions@<node>`, under the session's own tab, decided like any
resume: a start of that session, and the answer, its first prompt, as a message into it. It needs neither `close` nor
`read` of the session ([access control](../access-control.md)). A policy that doesn't allow by default needs a rule
for it, limited to the node's own sessions (`message` also lets it deliver answers to sessions still running):

```yaml
allow:
  - { who: "plugin:questions@laptop", can: [start, message], to: "*@laptop" }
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
