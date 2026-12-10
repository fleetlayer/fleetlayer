//! A person's words sealed by a plugin's own node before they go to the control plane (sc-10486): the dashboard's and
//! the pages chat's says.

use std::time::Duration;

use fleetlayer_protocol::ext;
use serde_json::{Value, json};

use crate::Peer;

/// `say` (a `/v1/sessions/say` body: its text, pictures, files and message ID) sealed by this plugin's node to the node
/// of session `id` on `node`, for `person` (their ID), with `via` naming the plugin: the control plane then passes it on
/// without reading it. None, and the say goes in the clear as before, when the plugin's node.yaml entry doesn't grant
/// `say.seal`, the policy doesn't name it in `act_for_people`, the say has no message ID (a sealed one is tied to its
/// ID), or the node can't seal it now (why is logged).
pub async fn seal_say(peer: &Peer, node: &str, id: &str, person: &str, via: &str, say: &Value) -> Option<String> {
    let message = say["messageId"].as_str()?;
    let p = json!({
        "node": node, "session": id, "forPerson": person, "id": message, "via": via,
        "text": say["text"], "images": say.get("images").cloned().unwrap_or_else(|| json!([])),
        "files": say.get("files").cloned().unwrap_or_else(|| json!([])),
    });
    match peer.request_within::<_, Value>(ext::method::SAY_SEAL, &p, Duration::from_secs(30)).await {
        Ok(v) => v["sealed"].as_str().map(str::to_string),
        Err(e) if e.data.as_ref().is_some_and(|d| d["reason"] == "not_granted") => None,
        Err(e) => {
            tracing::warn!(%node, session = %id, "{via}'s node didn't seal a say, so it goes in the clear: {}", e.message);
            None
        }
    }
}

/// `body` with its words taken out and `sealed` in their place: only the envelope and the message ID go on.
pub fn put_sealed(body: &mut Value, sealed: String) {
    if let Some(o) = body.as_object_mut() {
        for k in ["text", "images", "files"] {
            o.remove(k);
        }
    }
    body["sealed"] = Value::String(sealed);
}
