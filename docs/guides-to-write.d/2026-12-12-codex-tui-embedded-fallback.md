# A Codex TUI that says "open in another app" after its first turn

**What happens.** From Codex 0.172 the TUI is a client of a per-user app-server daemon. When its quick check of the
daemon's socket times out (the daemon is busy, say starting two threads at once) or the daemon is another version, the
TUI falls back to an embedded app server without saying so. If the thread was made through the daemon (by a tool that
drives Codex, or another terminal), the embedded server can't write it: Codex logs "thread-store conflict: thread ...
already has an active writer", and the TUI shows "This conversation is open in another app. Close it there and press R
to continue here." Pressing R doesn't help. Turns sent through the daemon still work; only the terminal is locked.

**How it was found.** Codex's own log database (`~/.codex/logs_2.sqlite`) records each process: the locked TUI's
process logged app-server requests on connection 0 (its own embedded server) and the thread-store conflict, while a
working TUI logged none and resumed through the daemon's connection.

**The fix.** Open the thread with `codex resume <id> --remote unix://` (the daemon's default socket), so the TUI joins
the daemon or exits with "failed to connect to remote app server". Fleetlayer does this for every session its Codex
plugin makes (sc-12611 follow-up).

**Where it lives now.** docs/harnesses.md (Codex) and docs/guides/harness-integration.md.
