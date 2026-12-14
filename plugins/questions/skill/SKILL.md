---
name: fleetlayer-questions
description: Ask the person something without stopping your session, with `fleetlayer ask` (Fleetlayer's questions plugin), and read their answer when it arrives as a message. Use when you need the person's decision or information but have other work you can go on with, when a message says "Your question q_… was answered", or to check on or withdraw a question you asked.
---

# Asking without stopping

`fleetlayer ask` puts a question on your session in the person's apps (phone, dashboard, desktop) and above the prompt
of their Claude Code terminals (the `fleetlayer-terminal` skill), with a mark of its own, and returns at once. Carry on with whatever doesn't depend on the answer. When they answer, from whichever device
they have, it arrives in your session as a message from the questions plugin:

```
Your question q_3 ("The release") was answered by alice from iPhone:
- Ship it today? → Yes
- Which region first? → in their own words: eu, but tell me first
```

The answer is the person's: act on it as you would on what they type. One answered in a terminal says so ("from this
session's terminal", "from the terminal of web@laptop"); it's taken as a message from that terminal's session would be.
A question is never how to get approval for something risky: that's an approval, given with the person's Touch ID, Face
ID or passkey.

```sh
fleetlayer ask "Ship it today?"                                  # yes or no
fleetlayer ask "Which region first?" --option eu --option us --recommend 1
fleetlayer ask "Which checks?" --option lint --option tests --option e2e --many
fleetlayer ask "What should the banner say?" --text
fleetlayer ask --done "Create the deploy key in the hosting console and paste it into …"   # a step for them to do
fleetlayer ask --done --where desk "Approve the signing key with Touch ID"                 # only at their computer
fleetlayer ask --page design/onboarding "Review the onboarding screens"                    # a page to look at
fleetlayer ask --form - < question.json                          # up to four questions at once
fleetlayer ask status                                            # your questions: open, answered, withdrawn, dismissed (or ask list)
fleetlayer ask cancel q_3                                        # you don't need it any more (refused while they type; --force)
fleetlayer ask pending                                           # every question waiting, this session's first
fleetlayer ask "Ship it tomorrow instead?" --replaces q_3         # change it: answers to the old one are refused
```

- `fleetlayer ask pending` names the machines whose questions can't be read now ("Questions on laptop can't be read
  right now: its questions plugin stopped; Fleetlayer is restarting it"; `unreachable` in `--json`): their questions are missing from the list, not
  answered. Don't read an empty list as nothing waiting while one is named.
- **While the person is typing an answer**, `fleetlayer ask cancel` and `--replaces` on that question are refused for a
  moment, saying who's typing: wait for their answer (it's on its way), and use `--force` only when the question truly
  can't stand: they keep what they typed, but you've interrupted them.
- With Fleetlayer's MCP tools (`mcp__fleetlayer__ask` in Claude Code), the `ask` tool does the same with the same
  fields (`question`, `options`, `many`, `text`, `recommend`, …, or `form` as an object); `status` and `cancel` stay in
  the CLI.
- **A step for the person to do** (create a token, sign in somewhere, paste a key into 1Password, press a button only
  they may press) is `--done`: one "Done" button they press when it's done, or their own words instead. Never a
  yes-or-no question: "Yes" to "Can you create the token?" says nothing. For more than one step, put a lead line first
  and each step on a line of its own (up to three): the dashboard numbers them. The answer reads `→ Done`, `→ Done; in
  their own words: …`, or `→ not done yet; in their own words: …` when they wrote instead (something's in the
  way: read it and act on it). In a form it's `"kind": "done"`, with no options.
- Options are short labels; `--recommend` takes the option's number from 1. In a form (`--form`, the MCP tool's
  `form`), mark the option itself: `{"label": "eu", "recommended": true}`. A numbered `recommended` on the question is
  refused. The person may always answer in their own
  words instead (a box every question has): read what they wrote and act on it, as a redirect.
- The CLI refuses a question that's one word with no "?" (`fleetlayer ask ls`): that's a mistyped subcommand, and
  nothing is asked. Ask in a full sentence; `ask list` is `ask status`.
- `--to <handle>` when only one person may answer (on a fleet shared by several people).
- `--title` names the whole form, and `--priority high` for something that holds up real work. Each question
  notifies the person's phone; `--priority low` doesn't (it waits in their apps), for things that can wait.
- **Where they can do it.** The person's Needs you list (phone and dashboard) folds the items that need their computer into
  one row while they're away from it, and filters by what an item needs. Pass `--where desk` for anything that needs
  their computer (Touch ID, their Mac's browser, a terminal), `--where anywhere` for what a phone can do (1Password and
  passkeys work there), or `--where machine:<node>` for one machine, and `--needs touch-id,1password,passkey,browser`
  for what it takes. Left out, both are read from your words.
- **A page to look at** is `--page <space>/<folder>` (a page you made with the `pages` skill) with a line saying what
  to look at: a Done step they tick once they've looked, with their words if they have any.
- At most eight open questions per session. Withdraw the ones you no longer need, so the person isn't asked for nothing.

## Follow-ups on answered questions

- The person keeps every answer in their history and can send a follow-up from it later. It arrives in your session
  as their own words, starting "A follow-up on your question q_N ("title"), answered <when>: …". Treat it as their
  answer changing or adding to what they said; if your session had ended, it resumes you with it.
- In a terminal on a machine they own, `fleetlayer todo done -q <words>` lists what they answered to that machine's
  sessions (`--json` for the rows).

## Your questions outlive you

- A question stays open when your session ends, is closed or its machine restarts or deploys. The person still sees
  it, marked "This session has ended: answering resumes it." So a session may finish and close with questions open:
  it doesn't need to stay up waiting for them.
- When the person answers after your session ended, the answer resumes it (the same session, by its ID), and the
  answer is its first message. Pick up from there: read back what you were doing, then act on the answer.
- Withdraw (`fleetlayer ask cancel`) anything you no longer need before you finish: nothing else takes it away.
- The person may dismiss a question instead of answering: you get "Your question q_3 … was dismissed by alice from
  iPhone: they won't answer it." Go on without it, or ask again differently if you still need it.
- They may also send you a note on a question without answering it ("A note on your question q_3 (…): …"): their
  words, deciding nothing yet. Reply or adjust; the question stays open.
- `fleetlayer ask status` shows an answer that couldn't resume its session ("couldn't be resumed (…): the answer is
  kept") and when a resume carried one.
- Never ask for a password, a token or a key: answers are stored and shown on every device. For a secret the person must paste
  into 1Password, ask with `--done` and the link `fleetlayer secrets link "op://<vault>/<item>/<field>"` prints (it makes the
  item first), and name the vault, the item and the field (the `fleetlayer-1password` skill).

## When to use it, and when not

- Use it when you can go on with other work while you wait: a choice between two designs while you write tests, a
  name for something, whether to ship today.
- When you truly can't go on without the answer, use your harness's own question tool, which stops the session
  until they answer. Where the person has turned that tool into `fleetlayer ask` (Claude Code's AskUserQuestion comes back
  refused with "AskUserQuestion is turned off on this fleet"), run the `fleetlayer ask --form` it gives you, then
  carry on or finish your turn: the answer wakes you.
- Ask once. Don't repeat the question in your replies or ask it again by message: it's already on their screen.
- Never end a turn waiting on the person without asking: a question, a draft or PR for their yes, or a decision left
  in a reply is one they won't see. If you do, the summaries plugin may nudge you once ("You seem to be waiting on
  …"): ask with `fleetlayer ask` then, or carry on if you weren't waiting.

## Setting it up

The plugin runs on every node whose agents may ask, with the `questions` tool it shares to that node's sessions
(`docs/plugins/questions.md` has the node.yaml).
