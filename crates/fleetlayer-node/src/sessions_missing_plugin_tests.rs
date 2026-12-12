//! The registry's word on sessions whose harness has no plugin on this node (sc-12591).

use super::tests::info;
use super::*;
use serde_json::json;

/// Codex sessions on a node with no codex plugin say so, on each session and in the node's health, until a plugin
/// that speaks for Codex is running; a harness Fleetlayer has no plugin for is left alone (sc-12591).
#[tokio::test]
async fn sessions_of_a_harness_without_its_plugin_say_so() {
    crate::test_watchdog::watch();
    let r = Registry::default();
    let list = vec![
        info("c1", "review", json!({"harness": "codex"})),
        info("c2", "tests", json!({"harness": "codex"})),
        info("a1", "pair", json!({"harness": "aider"})),
    ];
    r.replace("herdr", Role::Manager, list).await;
    let missing = |id: &'static str| {
        let r = &r;
        async move { r.get(id).await.unwrap().meta.capabilities.unwrap().missing_plugin }
    };
    let note = missing("c1").await.expect("a note on the Codex session");
    assert!(note.starts_with("Codex sessions run here, but this machine has no codex plugin running"), "{note}");
    assert_eq!(missing("a1").await, None);
    assert_eq!(crate::capabilities::missing_plugin_problems(&r).await, vec![note], "one line for both Codex sessions");

    let codex = ext::HarnessRole { harnesses: vec!["codex".into()], ..Default::default() };
    r.set_roles("codex", ext::Roles { harness: Some(codex), ..Default::default() });
    assert_eq!(missing("c1").await, None);
    assert!(crate::capabilities::missing_plugin_problems(&r).await.is_empty());
}
