//! `fleetlayer node drain <node>`: empty a node before it pauses or stops (docs/guides/elastic-capacity.md). The control
//! plane marks it drained, so nothing new starts there, and answers its sessions, each with a node with room to go
//! to. This asks each session, as a message from you, to push its work and hand itself off there (or close if it's
//! finished), then waits and reports what moved, what closed and what's still there.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use clap::Args;
use fleetlayer_plugin::Peer;
use serde_json::{Value, json};

#[derive(Args, Debug)]
pub struct DrainArgs {
    /// The node to drain. Default: this one.
    pub node: Option<String>,
    /// Hand sessions off only to these nodes (each needs room). Default: any node with room you may start on.
    #[arg(long = "to", value_delimiter = ',')]
    pub to: Vec<String>,
    /// Move only these sessions (tabs, session IDs, or project:<name> for a project's), leaving the node open for new
    /// starts and the rest of its sessions where they are.
    #[arg(long, value_delimiter = ',')]
    pub only: Vec<String>,
    /// Let the node take sessions again.
    #[arg(long, conflicts_with = "only")]
    pub undo: bool,
    /// How long to wait for the sessions to move or close: 30m (the default), 2h; 0 asks them and returns.
    #[arg(long, default_value = "30m")]
    pub wait: String,
    /// Why, in one line: it's in the message to each session and the audit log.
    #[arg(long, env = "FLEETLAYER_WHY")]
    pub why: Option<String>,
}

/// How often the wait looks at the fleet.
const LOOK_EVERY: Duration = Duration::from_secs(15);

pub async fn run(peer: &Peer, a: DrainArgs, caller: Value, json_out: bool) -> anyhow::Result<()> {
    let wait = fleetlayer_protocol::mcp::duration_secs(&a.wait, "--wait")
        .or_else(|e| if a.wait.trim() == "0" { Ok(0) } else { Err(e) })
        .map_err(|e| anyhow::anyhow!(e))?;
    let req = json!({"node": a.node, "undo": a.undo, "to": a.to, "only": a.only, "why": a.why, "caller": caller});
    let whole = a.only.is_empty();
    let v: Value = peer.request("node/drain", &req).await?;
    let node = v["node"].as_str().unwrap_or("?").to_string();
    if a.undo {
        if json_out {
            println!("{v}");
        } else if v["was"].as_bool() == Some(true) {
            println!("{node} takes sessions again.");
        } else {
            println!("{node} wasn't drained.");
        }
        return Ok(());
    }
    let sessions: Vec<Value> = v["sessions"].as_array().cloned().unwrap_or_default();
    let with_room: Vec<String> =
        v["withRoom"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(str::to_string)).collect();
    if !json_out {
        if whole {
            println!("{node} is drained: it starts nothing new until `fleetlayer node drain --undo {node}`.");
        }
        if sessions.is_empty() {
            println!("{}", if whole { "It has no sessions." } else { "None of its running sessions matches --only." });
            return Ok(());
        }
        println!(
            "Nodes with room: {}.",
            if with_room.is_empty() { "none you may start on".to_string() } else { with_room.join(", ") }
        );
    }
    // Ask each session.
    let mut asked: BTreeMap<String, Asked> = BTreeMap::new();
    for s in &sessions {
        let Some(id) = s["sessionId"].as_str() else { continue };
        let name = s["tab"].as_str().unwrap_or(id).to_string();
        let to = s["to"].as_str().map(str::to_string);
        let text = message(&node, &name, to.as_deref(), a.why.as_deref(), whole);
        let r: Result<Value, _> = peer
            .request(
                "_fleetlayer.dev/message/send",
                &json!({"to": format!("{id}@{node}"), "text": text, "caller": caller, "why": a.why}),
            )
            .await;
        let note = match r {
            Ok(_) => None,
            Err(e) => Some(e.message),
        };
        if !json_out {
            match &note {
                None => println!("  asked {name}{}", to.as_deref().map(|t| format!(" (to {t})")).unwrap_or_default()),
                Some(why) => println!("  couldn't ask {name}: {why}"),
            }
        }
        asked.insert(id.to_string(), Asked { name, to, note, outcome: None });
    }
    // Wait for each to move or close.
    let until = Instant::now() + Duration::from_secs(wait);
    loop {
        let fleet: Value = peer.request("node/fleet", &json!({})).await?;
        settle(&mut asked, &fleet, &node);
        if asked.values().all(|a| a.outcome.is_some()) || Instant::now() >= until {
            break;
        }
        tokio::time::sleep(LOOK_EVERY.min(until.saturating_duration_since(Instant::now()))).await;
    }
    if json_out {
        let list: Vec<Value> = asked
            .iter()
            .map(|(id, a)| {
                json!({"sessionId": id, "tab": a.name, "to": a.to, "outcome": a.outcome.clone().unwrap_or_else(|| "still there".into()),
                       "error": a.note})
            })
            .collect();
        println!("{}", json!({"node": node, "drained": whole, "sessions": list}));
        return Ok(());
    }
    let (mut moved, mut closed, mut left) = (vec![], vec![], vec![]);
    for a in asked.values() {
        match a.outcome.as_deref() {
            Some(o) if o.starts_with("moved") => moved.push(format!("{} ({o})", a.name)),
            Some(_) => closed.push(a.name.clone()),
            None => left.push(match &a.note {
                Some(n) => format!("{} (couldn't be asked: {n})", a.name),
                None => a.name.clone(),
            }),
        }
    }
    let line = |what: &str, v: &[String]| {
        if !v.is_empty() {
            println!("{what}: {}.", v.join(", "));
        }
    };
    line("Moved", &moved);
    line("Closed", &closed);
    line("Still there", &left);
    if !left.is_empty() {
        println!(
            "Read what those say (fleetlayer transcript <tab>@{node}), answer what they wait on, or close them \
             (fleetlayer session close <tab>@{node}; each resumes later by its ID).{}",
            if whole { format!(" {node} stays drained.") } else { String::new() }
        );
    }
    Ok(())
}

struct Asked {
    name: String,
    to: Option<String>,
    note: Option<String>,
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

/// What a session on a drained node is asked to do.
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
        "{opening} Finish the step you're on, commit and push your work, then {target}. If your work is finished, just close yourself instead. If you can't \
         leave now (you're waiting on your person, or mid-way through something that can't stop), say why in a reply."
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
                (id.to_string(), Asked { name: format!("t{id}"), to: Some("box".into()), note: None, outcome: None })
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
