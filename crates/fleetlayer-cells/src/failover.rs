//! Failing cells over from a lost node by themselves. A node that has been NotReady (or gone from the cluster) for
//! `failover.after_secs` is lost: every cell whose pod ran there is failed over, as `fleetlayer-cells failover` does
//! (restored from its replica on a new volume elsewhere; the old pod, if its node comes back, writes only into a
//! generation nothing reads). Two guards keep a network partition from moving everything at once: when more than
//! `failover.max_lost_nodes` nodes are lost together, nothing is failed over (the manager can't tell a partition from
//! an outage), and no more than `failover.max_cells_per_hour` cells are failed over by the watcher in any hour. Either
//! guard, and every lost node, fails the watcher's heartbeat (`heartbeat.nodes_url`) so a person looks.
//!
//! Stopped cells (suspended, for any reason) aren't the watcher's: they run nowhere, and failing one over would start it
//! (`plan::decide` moves a stopped cell's volume without starting it, should anyone ask). Each failover the watcher
//! makes is written on the Cell in the same patch (`fleetlayer.dev/auto-failover-at`), so the hourly cap and the
//! once-an-hour rule count only patches that happened, and survive the manager restarting.
//!
//! [`decide`] is the whole decision, without the cluster, so it's tested here; `reconcile::watch_nodes` feeds it.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use jiff::Timestamp;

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

/// The annotation on a Cell saying when the watcher last failed it over (RFC 3339).
pub const AUTO_FAILOVER_AT: &str = "fleetlayer.dev/auto-failover-at";
/// The annotation on a Cell naming the node the watcher last failed it over from.
pub const AUTO_FAILOVER_FROM: &str = "fleetlayer.dev/auto-failover-from";
/// The annotation on a Cell listing every failover the watcher made of it in the last hour (RFC 3339 times, space
/// separated): the hourly cap counts moves, so a cell moved twice counts twice.
pub const AUTO_FAILOVERS: &str = "fleetlayer.dev/auto-failovers";

/// A cell as the watcher sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct CellSeen {
    pub name: String,
    /// The node its pod last ran on.
    pub node: Option<String>,
    /// Suspended, for any reason: it runs nowhere, so it isn't failed over.
    pub stopped: bool,
    /// A failover is asked for and not yet started, or in progress.
    pub failing_over: bool,
    /// Its spec.failover now, to raise by one.
    pub failover: u64,
    /// When the watcher last failed it over (its `AUTO_FAILOVER_AT`).
    pub auto_failover_at: Option<Timestamp>,
    /// The node it was failed over from then (its `AUTO_FAILOVER_FROM`).
    pub auto_failover_from: Option<String>,
    /// Every failover the watcher made of it lately (its `AUTO_FAILOVERS`).
    pub auto_failovers: Vec<Timestamp>,
}

impl CellSeen {
    /// The watcher's failovers of this cell in the hour before `wall`: its list, and its latest (which a Cell written
    /// before the list was kept has alone).
    pub fn moves_within_hour(&self, wall: Timestamp) -> Vec<Timestamp> {
        let mut moves: Vec<Timestamp> = self
            .auto_failovers
            .iter()
            .copied()
            .chain(self.auto_failover_at)
            .filter(|t| within_hour(*t, wall))
            .collect();
        moves.sort();
        moves.dedup();
        moves
    }

    /// The `AUTO_FAILOVERS` to write with a failover at `wall`.
    pub fn failovers_with(&self, wall: Timestamp) -> String {
        let mut moves = self.moves_within_hour(wall);
        moves.push(wall);
        moves.dedup();
        moves.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(" ")
    }
}

/// Reads an `AUTO_FAILOVERS` value; a time it can't read is left out.
pub fn parse_failovers(text: &str) -> Vec<Timestamp> {
    text.split_whitespace().filter_map(|t| t.parse().ok()).collect()
}

/// Whether `t` is within the hour before `wall`. A time after `wall` (written by a manager whose clock ran ahead of this
/// one's) counts as recent, so the cap never finds room by a clock going back.
fn within_hour(t: Timestamp, wall: Timestamp) -> bool {
    t > wall || wall.duration_since(t).unsigned_abs() < HOUR
}

impl CellSeen {
    /// On a node in a way that matters: running there, not already leaving.
    fn waits_on(&self, node: &str) -> bool {
        !self.stopped && !self.failing_over && self.node.as_deref() == Some(node)
    }
}

/// What the watcher remembers between passes: when it first missed each node that's gone from the cluster. Lost on a
/// restart, which only delays a failover from a deleted node by `after_secs`.
#[derive(Debug, Default)]
pub struct Memory {
    missing: BTreeMap<String, Instant>,
}

const HOUR: Duration = Duration::from_secs(3600);

impl Memory {
    /// Nodes running cells that the cluster no longer lists count as down since the watcher first missed them.
    pub fn missing_nodes(&mut self, listed: &[NodeSeen], cells: &[CellSeen], now: Instant) -> Vec<NodeSeen> {
        let named: std::collections::BTreeSet<&str> =
            cells.iter().filter(|c| !c.stopped).filter_map(|c| c.node.as_deref()).collect();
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

/// What to do now. `wall` is the time for the cells' `auto_failover_at`. The caller patches each cell in `fail_over`
/// (with `AUTO_FAILOVER_AT` set to `wall` in the same patch) and goes on past one that fails.
pub fn decide(settings: &Failover, nodes: &[NodeSeen], cells: &[CellSeen], wall: Timestamp) -> Decision {
    let after = Duration::from_secs(settings.after_secs);
    // Only nodes with running cells on them: an empty node that's been down for weeks is the operator's to remove, and
    // mustn't count towards the partition guard (or fail the heartbeat for ever).
    let lost: Vec<String> = nodes
        .iter()
        .filter(|n| !n.ready && n.down_for >= after && cells.iter().any(|c| c.waits_on(&n.name)))
        .map(|n| n.name.clone())
        .collect();
    let mut d = Decision { lost: lost.clone(), ..Default::default() };
    if lost.is_empty() {
        return d;
    }
    for node in &lost {
        let waiting = cells.iter().filter(|c| c.waits_on(node)).count();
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
    let latest_within_hour = |t: &Option<Timestamp>| t.is_some_and(|t| within_hour(t, wall));
    // Moves, not cells: a cell failed over twice in the hour counts twice.
    let mut made: usize = cells.iter().map(|c| c.moves_within_hour(wall).len()).sum();
    let mut held = 0;
    let mut again = 0;
    for node in &lost {
        for cell in cells.iter().filter(|c| c.waits_on(node)) {
            // Failed over by the watcher within the hour and still on the node it left (its failover failed): a
            // person looks, rather than a loop. One that reached another node, now lost too, moves again (under the
            // hourly cap). An annotation from before the node was written counts as the same node.
            let left_this = cell.auto_failover_from.as_deref().is_none_or(|from| from == node);
            if latest_within_hour(&cell.auto_failover_at) && left_this {
                again += 1;
                continue;
            }
            if made >= settings.max_cells_per_hour {
                held += 1;
                continue;
            }
            made += 1;
            d.fail_over.push((cell.name.clone(), cell.failover + 1));
        }
    }
    if held > 0 {
        d.problems.push(format!(
            "{held} cells not failed over: failover.max_cells_per_hour ({}) reached",
            settings.max_cells_per_hour
        ));
    }
    if again > 0 {
        d.problems.push(format!("{again} cells failed over within the hour are still on a lost node"));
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
        CellSeen {
            name: name.into(),
            node: Some(node.into()),
            stopped: false,
            failing_over: false,
            failover: 2,
            auto_failover_at: None,
            auto_failover_from: None,
            auto_failovers: vec![],
        }
    }

    fn t(secs: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + secs).unwrap()
    }

    #[test]
    fn a_node_down_past_the_wait_has_its_running_cells_failed_over() {
        let s = Failover::default();
        let cells = [cell("a", "n1"), cell("b", "n1"), cell("c", "n2")];
        let d = decide(&s, &[node("n1", 119), node("n2", 0)], &cells, t(0));
        assert!(d.fail_over.is_empty() && d.lost.is_empty() && d.problems.is_empty(), "{d:?}");
        let d = decide(&s, &[node("n1", 120), node("n2", 0)], &cells, t(0));
        assert_eq!(d.fail_over, [("a".to_string(), 3), ("b".to_string(), 3)]);
        assert_eq!(d.lost, ["n1"]);
        assert_eq!(d.problems, ["node n1 is lost; 2 cells still on it"]);
    }

    #[test]
    fn a_cell_the_watcher_failed_over_within_the_hour_is_left_for_a_person() {
        let s = Failover::default();
        let mut a = cell("a", "n1");
        a.auto_failover_at = Some(t(0));
        let d = decide(&s, &[node("n1", 600)], std::slice::from_ref(&a), t(3599));
        assert!(d.fail_over.is_empty());
        assert!(d.problems.last().unwrap().contains("still on a lost node"), "{d:?}");
        let d = decide(&s, &[node("n1", 600)], &[a], t(3600));
        assert_eq!(d.fail_over.len(), 1, "an hour on");
    }

    #[test]
    fn a_cell_failed_over_onto_a_node_that_is_lost_too_moves_again() {
        let s = Failover::default();
        let mut moved = cell("a", "n2");
        moved.auto_failover_at = Some(t(0));
        moved.auto_failover_from = Some("n1".into());
        let d = decide(&s, &[node("n1", 900), node("n2", 600)], std::slice::from_ref(&moved), t(600));
        assert_eq!(d.lost, ["n2"], "n1 is empty now: it doesn't count");
        assert_eq!(d.fail_over, [("a".to_string(), 3)]);
        // Still on the node it left: its failover failed, a person looks.
        moved.node = Some("n1".into());
        let d = decide(&s, &[node("n1", 900)], &[moved], t(600));
        assert!(d.fail_over.is_empty());
        assert!(d.problems.last().unwrap().contains("still on a lost node"), "{d:?}");
    }

    #[test]
    fn stopped_cells_and_cells_already_failing_over_are_left_alone() {
        let mut stopped = cell("a", "n1");
        stopped.stopped = true;
        let mut leaving = cell("b", "n1");
        leaving.failing_over = true;
        let d = decide(&Failover::default(), &[node("n1", 600)], &[stopped, leaving], t(0));
        assert!(d.fail_over.is_empty());
        assert!(d.lost.is_empty() && d.problems.is_empty(), "nothing runs on n1: not lost in a way that matters");
    }

    #[test]
    fn more_lost_nodes_than_allowed_looks_like_a_partition_and_moves_nothing() {
        let cells = [cell("a", "n1"), cell("b", "n2")];
        let d = decide(&Failover::default(), &[node("n1", 600), node("n2", 600)], &cells, t(0));
        assert!(d.fail_over.is_empty());
        assert!(d.problems.last().unwrap().contains("may be a partition"), "{d:?}");
        let s = Failover { max_lost_nodes: 2, ..Default::default() };
        let d = decide(&s, &[node("n1", 600), node("n2", 600)], &cells, t(0));
        assert_eq!(d.fail_over.len(), 2);
    }

    #[test]
    fn an_empty_node_down_for_weeks_doesnt_count_towards_the_partition_guard() {
        let cells = [cell("a", "n1")];
        let d = decide(&Failover::default(), &[node("n1", 600), node("old", 3_000_000)], &cells, t(0));
        assert_eq!(d.fail_over.len(), 1);
        assert_eq!(d.lost, ["n1"]);
    }

    #[test]
    fn no_more_than_the_hourly_cap_counting_the_cells_annotations() {
        let s = Failover { max_cells_per_hour: 2, ..Default::default() };
        let mut earlier = cell("x", "n9");
        earlier.auto_failover_at = Some(t(-1800));
        let cells = [earlier, cell("a", "n1"), cell("b", "n1")];
        let d = decide(&s, &[node("n1", 600), node("n9", 0)], &cells, t(0));
        assert_eq!(d.fail_over, [("a".to_string(), 3)], "x's failover half an hour ago counts");
        assert!(d.problems.last().unwrap().contains("1 cells not failed over"), "{d:?}");
        let d = decide(&s, &[node("n1", 600), node("n9", 0)], &cells, t(1800));
        assert_eq!(d.fail_over.len(), 2, "an hour after x's");
    }

    #[test]
    fn the_hourly_cap_counts_moves_so_a_cell_moved_twice_counts_twice() {
        let s = Failover { max_cells_per_hour: 3, ..Default::default() };
        // y was failed over twice in the hour (n9, then n8), its latest from n8: two of the three moves are gone.
        let mut y = cell("y", "n2");
        y.auto_failovers = vec![t(-1800), t(-600)];
        y.auto_failover_at = Some(t(-600));
        y.auto_failover_from = Some("n8".into());
        let cells = [y.clone(), cell("a", "n1"), cell("b", "n1")];
        let d = decide(&s, &[node("n1", 600), node("n2", 0)], &cells, t(0));
        assert_eq!(d.fail_over, [("a".to_string(), 3)]);
        assert!(d.problems.last().unwrap().contains("1 cells not failed over"), "{d:?}");
        // Its list for a third move keeps the two within the hour and adds this one; older ones drop off.
        y.auto_failovers.insert(0, t(-7200));
        assert_eq!(y.failovers_with(t(0)), [t(-1800), t(-600), t(0)].map(|t| t.to_string()).join(" "));
        assert_eq!(parse_failovers(&y.failovers_with(t(0))), [t(-1800), t(-600), t(0)]);
        // A Cell written before the list was kept counts its latest failover.
        let mut old = cell("z", "n3");
        old.auto_failover_at = Some(t(-60));
        assert_eq!(old.moves_within_hour(t(0)), [t(-60)]);
        // A move written by a clock ahead of this one still counts.
        old.auto_failover_at = Some(t(120));
        assert_eq!(old.moves_within_hour(t(0)), [t(120)]);
    }

    #[test]
    fn off_means_only_said() {
        let s = Failover { automatic: false, ..Default::default() };
        let d = decide(&s, &[node("n1", 600)], &[cell("a", "n1")], t(0));
        assert!(d.fail_over.is_empty());
        assert!(d.problems.last().unwrap().contains("automatic failover is off"));
    }

    #[test]
    fn a_node_gone_from_the_cluster_counts_as_down_from_when_it_was_first_missed() {
        let mut m = Memory::default();
        let now = Instant::now();
        let mut stopped = cell("s", "elsewhere");
        stopped.stopped = true;
        let cells = [cell("a", "gone"), cell("b", "n2"), stopped];
        let listed = [node("n2", 0)];
        let missing = m.missing_nodes(&listed, &cells, now);
        assert_eq!(
            missing,
            [NodeSeen { name: "gone".into(), ready: false, down_for: Duration::ZERO }],
            "not elsewhere"
        );
        let missing = m.missing_nodes(&listed, &cells, now + Duration::from_secs(125));
        assert_eq!(missing[0].down_for, Duration::from_secs(125));
        assert!(m.missing_nodes(&[node("n2", 0), node("gone", 0)], &cells, now + Duration::from_secs(130)).is_empty());
        assert!(m.missing.is_empty());
    }
}
