//! The session a command runs in, as every `fleetlayer` command tells the node (`caller`).

use serde_json::{Value, json};

/// The session a hook runs for, from what Claude Code passed it (`fleetlayer ask hook`): it comes before the
/// environment's.
pub(crate) static HOOK_SESSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The Codex thread a shared tool's calls come from, as the bridge last read it (`mcp_bridge::Thread`).
pub(crate) static MCP_THREAD: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub(crate) fn caller() -> Value {
    let thread = MCP_THREAD.lock().unwrap_or_else(|e| e.into_inner()).clone();
    caller_from(HOOK_SESSION.get().cloned(), thread, |k| std::env::var(k).ok())
}

/// The session the CLI runs in, as it tells the node, from `env`. The node answers for a session it lists by that ID
/// (or alias), else by the address, else as a shell: it never takes an ID it doesn't list.
pub(crate) fn caller_from(hook: Option<String>, thread: Option<String>, env: impl Fn(&str) -> Option<String>) -> Value {
    let env = |k: &str| env(k).filter(|v| !v.is_empty());
    json!({
        // Claude Code's own; then Codex's, which it sets for each command its thread runs (sc-12618): those run in
        // Codex's daemon, whose environment holds whatever the TUI that started it had, another session's tab
        // included; then the thread a Codex MCP call named (a bridge's); then the one the node gave a session it started
        // where the agent passes none (Codex's MCP servers).
        "sessionId": hook
            .or_else(|| env("CLAUDE_CODE_SESSION_ID"))
            .or_else(|| env("CODEX_THREAD_ID"))
            .or(thread)
            .or_else(|| env("FLEETLAYER_SESSION_ID")),
        "address": env("FLEETLAYER_SESSION_ADDRESS").or_else(|| env("HERDR_PANE_ID")),
    })
}
