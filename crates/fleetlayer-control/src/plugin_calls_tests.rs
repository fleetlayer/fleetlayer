//! A person's call to a plugin (sc-10266): only a person's, only to a node that agreed `plugin-call`, plain names,
//! rate-limited, audited before it goes out (and its refusal after), with the person the plane named.

use std::sync::Arc;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::{PluginCall, call_as_person};
use crate::App;

/// A node whose plugin answers with what it was asked, or refuses `nope`.
#[derive(Default)]
struct Node {
    asked: Mutex<Vec<(String, Value)>>,
}

#[async_trait]
impl Handler for Node {
    async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        self.asked.lock().await.push((method.into(), p.clone()));
        if p["method"] == "nope" {
            return Err(RpcError::refused("you may not"));
        }
        Ok(json!({"done": p["method"], "by": p["person"]}))
    }
}

struct Quiet;

#[async_trait]
impl Handler for Quiet {
    async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
        Err(RpcError::method_not_found(method))
    }
}

async fn app_with(agreed: bool) -> (Arc<App>, Arc<Node>) {
    let app = Arc::new(App {
        db: crate::db::open_memory().await.unwrap(),
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    });
    // nathan owns home; dana is another member, who can't see it.
    crate::db::enrol(&app.db, "default", "home").await.unwrap();
    let mut ids = vec![];
    for handle in ["nathan", "dana"] {
        let i = crate::people::NewInvite { handle, role: "member", teams: &[], person: None };
        let code = crate::people::invite(&app.db, "default", i, "admin").await.unwrap();
        let who = crate::people::Redeemer::New { display_name: handle };
        ids.push(crate::people::invite_redeem(&app.db, &code, who).await.unwrap().person);
    }
    let owner = crate::people::Owner::Person(ids[0].clone());
    crate::people::node_owner(&app.db, "default", "home", Some(&owner), "admin", "default").await.unwrap();
    let (a_tx, a_rx) = tokio::sync::mpsc::channel(16);
    let (b_tx, b_rx) = tokio::sync::mpsc::channel(16);
    let node = Arc::new(Node::default());
    let (to_node, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Quiet));
    let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, node.clone());
    let key = ("default".to_string(), "home".to_string());
    app.links.nodes.lock().await.insert(key.clone(), crate::link::NodeConn { peer: to_node, conn: 0 });
    let capabilities = if agreed { vec!["restart".into(), "plugin-call".into()] } else { vec!["restart".into()] };
    let contract =
        fleetlayer_protocol::contract::Answer { name: "link".into(), version: 1, capabilities, deprecations: vec![] };
    app.links.contracts.lock().await.insert(key, contract);
    (app, node)
}

fn call(method: &str) -> PluginCall {
    PluginCall { node: "home".into(), plugin: "leases".into(), method: method.into(), args: json!({"id": 7}) }
}

async fn audit(app: &App) -> Vec<(String, String, String, String, String)> {
    sqlx::query_as("SELECT decision, subject, verb, target, reason FROM audit_log ORDER BY seq")
        .fetch_all(&app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_persons_call_reaches_the_plugin_as_them_and_is_audited() {
    let (app, node) = app_with(true).await;
    let done = call_as_person(&app, "default", "person:nathan", &call("release")).await.unwrap();
    assert_eq!(done, json!({"done": "release", "by": "person:nathan"}));
    let asked = node.asked.lock().await.clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, l::method::PLUGIN_CALL_SERVE);
    let served: l::PluginCallServe = serde_json::from_value(asked[0].1.clone()).unwrap();
    assert_eq!((served.plugin.as_str(), served.person.as_str()), ("leases", "person:nathan"));
    assert_eq!(served.args, json!({"id": 7}));
    let row = ("allowed", "person:nathan", "call", "plugin:leases@home", "release {\"id\":7}");
    let rows = audit(&app).await;
    assert_eq!(rows.len(), 1);
    assert_eq!((&*rows[0].0, &*rows[0].1, &*rows[0].2, &*rows[0].3, &*rows[0].4), row);
    // The plugin's refusal comes back as it is, and is in the log too.
    let e = call_as_person(&app, "default", "person:nathan", &call("nope")).await.unwrap_err();
    assert_eq!(e.message, "you may not");
    let rows = audit(&app).await;
    assert_eq!((rows[2].0.as_str(), rows[2].4.as_str()), ("denied", "nope: you may not"));
}

#[tokio::test]
async fn only_a_person_calls_and_only_a_node_that_agreed() {
    let (app, node) = app_with(true).await;
    for who in ["build@home", "service:dashboard", "admin"] {
        let e = call_as_person(&app, "default", who, &call("release")).await.unwrap_err();
        assert!(e.message.contains("only a person"), "{who}: {}", e.message);
    }
    for bad in [
        PluginCall { plugin: "leases@x".into(), ..call("release") },
        PluginCall { node: "home/x".into(), ..call("release") },
        PluginCall { method: "a b".into(), ..call("release") },
        PluginCall { args: json!({"x": "y".repeat(17 * 1024)}), ..call("release") },
    ] {
        let e = call_as_person(&app, "default", "person:nathan", &bad).await.unwrap_err();
        assert_eq!(e.code, fleetlayer_protocol::rpc::code::INVALID_PARAMS, "{}", e.message);
    }
    // A node the person can't see in their fleet: the same words whether it's there, offline or not at all.
    let e = call_as_person(&app, "default", "person:dana", &call("release")).await.unwrap_err();
    assert_eq!(e.message, "you can't call plugins on home");
    let away = PluginCall { node: "away".into(), ..call("release") };
    let e = call_as_person(&app, "default", "person:dana", &away).await.unwrap_err();
    assert_eq!(e.message, "you can't call plugins on away");
    assert!(node.asked.lock().await.is_empty());
    assert!(audit(&app).await.is_empty(), "nothing went out");
    let (old, node) = app_with(false).await;
    let e = call_as_person(&old, "default", "person:nathan", &call("release")).await.unwrap_err();
    assert!(e.message.contains("upgrade it"), "{}", e.message);
    assert!(node.asked.lock().await.is_empty());
}
