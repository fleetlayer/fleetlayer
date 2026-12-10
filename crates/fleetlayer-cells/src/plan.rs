//! What a cell should do next, decided from its spec, its status and what the cluster shows, with no calls to the
//! cluster: the reconciler commits the status this returns (with the cell's resourceVersion, so two managers can't
//! both move one cell) before it applies anything, then applies the objects that status renders.
//!
//! **The writer lease is the generation.** Every start that changes a database's lineage raises it: an upgrade
//! (the volume's database, migrated by the new release), a move or a failover (restored on a new volume from the
//! newest healthy generation's replica), a rollback (restored from the generation before the upgrade). Each generation
//! streams to its own replica path, so an older pod that is somehow still running (a partitioned node after a
//! failover) writes only into a path nothing reads again. Pods carry their generation, and the restore step on the
//! volume refuses to start a generation it can't account for.

use std::time::Duration;

use jiff::Timestamp;

use crate::config::Config;
use crate::crd::{CellSpec, CellStatus, OldVolume, Op, OpKind, Phase, Point};

/// What the cluster shows about a cell's pods.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Observed {
    /// A pod of the current generation is Ready.
    pub ready: bool,
    /// The node that pod (or, failing that, any pod of the cell) runs on.
    pub node: Option<String>,
    /// `/healthz?strict` on the current generation's pod answered 200. None: not checked (no ready pod).
    pub strict_healthy: Option<bool>,
    /// Pods of older generations still exist.
    pub old_pods: bool,
    /// Why it isn't healthy, when the cluster says (a pod's waiting reason, the health check's answer).
    pub problem: Option<String>,
    /// The plane's state, from the health check's answer, when it gave one.
    pub plane: Option<PlaneSeen>,
}

/// What a cell's `/healthz` says of its plane.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaneSeen {
    pub id: Option<String>,
    pub waiting: bool,
    pub root: bool,
    pub policy: bool,
}

impl PlaneSeen {
    /// From the health check's JSON: an ID is kept only when it's shaped like one (the body is the cell's own text).
    pub fn from_health(v: &serde_json::Value) -> PlaneSeen {
        let id = v["plane"].as_str().filter(|p| fleetlayer_plane::is_plane_id(p));
        PlaneSeen {
            id: id.map(str::to_string),
            waiting: v["planeWaiting"].as_bool().unwrap_or(false),
            root: v["planeRoot"].as_bool().unwrap_or(false),
            policy: v["planePolicy"].as_bool().unwrap_or(false),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub status: CellStatus,
    /// The control Deployment's replicas: 0 or 1.
    pub replicas: i32,
    /// Delete pods of older generations at once, without waiting for them to stop (a failover from a lost node).
    pub force_delete_old_pods: bool,
    /// Volumes (`data-<n>`) to delete: earlier placements, once the cell is healthy on its new one.
    pub delete_volumes: Vec<u64>,
}

pub fn decide(spec: &CellSpec, current: &CellStatus, seen: &Observed, config: &Config, now: Timestamp) -> Decision {
    let mut s = current.clone();
    let mut force_delete_old_pods = false;
    let mut delete_volumes = Vec::new();
    s.node = seen.node.clone().or(s.node);
    s.last_check = Some(now.to_string());
    if let Some(p) = &seen.plane {
        // An ID, once seen, stays: a plane keeps its ID, and a check that answers none (a restart's first seconds)
        // mustn't blank it.
        s.plane_id = p.id.clone().or(s.plane_id.take());
        s.plane_waiting = p.waiting && s.plane_id.is_none();
        s.plane_root = p.root;
        s.plane_policy = p.policy;
    }

    // The health of the generation that's meant to run.
    let healthy = seen.ready && seen.strict_healthy == Some(true);
    if healthy {
        if !s.healthy || s.healthy_since.is_none() {
            s.healthy_since = Some(now.to_string());
        }
        s.message = None;
    } else {
        s.healthy_since = None;
        s.message = seen.problem.clone().or(s.message);
    }
    s.healthy = healthy;
    // A generation that has been healthy has replicated: it's the newest a move or failover can restore from, even
    // during an upgrade's soak.
    if healthy && s.generation > 0 && s.last_good < s.generation {
        s.last_good = s.generation;
    }

    // A new cell.
    if s.generation == 0 {
        if config.release(&spec.release).is_none() {
            s.phase = Phase::Pending;
            s.message = Some(not_approved(&spec.release));
            return Decision { status: s, replicas: 0, force_delete_old_pods, delete_volumes };
        }
        s.generation = 1;
        s.volume = 1;
        s.restore_from = None;
        s.release = spec.release.clone();
        s.pinned = spec.node.clone();
        s.failover_seen = spec.failover;
        s.rollback_seen = spec.rollback;
        s.healthy = false;
        s.healthy_since = None;
        begin(&mut s, OpKind::Start, now);
        return finish(s, spec, force_delete_old_pods, delete_volumes);
    }

    // A failover comes before anything else, even an operation in progress: the node is gone.
    if spec.failover > s.failover_seen {
        s.failover_seen = spec.failover;
        let from = restore_point(&s);
        new_volume(&mut s, from);
        s.pinned = spec.node.clone();
        force_delete_old_pods = true;
        // A stopped cell only moves: its new volume is restored from the replica when it's started again, and nothing
        // runs before then (an operation in progress would start a pod).
        if spec.stopped() {
            s.op = None;
            s.phase = Phase::Suspended;
            return Decision { status: s, replicas: 0, force_delete_old_pods, delete_volumes };
        }
        begin(&mut s, OpKind::Failover, now);
        return finish(s, spec, force_delete_old_pods, delete_volumes);
    }

    // An asked-for rollback, likewise.
    if spec.rollback > s.rollback_seen {
        s.rollback_seen = spec.rollback;
        match s.previous.take() {
            Some(prev) => {
                roll_back(&mut s, prev, now);
                return finish(s, spec, force_delete_old_pods, delete_volumes);
            }
            None => s.message = Some("nothing to roll back to: no upgrade since the cell started".into()),
        }
    }

    // An operation in progress finishes, fails or waits.
    if let Some(op) = s.op.clone() {
        let started: Timestamp = op.started.parse().unwrap_or(now);
        let elapsed = now.duration_since(started).unsigned_abs();
        let timeout = Duration::from_secs(config.health.timeout_secs);
        let soaked = s
            .healthy_since
            .as_deref()
            .and_then(|t| t.parse::<Timestamp>().ok())
            .is_some_and(|t| now.duration_since(t).unsigned_abs() >= Duration::from_secs(config.health.soak_secs));
        if op.kind == OpKind::Failover && seen.old_pods {
            force_delete_old_pods = true;
        }
        let done = match op.kind {
            OpKind::Upgrade => healthy && soaked,
            _ => healthy,
        };
        if done {
            s.op = None;
            s.last_good = s.generation;
            s.phase = Phase::Running;
            if op.kind == OpKind::Upgrade {
                s.failed_release = None;
            }
        } else if elapsed >= timeout {
            match op.kind {
                OpKind::Upgrade => {
                    let target = s.release.clone();
                    if let Some(prev) = s.previous.take() {
                        roll_back(&mut s, prev, now);
                        s.message = Some(format!(
                            "{target} wasn't healthy for {}s within {}s of starting, so the cell went back to {}",
                            config.health.soak_secs, config.health.timeout_secs, s.release
                        ));
                        return finish(s, spec, force_delete_old_pods, delete_volumes);
                    }
                    s.op = None;
                    s.phase = Phase::Failed;
                }
                _ => {
                    s.op = None;
                    s.phase = Phase::Failed;
                    s.message = Some(format!(
                        "not healthy within {}s{}",
                        config.health.timeout_secs,
                        seen.problem.as_deref().map(|p| format!(": {p}")).unwrap_or_default()
                    ));
                }
            }
        } else {
            return finish(s, spec, force_delete_old_pods, delete_volumes);
        }
    }

    // Steady: a failed cell that's healthy again is running; earlier volumes go once it's healthy.
    if healthy {
        if s.phase == Phase::Failed {
            s.phase = Phase::Running;
        }
        let keep = Duration::from_secs(config.storage.keep_old_volumes_hours * 3600);
        let mut kept = Vec::new();
        for mut v in std::mem::take(&mut s.old_volumes) {
            let retired = v.retired.get_or_insert_with(|| now.to_string()).parse::<Timestamp>().unwrap_or(now);
            if !seen.old_pods && now.duration_since(retired).unsigned_abs() >= keep {
                delete_volumes.push(v.volume);
            } else {
                kept.push(v);
            }
        }
        s.old_volumes = kept;
    }

    if spec.stopped() {
        s.phase = Phase::Suspended;
        return Decision { status: s, replicas: 0, force_delete_old_pods, delete_volumes };
    }
    if s.phase == Phase::Suspended || s.phase == Phase::Pending {
        s.phase = Phase::Starting;
        begin(&mut s, OpKind::Start, now);
        return finish(s, spec, force_delete_old_pods, delete_volumes);
    }

    // A move: to the node asked for, unless the volume is already there.
    if spec.node != s.pinned {
        match &spec.node {
            Some(node) if s.node.as_deref() != Some(node.as_str()) => {
                let from = restore_point(&s);
                new_volume(&mut s, from);
                s.pinned = Some(node.clone());
                begin(&mut s, OpKind::Move, now);
                return finish(s, spec, force_delete_old_pods, delete_volumes);
            }
            _ => s.pinned = spec.node.clone(),
        }
    }

    // An upgrade (or a change to any approved release): the same volume, a new generation.
    if spec.release != s.release && s.failed_release.as_deref() != Some(spec.release.as_str()) {
        if config.release(&spec.release).is_none() {
            s.message = Some(not_approved(&spec.release));
        } else {
            s.previous =
                Some(Point { release: s.release.clone(), generation: s.last_good.max(1), at: now.to_string() });
            s.generation += 1;
            s.restore_from = None;
            s.release = spec.release.clone();
            s.healthy = false;
            s.healthy_since = None;
            begin(&mut s, OpKind::Upgrade, now);
            return finish(s, spec, force_delete_old_pods, delete_volumes);
        }
    }

    finish(s, spec, force_delete_old_pods, delete_volumes)
}

fn not_approved(release: &str) -> String {
    format!("release {release} isn't one of the manager's approved releases")
}

/// What a new volume restores from: the newest generation that was ever healthy (so its replica holds the
/// database), or nothing for a cell that never was.
fn restore_point(s: &CellStatus) -> Option<u64> {
    (s.last_good > 0).then_some(s.last_good)
}

fn new_volume(s: &mut CellStatus, from: Option<u64>) {
    s.old_volumes.push(OldVolume { volume: s.volume, retired: None });
    s.volume += 1;
    s.generation += 1;
    s.restore_from = from;
    s.healthy = false;
    s.healthy_since = None;
}

fn roll_back(s: &mut CellStatus, prev: Point, now: Timestamp) {
    s.failed_release = Some(s.release.clone());
    s.generation += 1;
    s.restore_from = Some(prev.generation);
    s.release = prev.release;
    s.healthy = false;
    s.healthy_since = None;
    begin(s, OpKind::Rollback, now);
}

fn begin(s: &mut CellStatus, kind: OpKind, now: Timestamp) {
    s.op = Some(Op { kind, started: now.to_string() });
    s.phase = match kind {
        OpKind::Start => Phase::Starting,
        OpKind::Upgrade => Phase::Upgrading,
        OpKind::Rollback => Phase::RollingBack,
        OpKind::Move | OpKind::Failover => Phase::Moving,
    };
}

fn finish(s: CellStatus, spec: &CellSpec, force_delete_old_pods: bool, delete_volumes: Vec<u64>) -> Decision {
    let replicas = if spec.stopped() && s.op.is_none() { 0 } else { 1 };
    let mut s = s;
    if s.op.is_none() && s.phase != Phase::Failed && s.phase != Phase::Suspended {
        s.phase = Phase::Running;
    }
    Decision { status: s, replicas, force_delete_old_pods, delete_volumes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::sample;

    fn spec(release: &str) -> CellSpec {
        CellSpec { release: release.into(), ..Default::default() }
    }

    fn t(secs: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + secs).unwrap()
    }

    fn up(node: &str) -> Observed {
        Observed { ready: true, node: Some(node.into()), strict_healthy: Some(true), ..Default::default() }
    }

    fn down() -> Observed {
        Observed { problem: Some("CrashLoopBackOff".into()), ..Default::default() }
    }

    /// Run decisions until the status stops changing (with the clock still), as the reconciler would.
    fn step(spec: &CellSpec, s: &CellStatus, seen: &Observed, at: i64) -> Decision {
        decide(spec, s, seen, &sample(), t(at))
    }

    fn started(release: &str) -> CellStatus {
        let sp = spec(release);
        let d = step(&sp, &CellStatus::default(), &Observed::default(), 0);
        let d = step(&sp, &d.status, &up("n1"), 10);
        assert_eq!(d.status.phase, Phase::Running);
        d.status
    }

    #[test]
    fn the_plane_its_health_check_reports_is_kept_in_the_status() {
        let sp = spec("0.5.0");
        let health = |root: bool, policy: bool| {
            let v = serde_json::json!({"plane": "fp_abcdefghijklmnopqrstuvwxyz", "planeWaiting": false,
                "planeRoot": root, "planePolicy": policy});
            Observed { plane: Some(PlaneSeen::from_health(&v)), ..up("n1") }
        };
        let d = step(&sp, &started("0.5.0"), &health(true, false), 20);
        assert!(d.status.plane_root && !d.status.plane_policy, "made its fleet key, still on the built-in rules");
        let d = step(&sp, &d.status, &health(true, true), 30);
        assert!(d.status.plane_policy, "its owner signed a policy");
        // A plane from before the field says nothing: no rules of its own as far as the status knows.
        let old = Observed { plane: Some(PlaneSeen::from_health(&serde_json::json!({"planeRoot": true}))), ..up("n1") };
        assert!(!step(&sp, &d.status, &old, 40).status.plane_policy);
    }

    #[test]
    fn a_new_cell_starts_at_generation_one_and_runs_once_healthy() {
        let sp = spec("0.5.0");
        let d = step(&sp, &CellStatus::default(), &Observed::default(), 0);
        assert_eq!(d.replicas, 1);
        assert_eq!((d.status.generation, d.status.volume, d.status.restore_from), (1, 1, None));
        assert_eq!(d.status.phase, Phase::Starting);
        let d = step(&sp, &d.status, &up("n1"), 10);
        assert_eq!(d.status.phase, Phase::Running);
        assert_eq!(d.status.last_good, 1);
        assert_eq!(d.status.node.as_deref(), Some("n1"));
        assert!(d.status.op.is_none());
    }

    #[test]
    fn an_unapproved_release_never_starts() {
        let d = step(&spec("9.9.9"), &CellStatus::default(), &Observed::default(), 0);
        assert_eq!(d.replicas, 0);
        assert_eq!(d.status.generation, 0);
        assert!(d.status.message.unwrap().contains("isn't one of the manager's approved releases"));
    }

    #[test]
    fn a_start_that_never_gets_healthy_fails_and_recovers_later() {
        let sp = spec("0.5.0");
        let d = step(&sp, &CellStatus::default(), &Observed::default(), 0);
        let d = step(&sp, &d.status, &down(), 301);
        assert_eq!(d.status.phase, Phase::Failed);
        assert!(d.status.message.as_deref().unwrap().contains("CrashLoopBackOff"));
        assert_eq!(d.replicas, 1, "it keeps trying");
        let d = step(&sp, &d.status, &up("n1"), 400);
        assert_eq!(d.status.phase, Phase::Running);
        assert_eq!(d.status.last_good, 1);
    }

    #[test]
    fn an_upgrade_keeps_the_volume_and_counts_only_after_the_soak() {
        let s = started("0.5.0");
        let sp = spec("0.5.1");
        let d = step(&sp, &s, &up("n1"), 100);
        assert_eq!(d.status.phase, Phase::Upgrading);
        assert_eq!((d.status.generation, d.status.volume, d.status.restore_from), (2, 1, None));
        assert_eq!(d.status.previous, Some(Point { release: "0.5.0".into(), generation: 1, at: t(100).to_string() }));
        // The new pod is healthy, but not yet for the soak.
        let d = step(&sp, &d.status, &up("n1"), 130);
        assert_eq!(d.status.phase, Phase::Upgrading);
        let d = step(&sp, &d.status, &up("n1"), 251);
        assert_eq!(d.status.phase, Phase::Running);
        assert_eq!(d.status.release, "0.5.1");
        assert_eq!(d.status.last_good, 2);
        assert!(d.status.previous.is_some(), "kept for a later rollback");
    }

    #[test]
    fn a_failed_upgrade_rolls_back_from_the_replica_before_it_and_isnt_retried() {
        let s = started("0.5.0");
        let sp = spec("0.5.1");
        let d = step(&sp, &s, &up("n1"), 100);
        let d = step(&sp, &d.status, &down(), 200);
        assert_eq!(d.status.phase, Phase::Upgrading);
        let d = step(&sp, &d.status, &down(), 401);
        assert_eq!(d.status.phase, Phase::RollingBack);
        assert_eq!(d.status.release, "0.5.0");
        assert_eq!(d.status.generation, 3);
        assert_eq!(d.status.restore_from, Some(1));
        assert_eq!(d.status.failed_release.as_deref(), Some("0.5.1"));
        assert!(d.status.message.as_deref().unwrap().contains("went back to 0.5.0"));
        let d = step(&sp, &d.status, &up("n1"), 420);
        assert_eq!(d.status.phase, Phase::Running);
        // The spec still says 0.5.1, but it isn't tried again.
        let d = step(&sp, &d.status, &up("n1"), 500);
        assert_eq!(d.status.phase, Phase::Running);
        assert_eq!(d.status.release, "0.5.0");
        assert_eq!(d.status.generation, 3);
    }

    #[test]
    fn an_upgrade_that_breaks_during_the_soak_rolls_back() {
        let s = started("0.5.0");
        let sp = spec("0.5.1");
        let d = step(&sp, &s, &up("n1"), 100);
        let d = step(&sp, &d.status, &up("n1"), 110);
        let d = step(&sp, &d.status, &down(), 200);
        let d = step(&sp, &d.status, &up("n1"), 300);
        // Healthy again since 300, but the soak needs 120 s and the limit is at 400.
        let d = step(&sp, &d.status, &up("n1"), 401);
        assert_eq!(d.status.phase, Phase::RollingBack);
    }

    #[test]
    fn a_move_restores_on_a_new_volume_and_deletes_the_old_one_once_healthy() {
        let s = started("0.5.0");
        let sp = CellSpec { node: Some("n2".into()), ..spec("0.5.0") };
        let d = step(&sp, &s, &up("n1"), 100);
        assert_eq!(d.status.phase, Phase::Moving);
        assert_eq!((d.status.generation, d.status.volume), (2, 2));
        assert_eq!(d.status.restore_from, Some(1));
        assert_eq!(d.status.pinned.as_deref(), Some("n2"));
        assert!(!d.force_delete_old_pods, "a planned move lets the old pod stop and flush");
        assert!(d.delete_volumes.is_empty());
        let d = step(&sp, &d.status, &up("n2"), 150);
        assert_eq!(d.status.phase, Phase::Running);
        // The old volume is kept for a day after the cell is healthy without it.
        assert!(d.delete_volumes.is_empty());
        assert_eq!(d.status.old_volumes[0].retired.as_deref(), Some(t(150).to_string().as_str()));
        let d = step(&sp, &d.status, &up("n2"), 150 + 23 * 3600);
        assert!(d.delete_volumes.is_empty());
        let d = step(&sp, &d.status, &up("n2"), 150 + 24 * 3600);
        assert_eq!(d.delete_volumes, vec![1]);
        assert!(d.status.old_volumes.is_empty());
    }

    #[test]
    fn pinning_to_the_node_its_volume_is_on_moves_nothing() {
        let s = started("0.5.0");
        let sp = CellSpec { node: Some("n1".into()), ..spec("0.5.0") };
        let d = step(&sp, &s, &up("n1"), 100);
        assert_eq!(d.status.generation, 1);
        assert_eq!(d.status.pinned.as_deref(), Some("n1"));
        assert_eq!(d.status.phase, Phase::Running);
    }

    #[test]
    fn a_stopped_cell_failed_over_only_moves_and_starts_from_its_replica_when_resumed() {
        let c = sample();
        let mut sp = spec("0.5.0");
        let d = decide(&sp, &CellStatus::default(), &Observed::default(), &c, t(0));
        let mut st = d.status;
        st.healthy = true;
        st.last_good = st.generation;
        st.op = None;
        st.phase = Phase::Running;
        st.node = Some("n1".into());
        sp.suspensions.insert("unpaid".into(), "2026-12-08T09:00:00Z".into());
        let d = decide(&sp, &st, &Observed::default(), &c, t(10));
        assert_eq!((d.status.phase.clone(), d.replicas), (Phase::Suspended, 0));
        sp.failover = 1;
        let d = decide(&sp, &d.status, &Observed::default(), &c, t(20));
        assert_eq!((d.status.phase.clone(), d.replicas), (Phase::Suspended, 0), "nothing runs while it moves");
        assert!(d.status.op.is_none());
        assert_eq!(d.status.restore_from, Some(st.generation), "its new volume comes from the replica");
        let generation = d.status.generation;
        sp.suspensions.clear();
        let d = decide(&sp, &d.status, &Observed::default(), &c, t(30));
        assert_eq!((d.status.phase.clone(), d.replicas), (Phase::Starting, 1));
        assert_eq!(d.status.generation, generation);
        assert_eq!(d.status.restore_from, Some(st.generation));
    }

    #[test]
    fn a_failover_preempts_an_upgrade_and_restores_the_newest_healthy_generation() {
        let s = started("0.5.0");
        let sp = spec("0.5.1");
        let d = step(&sp, &s, &up("n1"), 100);
        assert_eq!(d.status.generation, 2);
        let sp = CellSpec { failover: 1, ..sp };
        let d = step(&sp, &d.status, &down(), 150);
        assert_eq!(d.status.phase, Phase::Moving);
        assert!(d.force_delete_old_pods);
        // Generation 2 never got healthy, so 1 holds the database.
        assert_eq!(d.status.restore_from, Some(1));
        assert_eq!((d.status.generation, d.status.volume), (3, 2));
        // Old pods still listed: keep deleting them.
        let seen = Observed { old_pods: true, ..down() };
        let d = step(&sp, &d.status, &seen, 160);
        assert!(d.force_delete_old_pods);
        let d = step(&sp, &d.status, &up("n3"), 200);
        assert_eq!(d.status.phase, Phase::Running);
        assert_eq!(d.status.failover_seen, 1);
        let d = step(&sp, &d.status, &up("n3"), 200 + 24 * 3600);
        assert_eq!(d.delete_volumes, vec![1]);
    }

    #[test]
    fn a_failover_during_the_soak_restores_the_new_generation_it_was_writing() {
        let s = started("0.5.0");
        let sp = spec("0.5.1");
        let d = step(&sp, &s, &up("n1"), 100);
        // Generation 2 is healthy and taking writes, not yet soaked.
        let d = step(&sp, &d.status, &up("n1"), 110);
        assert_eq!(d.status.phase, Phase::Upgrading);
        assert_eq!(d.status.last_good, 2);
        let sp = CellSpec { failover: 1, ..sp };
        let d = step(&sp, &d.status, &down(), 150);
        assert_eq!(d.status.restore_from, Some(2));
        assert_eq!(d.status.release, "0.5.1");
    }

    #[test]
    fn a_rollback_on_request_restores_from_before_the_upgrade() {
        let s = started("0.5.0");
        let sp = spec("0.5.1");
        let d = step(&sp, &s, &up("n1"), 100);
        let d = step(&sp, &d.status, &up("n1"), 110);
        let d = step(&sp, &d.status, &up("n1"), 300);
        assert_eq!(d.status.phase, Phase::Running);
        let sp = CellSpec { rollback: 1, release: "0.5.0".into(), ..sp };
        let d = step(&sp, &d.status, &up("n1"), 1000);
        assert_eq!(d.status.phase, Phase::RollingBack);
        assert_eq!(d.status.release, "0.5.0");
        assert_eq!(d.status.restore_from, Some(1));
        assert!(d.status.previous.is_none());
        // A second request has nothing to go back to.
        let d = step(&sp, &d.status, &up("n1"), 1010);
        let sp = CellSpec { rollback: 2, ..sp };
        let d = step(&sp, &d.status, &up("n1"), 1020);
        assert!(d.status.message.as_deref().unwrap().contains("nothing to roll back to"));
        assert_eq!(d.status.release, "0.5.0");
    }

    #[test]
    fn any_reason_stops_the_cell() {
        let mut sp = spec("0.5.0");
        assert!(!sp.stopped());
        sp.suspensions.insert("unpaid".into(), "2026-12-07T10:00:00Z".into());
        assert!(sp.stopped());
        sp.suspensions.clear();
        sp.suspended = true;
        assert!(sp.stopped());
    }

    #[test]
    fn suspending_stops_the_pod_and_resuming_starts_it_on_the_same_generation() {
        let s = started("0.5.0");
        let sp = CellSpec { suspended: true, ..spec("0.5.0") };
        let d = step(&sp, &s, &Observed::default(), 100);
        assert_eq!(d.replicas, 0);
        assert_eq!(d.status.phase, Phase::Suspended);
        let sp = spec("0.5.0");
        let d = step(&sp, &d.status, &Observed::default(), 200);
        assert_eq!(d.replicas, 1);
        assert_eq!(d.status.phase, Phase::Starting);
        assert_eq!(d.status.generation, 1);
        let d = step(&sp, &d.status, &up("n1"), 210);
        assert_eq!(d.status.phase, Phase::Running);
    }

    #[test]
    fn a_move_of_a_cell_that_never_was_healthy_starts_empty() {
        let sp = spec("0.5.0");
        let d = step(&sp, &CellStatus::default(), &Observed::default(), 0);
        let sp = CellSpec { node: Some("n2".into()), ..sp };
        // The start times out, and the move goes ahead at once.
        let d = step(&sp, &d.status, &down(), 301);
        assert_eq!(d.status.phase, Phase::Moving);
        assert_eq!(d.status.restore_from, None);
    }
}
