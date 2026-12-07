//! Failing cells over from a lost node by themselves. A node that has been NotReady (or gone from the cluster) for
//! `failover.after_secs` is lost: every cell whose pod ran there is failed over, as `fleetlayer-cells failover` does
//! (restored from its replica on a new volume elsewhere; the old pod, if its node comes back, writes only into a
//! generation nothing reads). Two guards keep a network partition from moving everything at once: when more than
//! `failover.max_lost_nodes` nodes are lost together, nothing is failed over (the manager can't tell a partition from
//! an outage), and no more than `failover.max_cells_per_hour` cells are failed over by the watcher in any hour. Either
//! guard, and every lost node, fails the watcher's heartbeat (`heartbeat.nodes_url`) so a person looks.
//!
//! [`decide`] is the whole decision, without the cluster, so it's tested here; `reconcile::watch_nodes` feeds it.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The `failover:` settings.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Failover {
    /// Off: only `fleetlayer-cells failover` moves cells off a lost node.
    #[serde(default = "yes")]
    pub automatic: bool,
    /// How long a node is NotReady (or missing) before its cells are failed over, in seconds. Kubernetes marks a node
    /// NotReady about 40 seconds after it stops answering.
    #[serde(default = "default_after")]
    pub after_secs: u64,
    /// More nodes than this lost at the same time looks like a partition: nothing is failed over until a person does
    /// it (or the nodes come back).
    #[serde(default = "default_max_lost_nodes")]
    pub max_lost_nodes: usize,
    /// At most this many cells failed over by the watcher in any hour.
    #[serde(default = "default_max_cells")]
    pub max_cells_per_hour: usize,
}

fn yes() -> bool {
    true
}
fn default_after() -> u64 {
    120
}
fn default_max_lost_nodes() -> usize {
    1
}
fn default_max_cells() -> usize {
    50
}

impl Default for Failover {
    fn default() -> Self {
        Failover {
            automatic: true,
            after_secs: default_after(),
            max_lost_nodes: default_max_lost_nodes(),
            max_cells_per_hour: default_max_cells(),
        }
    }
}

/// A node as the watcher sees it: whether it's Ready, and since when it hasn't been (from its Ready condition's last
/// transition, or when the watcher first missed it).
#[derive(Debug, Clone, PartialEq)]
pub struct NodeSeen {
    pub name: String,
    pub ready: bool,
    /// How long it has been not Ready (zero when Ready).
    pub down_for: Duration,
}

/// A cell as the watcher sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct CellSeen {
    pub name: String,
    /// The node its pod last ran on.
    pub node: Option<String>,
    /// A failover is asked for and not yet started, or in progress.
    pub failing_over: bool,
    /// Its spec.failover now, to raise by one.
    pub failover: u64,
}

/// What the watcher remembers between passes: failovers it made in the last hour, by cell, and when it first missed
/// each node that's gone from the cluster.
#[derive(Debug, Default)]
pub struct Memory {
    made: VecDeque<(Instant, String)>,
    missing: BTreeMap<String, Instant>,
}

const HOUR: Duration = Duration::from_secs(3600);

impl Memory {
    /// Nodes cells ran on that the cluster no longer lists count as down since the watcher first missed them.
    pub fn missing_nodes(&mut self, listed: &[NodeSeen], cells: &[CellSeen], now: Instant) -> Vec<NodeSeen> {
        let named: std::collections::BTreeSet<&str> = cells.iter().filter_map(|c| c.node.as_deref()).collect();
        self.missing.retain(|n, _| named.contains(n.as_str()) && !listed.iter().any(|l| &l.name == n));
        named
            .into_iter()
            .filter(|n| !listed.iter().any(|l| l.name == *n))
            .map(|n| {
                let since = *self.missing.entry(n.to_string()).or_insert(now);
                NodeSeen { name: n.to_string(), ready: false, down_for: now.duration_since(since) }
            })
            .collect()
    }
}

/// What to do now.
#[derive(Debug, Default, PartialEq)]
pub struct Decision {
    /// Cells to fail over: each with the spec.failover to set.
    pub fail_over: Vec<(String, u64)>,
    /// Nodes lost (down past `after_secs`).
    pub lost: Vec<String>,
    /// What a person should know: lost nodes, a guard that held. Empty when all is well.
    pub problems: Vec<String>,
}

pub fn decide(settings: &Failover, nodes: &[NodeSeen], cells: &[CellSeen], memory: &mut Memory, now: Instant) -> Decision {
    let after = Duration::from_secs(settings.after_secs);
    let lost: Vec<String> = nodes.iter().filter(|n| !n.ready && n.down_for >= after).map(|n| n.name.clone()).collect();
    let mut d = Decision { lost: lost.clone(), ..Default::default() };
    if lost.is_empty() {
        return d;
    }
    fn on<'a>(cells: &'a [CellSeen], node: &'a str) -> impl Iterator<Item = &'a CellSeen> {
        cells.iter().filter(move |c| c.node.as_deref() == Some(node))
    }
    for node in &lost {
        let waiting = on(cells, node).filter(|c| !c.failing_over).count();
        d.problems.push(format!("node {node} is lost; {waiting} cells still on it"));
    }
    if !settings.automatic {
        d.problems.push("automatic failover is off: `fleetlayer-cells failover <cell>` moves each".into());
        return d;
    }
    if lost.len() > settings.max_lost_nodes {
        d.problems.push(format!(
            "{} nodes lost at once, more than failover.max_lost_nodes ({}): this may be a partition, so nothing is \
             failed over by itself",
            lost.len(),
            settings.max_lost_nodes
        ));
        return d;
    }
    while memory.made.front().is_some_and(|(t, _)| now.duration_since(*t) >= HOUR) {
        memory.made.pop_front();
    }
    let mut held = 0;
    for node in &lost {
        for cell in on(cells, node) {
            // Already on its way; or failed over by the watcher within the hour and still on the lost node (its
            // failover failed): a person looks, rather than a loop.
            if cell.failing_over || memory.made.iter().any(|(_, c)| c == &cell.name) {
                continue;
            }
            if memory.made.len() >= settings.max_cells_per_hour {
                held += 1;
                continue;
            }
            memory.made.push_back((now, cell.name.clone()));
            d.fail_over.push((cell.name.clone(), cell.failover + 1));
        }
    }
    if held > 0 {
        d.problems.push(format!(
            "{held} cells not failed over: failover.max_cells_per_hour ({}) reached",
            settings.max_cells_per_hour
        ));
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, down: u64) -> NodeSeen {
        NodeSeen { name: name.into(), ready: down == 0, down_for: Duration::from_secs(down) }
    }

    fn cell(name: &str, node: &str) -> CellSeen {
        CellSeen { name: name.into(), node: Some(node.into()), failing_over: false, failover: 2 }
    }

    #[test]
    fn a_node_down_past_the_wait_has_its_cells_failed_over_once() {
        let s = Failover::default();
        let mut m = Memory::default();
        let t = Instant::now();
        let cells = [cell("a", "n1"), cell("b", "n1"), cell("c", "n2")];
        let d = decide(&s, &[node("n1", 119), node("n2", 0)], &cells, &mut m, t);
        assert!(d.fail_over.is_empty() && d.lost.is_empty() && d.problems.is_empty(), "{d:?}");
        let d = decide(&s, &[node("n1", 120), node("n2", 0)], &cells, &mut m, t);
        assert_eq!(d.fail_over, [("a".to_string(), 3), ("b".to_string(), 3)]);
        assert_eq!(d.lost, ["n1"]);
        assert_eq!(d.problems, ["node n1 is lost; 2 cells still on it"]);
        // The next pass, before the cells' status shows the failover: not again.
        let d = decide(&s, &[node("n1", 150), node("n2", 0)], &cells, &mut m, t + Duration::from_secs(30));
        assert!(d.fail_over.is_empty(), "{d:?}");
        assert!(!d.problems.is_empty(), "still lost, still said");
    }

    #[test]
    fn cells_already_failing_over_are_left_alone() {
        let mut c = cell("a", "n1");
        c.failing_over = true;
        let d = decide(&Failover::default(), &[node("n1", 600)], &[c], &mut Memory::default(), Instant::now());
        assert!(d.fail_over.is_empty());
        assert_eq!(d.problems, ["node n1 is lost; 0 cells still on it"]);
    }

    #[test]
    fn more_lost_nodes_than_allowed_looks_like_a_partition_and_moves_nothing() {
        let cells = [cell("a", "n1"), cell("b", "n2")];
        let d = decide(&Failover::default(), &[node("n1", 600), node("n2", 600)], &cells, &mut Memory::default(), Instant::now());
        assert!(d.fail_over.is_empty());
        assert!(d.problems.last().unwrap().contains("may be a partition"), "{d:?}");
        let s = Failover { max_lost_nodes: 2, ..Default::default() };
        let d = decide(&s, &[node("n1", 600), node("n2", 600)], &cells, &mut Memory::default(), Instant::now());
        assert_eq!(d.fail_over.len(), 2);
    }

    #[test]
    fn no_more_than_the_hourly_cap_and_the_rest_are_said() {
        let s = Failover { max_cells_per_hour: 2, ..Default::default() };
        let mut m = Memory::default();
        let t = Instant::now();
        let cells = [cell("a", "n1"), cell("b", "n1"), cell("c", "n1")];
        let d = decide(&s, &[node("n1", 600)], &cells, &mut m, t);
        assert_eq!(d.fail_over.len(), 2);
        assert!(d.problems.last().unwrap().contains("1 cells not failed over"), "{d:?}");
        let d = decide(&s, &[node("n1", 600)], &cells, &mut m, t + Duration::from_secs(3599));
        assert!(d.fail_over.is_empty());
        let d = decide(&s, &[node("n1", 600)], &cells, &mut m, t + Duration::from_secs(3600));
        assert_eq!(d.fail_over.len(), 2, "an hour on: a and b again (still on the lost node), and c still held");
    }

    #[test]
    fn off_means_only_said() {
        let s = Failover { automatic: false, ..Default::default() };
        let d = decide(&s, &[node("n1", 600)], &[cell("a", "n1")], &mut Memory::default(), Instant::now());
        assert!(d.fail_over.is_empty());
        assert!(d.problems.last().unwrap().contains("automatic failover is off"));
    }

    #[test]
    fn a_node_gone_from_the_cluster_counts_as_down_from_when_it_was_first_missed() {
        let mut m = Memory::default();
        let t = Instant::now();
        let cells = [cell("a", "gone"), cell("b", "n2")];
        let listed = [node("n2", 0)];
        let missing = m.missing_nodes(&listed, &cells, t);
        assert_eq!(missing, [NodeSeen { name: "gone".into(), ready: false, down_for: Duration::ZERO }]);
        let missing = m.missing_nodes(&listed, &cells, t + Duration::from_secs(125));
        assert_eq!(missing[0].down_for, Duration::from_secs(125));
        // Back in the list: forgotten.
        assert!(m.missing_nodes(&[node("n2", 0), node("gone", 0)], &cells, t + Duration::from_secs(130)).is_empty());
        assert!(m.missing.is_empty());
    }
}
