- **Google's Antigravity CLI (`agy`) is a harness** (sc-12847). agy replaces Gemini CLI. Its plugin,
  `fleetlayer-harness agy`, lists each conversation with its folder and turns, keeps its transcript in Fleetlayer's
  shape and publishes its quotas as `agy.usage` readings. A start or resume passes `--model` and `--effort`, and
  resumes with `--conversation`. A message that comes while agy works is handed over by agy's Stop hook when the turn
  ends, so nothing is typed into its terminal. A message to an idle agy is typed in where the node allows typing for
  agy. Elsewhere it waits for that session's next turn, and the sender hears that it's held. For agy sessions that must take messages at any time, run `agy acp` through the ACP
  plugin (`agy-acp`).
