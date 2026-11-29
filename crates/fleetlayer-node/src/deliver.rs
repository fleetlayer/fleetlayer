//! Delivering a message to a session (`docs/protocol.md` section 5). The node owns this, not the plugins: it resolves
//! the address, renders the text, refuses repeats, and picks the plugin. A harness plugin that can reach the agent
//! through its own channel goes first; the session manager typing it in is the fallback, and only after a definite
//! "not delivered", never after a timeout. Nothing is queued or retried: the sender learns at once.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use fleetlayer_protocol::ext::{self, Deliver, Delivered, DeliveryKind, From};
use fleetlayer_protocol::rpc::{RpcError, code};
use tokio::sync::Mutex;

use crate::Node;
use crate::sessions::Session;

const SEEN_LIMIT: usize = 512;
/// A delivery is cut off after this; the plugin's own tools time out sooner.
const DELIVER_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Deliveries {
    seen: Mutex<VecDeque<String>>,
    counter: AtomicU64,
}

impl Deliveries {
    pub fn new_id(&self, node: &str) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        format!("{node}-{}-{n}", jiff::Timestamp::now().as_millisecond())
    }

    /// False when this ID was delivered already.
    async fn first_time(&self, id: &str) -> bool {
        let mut seen = self.seen.lock().await;
        if seen.iter().any(|s| s == id) {
            return false;
        }
        if seen.len() == SEEN_LIMIT {
            seen.pop_front();
        }
        seen.push_back(id.into());
        true
    }
}

/// `<tab>@<node>`, `<tab>` or a session ID, split into the name and the node it names (None: this node).
pub fn parse_address(to: &str) -> (&str, Option<&str>) {
    match to.rsplit_once('@') {
        // `@w1-3` is an unnamed session's ID, not a node.
        Some((name, node)) if !name.is_empty() => (name, Some(node)),
        _ => (to, None),
    }
}

fn suggestions(e: &RpcError) -> Vec<String> {
    e.data
        .as_ref()
        .and_then(|d| d["suggestions"].as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

/// Up to three running tabs whose names `name` likely meant (contained, or a typo away), as `<tab>@<node>`.
pub fn suggest(sessions: &[Session], name: &str, node: &str) -> Vec<String> {
    let mut tabs: Vec<&str> = sessions
        .iter()
        .filter(|s| s.running())
        .filter_map(|s| s.tab())
        .filter(|t| fleetlayer_protocol::names::similar(name, t))
        .collect();
    tabs.sort_unstable();
    tabs.dedup();
    tabs.into_iter().take(3).map(|t| format!("{t}@{node}")).collect()
}

/// The session on this node that `name` names.
pub async fn resolve(node: &Node, name: &str) -> Result<Session, RpcError> {
    let mut found = node.registry.find(name).await;
    match found.len() {
        0 => {
            let all = node.registry.all().await;
            if all.iter().any(|s| s.tab() == Some(name)) {
                return Err(RpcError::not_here(format!("{name} on {} has stopped", node.name)));
            }
            Err(RpcError::no_such(
                &format!("no session named '{name}' on {}", node.name),
                suggest(&all, name, &node.name),
            ))
        }
        1 => {
            let s = found.remove(0);
            if s.running() { Ok(s) } else { Err(RpcError::not_here(format!("{name} on {} isn't running", node.name))) }
        }
        _ => {
            let ids: Vec<String> = found.iter().map(|s| s.session_id.clone()).collect();
            Err(RpcError::refused(format!(
                "{name} is ambiguous on {}: {} sessions have that name ({}); send to a session ID instead",
                node.name,
                ids.len(),
                ids.join(", ")
            )))
        }
    }
}

/// A message as a prompt (a started session's first prompt, a handoff): with the line naming its sender, since a
/// prompt reads like the person's own words otherwise.
pub fn render_message(from: &From, text: &str, reply_to: Option<&str>) -> String {
    ext::labelled(&from.label, &ext::message_body(text, reply_to, ext::Warnings::default()))
}

/// How a message is marked for its recipient.
#[derive(Debug, Clone, Default)]
pub struct Marks {
    /// The text is outside data (an email, a web page).
    pub untrusted: bool,
    pub subkind: Option<String>,
}

/// Send `text` to the session `to` names, from `from`. `caller` is the sending session, when it's one of this
/// node's: replies go to it.
pub async fn send(
    node: &Node,
    to: &str,
    text: &str,
    from: From,
    caller: Option<&Session>,
    why: Option<String>,
    marks: Marks,
) -> Result<Delivered, RpcError> {
    let (name, target_node) = parse_address(to);
    let reply_to = caller.and_then(|c| c.tab().map(|t| format!("{t}@{}", node.name)));
    if let Some(n) = target_node
        && n != node.name
    {
        let peer = node.link.peer().await.ok_or_else(|| {
            RpcError::not_here(format!(
                "{to} is on another node ({n}), and this node isn't linked to a control plane now"
            ))
        })?;
        let req = fleetlayer_protocol::link::SendRequest {
            to: to.into(),
            delivery_id: node.deliveries.new_id(&node.name),
            from,
            text: text.into(),
            reply_to,
            justification: why,
            untrusted: marks.untrusted,
            subkind: marks.subkind,
        };
        return peer.request_within(fleetlayer_protocol::link::method::SEND, &req, Duration::from_secs(12)).await;
    }
    let session = match resolve(node, name).await {
        Ok(s) => s,
        // A bare name no session here has: the control plane looks on the other nodes (a unique tab anywhere wins).
        Err(e) if e.code == code::NO_SUCH && target_node.is_none() => {
            let Some(peer) = node.link.peer().await else { return Err(e) };
            let req = fleetlayer_protocol::link::SendRequest {
                to: name.into(),
                delivery_id: node.deliveries.new_id(&node.name),
                from,
                text: text.into(),
                reply_to,
                justification: why,
                untrusted: marks.untrusted,
                subkind: marks.subkind.clone(),
            };
            return match peer
                .request_within(fleetlayer_protocol::link::method::SEND, &req, Duration::from_secs(12))
                .await
            {
                Err(far) if far.code == code::NO_SUCH => {
                    // Both lists of suggestions: this node's and the others'.
                    let mut all = suggestions(&e);
                    all.extend(suggestions(&far));
                    all.truncate(3);
                    Err(RpcError::no_such(&format!("no session named '{name}' here or on any other node"), all))
                }
                other => other,
            };
        }
        Err(e) => return Err(e),
    };
    let w = ext::Warnings { outside_data: marks.untrusted, untrusted_sender: false };
    let body = ext::message_body(text, reply_to.as_deref(), w);
    let d = build(&session, node.deliveries.new_id(&node.name), DeliveryKind::Message, marks, from, body);
    deliver(node, &session, &d).await
}

/// The delivery a session gets, its texts built for every route from the body after the sender line.
pub fn build(
    session: &Session,
    delivery_id: String,
    kind: DeliveryKind,
    marks: Marks,
    from: From,
    body: String,
) -> Deliver {
    let (text, body) = ext::delivery_texts(kind, &from.label, body);
    Deliver {
        session_id: session.session_id.clone(),
        address: session.meta.address.clone().unwrap_or_default(),
        delivery_id,
        kind,
        subkind: marks.subkind,
        untrusted: marks.untrusted,
        from,
        text,
        body,
    }
}

/// Put a rendered delivery in front of a session. Once it's in, it's the session's latest turn signal: whatever
/// turn the session starts next was started by it.
pub async fn deliver(node: &Node, session: &Session, d: &Deliver) -> Result<Delivered, RpcError> {
    if !node.deliveries.first_time(&d.delivery_id).await {
        return Err(RpcError::refused(format!("delivery {} was already delivered", d.delivery_id)));
    }
    let r = put_in_front(node, session, d).await;
    if r.is_ok() {
        node.registry.note_turn(&session.session_id, turn_of(d, jiff::Timestamp::now())).await;
    }
    r
}

/// The turn a delivery starts: a scheduler entry's message, or any other message or event.
pub fn turn_of(d: &Deliver, at: jiff::Timestamp) -> ext::Turn {
    let scheduled = d.subkind.as_deref() == Some("scheduled");
    ext::Turn {
        cause: if scheduled { ext::TurnCause::Scheduler } else { ext::TurnCause::Message },
        at,
        from: Some(d.from.label.clone()).filter(|l| !l.is_empty()),
        detail: Some(match d.kind {
            DeliveryKind::Event => "event".into(),
            DeliveryKind::Message => "message".into(),
            DeliveryKind::Wake => "wake".into(),
        }),
    }
}

async fn put_in_front(node: &Node, session: &Session, d: &Deliver) -> Result<Delivered, RpcError> {
    if let Some(h) = &session.harness_plugin {
        match try_plugin(node, h, d).await {
            // Only a running session without a usable channel is typed into. A harness that says the session has
            // gone (NOT_HERE) means its terminal may be a plain shell now, where typed text would run as commands.
            Err(e) if e.code == code::NO_CHANNEL => {
                tracing::debug!(session = %session.session_id, "harness {h} couldn't deliver ({e}); typing it in");
            }
            other => return other,
        }
    }
    if !node.typing_fallback {
        return Err(RpcError::not_here(format!(
            "session {} has no messaging channel now, and typing into its terminal is off on {} (typing_fallback)",
            session.session_id, node.name
        )));
    }
    let Some(m) = &session.manager else {
        return Err(RpcError::not_here(format!("no plugin runs session {}", session.session_id)));
    };
    // The manager by the ID it knows (a session a harness named by its pane is still `@<pane>` to it).
    if session.manager_id.is_some() {
        let mut d = d.clone();
        d.session_id = session.manager_session_id().to_string();
        return try_plugin(node, m, &d).await;
    }
    try_plugin(node, m, d).await
}

async fn try_plugin(node: &Node, plugin: &str, d: &Deliver) -> Result<Delivered, RpcError> {
    let p = node
        .plugin(plugin)
        .ok_or_else(|| RpcError::new(code::NO_CHANNEL, format!("plugin {plugin} isn't configured")))?;
    let peer =
        p.peer().await.ok_or_else(|| RpcError::new(code::NO_CHANNEL, format!("plugin {plugin} isn't running")))?;
    peer.request_within(ext::method::SESSION_DELIVER, d, DELIVER_TIMEOUT).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_split_into_name_and_node() {
        assert_eq!(parse_address("planning@laptop"), ("planning", Some("laptop")));
        assert_eq!(parse_address("planning"), ("planning", None));
        assert_eq!(parse_address("@w1-3"), ("@w1-3", None), "an unnamed session's ID");
        assert_eq!(parse_address("a@b@laptop"), ("a@b", Some("laptop")));
    }

    #[test]
    fn a_message_names_its_sender_and_how_to_reply() {
        let from = From { label: "ci (laptop)".into(), ..Default::default() };
        assert_eq!(
            render_message(&from, "green", Some("ci@laptop")),
            "Message from ci (laptop) via Fleetlayer:\n\ngreen\n\nReply with: fleetlayer msg send --to 'ci@laptop' \"…\""
        );
        assert_eq!(render_message(&from, "x", None), "Message from ci (laptop) via Fleetlayer:\n\nx");
    }

    fn session() -> Session {
        Session {
            session_id: "s1".into(),
            manager: None,
            harness_plugin: None,
            manager_id: None,
            cwd: None,
            title: None,
            updated_at: None,
            meta: Default::default(),
            ended: None,
        }
    }

    #[test]
    fn a_message_is_built_for_each_route() {
        let from = From { label: "ci (laptop)".into(), ..Default::default() };
        let body = ext::message_body(
            "green",
            Some("ci@laptop"),
            ext::Warnings { outside_data: true, untrusted_sender: false },
        );
        let marks = Marks { untrusted: true, subkind: None };
        let d = build(&session(), "d1".into(), DeliveryKind::Message, marks, from.clone(), body);
        let tail = format!("green\n\nReply with: fleetlayer msg send --to 'ci@laptop' \"…\"\n\n{}", ext::OUTSIDE_DATA);
        // A channel that names the sender itself gets the body without the sender line: the sender appears once.
        assert_eq!(d.body.as_deref(), Some(tail.as_str()));
        // Typed into a terminal, the words are labelled so they can't pass for the person's.
        assert_eq!(d.text, format!("Message from ci (laptop) via Fleetlayer:\n\n{tail}"));
        let e =
            build(&session(), "d2".into(), DeliveryKind::Event, Marks::default(), from, "Event on channel ci".into());
        assert_eq!((e.text.as_str(), e.body), ("Event on channel ci", None), "an event is shown as it is");
        // The control plane's flag becomes a line worded here; both lines come in this order after the reply line.
        let w = ext::Warnings { outside_data: true, untrusted_sender: true };
        assert_eq!(
            ext::message_body("hi", None, w),
            format!("hi\n\n{}\n\n{}", ext::OUTSIDE_DATA, ext::UNTRUSTED_SENDER)
        );
    }

    #[tokio::test]
    async fn a_delivery_id_is_accepted_once() {
        let d = Deliveries::default();
        assert!(d.first_time("a").await);
        assert!(!d.first_time("a").await);
        assert_ne!(d.new_id("n"), d.new_id("n"));
    }
}
