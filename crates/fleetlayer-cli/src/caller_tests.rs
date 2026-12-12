//! The session the CLI says it runs in (sc-12618).

use std::collections::HashMap;

use crate::caller::caller_from;

fn with(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let vars: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |k| vars.get(k).cloned()
}

/// A command a Codex thread runs names its thread, before the pane or the node's name its daemon's environment may
/// hold from another session's tab; Claude Code's own ID still comes first, and a hook's before that.
#[test]
fn a_codex_command_names_its_thread() {
    let daemon = [("FLEETLAYER_SESSION_ID", "@start-1-2"), ("HERDR_PANE_ID", "w1:p1")];
    let codex = [daemon.as_slice(), &[("CODEX_THREAD_ID", "01a26768")]].concat();
    let c = caller_from(None, None, with(&codex));
    assert_eq!(c["sessionId"], "01a26768");
    assert_eq!(c["address"], "w1:p1", "the address goes along; the node takes the ID first");
    assert_eq!(caller_from(None, None, with(&daemon))["sessionId"], "@start-1-2");
    // A thread a Codex MCP call named comes before the node's name for the session it started
    assert_eq!(caller_from(None, Some("01b".into()), with(&daemon))["sessionId"], "01b");
    assert_eq!(caller_from(None, Some("01b".into()), with(&codex))["sessionId"], "01a26768");
    let claude = [codex.as_slice(), &[("CLAUDE_CODE_SESSION_ID", "c-1")]].concat();
    assert_eq!(caller_from(None, None, with(&claude))["sessionId"], "c-1");
    assert_eq!(caller_from(Some("h".into()), None, with(&claude))["sessionId"], "h");
    // Empty is unset
    assert_eq!(
        caller_from(None, None, with(&[("CODEX_THREAD_ID", ""), ("FLEETLAYER_SESSION_ID", "n")]))["sessionId"],
        "n"
    );
    assert_eq!(caller_from(None, None, with(&[]))["sessionId"], serde_json::Value::Null);
}
