//! Messages between nodes asked once per pair (sc-11020), on a fleet that keeps Fleetlayer's default `ask:`.

use super::*;

/// laptop and server, both the default tenant's, with sessions on each.
async fn two_nodes() -> App {
    let (app, _) = example().await;
    crate::db::enrol(&app.db, "default", "server").await.unwrap();
    for a in ["other@laptop", "review@server", "ops@server"] {
        people::agent_admit(&app.db, "default", a, "admin").await.unwrap();
    }
    app
}

async fn pending(app: &App) -> Vec<serde_json::Value> {
    crate::approvals::list(&app.db, "default", false).await.unwrap()
}

async fn approve(app: &App, id: &str) {
    crate::approvals::decide(&app.db, "default", id, true, None, "test").await.unwrap().unwrap();
}

/// The first message from one node to another asks, keyed by the two nodes with the whole scope of an Allow in front of
/// the person; more messages meanwhile wait on the same request; same-node messages never ask; once allowed, every
/// session on the first node may message every session on the second, but not the other way.
#[tokio::test]
async fn a_message_to_another_node_asks_once_for_the_pair() {
    let app = two_nodes().await;
    check(&app, "default", "recipes@laptop", "message", "other@laptop").await.unwrap();
    let e = check(&app, "default", "recipes@laptop", "message", "review@server").await.unwrap_err();
    assert!(e.message.contains("approv"), "{}", e.message);
    let p = pending(&app).await;
    assert_eq!(p.len(), 1);
    assert_eq!(p[0]["from"], "*@laptop");
    assert!(p[0]["to"].as_str().unwrap().starts_with("*@server#"), "{}", p[0]);
    let detail = p[0]["detail"].as_str().unwrap();
    assert!(
        detail.starts_with("recipes on laptop wants to message review on server.") && detail.contains("now and later")
    );
    // Another sender on laptop, to another session on server: the same request, nothing new to answer.
    assert!(check(&app, "default", "other@laptop", "message", "ops@server").await.is_err());
    assert_eq!(pending(&app).await.len(), 1);

    approve(&app, p[0]["id"].as_str().unwrap()).await;
    check(&app, "default", "other@laptop", "message", "ops@server").await.unwrap();
    check(&app, "default", "recipes@laptop", "message", "review@server").await.unwrap();
    // Held while it's used, with its last use shown beside it for the person to revoke.
    let held = crate::approvals::held(&app.db, "default").await.unwrap();
    assert!(held[0]["lastUsedAt"].as_i64().is_some(), "{}", held[0]);
    // A removed node's pairs go with it: Approvals lists only what still holds.
    let before = crate::approvals::held(&app.db, "default").await.unwrap().len();
    assert!(crate::db::remove_node(&app.db, "default", "server").await.unwrap());
    assert_eq!(crate::approvals::held(&app.db, "default").await.unwrap().len(), before - 1);
    crate::db::enrol(&app.db, "default", "server").await.unwrap();
    // The other way is its own pair.
    assert!(check(&app, "default", "ops@server", "message", "other@laptop").await.is_err());
}

/// A reply never asks, but only one the plane recorded: a session that was never messaged by its target still asks.
#[tokio::test]
async fn only_a_reply_the_plane_recorded_skips_the_ask() {
    let app = two_nodes().await;
    assert!(check(&app, "default", "review@server", "message", "recipes@laptop").await.is_err(), "not a reply");
    crate::acl::log_message(&app.db, "default", "recipes@laptop", "review@server").await.unwrap();
    check(&app, "default", "review@server", "message", "recipes@laptop").await.unwrap();
}

/// An Allow is for the two nodes as they were: a node that joined again under the same name, or changed its key, asks
/// again.
#[tokio::test]
async fn a_node_that_rejoined_or_changed_its_key_asks_again() {
    let app = two_nodes().await;
    let _ = check(&app, "default", "recipes@laptop", "message", "review@server").await;
    approve(&app, pending(&app).await[0]["id"].as_str().unwrap()).await;
    check(&app, "default", "recipes@laptop", "message", "review@server").await.unwrap();
    sqlx::query("UPDATE nodes SET sign_key = 'a new key' WHERE name = 'server'").execute(&app.db).await.unwrap();
    assert!(check(&app, "default", "recipes@laptop", "message", "review@server").await.is_err(), "a new key");
    sqlx::query("UPDATE nodes SET sign_key = NULL, created_at = created_at + 1 WHERE name = 'server'")
        .execute(&app.db)
        .await
        .unwrap();
    assert!(check(&app, "default", "recipes@laptop", "message", "review@server").await.is_err(), "joined again");
}

/// Only Fleetlayer's default `ask:` asks: a policy with its own list (`ask: []`) doesn't, and a deny rule refuses with
/// nothing asked.
#[tokio::test]
async fn rules_in_the_policy_come_first() {
    let app = two_nodes().await;
    store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    check(&app, "default", "recipes@laptop", "message", "review@server").await.unwrap();
    let deny = "version: 2\ndefault: allow\ndeny:\n  - { who: \"*\", can: message, to: \"*@server\" }\n";
    store(&app.db, "default", deny).await.unwrap();
    let e = check(&app, "default", "recipes@laptop", "message", "review@server").await.unwrap_err();
    assert!(!e.message.contains("approv"), "{}", e.message);
    assert!(pending(&app).await.is_empty(), "nothing asked");
    // The same rule written out by hand asks the same way.
    let own = "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: message, to: another-machine, for: 30d }\n";
    store(&app.db, "default", own).await.unwrap();
    assert!(check(&app, "default", "recipes@laptop", "message", "review@server").await.is_err());
    assert_eq!(pending(&app).await[0]["from"], "*@laptop");
}
