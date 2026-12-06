//! The link's hello settling its contract, owed deliveries, and a withdrawn token on an open link.

use super::*;

fn hello(extra: Value) -> Hello {
    let mut h = json!({"protocol": 1, "version": "0.4.29", "machine": "m", "user": "u", "publicKey": "age1x", "pqPublicKey": "age1pq1x"});
    h.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(h).unwrap()
}

/// A node from before contracts is link 1; one with an offer gets the highest version both speak; one with none
/// in common is refused with -32019 and told which side to upgrade (docs/compatibility.md).
#[test]
fn a_nodes_hello_settles_the_link_contract() {
    let (answer, _) = settle_link(&hello(json!({}))).unwrap();
    assert_eq!(answer.version, 1);
    let offer = fleetlayer_protocol::contract::get("link").offer();
    let (answer, agreed) = settle_link(&hello(json!({"contract": offer}))).unwrap();
    assert_eq!(answer.version, fleetlayer_protocol::contract::get("link").version);
    assert!(agreed.has("sealed-names"));
    let newer = hello(json!({"contract": {"name": "link", "versions": [90, 91], "capabilities": []}}));
    let e = settle_link(&newer).unwrap_err().rpc_error("control plane", "node");
    assert_eq!(e.code, fleetlayer_protocol::rpc::code::VERSION_MISMATCH);
    assert_eq!(e.data.unwrap()["upgrade"], "control plane");
    assert!(settle_link(&hello(json!({"protocol": 0}))).is_err());
}

#[test]
fn a_plugins_event_is_published_as_the_plugin() {
    assert_eq!(publisher("agents", None).unwrap(), ("-@agents".into(), "node agents".into()));
    assert_eq!(
        publisher("agents", Some("plugin:matrix")).unwrap(),
        ("plugin:matrix@agents".into(), "matrix on agents".into())
    );
    assert!(publisher("agents", Some("planning")).is_err(), "only a plugin may be named");
    assert!(publisher("agents", Some("plugin:x@other")).is_err(), "never another node's");
    assert!(publisher("agents", Some("plugin:")).is_err());
}

#[test]
fn an_approved_sync_names_its_source_bundle_and_target() {
    assert_eq!(
        approved_sync("-@laptop", "sync:file-sync/skills@server"),
        Some(("laptop", "file-sync/skills", "server"))
    );
    assert_eq!(approved_sync("ci@laptop", "sync:file-sync/skills@server"), None);
    assert_eq!(approved_sync("-@laptop", "tool:browser@server"), None);
}

#[tokio::test]
async fn deliveries_owed_by_a_source_are_found_when_it_links() {
    let db = crate::db::open_memory().await.unwrap();
    let t = crate::db::DEFAULT_TENANT;
    for (b, src, tgt) in
        [("file-sync/a", "laptop", "server"), ("file-sync/b", "server", "laptop"), ("file-sync/c", "pi", "vps")]
    {
        sqlx::query(
            "INSERT INTO sync_pending (tenant, bundle, source, target, version, since) VALUES (?, ?, ?, ?, 1, 0)",
        )
        .bind(t)
        .bind(b)
        .bind(src)
        .bind(tgt)
        .execute(&db)
        .await
        .unwrap();
    }
    let app = App {
        db,
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    };
    let mut owed = owed(&app, t, "laptop").await;
    owed.sort();
    assert_eq!(
        owed,
        [
            ("file-sync/a".to_string(), "laptop".to_string(), "server".to_string()),
            ("file-sync/b".to_string(), "server".to_string(), "laptop".to_string())
        ]
    );
    // A target the source dropped: only the source's own row goes.
    let dropped = drop_owed(&app.db, t, "laptop", "file-sync/a", &["server".to_string()]).await.unwrap();
    assert_eq!(dropped, 1);
    assert_eq!(drop_owed(&app.db, t, "laptop", "file-sync/c", &["vps".to_string()]).await.unwrap(), 0, "pi's");
    assert_eq!(super::owed(&app, t, "laptop").await.len(), 1);
}

/// What every ping of an open link asks (sc-9592): a token that's removed, rotated away or whose node is gone no
/// longer counts, whichever process withdrew it (`node remove` and `rotate-token` don't reach the link to kick it).
#[tokio::test]
async fn a_withdrawn_token_stops_counting_for_an_open_link() {
    let db = crate::db::open_memory().await.unwrap();
    let t = crate::db::DEFAULT_TENANT;
    let valid = |name: &'static str, token: String| {
        let db = db.clone();
        async move { token_still_valid(&db, t, name, &crate::db::hash(&token)).await.unwrap() }
    };
    let laptop = crate::db::enrol(&db, t, "laptop").await.unwrap();
    assert!(valid("laptop", laptop.clone()).await);
    assert!(!valid("server", laptop.clone()).await, "another node's name");
    // Rotated now: the old token is gone, the new one counts.
    let new = crate::node_tokens::rotate_now(&db, t, "laptop").await.unwrap();
    assert!(!valid("laptop", laptop).await);
    assert!(valid("laptop", new.clone()).await);
    // The node removed.
    crate::db::remove_node(&db, t, "laptop").await.unwrap();
    assert!(!valid("laptop", new).await);
}
