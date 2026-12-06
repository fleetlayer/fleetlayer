# fleetlayer-questions

Questions an agent asks its person without stopping. The agent runs `fleetlayer ask "Ship it today?"` and carries on
with whatever doesn't depend on the answer. The question shows on its session in the person's apps (the phone, the
dashboard, the desktop app), with a mark of its own beside a session that's still working. The person answers from
whichever device they have, and the answer comes back to the session as a message:

```
Your question q_3 ("The release") was answered by alice from iPhone:
- Ship it today? → Yes
- Which region first? → in their own words: eu, but tell me first
```

A harness's own question tool (Claude Code's AskUserQuestion) stops the session until it's answered, and while it
waits it hears no messages or CI results. A question asked this way stops nothing.

## What a question can be

Up to four questions in one form, each one of:

- **yes or no** (`fleetlayer ask "Ship it today?"`);
- **one of several options** (`--option eu --option us`, up to eight, with `--recommend <n>` for the one the agent
  recommends);
- **any of several** (`--many`);
- **the person's own words** (`--text`).

The person may answer a choice in their own words too, unless the agent passes `--no-other`. A form can have a title,
a priority (low, normal, high) and `--to <handle>`, when only one person on a shared fleet may answer. Up to four
questions at once go in as JSON (`--form`); `fleetlayer ask --help` has the shape. There's no secret field: answers are
stored and shown on every device, so a question never asks for a password or a key.

## Answering

- **The first answer wins.** Several devices may show the same question; the first answer taken is the answer, and
  every other device is told who answered and from where.
- **A changed question.** The agent can replace a question it asked (`--replaces q_3`). An answer to the old version
  is refused, and the device shows the new one.
- **Withdrawn.** The agent can withdraw a question it no longer needs (`fleetlayer ask cancel q_3`); it leaves the
  person's screens.
- **Only a signed-in person answers**, from their own device or an app acting for them, checked as their `answer` on
  the session, as a blocked prompt's answer is. No agent, node or service can answer one, whatever it claims about
  who answered. A question with `--to` is answered only by that person.
- **Delivered once.** The answer is written to disk before the device is told it was taken, and it's sent to the
  session with the question's own delivery ID, which the node remembers for ten minutes: a restart in between neither
  loses it nor sends it twice. A session paused for usage gets it when it carries on. When the node can't say whether
  it arrived, it isn't sent again (`fleetlayer ask status` still shows the answer). An answer the node refused for now
  is tried again every minute. A session that ended takes its open questions with it.

These rules are checked by a model (`fleetlayer-models`, `questions`: one answer, taken stays taken, the right
version, delivered once). [Questions for a person](../protocol.md#questions-for-a-person-forms-on-a-session) in the
protocol has the API apps use.

## Setup

On each node whose agents may ask, in `node.yaml`:

```yaml
plugins:
  - name: questions
    command: fleetlayer-questions
    grants: [session.forms, sessions.query, message.send, event.publish]

tools:
  - name: questions
    command: fleetlayer-questions
    args: [serve, --caller, "{caller}"]
    allow: ["*@<this node>"]                   # this node's own sessions
    check_calls: true
```

What each grant is for: `session.forms` to show questions on sessions, `sessions.query` to find the asking session,
`message.send` for the answer, `event.publish` for the `person.asked` event apps notify on (on the `questions`
channel: who asks and how many questions, never their words).

It has no settings. Its state is one directory, `~/.local/state/fleetlayer/questions` (`questions.json`, and the
socket its tool's server uses); moving the node moves it.

The plugin runs under the node's own Unix user, like the agents on it, so it trusts that node as the boundary: a
process of that user can reach its socket directly and ask or withdraw questions as any session on the node. It can't
answer one: answers come only from the control plane, for a signed-in person.

## Health

The plugin reports a problem (shown by `fleetlayer status`, and failing the node's heartbeat) while an answer it took
couldn't be handed to its session for a reason other than a pause or the session ending (access control refused it,
the node was busy), with why.
