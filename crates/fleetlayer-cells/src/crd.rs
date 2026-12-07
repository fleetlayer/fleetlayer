//! The `Cell` resource (`cells.fleetlayer.dev`, cluster-scoped): one control plane. Its spec is what it should run
//! and where; its status is what the manager has done, and its `generation` is the cell's writer lease (see
//! `plan.rs`).

use kube::CustomResource;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(CustomResource, Deserialize, Serialize, Clone, Debug, Default, PartialEq, JsonSchema)]
#[kube(
    group = "fleetlayer.dev",
    version = "v1alpha1",
    kind = "Cell",
    plural = "cells",
    shortname = "cell",
    status = "CellStatus",
    printcolumn = r#"{"name":"Release","type":"string","jsonPath":".status.release"}"#,
    printcolumn = r#"{"name":"Phase","type":"string","jsonPath":".status.phase"}"#,
    printcolumn = r#"{"name":"Healthy","type":"boolean","jsonPath":".status.healthy"}"#,
    printcolumn = r#"{"name":"Node","type":"string","jsonPath":".status.node"}"#,
    printcolumn = r#"{"name":"Generation","type":"integer","jsonPath":".status.generation"}"#
)]
#[serde(rename_all = "camelCase")]
pub struct CellSpec {
    /// The release it should run: a name from the manager's `releases`.
    pub release: String,
    /// The node its database volume should be on. Changing it moves the cell: it stops, and starts on that node
    /// from its replica.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// The volume's size, when not the manager's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<String>,
    /// Stopped by the cluster's operator: no pod runs, the volume and replica stay.
    #[serde(default)]
    pub suspended: bool,
    /// Stopped by the account service, for each reason it gave (`unpaid`, `owner`, `support`), with when (RFC 3339).
    /// The cell runs only when none is left and `suspended` is off. The provisioner writes these and nothing else of a
    /// made Cell.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspensions: BTreeMap<String, String>,
    /// Raised by one to restore the cell from its replica on a new volume without waiting for the old pod to stop
    /// (its node is lost). The old pod, if it still runs somewhere, can no longer write anything that's read.
    #[serde(default)]
    pub failover: u64,
    /// Raised by one to go back to the release before the last upgrade, restoring the database as it was just
    /// before that upgrade (writes since are lost).
    #[serde(default)]
    pub rollback: u64,
}

/// The reasons the account service may suspend a cell for: unpaid, its owner asked, support (abuse, an incident), and
/// deleted (waiting for its purge).
pub const SUSPEND_REASONS: [&str; 4] = ["unpaid", "owner", "support", "deleted"];

impl CellSpec {
    /// Whether the cell should be stopped: by its operator or for any of the account service's reasons.
    pub fn stopped(&self) -> bool {
        self.suspended || !self.suspensions.is_empty()
    }
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CellStatus {
    #[serde(default)]
    pub phase: Phase,
    /// The writer lease: raised before every start that changes the database's lineage (an upgrade, a move, a
    /// failover, a rollback). Each generation streams to its own replica path, `g<generation>/`, so a pod of an
    /// older generation still running on a lost node can't write into what the current one restores from or writes.
    #[serde(default)]
    pub generation: u64,
    /// Where this generation's database comes from: the replica of this earlier generation, replacing whatever the
    /// volume holds; or, when unset, the database already on the volume (an upgrade), or a new empty one for the first
    /// generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_from: Option<u64>,
    /// The volume this generation uses: the PersistentVolumeClaim `data-<volume>`.
    #[serde(default)]
    pub volume: u64,
    /// Volumes of earlier placements, kept for the manager's `storage.keep_old_volumes_hours` after the cell is healthy
    /// on its new one, then deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub old_volumes: Vec<OldVolume>,
    /// The node the volume is pinned to by `spec.node`, as rendered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<String>,
    /// The release this generation runs.
    #[serde(default)]
    pub release: String,
    /// The release and generation before the last upgrade, to roll back to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Point>,
    /// A release an upgrade to failed and was rolled back from: not tried again until `spec.release` changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_release: Option<String>,
    /// The newest generation that was ever healthy (an upgrade still in its soak included), so its replica holds the
    /// newest database: what a move or a failover restores from.
    #[serde(default)]
    pub last_good: u64,
    #[serde(default)]
    pub failover_seen: u64,
    #[serde(default)]
    pub rollback_seen: u64,
    /// What's in progress, if anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<Op>,
    /// The node its pod runs on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// The last health check passed (`/healthz?strict`).
    #[serde(default)]
    pub healthy: bool,
    /// RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healthy_since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The plane's ID, once its owner's app set it up (from the cell's `/healthz`; only a well-formed `fp_` ID is
    /// kept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane_id: Option<String>,
    /// The plane's signer waits for its owner's app (no keys yet).
    #[serde(default)]
    pub plane_waiting: bool,
    /// Its owner's app made the plane's root.
    #[serde(default)]
    pub plane_root: bool,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq, JsonSchema)]
pub enum Phase {
    #[default]
    Pending,
    Starting,
    Running,
    Upgrading,
    RollingBack,
    Moving,
    Suspended,
    Failed,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    pub release: String,
    pub generation: u64,
    /// RFC 3339: when the upgrade from it started, so a rollback can say how much it gives up.
    #[serde(default)]
    pub at: String,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OldVolume {
    pub volume: u64,
    /// RFC 3339: when the cell was first healthy without it. Unset until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Op {
    pub kind: OpKind,
    /// RFC 3339: when it started, for its time limit.
    pub started: String,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, JsonSchema)]
pub enum OpKind {
    Start,
    Upgrade,
    Rollback,
    Move,
    Failover,
}
