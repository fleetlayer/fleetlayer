## Running Google's Antigravity CLI (agy) beside other agents

**What it is:** Google's Antigravity CLI (`agy`) replaces Gemini CLI. It's closed source and needs a few things a
fleet has to know:

- It keeps no transcript a tool can read unless hooks are set up: its conversations live in SQLite with protobuf
  blobs. With any hook in `~/.gemini/config/hooks.json`, it also writes
  `~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript_full.jsonl`.
- It reads hooks only when it starts, so a session already open needs a restart for new hooks.
- A `PreToolUse` hook that prints no decision counts as an approval, so a logging hook there skips every permission
  prompt. Never install one unless it decides.
- It takes nothing into a conversation from outside its terminal while it's idle. Its local server needs a token that
  only its own agent's commands get, and its sidecars (which can send messages) run only in the Antigravity app. Its
  Stop hook can carry a turn on with `{"decision": "continue", "reason": "<the message>"}`. That's how a message gets in
  while it works.
- `agy acp` speaks ACP with full messaging and permission requests, and a conversation started over ACP resumes in its
  terminal with `agy --conversation <id>`.
- `agy -p` takes the prompt right after `-p`: `agy -p --output-format json "…"` reads the flag as the prompt.
- Signing in on a headless box: `agy login --no-browser` prints a link and waits for the code in the terminal. Do it in
  a terminal the person attaches to (`fleetlayer attach`), so the code never passes through an agent.
- On Linux with no keyring, it keeps its token in a file (`antigravity-oauth-token-unified`) and says so on every run.
- It reads `~/.gemini/GEMINI.md` and `~/.gemini/config/GEMINI.md` as global rules, so instructions written for Gemini
  CLI reach it too.

**How it was solved:** Fleetlayer's `fleetlayer-harness agy` installs only `SessionStart`, `PreInvocation` and `Stop`
hooks, hands messages over at `Stop`, and points to `agy-acp` for sessions that must take messages at any time.

**Where it lives now:** `docs/plugins/agy.md`, `plugins/harness/src/agy.rs` and `hooks.rs`. It should become a guide
on running agy in a fleet, beside the one on Gemini CLI.
