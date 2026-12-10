//! Settling says whose outcome is unknown by asking their node (sc-10593).
//!
//! A say goes out on a node's link; when the link closes before its answer comes back, the control plane can't tell
//! whether anything was typed, and the message ID is left `unknown` (`sends.rs`). The node keeps every say it was
//! given and how it ended (the node's `say_record.rs`), so the plane asks it with `link/say_outcome`: when the same
//! message is tried again, and when the node links again. What it answers settles the ID: typed means sent (a retry
//! gets that answer), never arrived frees it (a retry types it). A node that didn't agree `say-outcome` (an older
//! Fleetlayer), one that isn't linked, or one that can't tell leaves it unknown, as before.

use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::link as l;

use crate::App;

/// How long the plane waits for a node's answer.
const ASK_WITHIN: Duration = Duration::from_secs(10);
/// How long after a node links the plane asks: a say on the link it replaced may still be failing as it closes.
const AFTER_LINK: Duration = Duration::from_secs(5);
/// How long the plane waits to ask again about says the node is still typing.
const PENDING_AGAIN: Duration = Duration::from_secs(30);
/// The most says asked about at once.
const BATCH: usize = 100;

/// Why a say's outcome stayed unknown, for the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Still {
    /// The node isn't linked now: asking again once it's back may tell.
    Offline,
    /// The node is typing it now.
    Pending,
    /// The node can't tell (it was cut off mid-say, or the node runs an older Fleetlayer).
    CantTell,
}

/// The 409 for a message whose outcome is still unknown (`still`: why, when its node was asked), with `askAgain`
/// when a later try of the same ID may find out (the node is back, or done typing it).
pub fn unknown_body(still: Option<Still>) -> String {
    let (message, later) = match still {
        Some(Still::Offline) => (
            "this message was sent before and may have been typed: it isn't sent again. Its machine can't be asked \
             now: try again once it's back to find out",
            true,
        ),
        Some(Still::Pending) => {
            ("this message is being typed now: try again in a moment to find out how it went", true)
        }
        _ => ("this message was sent before and may have been typed: it isn't sent again", false),
    };
    serde_json::json!({"error": "outcome_unknown", "message": message, "askAgain": later}).to_string()
}

/// What the node says became of each say (by its ID on the node, `<person>/<messageId>`), or why it can't be asked:
/// not linked or no answer in time, or it didn't agree `say-outcome`.
async fn ask(app: &App, tenant: &str, node: &str, says: Vec<l::SayAsked>) -> Result<Vec<l::SayOutcome>, Still> {
    let agreed = app
        .links
        .contracts
        .lock()
        .await
        .get(&(tenant.to_string(), node.to_string()))
        .is_some_and(|c| c.capabilities.iter().any(|c| c == "say-outcome"));
    let peer = app.links.peer(tenant, node).await.ok_or(Still::Offline)?;
    if !agreed {
        return Err(Still::CantTell);
    }
    let asked = says.len();
    match peer.request_within::<_, l::SayOutcomes>(l::method::SAY_OUTCOME, &l::SayOutcomeAsk { says }, ASK_WITHIN).await
    {
        Ok(o) if o.says.len() == asked => Ok(o.says),
        Ok(_) => {
            tracing::warn!(%node, "a node answered link/say_outcome for a different number of says");
            Err(Still::CantTell)
        }
        Err(e) => {
            tracing::info!(%node, "asking a node what became of says: {}", e.message);
            Err(Still::Offline)
        }
    }
}

/// Message `id` from `person` to `target` (`<tab>@<node>`) has an unknown outcome: ask its node, and settle it with
/// the answer. Ok when it changed (the caller looks at the message again), or why it's still unknown.
pub async fn settle(app: &App, tenant: &str, person: &str, id: &str, target: &str) -> Result<(), Still> {
    let Some((_, node)) = target.rsplit_once('@') else { return Err(Still::CantTell) };
    let sent_at = match crate::sends::unknown_since(&app.db, tenant, person, id).await {
        Ok(Some(at)) => at,
        Ok(None) => return Ok(()),
        Err(e) => {
            tracing::error!("reading message {id}: {e}");
            return Err(Still::CantTell);
        }
    };
    let asked = vec![l::SayAsked { id: format!("{person}/{id}"), sent_at }];
    let told = ask(app, tenant, node, asked).await?.pop().ok_or(Still::CantTell)?;
    match crate::sends::settle(&app.db, tenant, person, id, &told).await {
        Ok(true) => {
            tracing::info!(%node, message = %id, state = %told.state, "settled a say whose outcome was unknown");
            Ok(())
        }
        Ok(false) if told.state == "pending" => Err(Still::Pending),
        Ok(false) => Err(Still::CantTell),
        Err(e) => {
            tracing::error!("settling message {id}: {e}");
            Err(Still::CantTell)
        }
    }
}

/// Node `node` linked: settle every message to its sessions whose outcome is unknown, asking once more a little later
/// about any it's still typing.
pub async fn on_link(app: Arc<App>, tenant: String, node: String) {
    tokio::time::sleep(AFTER_LINK).await;
    let pending = settle_all(&app, &tenant, &node).await;
    if pending > 0 {
        tokio::time::sleep(PENDING_AGAIN).await;
        settle_all(&app, &tenant, &node).await;
    }
}

/// Settle what can be of the messages to `node` whose outcome is unknown. How many the node is still typing.
async fn settle_all(app: &App, tenant: &str, node: &str) -> usize {
    let unknown = match crate::sends::unknown_on(&app.db, tenant, node).await {
        Ok(u) => u,
        Err(e) => {
            tracing::error!(%node, "reading messages with unknown outcomes: {e}");
            return 0;
        }
    };
    let (mut settled, mut pending) = (0, 0);
    for batch in unknown.chunks(BATCH) {
        let asked = batch.iter().map(|(p, id, at)| l::SayAsked { id: format!("{p}/{id}"), sent_at: *at }).collect();
        let Ok(told) = ask(app, tenant, node, asked).await else { break };
        for ((person, id, _), told) in batch.iter().zip(told) {
            match crate::sends::settle(&app.db, tenant, person, id, &told).await {
                Ok(true) => settled += 1,
                Ok(false) if told.state == "pending" => pending += 1,
                Ok(false) => {}
                Err(e) => tracing::error!("settling message {id}: {e}"),
            }
        }
    }
    if !unknown.is_empty() {
        tracing::info!(%node, unknown = unknown.len(), settled, pending, "asked a node what became of says");
    }
    pending
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use async_trait::async_trait;
    use fleetlayer_plugin::{Handler, Peer};
    use fleetlayer_protocol::rpc::RpcError;
    use serde_json::{Value, json};
    use tokio::sync::{Mutex, mpsc};

    use super::*;
    use crate::db::DEFAULT_TENANT as T;
    use crate::link::NodeConn;
    use crate::sends::Begin;

    /// A node that takes a say and never answers (its link closes first), and answers `link/say_outcome` from
    /// `told`: what it knows of each say by its ID, `none` for any other.
    #[derive(Default)]
    struct FakeNode {
        told: std::sync::Mutex<HashMap<String, Value>>,
        got_say: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    }

    #[async_trait]
    impl Handler for FakeNode {
        async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
            if method == l::method::SESSION_ACT_SERVE {
                if let Some(tx) = self.got_say.lock().await.take() {
                    let _ = tx.send(());
                }
                std::future::pending::<()>().await;
            }
            if method == l::method::SAY_OUTCOME {
                let told = self.told.lock().unwrap();
                let says: Vec<Value> = p["says"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| {
                        let id = a["id"].as_str().unwrap();
                        told.get(id).cloned().unwrap_or_else(|| json!({"id": id, "state": "none"}))
                    })
                    .collect();
                return Ok(json!({ "says": says }));
            }
            Err(RpcError::method_not_found(method))
        }
    }

    struct Nothing;
    #[async_trait]
    impl Handler for Nothing {
        async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found(method))
        }
    }

    async fn app() -> Arc<App> {
        Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    /// Node `home` links, agreeing `say-outcome` or not. Aborting the handle closes its link.
    async fn link(app: &App, agreed: bool) -> (Arc<FakeNode>, Peer, tokio::task::JoinHandle<()>) {
        let (a_tx, a_rx) = mpsc::channel(16);
        let (b_tx, b_rx) = mpsc::channel(16);
        let fake = Arc::new(FakeNode::default());
        // The node's frames reach the plane through a relay: ending it closes the link, as a dropped socket does.
        let (relay_tx, relay_rx) = mpsc::channel(16);
        let (plane_side, _) = fleetlayer_plugin::connect_frames(relay_rx, b_tx, Arc::new(Nothing));
        let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, fake.clone());
        let mut from_node: mpsc::Receiver<String> = a_rx;
        let task = tokio::spawn(async move {
            while let Some(frame) = from_node.recv().await {
                if relay_tx.send(frame).await.is_err() {
                    break;
                }
            }
        });
        let key = (T.to_string(), "home".to_string());
        app.links.nodes.lock().await.insert(key.clone(), NodeConn { peer: plane_side.clone(), conn: 0 });
        let capabilities = if agreed { vec!["say-outcome".to_string()] } else { vec![] };
        let answer = fleetlayer_protocol::contract::Answer {
            name: "link".into(),
            version: 1,
            capabilities,
            deprecations: vec![],
        };
        app.links.contracts.lock().await.insert(key, answer);
        (fake, plane_side, task)
    }

    async fn unlink(app: &App, task: tokio::task::JoinHandle<()>) {
        task.abort();
        app.links.nodes.lock().await.remove(&(T.to_string(), "home".to_string()));
    }

    /// Message `id` goes out as the say endpoint sends it, and the node's link closes before it answers: unknown.
    async fn say_cut_off(app: &App, id: &str) {
        assert_eq!(crate::sends::begin(&app.db, T, "p1", id, "api@home").await.unwrap(), Begin::Send);
        let (fake, peer, task) = link(app, true).await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        *fake.got_say.lock().await = Some(tx);
        let action = l::SessionAction::Say {
            text: "hi".into(),
            id: Some(format!("p1/{id}")),
            images: vec![],
            files: vec![],
            speaker: None,
            sealed: None,
        };
        let serve = l::SessionActServe { session: "api".into(), action, caller: "person:p1".into() };
        let said = tokio::spawn(async move {
            peer.request_within::<_, l::SessionActed>(l::method::SESSION_ACT_SERVE, &serve, Duration::from_secs(35))
                .await
        });
        rx.await.unwrap();
        unlink(app, task).await;
        let done = tokio::time::timeout(Duration::from_secs(5), said).await.expect("the closed link fails it").unwrap();
        assert_eq!(done.as_ref().unwrap_err().code, fleetlayer_protocol::rpc::code::CLOSED);
        crate::sends::finish(&app.db, T, "p1", id, &done).await.unwrap();
        assert_eq!(crate::sends::begin(&app.db, T, "p1", id, "api@home").await.unwrap(), Begin::Unknown);
    }

    /// The link closed mid-say (sc-10593): the node is asked what became of it, on a retry or when it links again.
    /// Never arrived frees the ID, typed gives a retry the answer, still typing or an older node leaves it unknown.
    #[tokio::test]
    async fn a_say_cut_off_by_its_link_closing_is_settled_by_asking_its_node() {
        let app = app().await;
        // The node never got it: offline, nothing can be said; an older node can't tell; a node that keeps says
        // says it never came, and the retry goes.
        say_cut_off(&app, "message-never").await;
        assert_eq!(settle(&app, T, "p1", "message-never", "api@home").await, Err(Still::Offline));
        let (_old, _, old) = link(&app, false).await;
        assert_eq!(settle(&app, T, "p1", "message-never", "api@home").await, Err(Still::CantTell));
        unlink(&app, old).await;
        let (_home, _, home) = link(&app, true).await;
        assert_eq!(settle(&app, T, "p1", "message-never", "api@home").await, Ok(()));
        assert_eq!(crate::sends::begin(&app.db, T, "p1", "message-never", "api@home").await.unwrap(), Begin::Send);
        unlink(&app, home).await;

        // Typed and queued: settled when the node links again, and a retry gets that answer.
        say_cut_off(&app, "message-typed").await;
        // Being typed still: left unknown until it ends.
        say_cut_off(&app, "message-busy").await;
        // Refused with nothing typed: freed.
        say_cut_off(&app, "message-refused").await;
        let (home, _, _task) = link(&app, true).await;
        home.told.lock().unwrap().extend([
            (
                "p1/message-typed".to_string(),
                json!({"id": "p1/message-typed", "state": "done",
                    "acted": {"node": "home", "sessionId": "s1", "tab": "api", "done": "queued"}}),
            ),
            ("p1/message-busy".to_string(), json!({"id": "p1/message-busy", "state": "pending"})),
            (
                "p1/message-refused".to_string(),
                json!({"id": "p1/message-refused", "state": "done",
                    "error": {"code": fleetlayer_protocol::rpc::code::BUSY, "message": "api is working"}}),
            ),
        ]);
        assert_eq!(settle_all(&app, T, "home").await, 1, "one is still being typed");
        let begun = crate::sends::begin(&app.db, T, "p1", "message-typed", "api@home").await.unwrap();
        let Begin::Sent(done) = begun else { panic!("{begun:?}") };
        assert_eq!(done["done"], "queued");
        assert_eq!(crate::sends::begin(&app.db, T, "p1", "message-refused", "api@home").await.unwrap(), Begin::Send);
        assert_eq!(settle(&app, T, "p1", "message-busy", "api@home").await, Err(Still::Pending));
        // Once it's done, the retry hears it.
        home.told.lock().unwrap().insert(
            "p1/message-busy".into(),
            json!({"id": "p1/message-busy", "state": "done",
                "acted": {"node": "home", "sessionId": "s1", "tab": "api", "done": "said"}}),
        );
        assert_eq!(settle(&app, T, "p1", "message-busy", "api@home").await, Ok(()));
        assert!(matches!(
            crate::sends::begin(&app.db, T, "p1", "message-busy", "api@home").await.unwrap(),
            Begin::Sent(_)
        ));
        // What a retry hears while it's unknown.
        let body = |still| serde_json::from_str::<Value>(&unknown_body(still)).unwrap();
        assert_eq!(
            (body(Some(Still::Offline))["askAgain"].as_bool(), body(None)["askAgain"].as_bool()),
            (Some(true), Some(false))
        );
        assert_eq!(body(Some(Still::Pending))["error"], "outcome_unknown");
        // Another node's messages aren't asked about ("me" is the end of "home", not a node of its own).
        assert!(crate::sends::unknown_on(&app.db, T, "me").await.unwrap().is_empty());
    }
}
