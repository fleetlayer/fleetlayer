//! A person's words sealed by a plugin's own node before they go to the control plane (sc-10486): the dashboard's and
//! the pages chat's says.

use std::time::Duration;

use fleetlayer_protocol::ext;
use serde_json::{Value, json};

use crate::Peer;

/// What became of a say a plugin asked its node to seal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sealing {
    /// Sealed to the session's node: send this in place of the words ([`put_sealed`]).
    Sealed(String),
    /// Nothing shows the session's node takes sealed messages, and this node never sealed to it: the words may go in
    /// the clear, as before sealing.
    Clear,
    /// The session's node takes sealed messages, but this one couldn't be sealed now: send nothing (sc-12455). Why, in
    /// words for the person.
    Refused(String),
}

/// `say` (a `/v1/sessions/say` body: its text, pictures, files and message ID) sealed by this plugin's node to the node
/// of session `id` on `node`, for `person` (their ID), with `via` naming the plugin, so the control plane passes it on
/// without reading it. [`Sealing::Clear`] when the plugin's node.yaml entry doesn't grant `say.seal`, or when the node
/// says nothing shows the session's node takes sealed messages (`{"reason": "clear"}`: no keys proven, never sealed to
/// there). Any other failure is [`Sealing::Refused`]: a plane that hid a node's keys mustn't get the words in the clear.
/// A say without a message ID can't be sealed (a sealed one is tied to its ID): give it one first.
pub async fn seal_say(peer: &Peer, node: &str, id: &str, person: &str, via: &str, say: &Value) -> Sealing {
    let Some(message) = say["messageId"].as_str() else {
        return Sealing::Refused("this message has no ID to seal it with".into());
    };
    let p = json!({
        "node": node, "session": id, "forPerson": person, "id": message, "via": via,
        "text": say["text"], "images": say.get("images").cloned().unwrap_or_else(|| json!([])),
        "files": say.get("files").cloned().unwrap_or_else(|| json!([])),
    });
    ask(peer, &p, node, id, via).await
}

/// A person's answer to question `question` (from 0) of version `version` of form `form_id` on session `id` of `node`
/// (sc-12477): its words (empty for none) and its chosen options, sealed by this plugin's node for `person` as
/// [`answer_id`](fleetlayer_protocol::sealed_say::answer_id) names it, to go as the answer's `sealed` with no `text`.
/// [`Sealing::Clear`] and [`Sealing::Refused`] as for [`seal_say`].
pub async fn seal_answer(
    peer: &Peer,
    node: &str,
    id: &str,
    person: &str,
    via: &str,
    form_id: &str,
    version: u32,
    question: usize,
    text: &str,
    chosen: &[u32],
) -> Sealing {
    let p = json!({
        "node": node, "session": id, "forPerson": person, "via": via, "text": text, "answer": chosen,
        "id": fleetlayer_protocol::sealed_say::answer_id(form_id, version, question),
    });
    ask(peer, &p, node, id, via).await
}

/// Asks this plugin's node to seal `p` (a `say.seal` request).
async fn ask(peer: &Peer, p: &Value, node: &str, id: &str, via: &str) -> Sealing {
    match peer.request_within::<_, Value>(ext::method::SAY_SEAL, p, Duration::from_secs(30)).await {
        Ok(v) => match v["sealed"].as_str() {
            Some(s) => Sealing::Sealed(s.to_string()),
            None => Sealing::Refused("this machine's node didn't seal the message".into()),
        },
        Err(e) if e.data.as_ref().is_some_and(|d| d["reason"] == "not_granted" || d["reason"] == "clear") => {
            tracing::info!(%node, session = %id, "{via}'s say goes in the clear: {}", e.message);
            Sealing::Clear
        }
        Err(e) => {
            tracing::warn!(%node, session = %id, "{via}'s node didn't seal a say, so it isn't sent: {}", e.message);
            Sealing::Refused(e.message)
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use fleetlayer_protocol::rpc::RpcError;

    use super::*;
    use crate::Handler;

    /// A node that answers say.seal with `answer`.
    struct Node(Result<Value, RpcError>);

    #[async_trait]
    impl Handler for Node {
        async fn request(&self, _: &Peer, _: &str, _: Value) -> Result<Value, RpcError> {
            self.0.clone()
        }
    }

    struct Nothing;

    #[async_trait]
    impl Handler for Nothing {
        async fn request(&self, _: &Peer, method: &str, _: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found(method))
        }
    }

    async fn sealing(answer: Result<Value, RpcError>, say: Value) -> Sealing {
        let (a, b) = tokio::io::duplex(1 << 16);
        let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
        let (peer, _) = crate::connect(ar, aw, Arc::new(Nothing));
        let _node = crate::connect(br, bw, Arc::new(Node(answer)));
        seal_say(&peer, "mac", "s1", "p_1", "dashboard", &say).await
    }

    fn reason(r: &str) -> RpcError {
        let mut e = RpcError::refused("no");
        e.data = Some(json!({"reason": r}));
        e
    }

    /// A say goes in the clear only where the node says it may (no grant here, or nothing shows the session's node
    /// takes sealed messages); any other failure sends nothing (sc-12455).
    #[tokio::test]
    async fn a_say_goes_clear_only_where_the_node_says_it_may() {
        let say = json!({"text": "hi", "messageId": "m-12345678"});
        assert_eq!(sealing(Ok(json!({"sealed": "E"})), say.clone()).await, Sealing::Sealed("E".into()));
        assert_eq!(sealing(Err(reason("not_granted")), say.clone()).await, Sealing::Clear);
        assert_eq!(sealing(Err(reason("clear")), say.clone()).await, Sealing::Clear);
        let refused = sealing(Err(RpcError::refused("mac only takes sealed messages")), say.clone()).await;
        assert_eq!(refused, Sealing::Refused("mac only takes sealed messages".into()));
        assert!(matches!(sealing(Ok(json!({})), say).await, Sealing::Refused(_)));
        assert!(matches!(sealing(Ok(json!({"sealed": "E"})), json!({"text": "hi"})).await, Sealing::Refused(_)));
    }
}
