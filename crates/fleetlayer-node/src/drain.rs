//! Draining a node (`fleetlayer node drain`, a plugin's `_fleetlayer.dev/node/drain`): the control plane marks it and
//! names a node with room for each of its sessions (link/node_drain); this asks each, as the caller, to push its work
//! and hand itself off there (or close if it's done), then waits and reports what moved, closed and stayed. It runs in
//! the node so a plugin (a provisioner pausing a machine) gets the whole loop in one call, like the CLI.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use fleetlayer_protocol::ext::From;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use crate::Node;

/// What a drain asks (node/drain and `_fleetlayer.dev/node/drain` take the same).
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    /// The node to drain. Default: this one.
    pub node: Option<String>,
    #[serde(default)]
    pub undo: bool,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub only: Vec<String>,
    pub why: Option<String>,
    /// How long to wait for the sessions to move or close, in seconds (0: ask them and answer).
    #[serde(default)]
    pub wait_secs: u64,
}

/// How often the wait looks at the fleet.
const LOOK_EVERY: Duration = Duration::from_secs(15);
/// The longest wait anyone gets.
pub const MAX_WAIT_SECS: u64 = 6 * 3600;

/// Drain as `caller` (the name the control plane decides: a tab, `-` or `plugin:<name>`), whose messages come `from`.
/// Answers `{node, drained, drain, withRoom, sessions: [{sessionId, tab, to, outcome, error}]}`, `outcome` being
/// `moved to <tab>@<node>`, `closed` or `still there`; undo answers `{node, drained: false, was}`.
pub async fn run(node: &Node, caller: &str, from: From, ask: Ask) -> Result<Value, RpcError> {
    let peer = node
        .link
        .peer()
        .await
        .ok_or_else(|| RpcError::not_here(format!("{} isn't linked to a control plane now", node.name)))?;
    let target = ask.node.clone().unwrap_or_else(|| node.name.clone());
    let whole = ask.only.is_empty();
    let req =
        json!({"node": target, "undo": ask.undo, "to": ask.to, "only": ask.only, "why": ask.why, "caller": caller});
    let v: Value = peer.request(l::method::NODE_DRAIN, &req).await?;
    if ask.undo {
        return Ok(v);
    }
    let target = v["node"].as_str().unwrap_or(&target).to_string();
    let mut asked: BTreeMap<String, Asked> = BTreeMap::new();
    for s in v["sessions"].as_array().into_iter().flatten() {
        let Some(id) = s["sessionId"].as_str() else { continue };
        let name = s["tab"].as_str().unwrap_or(id).to_string();
        let to = s["to"].as_str().map(str::to_string);
        let text = message(&target, &name, to.as_deref(), ask.why.as_deref(), whole);
        let marks = crate::deliver::Marks {
            untrusted: false,
            subkind: Some("drain".into()),
            queue: true,
            repeat_key: None,
            reply_to: None,
        };
        // one session after another, inside the caller's own wait: each gets a short budget
        let address = format!("{id}@{target}");
        let budget = crate::deliver::SHORT_SEND_BUDGET;
        let error = crate::deliver::send_within(node, &address, &text, from.clone(), ask.why.clone(), marks, budget)
            .await
            .err()
            .map(|e| e.message);
        asked.insert(id.to_string(), Asked { name, to, error, outcome: None });
    }
    let until = Instant::now() + Duration::from_secs(ask.wait_secs.min(MAX_WAIT_SECS));
    loop {
        let fleet: Value = peer.request(l::method::FLEET, &json!({"summaries": false})).await?;
        settle(&mut asked, &fleet, &target);
        if asked.values().all(|a| a.outcome.is_some()) || Instant::now() >= until {
            break;
        }
        tokio::time::sleep(LOOK_EVERY.min(until.saturating_duration_since(Instant::now()))).await;
    }
    let sessions: Vec<Value> = asked
        .iter()
        .map(|(id, a)| {
            json!({"sessionId": id, "tab": a.name, "to": a.to, "error": a.error,
                   "outcome": a.outcome.clone().unwrap_or_else(|| "still there".into())})
        })
        .collect();
    Ok(json!({"node": target, "drained": whole, "drain": v["drain"], "withRoom": v["withRoom"], "sessions": sessions}))
}

struct Asked {
    name: String,
    to: Option<String>,
    error: Option<String>,
    outcome: Option<String>,
}

/// What became of each asked session in the fleet now: moved (a session lists it as `handoffFrom`), closed (gone
/// with no handoff), or nothing yet.
fn settle(asked: &mut BTreeMap<String, Asked>, fleet: &Value, node: &str) {
    let sessions = fleet["sessions"].as_array().cloned().unwrap_or_default();
    let live = |s: &Value| s["ended"].is_null() && s["meta"]["running"].as_bool() != Some(false);
    for (id, a) in asked.iter_mut().filter(|(_, a)| a.outcome.is_none()) {
        let took_over = sessions.iter().find(|s| s["handoffFrom"]["fromSessionId"].as_str() == Some(id.as_str()));
        let here = sessions.iter().any(|s| s["node"] == node && s["sessionId"].as_str() == Some(id) && live(s));
        if let Some(t) = took_over {
            let name = t["meta"]["tab"].as_str().or(t["sessionId"].as_str()).unwrap_or("?");
            let n = t["node"].as_str().unwrap_or("?");
            // Moved once the new one runs; the old one closing is its own business (it's told to).
            a.outcome = Some(format!("moved to {name}@{n}{}", if here { ", still closing here" } else { "" }));
        } else if !here {
            a.outcome = Some("closed".into());
        }
    }
}

/// What a session asked to leave is told.
pub fn message(node: &str, name: &str, to: Option<&str>, why: Option<&str>, whole: bool) -> String {
    let why = why.map(|w| format!(" ({w})")).unwrap_or_default();
    let target = match to {
        Some(t) => format!(
            "hand yourself off to {t}: `fleetlayer session handoff --to {t} --note \"<where things stand, what's next>\"` \
             (it starts a session there with your note), then close yourself: `fleetlayer session close {name}@{node}`"
        ),
        None => "no node with room was found for you: tell your person, and stop at a good point".to_string(),
    };
    let opening = if whole {
        format!("{node} is being drained{why}: it will pause or stop soon, and starts nothing new.")
    } else {
        format!("You're asked to move off {node}{why}.")
    };
    format!(
        "{opening} Finish the step you're on, commit and push your work, then {target}. If your work is finished, just \
         close yourself instead. If you can't leave now (you're waiting on your person, or mid-way through something \
         that can't stop), say why in a reply."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_moved_once_its_successor_runs_and_closed_once_its_gone() {
        let mut asked: BTreeMap<String, Asked> = ["a", "b", "c"]
            .iter()
            .map(|id| {
                (id.to_string(), Asked { name: format!("t{id}"), to: Some("box".into()), error: None, outcome: None })
            })
            .collect();
        let fleet = json!({"sessions": [
            {"sessionId": "a", "node": "mac", "ended": null, "meta": {"tab": "ta"}},
            {"sessionId": "n1", "node": "box", "ended": null, "meta": {"tab": "ta"}, "handoffFrom": {"fromSessionId": "a"}},
            {"sessionId": "c", "node": "mac", "ended": null, "meta": {"tab": "tc"}},
        ]});
        settle(&mut asked, &fleet, "mac");
        assert_eq!(asked["a"].outcome.as_deref(), Some("moved to ta@box, still closing here"));
        assert_eq!(asked["b"].outcome.as_deref(), Some("closed"), "gone, no successor");
        assert_eq!(asked["c"].outcome, None, "still there");
    }

    #[test]
    fn the_message_says_where_and_how() {
        let m = message("mac", "api", Some("box"), Some("pausing for the night"), true);
        assert!(m.starts_with("mac is being drained (pausing for the night)"), "{m}");
        assert!(m.contains("fleetlayer session handoff --to box") && m.contains("fleetlayer session close api@mac"));
        assert!(message("mac", "api", None, None, true).contains("no node with room"));
        let m = message("mac", "api", Some("box"), None, false);
        assert!(m.starts_with("You're asked to move off mac. Finish"), "{m}");
    }
}
