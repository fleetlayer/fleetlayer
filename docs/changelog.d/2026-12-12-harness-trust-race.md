- **Two sessions starting at once on one machine no longer trip over each other.** Getting both folders ready
  edited the harness's trust file (Codex's `config.toml`) through one shared temporary file. One start failed with
  "writing config.toml: No such file or directory", and one folder's trust could be lost. The edits now take turns.
