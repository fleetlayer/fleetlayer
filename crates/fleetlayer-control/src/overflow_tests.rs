use fleetlayer_protocol::link as l;
use serde_json::json;

use super::*;

async fn app() -> App {
    App {
        db: crate::db::open_memory().await.unwrap(),
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    }
}

async fn session(app: &App, id: &str, tab: &str) {
    crate::db::enrol(&app.db, "default", "server").await.unwrap();
    crate::people::agent_admit(&app.db, "default", &format!("{tab}@server"), "admin").await.unwrap();
    let s = json!({"sessionId": id, "meta": {"harness": "claude", "tab": tab, "status": "working", "running": true}, "ended": null});
    crate::db::upsert_session(&app.db, "default", "server", &s).await.unwrap();
}

fn ask(to: &str, on: bool, caller: &str, caller_id: &str) -> l::SessionOverflow {
    l::SessionOverflow {
        to: to.into(),
        on,
        caller: caller.into(),
        caller_session_id: Some(caller_id.into()),
        justification: None,
        address: None,
    }
}

async fn reading(app: &App) -> Option<serde_json::Value> {
    let rows = crate::readings::latest(&app.db, "default", &[KIND.to_string()]).await.unwrap();
    rows.into_iter().find(|r| r["key"] == "server").map(|r| {
        assert_eq!(r["node"], SOURCE, "the control plane's own reading");
        r["data"].clone()
    })
}

/// sc-12809: it's the person's money, so an agent turning the overflow account on for a session (its own included) is
/// `spend`, asked each time even when the policy's own `ask:` rules leave it out; a session gives up its own freely.
#[tokio::test]
async fn turning_the_overflow_account_on_is_asked_and_off_is_a_sessions_own() {
    let app = app().await;
    // A fleet whose person turned asking off for everything they named: `spend` still asks.
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    session(&app, "s1", "review").await;
    session(&app, "s2", "worker").await;
    let e = set(&app, "default", "server", ask("review", true, "review", "s1")).await.unwrap_err();
    assert!(e.message.contains("waiting for the person to approve"), "{e:?}");
    let e = set(&app, "default", "server", ask("review", true, "worker", "s2")).await.unwrap_err();
    assert!(e.message.contains("waiting for the person to approve"), "another's too: {e:?}");
    assert!(!chosen(&app, "default").await.unwrap().has("server", "s1"), "nothing chosen while it's asked");
    // Chosen (as an approval would): it's on, and the node hears it.
    sqlx::query("INSERT INTO session_overflow (tenant, node, session_id, set_by, at) VALUES ('default', 'server', 's1', 'person:p', 0)")
        .execute(&app.db)
        .await
        .unwrap();
    publish(&app, "default", "server").await;
    assert_eq!(reading(&app).await, Some(json!({"all": false, "sessions": ["s1"]})));
    assert!(chosen(&app, "default").await.unwrap().has("server", "s1"));
    assert!(!chosen(&app, "default").await.unwrap().has("server", "s2"));
    // Giving up its own needs nobody.
    let off = set(&app, "default", "server", ask("review", false, "review", "s1")).await.unwrap();
    assert!(!off.on && off.session_id == "s1");
    assert_eq!(reading(&app).await, Some(json!({"all": false, "sessions": []})));
}

/// Another session's off is `close` on it; a rule covering the caller sets the ask's hold, and one about other agents
/// never drops it.
#[tokio::test]
async fn a_rule_about_other_agents_never_drops_the_spend_ask_and_off_for_another_is_close() {
    let app = app().await;
    crate::authz::store(
        &app.db,
        "default",
        "version: 2\ndefault: allow\nask: []\nallow:\n  - { who: \"*\", can: spend, to: \"*\" }\ndeny:\n  - { who: \"*\", can: close, to: \"*\" }\n",
    )
    .await
    .unwrap();
    // An allow rule doesn't stop the built-in ask.
    session(&app, "s1", "review").await;
    session(&app, "s2", "worker").await;
    let e = set(&app, "default", "server", ask("review", true, "worker", "s2")).await.unwrap_err();
    assert!(e.message.contains("waiting for the person to approve"), "{e:?}");
    let e = set(&app, "default", "server", ask("review", false, "worker", "s2")).await.unwrap_err();
    assert!(e.message.contains("may not close"), "{e:?}");
    // A rule about one agent's spending, or about everyone's other verbs, leaves the ask for every other spend (hosted
    // audit's review). (`can: "*"` isn't a verb a policy takes.)
    for rule in ["{ who: \"review@server\", can: spend, for: 30d }", "{ who: \"*\", can: [start, close], for: 1h }"] {
        let text = format!("version: 2\ndefault: allow\nask:\n  - {rule}\n");
        crate::authz::store(&app.db, "default", &text).await.unwrap();
        let e = set(&app, "default", "server", ask("review", true, "worker", "s2")).await.unwrap_err();
        assert!(e.message.contains("waiting for the person to approve"), "{rule}: {e:?}");
        let p = crate::policy::Compiled::parse(&text).unwrap();
        assert_eq!(p.ask_for("worker@server", "spend", "review@server"), Some(crate::policy::ONCE), "{rule}");
        if rule.contains("spend") {
            assert!(p.ask_for("review@server", "spend", "worker@server").is_some_and(|h| h > 0), "theirs decides");
        }
        assert_eq!(p.ask_for("worker@server", "read", "review@server"), None, "only spending");
    }
}

/// A node never publishes the control plane's choice, and a node hears only its own.
#[test]
fn only_the_control_plane_says_and_each_node_hears_its_own() {
    assert!(plane_only(KIND) && !plane_only("claude.overflow"));
    let r = json!({"kind": KIND, "key": "server", "node": SOURCE});
    assert!(for_node(&r, "server") && !for_node(&r, "laptop"));
    assert!(!for_node(&json!({"kind": KIND, "key": "server", "node": "server"}), "server"), "not a node's own word");
}

/// `sessions: all` lets every session, and a paused optional session chosen for it keeps running while it's in use.
#[test]
fn every_session_with_sessions_all() {
    let c = Chosen { all: true, sessions: Default::default() };
    assert!(c.has("any", "s"));
    let c = Chosen { all: false, sessions: [("server".into(), "s1".into())].into_iter().collect() };
    assert!(c.has("server", "s1") && !c.has("laptop", "s1") && !c.has("server", "s2"));
}
