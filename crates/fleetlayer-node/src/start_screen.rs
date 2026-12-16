//! A just-opened session that its harness plugin hasn't listed yet (a long Codex thread resumed through its daemon):
//! which ID its screen is read by for the checks a start or resume makes on it (Codex's status panel, start-up
//! screens), and its pane joined to the plugin's session once that's listed, so it shows as one (sc-12601).

use std::time::Duration;

use fleetlayer_protocol::ext;

/// How long a pane waits for its harness plugin to list the session it opened.
pub const JOIN_WITHIN: Duration = Duration::from_secs(10 * 60);

/// In the background: the pane at `address` joins session `id` once its harness plugin lists it, and the name the
/// start gave its MCP server (`FLEETLAYER_SESSION_ID`) becomes the session's, as it does for a start listed in time.
pub fn join_later(node: &std::sync::Arc<crate::Node>, manager: &str, address: &str, id: &str, name: &str) {
    let (node, manager, pane, id, name) =
        (node.clone(), manager.to_string(), ext::unnamed_session_id(address), id.to_string(), name.to_string());
    opening().insert(pane.clone(), id.clone());
    tokio::spawn(async move {
        let joined = join_when_listed(&node.registry, &manager, &pane, &id, JOIN_WITHIN).await;
        opening().remove(&pane);
        if joined {
            node.registry.alias(&name, &id, &format!("start:{manager}"));
        }
    });
}

/// Each pane waiting to join the session its start made through its harness plugin (`@<address>` to the session's
/// ID), while it waits.
fn opening() -> std::sync::MutexGuard<'static, std::collections::HashMap<String, String>> {
    static OPENING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
        std::sync::OnceLock::new();
    OPENING.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// The session a start made for the pane `unnamed` (`@<address>`), while the pane hasn't joined it: closing the pane
/// then lets go of that session too. A Codex start that stopped on a screen before its TUI opened the thread left the
/// thread loaded in Codex's daemon, listed as an idle session with no tab after its pane was closed (sc-13257).
pub fn opened_for(unnamed: &str) -> Option<String> {
    opening().get(unnamed).cloned()
}

/// Join the pane `unnamed` (its session manager's `@<address>`) to session `id` once its harness plugin lists it, as a
/// start does while it waits. True when they're one session.
pub async fn join_when_listed(
    registry: &crate::sessions::Registry,
    manager: &str,
    unnamed: &str,
    id: &str,
    within: Duration,
) -> bool {
    let mut changes = registry.subscribe();
    let wait = async {
        loop {
            if registry.join(manager, unnamed, id).await {
                return true;
            }
            // Joined some other way (the manager named the pane itself)
            if registry.get(id).await.is_some_and(|s| in_pane(&s, unnamed.trim_start_matches('@'))) {
                return true;
            }
            if let Err(tokio::sync::broadcast::error::RecvError::Closed) = changes.recv().await {
                return false;
            }
        }
    };
    let joined = tokio::time::timeout(within, wait).await.unwrap_or(false);
    if joined {
        tracing::info!(session = %id, pane = %unnamed, "its harness plugin listed it: joined to its pane");
    } else {
        tracing::warn!(session = %id, pane = %unnamed, "its harness plugin didn't list it in time: the pane stays apart");
    }
    joined
}

/// Whether session `s` runs in the pane at `address`: its session manager runs it there. Having a session manager isn't
/// enough: one joined to another pane isn't this start's (sc-12674).
pub fn in_pane(s: &crate::sessions::Session, address: &str) -> bool {
    s.manager.is_some()
        && (s.meta.address.as_deref() == Some(address)
            || s.manager_id.as_deref() == Some(ext::unnamed_session_id(address).as_str()))
}

/// The ID to read a just-opened session's screen by: its own once it's listed, else its pane's (`@<address>`).
pub async fn on_screen(registry: &crate::sessions::Registry, session_id: Option<&str>, address: &str) -> String {
    match session_id {
        Some(id) if registry.get(id).await.is_some() => id.to_string(),
        _ => ext::unnamed_session_id(address),
    }
}

#[cfg(test)]
mod tests {
    /// A just-opened session's screen is read by its own ID once it's listed, else by its pane's: a resumed Codex
    /// thread its plugin hadn't listed yet had its status panel left open (sc-12601).
    #[tokio::test]
    async fn a_session_not_listed_under_its_id_yet_is_read_through_its_pane() {
        crate::test_watchdog::watch();
        let r = crate::sessions::Registry::default();
        let pane = serde_json::from_value(serde_json::json!({"sessionId": "@w5:pBS", "title": "factgraph",
            "_meta": {"fleetlayer.dev/session": {"harness": "codex", "address": "w5:pBS", "tab": "factgraph",
                                                  "status": "idle", "running": true}}}))
        .unwrap();
        r.replace("herdr", crate::sessions::Role::Manager, vec![pane]).await;
        assert_eq!(
            super::on_screen(&r, Some("01a26768"), "w5:pBS").await,
            "@w5:pBS",
            "known to the plugin, not listed"
        );
        assert_eq!(super::on_screen(&r, None, "w5:pBS").await, "@w5:pBS");
        assert_eq!(super::on_screen(&r, Some("@w5:pBS"), "w5:pBS").await, "@w5:pBS");
        let thread = serde_json::from_value(serde_json::json!({"sessionId": "01a26768", "title": "factgraph",
            "_meta": {"fleetlayer.dev/session": {"harness": "codex", "status": "idle", "running": true}}}))
        .unwrap();
        r.replace("codex", crate::sessions::Role::Harness, vec![thread]).await;
        assert_eq!(super::on_screen(&r, Some("01a26768"), "w5:pBS").await, "01a26768");
    }

    /// A pane still waiting to join names the session its start made, so closing the pane lets go of it (sc-13257).
    #[test]
    fn a_pane_waiting_to_join_names_the_session_its_start_made() {
        super::opening().insert("@w9:pX".into(), "t-1".into());
        assert_eq!(super::opened_for("@w9:pX").as_deref(), Some("t-1"));
        assert_eq!(super::opened_for("@w9:pY"), None);
        super::opening().remove("@w9:pX");
    }

    /// The pane of a resume its harness plugin listed late joins the plugin's session once it's listed: one row, not
    /// two (sc-12601, factgraph twice on the phone).
    #[tokio::test]
    async fn a_pane_joins_the_session_its_plugin_lists_late() {
        crate::test_watchdog::watch();
        let r = std::sync::Arc::new(crate::sessions::Registry::default());
        let pane = serde_json::from_value(serde_json::json!({"sessionId": "@w5:pBS", "title": "factgraph",
            "_meta": {"fleetlayer.dev/session": {"harness": "codex", "address": "w5:pBS", "tab": "factgraph",
                                                  "status": "idle", "running": true}}}))
        .unwrap();
        r.replace("herdr", crate::sessions::Role::Manager, vec![pane]).await;
        let waiting = {
            let r = r.clone();
            tokio::spawn(async move {
                super::join_when_listed(&r, "herdr", "@w5:pBS", "01a26768", std::time::Duration::from_secs(20)).await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let thread = serde_json::from_value(serde_json::json!({"sessionId": "01a26768", "title": "factgraph",
            "_meta": {"fleetlayer.dev/session": {"harness": "codex", "status": "idle", "running": true}}}))
        .unwrap();
        r.replace("codex", crate::sessions::Role::Harness, vec![thread]).await;
        assert!(waiting.await.unwrap(), "joined");
        let ids: Vec<String> = r.all().await.into_iter().map(|s| s.session_id).collect();
        assert_eq!(ids, vec!["01a26768".to_string()], "one row");
        assert!(r.get("01a26768").await.unwrap().manager.is_some());
        // Nothing listed in time: false, and the pane stays
        assert!(!super::join_when_listed(&r, "herdr", "@w9:x", "nope", std::time::Duration::from_millis(50)).await);
        // Its session joined to another pane isn't this pane's: false (sc-12674)
        let s = r.get("01a26768").await.unwrap();
        assert!(super::in_pane(&s, "w5:pBS"));
        assert!(!super::in_pane(&s, "w5:pOther"));
        assert!(
            !super::join_when_listed(&r, "herdr", "@w5:pOther", "01a26768", std::time::Duration::from_millis(50)).await
        );
    }
}
