//! Turns on one machine (sc-11020): a one-slot kind named after a machine, added where its sessions' builds collide (the
//! dashboard's "Let them take turns") and removed again ("Stop"). It's kept in the state file, not the settings file,
//! which stays the person's own: a kind the settings name the same way wins over it.

use std::sync::Arc;

use jiff::Timestamp;
use serde_json::{Value, json};

use super::{Authority, Decided, decided};
use crate::engine::Turns;
use crate::settings::{self, Settings};

/// The kind a machine's turns are: one slot, the settings' defaults for the rest.
fn kind_for(machine: &str) -> Result<settings::Kind, String> {
    let yaml =
        format!("kinds:\n  {machine}:\n    description: Heavy builds on {machine}, one at a time\n    slots: 1\n");
    let mut s = settings::parse(&yaml)?;
    s.kinds.remove(machine).ok_or_else(|| format!("no kind for {machine}"))
}

/// The settings with each machine's turns added as a kind, where the settings don't name that kind themselves.
pub fn merge(mut s: Settings, turns: &std::collections::BTreeMap<String, Turns>) -> Settings {
    for machine in turns.keys() {
        if !s.kinds.contains_key(machine)
            && let Ok(k) = kind_for(machine)
        {
            s.kinds.insert(machine.clone(), k);
        }
    }
    s
}

/// The nodes on `machine`, as the fleet names them: a node's own name stands for its machine when it gives none.
fn nodes_on<'a>(fleet: &'a Value, machine: &str) -> std::collections::BTreeSet<&'a str> {
    fleet["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| {
            let name = n["name"].as_str()?;
            (n["machine"].as_str().unwrap_or(name) == machine).then_some(name)
        })
        .collect()
}

/// What an agent working on the machine is told once its builds take turns.
pub fn told(machine: &str) -> String {
    format!(
        "Heavy builds on {machine} take turns now, one at a time, so they stop slowing each other down. Run each build \
         or test run with `fleetlayer lease run {machine} -- <command>`: it waits for its turn and gives it back when it \
         ends."
    )
}

impl Authority {
    /// Whether the access policy lets `caller` write `target`, asked as `set_down` asks: a caller on another node is
    /// only looked up, since this authority can't file an approval request for it.
    pub(crate) async fn may_write(&self, caller: &str, target: &str, why: &str) -> Result<bool, String> {
        let node_of = |who: &str| who.rsplit_once('@').map(|(_, n)| n.to_string());
        let remote = node_of(caller) != node_of(&self.me);
        match self.node.access(caller, target, why, remote).await {
            Ok(d) if d.allowed => Ok(remote),
            Ok(d) if remote && !matches!(decided(&d), Decided::Refused) => Err(format!(
                "refused: write on {target} needs the person's approval, and this authority can't ask for it for a \
                 caller on another node: ask the person to allow it in the access policy, or do it from a session on {}",
                node_of(&self.me).unwrap_or_default()
            )),
            Ok(d) => Err(match decided(&d) {
                Decided::Pending(request) => format!(
                    "waiting for the person to approve request {request} (write on {target}): run it again once they \
                     have"
                ),
                _ => format!("refused: {}", d.reason),
            }),
            Err(e) => Err(format!("can't ask the access policy now: {}", e.message)),
        }
    }

    /// Start (`on`) or stop a machine's turns, if the access policy lets the caller write
    /// `service:leases/kind/<machine>`. Starting tells every session working on that machine how to take its turn;
    /// stopping ends the kind, and with it any lease of it (its holders are told).
    pub(crate) async fn set_turns(self: &Arc<Self>, caller: &str, machine: &str, on: bool) -> Result<Value, String> {
        if !settings::valid_name(machine) {
            return Err(format!("'{machine}' isn't a machine's name"));
        }
        if on && self.file_kinds.lock().unwrap_or_else(|e| e.into_inner()).contains(machine) {
            return Err(format!("the settings already have a kind called {machine}"));
        }
        let target = format!("service:leases/kind/{machine}");
        let why = if on { format!("let builds on {machine} take turns") } else { format!("stop turns on {machine}") };
        self.may_write(caller, &target, &why).await?;
        let changed = {
            let mut engine = self.engine.lock().await;
            let changed = if on {
                let fresh = Turns { by: caller.into(), since: Timestamp::now() };
                engine.state.turns.insert(machine.to_string(), fresh).is_none()
            } else {
                engine.state.turns.remove(machine).is_some()
            };
            if changed {
                tracing::info!(machine, on, by = caller, "{why}");
                self.save(&mut engine).await;
            }
            changed
        };
        if !changed {
            return Ok(json!({"machine": machine, "on": on, "changed": false}));
        }
        // The kinds again, with this machine's turns in or out: a stopped kind's leases end with it.
        *self.seen.lock().await = None;
        self.reload().await;
        if on {
            self.tell_working(machine).await;
        }
        let me = self.clone();
        tokio::spawn(async move { me.round().await });
        Ok(json!({"machine": machine, "on": on, "changed": true}))
    }

    /// Tell each session working on `machine` (on any of its nodes) how its builds take turns now.
    async fn tell_working(&self, machine: &str) {
        let Ok(v) = self.node.fleet().await else { return };
        let on = nodes_on(&v, machine);
        let fleet = super::parse_fleet(&v);
        let text = told(machine);
        for ((node, tab), info) in &fleet.sessions {
            if on.contains(node.as_str()) && !info.resting {
                let to = format!("{tab}@{node}");
                if let Err(e) = self.node.send(&to, &text).await {
                    tracing::warn!(%to, "couldn't tell a session its builds take turns: {}", e.message);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machines_turns_are_one_slot_and_never_override_the_settings() {
        let turns: std::collections::BTreeMap<String, Turns> =
            [("build-1".to_string(), Turns { by: "person:sam".into(), since: Timestamp::now() })].into();
        let s = merge(Settings::default(), &turns);
        assert_eq!(s.kinds["build-1"].slots, Some(1));
        let own = settings::parse("kinds:\n  build-1:\n    slots: 3\n").unwrap();
        assert_eq!(merge(own, &turns).kinds["build-1"].slots, Some(3), "the person's own kind wins");
        let fleet = json!({"nodes": [{"name": "ci", "machine": "build-1"}, {"name": "build-1"}, {"name": "laptop"}]});
        assert_eq!(nodes_on(&fleet, "build-1").into_iter().collect::<Vec<_>>(), ["build-1", "ci"]);
        assert!(told("build-1").contains("`fleetlayer lease run build-1 -- <command>`"));
    }
}
