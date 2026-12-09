//! Leases offered where builds collide (sc-11020): a machine short of room with two or more sessions working on it,
//! and no kind of lease for it, gets "Let them take turns" on its card in Machines. One tap asks the leases plugin, as
//! the person, to add a one-slot kind named after the machine and tell the sessions working there to run their builds
//! through it; "Stop" on the same card takes it away again.

use super::*;
use crate::model::{Node, Snapshot};

#[derive(Deserialize)]
pub(crate) struct TurnsForm {
    csrf: String,
    /// Start the machine's turns; absent: stop them.
    on: Option<String>,
}

/// What the card says about the machine's builds.
#[derive(Debug, PartialEq)]
enum Turns {
    /// This many sessions work on a machine short of this (CPU, memory, disk), and nothing makes them take turns.
    Offer(usize, &'static str),
    /// The machine's builds take turns, kept by the leases plugin on this node.
    On,
}

/// What the machine is short of, when its newest fresh `capacity.host` reading says it's short of room: the resource
/// tasks waited on most in the last 10 s, else memory when it's nearly all used, else CPU.
fn short_of(s: &Snapshot, machine: &str, nodes: &[&Node], now: i64) -> Option<&'static str> {
    let r = crate::capacity::newest(s, "capacity.host")
        .into_iter()
        .filter(|r| !crate::capacity::is_stale(r, now))
        .find(|r| r.key == machine || nodes.iter().any(|n| n.name == r.node))
        .filter(|r| matches!(r.data["state"].as_str(), Some("strained" | "critical")))?;
    let d = &r.data;
    let waited = |k: &str| d["pressure"][k]["some10"].as_f64().unwrap_or(0.0);
    let (cpu, mem, io) = (waited("cpu"), waited("memory"), waited("io"));
    let total = d["memTotal"].as_f64().unwrap_or(0.0);
    let nearly_full = total > 0.0 && d["memAvailable"].as_f64().unwrap_or(total) / total < 0.1;
    Some(if (mem > 0.0 && mem >= cpu && mem >= io) || (mem == 0.0 && cpu == 0.0 && io == 0.0 && nearly_full) {
        "memory"
    } else if io > cpu {
        "disk time"
    } else {
        "CPU"
    })
}

fn turns(s: &Snapshot, machine: &str, nodes: &[&Node], now: i64) -> Option<Turns> {
    let kinds = crate::capacity::newest(s, "lease.kind");
    if kinds.is_empty() {
        return None;
    }
    let names_it = |w: &str| w == machine || nodes.iter().any(|n| n.name == w);
    let covering: Vec<_> =
        kinds.iter().filter(|r| names_it(&r.key) || r.data["machine"].as_str().is_some_and(names_it)).collect();
    if covering.iter().any(|r| r.key == machine && r.data["turns"] == true) {
        return Some(Turns::On);
    }
    if !covering.is_empty() || !nodes.iter().any(|n| n.online) {
        return None;
    }
    let short = short_of(s, machine, nodes, now)?;
    let working = nodes.iter().flat_map(|n| s.sessions_on(&n.name)).filter(|x| x.status() == "working").count();
    (working >= 2).then_some(Turns::Offer(working, short))
}

/// The leases plugin to ask: the one keeping the machine's turns, else one on the machine, else the fleet's first.
fn plugin_for(s: &Snapshot, machine: &str) -> Option<(String, String)> {
    let kinds = crate::capacity::newest(s, "lease.kind");
    let on_machine = |node: &str| s.nodes.iter().any(|n| n.name == node && n.machine() == machine);
    kinds
        .iter()
        .find(|r| r.key == machine && r.data["turns"] == true)
        .or_else(|| kinds.iter().find(|r| on_machine(&r.node)))
        .or_else(|| kinds.first())
        .map(|r| (r.node.clone(), r.data["plugin"].as_str().unwrap_or("leases").to_string()))
}

/// The machine's turns on its card in Machines: the offer, or that its builds take turns with a quiet Stop. Nothing
/// for a viewer who can't act.
pub(crate) fn row(s: &Snapshot, machine: &str, nodes: &[&Node], c: &crate::views::Ctx) -> String {
    let Some(t) = turns(s, machine, nodes, c.now).filter(|_| c.can_act) else { return String::new() };
    let (line, button) = match t {
        Turns::Offer(n, short) => (
            format!("{machine} is short of {short} with {n} sessions working on it."),
            r#"<input type="hidden" name="on" value="1"><button class="btn btn-sm btn-primary">Let them take turns</button>"#,
        ),
        Turns::On => {
            (format!("Builds on {machine} take turns now."), r#"<button class="btn btn-sm btn-ghost">Stop</button>"#)
        }
    };
    format!(
        r#"<form class="mturns" method="post" action="/_/machines/{}/turns"><input type="hidden" name="csrf" value="{}"><p class="sub">{}</p>{button}</form>"#,
        enc(machine),
        esc(c.csrf),
        esc(&line)
    )
}

/// `POST /_/machines/<machine>/turns`: start or stop the machine's turns as the person, and come back to Machines.
pub(crate) async fn set(
    State(app): St,
    headers: HeaderMap,
    UrlPath(machine): UrlPath<String>,
    Form(f): Form<TurnsForm>,
) -> Response {
    let back = |ok: bool, words: &str| super::node_restart::to_machines(&headers, ok, words);
    let v = match super::node_restart::machines_viewer(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(why) = can_say(&app, &v) {
        return back(false, why);
    }
    let (snap, _) = app.readings_for(&v, app.snapshot(&v).await).await;
    if !snap.nodes.iter().any(|n| n.machine() == machine) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some((node, plugin)) = plugin_for(&snap, &machine) else {
        return back(false, "No machine here keeps leases.");
    };
    let on = f.on.is_some();
    let body =
        serde_json::json!({"node": node, "plugin": plugin, "method": "turns", "args": {"machine": machine, "on": on}});
    let answer = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => Ok(serde_json::json!({"changed": true})),
        (Source::Control(c), person) => c.post_for("/v1/plugins/call", &body, person).await,
    };
    match answer {
        Ok(_) => {
            tracing::info!(who = %v.label(), %machine, on, "a machine's turns, from the dashboard");
            app.cache.forget().await;
            if on {
                back(true, &format!("Builds on {machine} take turns now."))
            } else {
                back(true, &format!("Builds on {machine} no longer take turns."))
            }
        }
        Err(Failed::Refused(m) | Failed::Unauthorized(m) | Failed::Missing(m)) => {
            back(false, &format!("Not changed: {}.", m.trim_end_matches('.')))
        }
        Err(e) => back(false, &failed_words(&e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::Demo;

    #[test]
    fn a_busy_machine_without_a_lease_is_offered_turns_and_one_with_turns_can_stop() {
        // Made just now, so its clock hasn't moved on: the sessions are as the screenshots show them.
        let d = Demo::of(crate::demo::Fleet::Full);
        let at = crate::views::now_ms();
        let mut s = d.snapshot_at(at);
        let group =
            |s: &Snapshot, m: &str| -> Vec<Node> { s.nodes.iter().filter(|n| n.machine() == m).cloned().collect() };
        let nodes = group(&s, "agent-box");
        let refs: Vec<&Node> = nodes.iter().collect();
        assert_eq!(
            turns(&s, "agent-box", &refs, at),
            Some(Turns::Offer(2, "CPU")),
            "two working, tasks waiting on CPU"
        );
        // The build server has a kind of its own: nothing to offer.
        let build = group(&s, "build-server");
        assert_eq!(turns(&s, "build-server", &build.iter().collect::<Vec<_>>(), at), None);
        let c = crate::views::Ctx { can_act: true, csrf: "tok", now: at, stepup: &|_: &str| None, here: "/machines" };
        assert!(row(&s, "agent-box", &refs, &c).contains("agent-box is short of CPU with 2 sessions working on it."));
        let quiet = crate::views::Ctx { can_act: false, ..c };
        assert!(row(&s, "agent-box", &refs, &quiet).is_empty(), "nothing for a viewer who can't act");
        // Once its builds take turns, the card says so, with Stop.
        s.readings.push(crate::model::Reading {
            kind: "lease.kind".into(),
            key: "agent-box".into(),
            node: "edge".into(),
            at: jiff::Timestamp::from_millisecond(at).unwrap().to_string(),
            data: serde_json::json!({"slots": 1, "turns": true, "plugin": "leases"}),
        });
        assert_eq!(turns(&s, "agent-box", &refs, at), Some(Turns::On));
        assert!(row(&s, "agent-box", &refs, &c).contains("Builds on agent-box take turns now."));
        assert_eq!(plugin_for(&s, "agent-box"), Some(("edge".into(), "leases".into())));
    }
}
