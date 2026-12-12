## Codex 0.177.1 opens its status panel at launch, and a new session looks stuck

**What it is:** Codex 0.177.1 shows its "Session status" panel (Overview, Configuration, Session, with "esc close" at
the bottom) right after it starts, whether you start it by hand, from a terminal multiplexer or through Fleetlayer.
Until someone presses Esc, the session waits on the panel, and every screen that shows it says it's stuck. Keys typed
while the panel has focus act on the panel, not the input: `c` copies everything and `u` opens the usage settings. So a
first prompt typed into the terminal can be lost or mangled.

**How it was solved:** Codex has no setting for it. In 0.177.1's own code the panel opens only from the `/status`
command, and the release notes and issues don't mention it. Fleetlayer's start reads the pane for up to two seconds
after the session appears, and presses Esc once if the panel shows (its title line and its key hints, both). It does
that before any prompt goes in. Anything else on the screen is left alone.

**Where it lives now:** `crates/fleetlayer-node/src/codex_panel.rs`, called from the start in `start.rs`; the
harnesses doc. It belongs in the guide to running Codex sessions, under the start-up screens you may meet.
