## Codex sessions that show as unreadable

- **What it is:** a machine runs Codex sessions, but its node.yaml has no codex plugin. Each session lists, but its
  transcript "can't be read", messages are only typed into its terminal, and its approvals can't be answered from
  elsewhere. The machine looked healthy, so one went eleven days like that.
- **How it was solved:** the node's health now names the missing harness plugin and the command that adds it, so the
  Machines page shows it, and the phone app and the dashboard say the same on each such session. The fix is adding
  the plugin to node.yaml and restarting the node.
- **Where it lives now:** `crates/fleetlayer-node/src/capabilities.rs` (`missing_plugin`), docs/harnesses.md
  ("Setting them up"), docs/plugins/codex.md. Guide: a troubleshooting entry in "Running Codex on your fleet".
