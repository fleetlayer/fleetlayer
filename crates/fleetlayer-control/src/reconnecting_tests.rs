use serde_json::json;

use super::*;
use crate::db;

const T: &str = db::DEFAULT_TENANT;

fn live(id: &str) -> Value {
    json!({"sessionId": id, "meta": {"tab": id, "running": true}, "ended": null})
}

fn listed(fleet: &Value) -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = fleet["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["sessionId"].as_str().unwrap().to_string(), s["reconnecting"] == json!(true)))
        .collect();
    v.sort();
    v
}

/// A node that isn't linked (the control plane just started, or the node is restarting) keeps its sessions listed as
/// reconnecting, with when it was last seen, until it's been gone past the grace; an ended one is listed as before.
#[tokio::test]
async fn an_unlinked_nodes_sessions_stay_listed_as_reconnecting_until_the_grace_is_up() {
    let app = crate::peers::tests::app().await;
    db::enrol(&app.db, T, "laptop").await.unwrap();
    db::node_alive(&app.db, T, "laptop").await.unwrap();
    let ended =
        json!({"sessionId": "old", "meta": {"tab": "old", "running": false}, "ended": {"at": "2026-12-06T00:00:00Z"}});
    db::replace_sessions(&app.db, T, "laptop", &[live("s1"), ended]).await.unwrap();
    let fleet = crate::api::fleet(&app, T).await.unwrap();
    assert_eq!(listed(&fleet), [("old".to_string(), false), ("s1".to_string(), true)]);
    let s1 = fleet["sessions"].as_array().unwrap().iter().find(|s| s["sessionId"] == "s1").unwrap();
    assert!(s1["lastSeen"].as_i64().is_some_and(|t| now_ms() - t < 60_000), "{s1}");

    // Gone past the grace: listed as before, unmarked, under a node that's offline.
    sqlx::query("UPDATE nodes SET last_seen_at = ? WHERE name = 'laptop'")
        .bind(now_ms() - grace() - 1000)
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(
        listed(&crate::api::fleet(&app, T).await.unwrap()),
        [("old".to_string(), false), ("s1".to_string(), false)]
    );
}

/// A node that just linked lists only what its managers reported so far: what it leaves out stays listed as
/// reconnecting until a list names it again or the minute after linking is up. Later lists are believed as they are.
#[tokio::test]
async fn a_just_linked_nodes_early_lists_dont_drop_its_sessions() {
    let app = crate::peers::tests::app().await;
    let online = vec!["laptop".to_string()];
    let seen = HashMap::new();
    let marked = |sessions: Vec<Value>| {
        let mut s: Vec<Value> = sessions
            .into_iter()
            .map(|mut x| {
                x["node"] = json!("laptop");
                x
            })
            .collect();
        mark(&app, T, &online, &seen, &mut s);
        listed(&json!({"sessions": s}))
    };
    let ended = json!({"sessionId": "done", "meta": {"running": false}, "ended": {"at": "x"}});
    app.links.held.linked(T, "laptop");
    // Its first list after a restart: only s1 so far.
    app.links.held.listed(&app, T, "laptop", &[live("s1"), live("s2"), ended.clone()], &[live("s1")]);
    assert_eq!(
        marked(vec![live("s1")]),
        [("s1".to_string(), false), ("s2".to_string(), true)],
        "an ended one isn't held"
    );
    // s2 is listed again: no longer held.
    app.links.held.listed(&app, T, "laptop", &[live("s1")], &[live("s1"), live("s2")]);
    assert_eq!(marked(vec![live("s1"), live("s2")]), [("s1".to_string(), false), ("s2".to_string(), false)]);
    // Left out again within the minute: held; once the minute is up, the list is believed.
    app.links.held.listed(&app, T, "laptop", &[live("s1"), live("s2")], &[live("s1")]);
    assert_eq!(marked(vec![live("s1")]).len(), 2);
    app.links.held.nodes.lock().unwrap().get_mut(&(T.to_string(), "laptop".to_string())).unwrap().at -= LINK_GRACE_MS;
    assert_eq!(marked(vec![live("s1")]), [("s1".to_string(), false)]);
    app.links.held.listed(&app, T, "laptop", &[live("s1"), live("s3")], &[live("s1")]);
    assert_eq!(marked(vec![live("s1")]), [("s1".to_string(), false)], "after the minute nothing is held");
}
