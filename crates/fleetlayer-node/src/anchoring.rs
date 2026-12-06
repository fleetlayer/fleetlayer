//! Which other nodes' sealing keys this node has anchored at the sign-in service (sc-10511), for `fleetlayer identity
//! status` and the `node.status` reading, so an admin can see before switching on `sealed_names` which nodes can name
//! which sessions: while names are sealed, a node seals a session's name only to a node it anchored, and refuses the
//! send otherwise (`sealed_names::seal`).
//!
//! Read from the pins (`known-keys.json`) against the nodes the control plane lists. The list only says which nodes to
//! show: what counts as anchored is the pin's own record, never the plane's word.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};

use crate::Node;
use crate::pq::Pin;

/// How old the plane's fleet answer may be for this view: it changes only when a node joins or leaves.
const FLEET_AGE: Duration = Duration::from_secs(600);

/// Where one other node stands.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Its keys checked against its binding at the sign-in service, at this time (Unix seconds).
    Anchored(i64),
    /// The sign-in service's binding named other keys: refused until a person removes the pin.
    Refused(String),
    /// Its keys pinned, but not anchored: no binding at the sign-in service yet, or not checked yet.
    Pinned,
    /// Never pinned here: this node hasn't sealed anything to it (pins and anchors are made when secrets are).
    NotPinned,
    /// The plane lists it with no post-quantum key: it hasn't linked since keys arrived.
    NoKey,
}

impl State {
    fn word(&self) -> &'static str {
        match self {
            State::Anchored(_) => "anchored",
            State::Refused(_) => "refused",
            State::Pinned => "pinned",
            State::NotPinned => "not_pinned",
            State::NoKey => "no_key",
        }
    }
}

/// Each other node, by name, with where it stands: every node the fleet lists (`nodes[].name` of a `link/fleet`
/// answer) and every node pinned here, without this node itself.
pub fn states(own: &str, fleet: Option<&Value>, pins: &HashMap<String, Value>) -> Vec<(String, State)> {
    let mut listed: HashMap<String, bool> = HashMap::new();
    for n in fleet.and_then(|f| f["nodes"].as_array()).into_iter().flatten() {
        if let Some(name) = n["name"].as_str() {
            listed.insert(name.to_string(), n["pqPublicKey"].as_str().is_some_and(|k| !k.is_empty()));
        }
    }
    let mut names: Vec<&String> = listed.keys().chain(pins.keys()).filter(|n| *n != own).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            let pin = pins.get(name).and_then(Pin::from_value);
            let state = match pin {
                Some(Pin { refused: Some(r), .. }) => State::Refused(r.why),
                Some(Pin { anchored: Some(a), pq: Some(_), .. }) => State::Anchored(a.checked),
                Some(_) => State::Pinned,
                None if listed.get(name) == Some(&false) => State::NoKey,
                None => State::NotPinned,
            };
            (name.clone(), state)
        })
        .collect()
}

/// The `anchoring` part of `node/identity_status`: each other node with its state, and whether this node anchors at
/// all (an identity issuer in node.yaml) and could list the fleet.
pub async fn detail(node: &Node) -> Value {
    let (list, listed) = current(node).await;
    let nodes: Vec<Value> = list
        .iter()
        .map(|(name, s)| {
            let mut v = json!({"node": name, "state": s.word()});
            match s {
                State::Anchored(at) => v["checked"] = json!(at),
                State::Refused(why) => v["why"] = json!(why),
                _ => {}
            }
            v
        })
        .collect();
    json!({"issuer": node.workload_identity.is_some(), "fleetListed": listed, "nodes": nodes})
}

/// The `anchoring` part of the `node.status` reading: the names it anchored and the names it didn't, for the fleet-wide
/// view (`fleetlayer identity status --fleet`).
pub async fn summary(node: &Node) -> Value {
    let (list, listed) = current(node).await;
    let (anchored, missing): (Vec<_>, Vec<_>) = list.into_iter().partition(|(_, s)| matches!(s, State::Anchored(_)));
    let names = |l: Vec<(String, State)>| l.into_iter().map(|(n, _)| n).collect::<Vec<_>>();
    json!({"issuer": node.workload_identity.is_some(), "fleetListed": listed,
           "anchored": names(anchored), "missing": names(missing)})
}

async fn current(node: &Node) -> (Vec<(String, State)>, bool) {
    let fleet = crate::sealed::fleet_within(node, FLEET_AGE).await;
    let pins = {
        let _guard = node.sync.lock.lock().await;
        crate::sync::read_map(&crate::sync::state_dir(node).join("known-keys.json"))
    };
    (states(&node.name, fleet.as_ref(), &pins), fleet.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pq::{Anchor, Refused};

    fn pin(anchored: bool, refused: bool) -> Value {
        Pin {
            x25519: "age1x".into(),
            pq: Some("age1pq1y".into()),
            anchored: anchored.then(|| Anchor { checked: 7, binding_at: 1, issuer: "https://s".into(), key: "k".into() }),
            refused: refused.then(|| Refused { at: 2, why: "other keys".into() }),
            ..Default::default()
        }
        .to_value()
    }

    #[test]
    fn every_listed_and_pinned_node_but_itself_with_where_it_stands() {
        let fleet = json!({"nodes": [
            {"name": "home", "pqPublicKey": "age1pq1h"},
            {"name": "laptop", "pqPublicKey": "age1pq1l"},
            {"name": "build", "pqPublicKey": "age1pq1b"},
            {"name": "fresh"},
            {"name": "phone", "pqPublicKey": "age1pq1p"},
        ]});
        let pins: HashMap<String, Value> = [
            ("laptop".to_string(), pin(true, false)),
            ("build".to_string(), pin(false, false)),
            ("old".to_string(), pin(true, true)),
            // A pin from before post-quantum keys: the X25519 key alone is never anchored.
            ("phone".to_string(), json!("age1x")),
        ]
        .into();
        let got = states("home", Some(&fleet), &pins);
        assert_eq!(
            got,
            vec![
                ("build".into(), State::Pinned),
                ("fresh".into(), State::NoKey),
                ("laptop".into(), State::Anchored(7)),
                ("old".into(), State::Refused("other keys".into())),
                ("phone".into(), State::Pinned),
            ]
        );
    }

    #[test]
    fn without_the_fleet_the_pins_alone_and_a_listed_node_never_sealed_to() {
        let pins: HashMap<String, Value> = [("laptop".to_string(), pin(true, false))].into();
        assert_eq!(states("home", None, &pins), vec![("laptop".into(), State::Anchored(7))]);
        let fleet = json!({"nodes": [{"name": "build", "pqPublicKey": "age1pq1b"}]});
        assert_eq!(
            states("home", Some(&fleet), &HashMap::new()),
            vec![("build".into(), State::NotPinned)],
            "listed, with keys, nothing sealed to it yet"
        );
    }
}
