//! `fleetlayer machines`: machines rented on demand from the fleet's provisioner (`docs/plugins/machines.md`), a tool
//! its node shares. Each command opens the tool through this node's tools socket, as `fleetlayer lease` does, so the
//! control plane checks, asks the person where the policy says so, and audits every call.

use std::path::Path;

use clap::{Args, Subcommand};
use serde_json::{Value, json};

use crate::lease::{call_tool, call_tool_progress, find_tool};

#[derive(Args, Clone)]
pub struct At {
    /// The provisioner: `<node>` or `<tool>@<node>`. Default $FLEETLAYER_MACHINES, else the one `machines` tool this
    /// session may use.
    #[arg(long, env = "FLEETLAYER_MACHINES")]
    at: Option<String>,
}

#[derive(Subcommand)]
pub enum MachinesCommand {
    /// The kinds of machine the provisioner makes, how many of each are in use, and the month's limit.
    Profiles {
        #[command(flatten)]
        at: At,
    },
    /// Rent a machine of a profile: a box with a Fleetlayer node on it, owned by the profile's team and shared with
    /// you. Prints its name (its node's name). It pauses itself at the end of its lifetime.
    Create {
        profile: String,
        /// What it's for, in one line: shown to the person when the policy asks them.
        #[arg(long)]
        reason: String,
        /// How long before it pauses: 2h (at most the profile's max_lifetime; default its lifetime).
        #[arg(long)]
        lifetime: Option<String>,
        /// Wait until it's ready (a few minutes), printing its steps.
        #[arg(long)]
        wait: bool,
        #[command(flatten)]
        at: At,
    },
    /// Every machine, its state, and what it costs.
    List {
        #[command(flatten)]
        at: At,
    },
    /// One machine and its steps.
    Show {
        name: String,
        #[command(flatten)]
        at: At,
    },
    /// Drain a machine (its sessions asked to move or close), snapshot it and delete its server: it then costs only
    /// its snapshot.
    Pause {
        name: String,
        /// Pause even with sessions still on it after the drain (the pause-force tool).
        #[arg(long)]
        force: bool,
        /// Snapshot even when delivered secrets are left in files on it (the pause-force tool).
        #[arg(long)]
        accept_leftover_secrets: bool,
        #[arg(long)]
        wait: bool,
        #[command(flatten)]
        at: At,
    },
    /// Bring a paused machine back from its snapshot, as the same node.
    Resume {
        name: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        lifetime: Option<String>,
        #[arg(long)]
        wait: bool,
        #[command(flatten)]
        at: At,
    },
    /// Keep a machine longer before it pauses (up to its profile's max_lifetime from its start).
    Extend {
        name: String,
        /// How much longer: 2h.
        #[arg(long = "for")]
        by: String,
        #[command(flatten)]
        at: At,
    },
    /// The provisioner's own call when leases wait for a machine (a profile with `wake:`): refused for anyone else.
    #[command(hide = true)]
    Wake {
        profile: String,
        /// The lease kind people are waiting for.
        #[arg(long)]
        kind: String,
        #[arg(long)]
        reason: String,
        #[command(flatten)]
        at: At,
    },
    /// Delete a machine's server, its snapshot and its node.
    Destroy {
        name: String,
        /// Keep its snapshot (to make a machine from by hand).
        #[arg(long)]
        keep_snapshot: bool,
        /// Destroy even with sessions on it.
        #[arg(long)]
        force: bool,
        #[arg(long)]
        wait: bool,
        #[command(flatten)]
        at: At,
    },
}

const CLIENT: &str = "fleetlayer machines";

pub async fn run(socket: &Path, command: MachinesCommand, as_json: bool) -> anyhow::Result<()> {
    use MachinesCommand as C;
    let (tool, args, at, wait) = match command {
        C::Profiles { at } => ("profiles", json!({}), at, false),
        C::Create { profile, reason, lifetime, wait, at } => {
            ("create", json!({"profile": profile, "reason": reason, "lifetime": lifetime, "wait": wait}), at, wait)
        }
        C::List { at } => ("list", json!({}), at, false),
        C::Show { name, at } => ("show", json!({"name": name}), at, false),
        // Forcing is a tool of its own, which the policy asks for unless you own the machine.
        C::Pause { name, force, accept_leftover_secrets, wait, at } => (
            if force || accept_leftover_secrets { "pause-force" } else { "pause" },
            json!({"name": name, "acceptLeftoverSecrets": accept_leftover_secrets, "wait": wait}),
            at,
            wait,
        ),
        C::Resume { name, reason, lifetime, wait, at } => {
            ("resume", json!({"name": name, "reason": reason, "lifetime": lifetime, "wait": wait}), at, wait)
        }
        C::Extend { name, by, at } => ("extend", json!({"name": name, "for": by}), at, false),
        C::Wake { profile, kind, reason, at } => {
            ("wake", json!({"profile": profile, "kind": kind, "reason": reason}), at, false)
        }
        C::Destroy { name, keep_snapshot, force, wait, at } => {
            ("destroy", json!({"name": name, "keepSnapshot": keep_snapshot, "force": force, "wait": wait}), at, wait)
        }
    };
    let target = find_tool(socket, at.at.as_deref(), "machines", "machines provisioner", "FLEETLAYER_MACHINES").await?;
    let v = if wait {
        call_tool_progress(socket, &target, CLIENT, tool, args).await?
    } else {
        call_tool(socket, &target, CLIENT, tool, args).await?
    };
    if as_json {
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    print!("{}", text(tool, &v));
    Ok(())
}

/// The answer for a person or an agent to read.
fn text(tool: &str, v: &Value) -> String {
    use std::fmt::Write;
    let mut o = String::new();
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("?").to_string();
    match tool {
        "profiles" => {
            for p in v["profiles"].as_array().into_iter().flatten() {
                let _ = writeln!(
                    o,
                    "{}: {} in {}, {} of {} in use, lifetime {} (at most {}){}",
                    s(p, "name"),
                    s(p, "type"),
                    p["locations"]
                        .as_array()
                        .map(|l| l.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("/"))
                        .unwrap_or_default(),
                    p["used"],
                    p["max"],
                    s(p, "lifetime"),
                    s(p, "maxLifetime"),
                    p["description"].as_str().map(|d| format!(": {d}")).unwrap_or_default()
                );
            }
            let _ = writeln!(o, "Limit this month: {} {}", v["month"]["limit"], s(&v["month"], "currency"));
        }
        "list" => {
            let machines = v["machines"].as_array().cloned().unwrap_or_default();
            if machines.is_empty() {
                let _ = writeln!(o, "No machines.");
            }
            for m in &machines {
                o.push_str(&line(m));
            }
            let month = &v["month"];
            for a in month["accounts"].as_array().into_iter().flatten() {
                let _ = writeln!(
                    o,
                    "This month on {}: {:.2} spent, {:.2} if everything running runs out its lifetime; limit {} {}",
                    s(a, "account"),
                    a["spent"].as_f64().unwrap_or(0.0),
                    a["projected"].as_f64().unwrap_or(0.0),
                    month["limit"],
                    s(month, "currency")
                );
            }
        }
        "extend" => {
            let _ = writeln!(
                o,
                "{} now pauses at {}{}.",
                s(v, "name"),
                s(v, "lifetimeEndsAt"),
                if v["capped"] == true { " (its most)" } else { "" }
            );
        }
        "show" => {
            o.push_str(&line(v));
            for st in v["steps"].as_array().into_iter().flatten() {
                let _ = writeln!(o, "  {} {}", s(st, "at"), s(st, "what"));
            }
        }
        _ if v["state"] == "destroyed" => {
            let _ = writeln!(o, "{} is destroyed.", s(v, "name"));
        }
        _ => o.push_str(&line(v)),
    }
    o
}

fn line(m: &Value) -> String {
    let state = m["state"].as_str().unwrap_or("?");
    let step = m["step"].as_str().filter(|s| !s.is_empty()).map(|s| format!(" ({s})")).unwrap_or_default();
    let until = match state {
        "ready" => format!(", pauses at {}", m["lifetimeEndsAt"].as_str().unwrap_or("?")),
        "paused" => format!(", snapshot {:.1} GB", m["snapshotGb"].as_f64().unwrap_or(0.0)),
        _ => String::new(),
    };
    let mut o = format!(
        "{} [{}] {state}{step}: {} in {}, {:.2} {} so far{until}; for {}: {}\n",
        m["name"].as_str().unwrap_or("?"),
        m["profile"].as_str().unwrap_or("?"),
        m["type"].as_str().unwrap_or("?"),
        m["location"].as_str().unwrap_or("?"),
        m["costSoFar"].as_f64().unwrap_or(0.0),
        m["currency"].as_str().unwrap_or(""),
        m["requestedBy"].as_str().unwrap_or("the provisioner"),
        m["reason"].as_str().unwrap_or("")
    );
    if let Some(p) = m["problem"].as_str() {
        o.push_str(&format!("  problem: {p}\n"));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_read_plainly() {
        let m = json!({"name": "build-1", "profile": "build", "state": "ready", "step": "", "type": "cx22",
            "location": "fsn1", "costSoFar": 0.12, "currency": "EUR", "requestedBy": "ci@agents",
            "reason": "tests", "lifetimeEndsAt": "2026-12-04T20:00:00Z"});
        let t = text("create", &m);
        assert!(
            t.starts_with("build-1 [build] ready: cx22 in fsn1, 0.12 EUR so far, pauses at 2026-12-04T20:00:00Z"),
            "{t}"
        );
        assert_eq!(text("destroy", &json!({"name": "b", "state": "destroyed"})), "b is destroyed.\n");
        assert!(text("list", &json!({"machines": []})).contains("No machines."));
    }
}
