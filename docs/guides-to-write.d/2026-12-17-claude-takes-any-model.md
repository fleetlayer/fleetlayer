## Claude Code starts with any model name, and Codex ignores one it doesn't know

- **What it is:** `claude --model <typo>` starts as normal. It fails only when the first message is sent ("There's an
  issue with the selected model"), and the transcript marks that message `isApiErrorMessage` with `error:
  model_not_found`. Codex takes an unknown `-m` without complaint and runs on its default model. So anything that
  starts an agent with a model and treats "it started" as "it works" can leave work with a session that can't run, or
  on a model nobody chose.
- **How it was solved:** a switch (`fleetlayer session switch`) watches the new session's first turn. If it ends with
  a refused model, the switch closes the new session and resumes the old one with the reason. The timeline keeps the
  harness's error code on the notice (`code`). (sc-13289)
- **Where it lives now:** docs/usage.md (Switching a session to another agent), docs/protocol.md (timeline items). It
  belongs in a guide on choosing models per session: check the first turn, not the start.
