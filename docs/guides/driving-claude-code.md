# Driving Claude Code from outside

Answering a session's question from your phone, pressing Stop from a page, typing a command into a session a person
may be using: anything that drives Claude Code from outside its own terminal reads its hooks, its screen and its
transcript, and presses its keys. Fleetlayer does it in its node and its Claude Code plugin; this page is what we
learned, for anyone building the same (a script, a deck, another integration). It was worked out on Claude Code
2.1.332, so check a newer version's behaviour before relying on a detail. For other agents, see
[Writing a harness integration](harness-integration.md); the messages Fleetlayer uses are in the
[protocol](../protocol.md#blocked-prompts-what-a-session-waits-for-and-answering-it).

## Knowing what it's waiting on

- **Questions and plans** come from `PreToolUse` hooks, for `AskUserQuestion` and `ExitPlanMode`.
- **Permission prompts** come from a `Notification` hook with `permission_prompt` (sent once a prompt has shown for 6
  seconds), joined to the call it's about from `PreToolUse`, and read off the screen.
- **Don't use a `PermissionRequest` hook.** Claude Code switches its skip-permissions option off in any session where
  one is configured, which quietly overrides what the person chose. It also carries no `tool_use_id` to join it to its
  call.
- **Run your hooks `async`, with no output,** so they can't change what Claude does.
- **Clear the prompt** on `PostToolUse`, `UserPromptSubmit` and `Stop`. A prompt the person dismissed with Esc fires no
  hook: the transcript gets a `tool_result` for its call saying "The user doesn't want to proceed with this tool use".
- **A permission dialog's options aren't in any hook**, and they change between versions ("Yes, and switch to auto
  mode" is one), so read them off the screen.
- **Subagents fire the session's own hooks**, with `agent_id` and `agent_type` added. Their calls and results are in
  `<session>/subagents/agent-<agent_id>.jsonl`.

## Answering a prompt

Read the screen again right before pressing a key, so a late answer never lands on the next prompt. A question longer
than the terminal is wide wraps over several lines, each after a `│` rule. So don't look for the question as one
string: compare without white space and the rule, and only inside the form (the numbered menu with its cursor, and the
question between the rule that opens the form and that menu). Otherwise every long question reads as gone, and the same
question quoted in the conversation above counts as showing.

To test with a real permission prompt in a session that skips permissions, add an `ask` rule to the folder's
`.claude/settings.local.json`: `{"permissions": {"ask": ["Bash(touch:*)"]}}` still asks.

## Typing into a session someone may be using

Type only when the agent is idle (not working, no prompt showing) and its input box is empty: the `❯` line between
the last two horizontal rules. A named session shows its name inside the top rule, so match a rule by its leading
dashes, not by being only dashes.

- **Ignore dim text.** An idle session often shows a suggestion in grey on its empty line, and the queue's hint ("Press
  up to edit queued messages") is grey too. Read as plain text they look typed, and every idle session with one looks
  busy. They're drawn dim (SGR 2), so read the screen with its styles (herdr's `--format ansi`, tmux's
  `capture-pane -e`) and leave dim text out of the box, before typing and again just before Enter.
- **Type without Enter, read the box back, and press Enter only when it reads as exactly your text** (wrapped lines and
  all). A person who started typing at the same moment then keeps their text, and nothing of theirs is sent. A long
  paste shows as `[Pasted text #1 +3 lines]`, which counts as reading back. A long line you typed can show that way
  too: a busy Claude Code reads typed text in one go and takes anything around 800 characters or more arriving at once
  as a paste (`[Pasted text #4]`, no line count). So when you type a message's first line and paste the rest after
  it, accept that pill as the first line too, or a message with a long first paragraph stops half-typed. When the
  read-back fails, take your text back out only if it's at the end of the line.
- **Remember what you left in the box**, with exactly how the box read, and offer the person a way on: send it as it
  stands (Enter, whatever the box holds), try again (take it out if it still reads exactly as you left it, type it
  again), or drop it. A newer message should send the earlier one first when the box still holds exactly it, so
  they arrive in order, and a box that empties by itself (someone pressed Enter, or cleared it) resolves it.
- **Keep commands to a list of exact strings** (`/compact`, `/clear`): `/compact <instructions>` would steer the agent.
  Offer only commands that act at once. Most of Claude Code's others open something in the terminal that waits for a
  key (`/model`, `/fast`, `/usage`, `/cost`: a menu or a tabbed dialog) or start a turn (`/init`).
  Only a person's own token should type free text, one line that doesn't start with `/` or `!`, because the agent
  takes it as their words.
- **Never type into a session whose agent has ended.** Its terminal may be a plain shell by now, where typed text runs
  as commands.

## Stop, queued messages and Send now

- **Esc while it works stops the turn**, and a message it had queued is read at once.
- **A message typed while it works is queued:** drawn above the spinner as `❯ <text>` with "Queued · ctrl+enter to send
  now".
- **Send now** is `ctrl+x ctrl+s` as well as `ctrl+enter`. The first is plain control bytes, so it reaches Claude Code
  through any terminal and session manager, where `ctrl+enter` often doesn't.
- **The queue is in the transcript**, as `queue-operation` lines:
  - `enqueue` with `content` for what the person typed, and without content for Claude Code's own items (task notices,
    other sessions' messages);
  - `dequeue` when a turn starts with the oldest;
  - `remove` with the text and a reason (`absorbed_mid_turn` when Claude takes it in at the next tool result).

  Replaying them gives the queue as it stands.
- **A queued message can come back in the input box.** Esc puts the stopped turn's own message back there, and also
  any queued behind it. Claude Code sometimes puts a queued message back unanswered by itself too, and the session sits
  idle with it in the box. Recognise your own text there (letter for letter, or its first line and the pill of the
  rest) only when you saw it in the queue moments before (not one recalled from the prompt history), and offer to send
  it again rather than counting it delivered.

**Taking one queued message back out** is harder: Up puts every queued message back in the input box, one per line,
and writes a `popAll` line for each. Nothing takes out just one, and Up on an empty queue brings back history instead,
which the screen can't tell apart (only the `popAll` lines can). So:

1. only when the box shows the dim hint, and none of Claude Code's own items is queued (Up might take those too);
2. press Up and wait for a run of `popAll` lines after the press;
3. check the box holds exactly those texts, and delete them;
4. type the others back in, with Enter after each, and hand back any that can't go back.

Do it only when every queued message is the same person's: typing someone else's back in would put it under the
editor's name.

## Changing a session's model

Seen on Claude Code 2.1.337 (7 Dec 2026):

- **`/model opus` typed as one line switches with no menu, and changes the default for every new session.** It prints
  "Set model to Opus 5.5 and saved as your default for new sessions" and writes `model` to `~/.claude/settings.json`.
  So does Enter on a row of the menu. Moving one session that way moves every session started after it.
- **The menu has a key for one session.** `/model` alone opens it: a numbered list (`Default`, `Opus`, `Fable`,
  `Sonnet`, `Haiku`, each with the model it stands for), the cursor on the model in use (marked `✔`), and under it
  "s to use this session only · Enter to save". Move with the arrow keys, read the menu again to see the cursor where
  you meant it, then press `s`. It prints "Set model to Haiku 5.5 for this session only". Don't press a row's
  number: it picks and saves.
- **It asks once when the conversation is cached.** "Switch model? … This conversation is cached for the current
  model" with `1. Yes, switch to Haiku 5.5` and `2. No, go back`: Enter confirms. It doesn't ask before the first
  reply or once the cache has expired. Treat any other dialog as the person's (a model that draws on usage credits).
- **It works mid-turn.** The menu opens while the agent works. The reply being written finishes on the old model and
  the next request goes to the new one; the footer still names the old model until that turn ends, and "Set model to
  …" shows for a moment beside the reply instead of in the transcript.
- **Hear changes from the hooks.** `PostModelSwitch` fires at every change, whoever made it, with `from_model` and
  `to_model` (the model's ID, `claude-opus-5-5`). `PreModelSwitch` fires for a row the cursor only moved over, so it
  says nothing about what was chosen. `SessionStart` names the `model` of a session started new, and nothing for a
  resumed one. In the transcript, each reply's `message.model` is the model that wrote it, which is the old one for
  a reply in flight during a switch.
- **A resumed session starts on the default,** not the model it last used, when that was chosen for one session:
  `claude --resume <id>` with no `--model`. `--resume <id> --model sonnet` resumes on Sonnet, with no warning on a
  short session and without touching the default; a long conversation resumed after a break can show "Resume this
  conversation?" first. So whatever resumes sessions for you has to remember the model and pass it: Fleetlayer's
  node keeps the model a person chose (`moved-models.json` in its state directory) and resumes with it after a
  restart or an account move. A session you resume by hand (`claude --resume`) is on the default again.

Fleetlayer's node does this for a signed-in person (`POST /v1/sessions/model`, [protocol](../protocol.md)) and for
an agent (`fleetlayer session model <to> <model>`), whose move the access policy decides as a close of the session.

## Reading what the person said

- **Messages sent while it works aren't `user` records.** They're `attachment` records of type `queued_command`, with
  the text in `prompt`. A reader that looks only at `user` records misses most of what a person says in a long session
  (9 of 17 messages, in one we checked).
- **Pasted text** arrives wrapped in `<pasted_content>` markers.
- **Pictures:** Fleetlayer types a person's words, then a `Picture:` line with the pictures, which show in the box as
  `[Image #N]`. A client that matches what it sent with the transcript by its text should leave that last line out.
- **Files:** each file a person sends adds a `File: <path>` line after their words (before any `Picture:` line), so
  leave those out too when matching by text.

## Testing it

Claude Code refuses a foreground `sleep 90`, so make a long step another way
(`python3 -c "import time; time.sleep(100)"`) when a test needs a session to stay busy. Keep fixtures of real screens
(questions with one choice, several, options with previews) and test your screen reading against them: the screens
change between versions, and a fixture shows you which part did.
