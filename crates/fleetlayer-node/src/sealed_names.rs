//! Sealed addresses (sc-9581, docs/envelopes.md): with the control plane's `sealed_names` on, a message to a session on
//! another node names it by a sealed address, not `<tab>@<node>`. The tab goes in an envelope (kind
//! `session.address`) sealed to the target node's key alone and signed with this node's sign key; the plane routes by
//! node, asks the target node to resolve the address (`link/resolve`), and goes on with the session ID it answers.
//! The address is tied to the one message it was sealed for (the sending session and the delivery ID), and the node
//! checks that when the message arrives, so an address can't be reused for another message or another session. It
//! doesn't stop a plane delivering by name without one: the plane's own notices still do that, and session lists still
//! carry names, until clear names are switched off (step 4 of sc-9581). The sender is still named
//! as before: sealing it waits for step 4 of sc-9581, when the policy can't hold name rules the plane would check.
//! A refusal names nothing: the plane passes it on, and must not read the name in it.
//!
//! The control plane chooses nothing here, as for sealed summaries ([`crate::sealed`]):
//!
//! - **Readers:** only the target node, by the key this node anchored at the sign-in service for it. A node whose keys
//!   aren't anchored here can't be addressed by a sealed name: the send is refused, never sent in the clear.
//! - **Senders:** a node resolves only addresses signed by itself or a node it trusts through its anchor, so the plane
//!   can't guess names by sealing them and asking.
//! - **Fresh:** an address older than [`MAX_AGE_MS`] isn't resolved.
//! - **The switch is one-way:** once the plane has said names are sealed, this node seals them from then on
//!   (`sealed-names` in its state folder); deleting the file is how a person turns it off here.

use fleetlayer_plane::envelope::{self, Envelope, Letter, Reader};
use fleetlayer_protocol::rpc::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Node;

pub const KIND: &str = "session.address";

/// How old an address may be when it's resolved: a send asks at once.
pub const MAX_AGE_MS: i64 = 10 * 60 * 1000;

/// The largest sealed address opened, whole: a name and two IDs, sealed to one reader.
const MAX_SEALED: usize = 16 * 1024;

/// Inside a sealed address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    /// The session's name on the target node: its tab (or its session ID).
    pub to: String,
    /// The sending session's ID, which the message must come from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session: Option<String>,
    /// The ID of the one delivery it was sealed for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
}

fn flag_file(node: &Node) -> std::path::PathBuf {
    crate::sync::state_dir(node).join("sealed-names")
}

/// Whether this node seals names: once it has heard the control plane say so, always (the file being there counts).
pub fn on(node: &Node) -> bool {
    flag_file(node).exists()
}

fn start(node: &Node) {
    if on(node) {
        return;
    }
    let path = flag_file(node);
    let staged = path.with_extension("new");
    let now = jiff::Timestamp::now().as_millisecond();
    match std::fs::write(&staged, format!("{now}\n")).and_then(|_| std::fs::rename(&staged, &path)) {
        Ok(()) => tracing::info!(
            "session names are sealed from now on (the control plane's sealed_names); {} records it",
            path.display()
        ),
        Err(e) => tracing::warn!("saving {}: {e}", path.display()),
    }
}

/// Whether a send from here must seal its address: this node seals names already, or the control plane says it does
/// now. Refused when the plane can't be asked, rather than sending a name it may expect sealed.
pub async fn sealing(node: &Node) -> Result<bool, RpcError> {
    if on(node) {
        return Ok(true);
    }
    let Some(f) = crate::sealed::fleet(node).await else {
        return Err(RpcError::not_here(
            "this node couldn't ask the control plane whether session names are sealed, so it sent nothing",
        ));
    };
    if f["sealedNames"] == json!(true) {
        start(node);
        return Ok(true);
    }
    Ok(false)
}

/// How a request names `name`, a session on `target` (another node): as itself, or, with names sealed, as an empty name
/// and its sealed address (for a session action, a transcript read or a terminal: they aren't one message, so the
/// address names no sending session or delivery).
pub async fn name_on(node: &Node, target: &str, name: &str) -> Result<(String, Option<Value>), RpcError> {
    if !sealing(node).await? {
        return Ok((name.to_string(), None));
    }
    if name.contains('@') {
        return Err(RpcError::refused(
            "session names are sealed on this fleet, and a connected fleet's sessions can't be named by sealed address \
             yet, so nothing was sent",
        ));
    }
    let a = Address { to: name.to_string(), from_session: None, delivery: None };
    Ok((String::new(), Some(seal(node, target, &a).await?)))
}

/// [`name_on`] for a request that names its session as one address, `<name>@<node>`: on another node with names
/// sealed, `@<node>` and the sealed address; otherwise `to` as it is.
pub async fn address_of(node: &Node, to: &str) -> Result<(String, Option<Value>), RpcError> {
    match crate::deliver::parse_address(to) {
        (name, Some(target)) if target != node.name => match name_on(node, target, name).await? {
            (_, Some(sealed)) => Ok((format!("@{target}"), Some(sealed))),
            (_, None) => Ok((to.to_string(), None)),
        },
        _ => Ok((to.to_string(), None)),
    }
}

/// `to` (a session's name on `target`) sealed to `target`'s anchored key, signed by this node.
pub async fn seal(node: &Node, target: &str, a: &Address) -> Result<Value, RpcError> {
    let pin = crate::sealed::anchored(node).await.into_iter().find(|(name, _)| name == target).map(|(_, p)| p);
    let pq = pin.and_then(|p| p.pq).ok_or_else(|| {
        RpcError::refused(format!(
            "session names are sealed on this fleet, and {target}'s keys aren't anchored on {}: a session there can be \
             named only once a person has confirmed its keys at the sign-in service",
            node.name
        ))
    })?;
    let signer = node.audit.envelope_signer().ok_or_else(|| RpcError::refused("this node has no sign key"))?;
    seal_with(&signer, target, &pq, a, jiff::Timestamp::now())
}

fn seal_with(
    signer: &dyn envelope::Signer,
    target: &str,
    target_key: &str,
    a: &Address,
    now: jiff::Timestamp,
) -> Result<Value, RpcError> {
    let reader = Reader::trusted(target_key).map_err(RpcError::refused)?;
    let body = serde_json::to_vec(a).map_err(RpcError::internal)?;
    let letter = Letter {
        kind: KIND,
        subject: target,
        seq: u64::try_from(now.as_millisecond()).unwrap_or(0),
        at: now.as_second(),
        body: &body,
    };
    let env = envelope::seal(signer, &letter, &[reader]).map_err(RpcError::refused)?;
    serde_json::to_value(env).map_err(RpcError::internal)
}

/// Open an address sealed to this node: who sealed it (a node), and what it says. Refused unless it's to this node,
/// from a node this node trusts, and fresh.
pub async fn open(node: &Node, raw: &Value) -> Result<(String, Address), RpcError> {
    let senders = crate::sealed::senders(node).await;
    open_with(&node.name, &node.pq_identity, &senders, raw, jiff::Timestamp::now().as_millisecond())
}

type Senders = std::collections::HashMap<String, (String, fleetlayer_plane::root::Admin)>;

fn open_with(
    me_name: &str,
    me: &age::pq::Identity,
    senders: &Senders,
    raw: &Value,
    now_ms: i64,
) -> Result<(String, Address), RpcError> {
    let bad = |why: &str| RpcError::refused(format!("a sealed session address this node can't use: {why}"));
    if raw.to_string().len() > MAX_SEALED {
        return Err(bad("too large"));
    }
    let env: Envelope = serde_json::from_value(raw.clone()).map_err(|_| bad("not a sealed envelope"))?;
    let from = senders.get(&env.from).map(|(n, _)| n.clone()).ok_or_else(|| bad("not sealed by a node it trusts"))?;
    let trusted = |kid: &str| senders.get(kid).map(|(_, a)| a.clone());
    let opened = envelope::open(&env, me, &trusted, (KIND, me_name)).map_err(|e| bad(&e))?;
    let age = now_ms - i64::try_from(opened.seq).unwrap_or(i64::MAX);
    if !(-60_000..=MAX_AGE_MS).contains(&age) {
        return Err(bad("too old"));
    }
    let a: Address = serde_json::from_slice(&opened.body).map_err(|_| bad("its inside isn't an address"))?;
    Ok((from, a))
}

/// `link/resolve`: the session ID a sealed address names on this node, by today's rules (the restart window, a name
/// several sessions have refused). Refused in words that name nothing: the plane reads them.
pub async fn resolve(node: &Node, r: fleetlayer_protocol::link::ResolveRequest) -> Result<Value, RpcError> {
    let (from, a) = open(node, &r.address).await?;
    let s = crate::deliver::resolve(node, &a.to).await.map_err(|e| nameless(&node.name, &e))?;
    tracing::info!(%from, session = %s.session_id, "resolved a sealed session address");
    Ok(json!({"sessionId": s.session_id}))
}

/// A refusal from [`crate::deliver::resolve`], reworded without the name, the suggestions or the IDs it carries.
fn nameless(node: &str, e: &RpcError) -> RpcError {
    use fleetlayer_protocol::rpc::code;
    match e.code {
        code::NO_SUCH => RpcError::no_such(&format!("no session by that name on {node}"), Vec::new()),
        code::NOT_HERE => RpcError::not_here(format!("that session on {node} isn't running")),
        _ => RpcError::refused(format!(
            "that name is ambiguous on {node}: several sessions have it; send to a session ID instead"
        )),
    }
}

/// Whether an address `sealer` sealed was sealed for the message `r`: from that node, that session, that delivery.
fn sealed_for(sealer: &str, a: &Address, r: &fleetlayer_protocol::link::DeliverRequest) -> bool {
    r.from.node.as_deref() == Some(sealer)
        && a.from_session == r.from.session_id
        && a.delivery.as_deref() == Some(r.delivery_id.as_str())
}

/// A message by sealed address, as it arrives: refused unless the address was sealed by the node the plane says sent
/// it, for this sending session and this delivery, and names the session `name` (what the plane resolved it to).
pub async fn check_delivery(
    node: &Node,
    raw: &Value,
    r: &fleetlayer_protocol::link::DeliverRequest,
) -> Result<(), RpcError> {
    let moved = || RpcError::refused("a message whose sealed address wasn't sealed for it: not delivered");
    let (sealer, a) = open(node, raw).await?;
    if !sealed_for(&sealer, &a, r) {
        return Err(moved());
    }
    // The session the plane delivers to (by the ID it resolved) must be the one the address names: by its tab, or by
    // its ID when that's what the sender named. A session restarted in the moment between is refused, as any
    // delivery to a stopped ID is.
    let target = crate::deliver::resolve(node, &r.name).await?;
    if target.tab() != Some(a.to.as_str()) && target.session_id != a.to {
        return Err(moved());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_plane::envelope::{EdSigner, Signer};

    fn signer(seed: u8) -> EdSigner {
        EdSigner::new(fleetlayer_plane::Key::from_seed(&[seed; 32]))
    }

    fn trusting(s: &EdSigner, node: &str) -> Senders {
        let a = s.admin().clone();
        Senders::from([(a.kid.clone(), (node.to_string(), a))])
    }

    #[test]
    fn an_address_opens_only_on_its_node_from_a_trusted_sender_while_fresh() {
        let laptop = signer(1);
        let server = age::pq::Identity::generate();
        let other = age::pq::Identity::generate();
        let now = jiff::Timestamp::now();
        let a = Address { to: "deploy".into(), from_session: Some("p1".into()), delivery: Some("laptop-7".into()) };
        let sealed = seal_with(&laptop, "server", &server.to_public().to_string(), &a, now).unwrap();
        // The plane sees no name.
        let text = sealed.to_string();
        assert!(!text.contains("deploy") && !text.contains("laptop-7"), "{text}");
        let ms = now.as_millisecond();
        let (from, got) = open_with("server", &server, &trusting(&laptop, "laptop"), &sealed, ms).unwrap();
        assert_eq!((from.as_str(), got), ("laptop", a.clone()));
        // Not sealed to another node, nor good for another node's name.
        assert!(open_with("other", &other, &trusting(&laptop, "laptop"), &sealed, ms).is_err());
        assert!(open_with("elsewhere", &server, &trusting(&laptop, "laptop"), &sealed, ms).is_err());
        // Sealed by a key this node doesn't trust: the plane, guessing names, can't make one.
        let plane = signer(9);
        let guess = seal_with(&plane, "server", &server.to_public().to_string(), &a, now).unwrap();
        let e = open_with("server", &server, &trusting(&laptop, "laptop"), &guess, ms).unwrap_err();
        assert!(e.message.contains("not sealed by a node it trusts"), "{}", e.message);
        // Kept and asked again later: too old.
        let e = open_with("server", &server, &trusting(&laptop, "laptop"), &sealed, ms + MAX_AGE_MS + 1).unwrap_err();
        assert!(e.message.contains("too old"), "{}", e.message);
        // Anything too large is refused before it's parsed.
        let mut big = sealed.clone();
        big["to"] = json!(vec!["x".repeat(64); 300]);
        let e = open_with("server", &server, &trusting(&laptop, "laptop"), &big, ms).unwrap_err();
        assert!(e.message.contains("too large"), "{}", e.message);
    }

    #[test]
    fn an_address_is_good_only_for_the_message_it_was_sealed_for() {
        let a = Address { to: "deploy".into(), from_session: Some("p1".into()), delivery: Some("laptop-7".into()) };
        let r = |node: &str, session: &str, delivery: &str| {
            let mut r: fleetlayer_protocol::link::DeliverRequest = serde_json::from_value(json!({
                "name": "s1", "deliveryId": delivery, "kind": "message", "untrusted": false, "text": "hi",
                "from": {"label": "planning (laptop)", "node": node, "sessionId": session},
            }))
            .unwrap();
            r.address = None;
            r
        };
        assert!(sealed_for("laptop", &a, &r("laptop", "p1", "laptop-7")));
        // Another node's, another session's or another delivery's message: moved by the plane.
        assert!(!sealed_for("laptop", &a, &r("desk", "p1", "laptop-7")));
        assert!(!sealed_for("laptop", &a, &r("laptop", "p2", "laptop-7")));
        assert!(!sealed_for("laptop", &a, &r("laptop", "p1", "laptop-8")));
        assert!(!sealed_for("desk", &a, &r("laptop", "p1", "laptop-7")));
    }

    #[test]
    fn a_refusal_names_nothing() {
        use fleetlayer_protocol::rpc::code;
        let cases = [
            RpcError::no_such("no session named 'deploy' on server", vec!["deploy-2".into()]),
            RpcError::not_here("deploy on server has stopped (closed)"),
            RpcError::refused(
                "deploy is ambiguous on server: 2 sessions have that name (s1, s2); send to a session ID",
            ),
        ];
        let codes = [code::NO_SUCH, code::NOT_HERE];
        for (i, e) in cases.iter().enumerate() {
            let n = nameless("server", e);
            let all = format!("{} {:?}", n.message, n.data);
            assert!(!all.contains("deploy") && !all.contains("s1"), "{all}");
            if let Some(c) = codes.get(i) {
                assert_eq!(n.code, *c);
            }
        }
    }
}
