//! A link is its node's only once its hello is welcomed (sc-10343): before that it serves nothing but its hello and
//! pings, and a link whose hello is refused (a token without the node's keys) closes without displacing the node's
//! live link.

#![cfg(unix)]

mod common;

use std::time::Duration;

use futures::StreamExt;
use tokio_tungstenite::tungstenite::Message;

/// The answer to request `id` on `ws`: its `result`, or its `error`. Requests the control plane sends meanwhile are
/// skipped.
async fn answer(ws: &mut common::Link, id: u64) -> Result<serde_json::Value, serde_json::Value> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(m) = ws.next().await {
            let Ok(Message::Text(t)) = m else { continue };
            let v: serde_json::Value = serde_json::from_str(&t).unwrap();
            if v["id"] == id && v.get("method").is_none() {
                return match v.get("error") {
                    Some(e) => Err(e.clone()),
                    None => Ok(v["result"].clone()),
                };
            }
        }
        panic!("the link closed before answering {id}");
    })
    .await
    .expect("an answer within 10 s")
}

/// Whether `ws` closes within `within`.
async fn closes(ws: &mut common::Link, within: Duration) -> bool {
    tokio::time::timeout(within, async {
        while let Some(m) = ws.next().await {
            if matches!(m, Ok(Message::Close(_)) | Err(_)) {
                return;
            }
        }
    })
    .await
    .is_ok()
}

#[tokio::test]
async fn a_link_is_its_nodes_only_once_its_hello_is_welcomed() {
    let (mut plane, token) = common::Plane::start("laptop");

    // A link that hasn't said hello is served nothing as the node: no requests, and its notifications don't count.
    let mut early = plane.link(&token).await;
    common::request(&mut early, 1, "link/sessions", serde_json::json!({"sessions": []})).await;
    let e = answer(&mut early, 1).await.unwrap_err();
    assert!(e["message"].as_str().unwrap().contains("hello was welcomed"), "{e}");
    common::notify(&mut early, "link/sessions", serde_json::json!({"sessions": []})).await;
    plane.wait_log("ignored a notification from a link whose hello wasn't welcomed");
    drop(early);

    // The node's own link: it signs the link's challenge with its sign key, and is welcomed.
    let key = fleetlayer_secrets::workload::NodeKey::from_seed([7; 32]);
    let mut live = plane.link(&token).await;
    let hello = proved(&mut live, &key, common::KEY).await;
    common::request(&mut live, 2, "link/hello", hello).await;
    answer(&mut live, 2).await.expect("welcomed");
    plane.wait_log("node linked");

    // The same token, replaying the node's public keys without the proof: refused, and its link closed.
    let mut other = plane.link(&token).await;
    let mut replay = common::hello(common::KEY);
    replay["signKey"] = serde_json::json!(key.public());
    common::request(&mut other, 1, "link/hello", replay).await;
    let e = answer(&mut other, 1).await.unwrap_err();
    assert!(e["message"].as_str().unwrap().contains("proves its sign key"), "{e}");
    assert!(closes(&mut other, Duration::from_secs(5)).await, "a refused link closes");

    // The same token with another key and its own proof: refused for the key, and closed.
    let mut other = plane.link(&token).await;
    let stranger = "age1ql3z7hjy54pw3hyww5ayyfg7zqgvc7w3j2elw8zmrj2kg5sfn9aqmcac8p";
    let hello = proved(&mut other, &fleetlayer_secrets::workload::NodeKey::from_seed([8; 32]), stranger).await;
    common::request(&mut other, 2, "link/hello", hello).await;
    let e = answer(&mut other, 2).await.unwrap_err();
    assert!(e["message"].as_str().unwrap().contains("different key"), "{e}");
    assert!(closes(&mut other, Duration::from_secs(5)).await, "a refused link closes");

    // The node's live link wasn't displaced: it still answers, and wasn't closed.
    common::request(&mut live, 3, "_fleetlayer.dev/ping", serde_json::json!({})).await;
    answer(&mut live, 3).await.expect("the live link still serves the node");
    assert!(!closes(&mut live, Duration::from_millis(500)).await, "the live link stays open");
}

/// A hello presenting `public_key` and `key` as its sign key, with its proof over the link's challenge (request 1).
async fn proved(
    ws: &mut common::Link,
    key: &fleetlayer_secrets::workload::NodeKey,
    public_key: &str,
) -> serde_json::Value {
    common::request(ws, 1, "link/challenge", serde_json::json!({})).await;
    let c = answer(ws, 1).await.expect("a challenge");
    let mut hello = common::hello(public_key);
    hello["signKey"] = serde_json::json!(key.public());
    hello["signKeyProof"] = serde_json::json!(key.sign_hello(c["challenge"].as_str().unwrap(), public_key, "age1pq1x"));
    hello
}
