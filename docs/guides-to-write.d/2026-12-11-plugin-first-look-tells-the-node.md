## A session manager plugin's agents are missing from the fleet after it restarts

**What it is:** a plugin that watches an outside app (Orca, in this case) and sends events lists its sessions when the
node asks. The node asks once, right after it starts the plugin, and after that it reads the list again only when the
plugin sends `sessions/changed`. The plugin sent that only for changes after its own first look at the app. When the
node's first read came before the app answered, an agent that was already running stayed out of the fleet for hours:
`fleetlayer sessions --all` didn't show it, the plugin's own `session/list` did, and nothing in the node's log said
why. Starting another session in the app made it appear, because that change sent `sessions/changed`.

**How it was solved:** the plugin's first successful look sends `sessions/changed` too (#448). A plugin that loads
its list in the background must tell the node once the list is ready, not only when it changes later. The real-Orca
test starts a second plugin beside a running agent and waits for that notification.

**Where it lives now:** `plugins/orca/src/main.rs` (`watch`), and its test in `plugins/orca/tests/orca_serve.rs`.
It belongs in the plugin-writing guide (`docs/protocol.md`'s session manager section, or a "writing a session manager
plugin" guide) as a rule: tell the node when your first list is ready.
