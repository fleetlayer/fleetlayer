//! `fleetlayer node drain <node>`: empty a node before it pauses or stops (docs/guides/elastic-capacity.md). The control
//! plane marks it drained, so nothing new starts there, and answers its sessions, each with a node with room to go
//! to. This asks each session, as a message from you, to push its work and hand itself off there (or close if it's
//! finished), then waits and reports what moved, what closed and what's still there.

use std::time::Duration;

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

pub async fn run(peer: &Peer, a: DrainArgs, caller: Value, json_out: bool) -> anyhow::Result<()> {
    let wait = fleetlayer_protocol::mcp::duration_secs(&a.wait, "--wait")
        .or_else(|e| if a.wait.trim() == "0" { Ok(0) } else { Err(e) })
        .map_err(|e| anyhow::anyhow!(e))?;
    let whole = a.only.is_empty();
    // The node asks each session and waits (the same loop a plugin's _fleetlayer.dev/node/drain runs).
    let req = json!({"node": a.node, "undo": a.undo, "to": a.to, "only": a.only, "why": a.why, "caller": caller,
                     "waitSecs": wait});
    let v: Value = peer.request_within("node/drain", &req, Duration::from_secs(wait + 120)).await?;
    if json_out {
        println!("{v}");
        return Ok(());
    }
    let node = v["node"].as_str().unwrap_or("?");
    if a.undo {
        if v["was"].as_bool() == Some(true) {
            println!("{node} takes sessions again.");
        } else {
            println!("{node} wasn't drained.");
        }
        return Ok(());
    }
    if whole {
        println!("{node} is drained: it starts nothing new until `fleetlayer node drain --undo {node}`.");
    }
    let sessions = v["sessions"].as_array().cloned().unwrap_or_default();
    if sessions.is_empty() {
        println!("{}", if whole { "It has no sessions." } else { "None of its running sessions matches --only." });
        return Ok(());
    }
    let rooms: Vec<&str> = v["withRoom"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    println!(
        "Nodes with room: {}.",
        if rooms.is_empty() { "none you may start on".to_string() } else { rooms.join(", ") }
    );
    for line in report(&sessions, node, whole) {
        println!("{line}");
    }
    Ok(())
}

/// The report's lines: who was asked (and where to), then moved, closed and still there.
fn report(sessions: &[Value], node: &str, whole: bool) -> Vec<String> {
    let mut out = vec![];
    let (mut moved, mut closed, mut left) = (vec![], vec![], vec![]);
    for s in sessions {
        let name = s["tab"].as_str().or(s["sessionId"].as_str()).unwrap_or("?").to_string();
        match s["error"].as_str() {
            Some(e) => out.push(format!("  couldn't ask {name}: {e}")),
            None => out
                .push(format!("  asked {name}{}", s["to"].as_str().map(|t| format!(" (to {t})")).unwrap_or_default())),
        }
        match s["outcome"].as_str().unwrap_or("still there") {
            o if o.starts_with("moved") => moved.push(format!("{name} ({o})")),
            "closed" => closed.push(name),
            _ => left.push(name),
        }
    }
    for (what, v) in [("Moved", &moved), ("Closed", &closed), ("Still there", &left)] {
        if !v.is_empty() {
            out.push(format!("{what}: {}.", v.join(", ")));
        }
    }
    if !left.is_empty() {
        out.push(format!(
            "Read what those say (fleetlayer transcript <tab>@{node}), answer what they wait on, or close them \
             (fleetlayer session close <tab>@{node}; each resumes later by its ID).{}",
            if whole { format!(" {node} stays drained.") } else { String::new() }
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_says_who_moved_closed_and_stayed() {
        let s = vec![
            json!({"sessionId": "1", "tab": "api", "to": "box", "outcome": "moved to api@box"}),
            json!({"sessionId": "2", "tab": "docs", "to": "box", "outcome": "closed"}),
            json!({"sessionId": "3", "tab": "review", "to": null, "outcome": "still there", "error": "it isn't running"}),
        ];
        let r = report(&s, "mac", true).join("\n");
        assert!(r.contains("  asked api (to box)") && r.contains("  couldn't ask review: it isn't running"), "{r}");
        assert!(
            r.contains("Moved: api (moved to api@box).")
                && r.contains("Closed: docs.")
                && r.contains("Still there: review.")
        );
        assert!(r.ends_with("mac stays drained."), "{r}");
        assert!(!report(&s, "mac", false).join("\n").contains("stays drained"));
    }
}
