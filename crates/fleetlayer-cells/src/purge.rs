//! The purger (sc-10772): deletes what's left of a deleted cell once its time has come.
//!
//! The provisioner marks a Cell deleted (`spec.deletion`, `purge_at`) and can't delete anything itself. The purger runs
//! apart from it, under its own ServiceAccount, with no Service, and its admission policy lets it delete only a Cell
//! marked deleted and a namespace the manager has labelled for that deletion. Each pass, for each deleted Cell:
//!
//! 1. The first time it sees the deletion it tells `notify_url` and records when (`fleetlayer.dev/purge-seen-at`), and
//!    waits at least a day from then whatever `purge_at` says, so even a provisioner gone wrong can't wipe a cell
//!    unseen.
//! 2. Past `max_per_day` deletions seen in a day it holds every one of them (`fleetlayer.dev/purge-held`, kept until an
//!    undelete), fails its heartbeat and waits for a person to mark each cell `fleetlayer.dev/purge-confirmed`: a
//!    billing bug or a stolen key can mark many cells at once. The hold is written when the burst is seen, a day
//!    before any of it is due, so it still holds once the burst has left the day.
//! 3. When due, it marks the Cell (`fleetlayer.dev/purging`, its finalizer), only if it's still the version it read, and
//!    deletes it: from then on it can't be undeleted, and the manager leaves it alone.
//! 4. It deletes the cell's namespace (its volumes, Secrets and pods) and waits until it's gone and no
//!    PersistentVolume of it is left (a storage class that retains volumes needs a person).
//! 5. At `replica_at` it deletes every object under the cell's replica prefix, and lists again to be sure.
//! 6. It removes its finalizer, and the Cell is gone.
//!
//! Everything it decides is in the Cell's own annotations, so a restart picks up where it was.

use std::time::Duration;

use anyhow::{Context, ensure};
use jiff::{SignedDuration, Timestamp};
use k8s_openapi::api::core::v1::{Namespace, PersistentVolume};
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams};
use kube::{Client, ResourceExt};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::{Config, namespace};
use crate::crd::{
    Cell, DELETING_LABEL, PURGE_CONFIRMED, PURGE_FINALIZER, PURGE_HELD, PURGE_SEEN_AT, PURGING, SUSPENDED_SINCE,
};

/// How much earlier than its deletion's `requestedAt` a seen mark may be, for clocks that differ.
const SEEN_SKEW_MINS: i64 = 5;
/// The purger waits at least this long after it first sees a deletion.
pub const OBSERVE_HOURS: i64 = 24;
/// A replica's objects go at most this long after the earliest suspension the purge counted from.
pub const REPLICA_LIMIT_DAYS: i64 = 30;
/// A delete confirmed on the owner's device (sc-9493) purges after 14 days: its replica, kept `keep_replica_days`
/// after that, must still go within 30.
const DEVICE_PURGE_DAYS: u32 = 14;

/// The settings' `purger:` section: present, the purger is installed.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// How long a cell's replica stays after its purge begins, to undo a wrongful purge from it. Never past 30 days
    /// after the earliest suspension the purge counted from: a delete with the account service's key purges at that
    /// point already, so its replica goes at once.
    #[serde(default = "default_keep")]
    pub keep_replica_days: u32,
    /// More deletions than this seen in 24 hours stop the purger until a person confirms each cell.
    #[serde(default = "default_max_per_day")]
    pub max_per_day: usize,
    #[serde(default = "default_interval")]
    pub interval_secs: u64,
    /// Told of every deletion it sees, purge it begins and purge it finishes (POST, JSON): somewhere a person who can
    /// undelete reads it. A deletion isn't recorded as seen, so its day of grace doesn't start, until this answered.
    #[serde(default)]
    pub notify_url: Option<String>,
    /// The bucket's key, as the provisioner has it (`access-key-id`, `secret-access-key`).
    #[serde(default = "default_key_dir")]
    pub key_dir: String,
}

fn default_keep() -> u32 {
    7
}
fn default_max_per_day() -> usize {
    3
}
fn default_interval() -> u64 {
    300
}
fn default_key_dir() -> String {
    "/secrets/provisioner".into()
}

impl Settings {
    pub fn check(&self) -> anyhow::Result<()> {
        ensure!(
            self.keep_replica_days + DEVICE_PURGE_DAYS <= REPLICA_LIMIT_DAYS as u32,
            "purger.keep_replica_days {} is too long: a delete confirmed on the owner's device purges after \
             {DEVICE_PURGE_DAYS} days, and its replica must be gone within {REPLICA_LIMIT_DAYS}",
            self.keep_replica_days
        );
        ensure!(self.max_per_day >= 1, "purger.max_per_day must be at least 1");
        ensure!(self.interval_secs >= 1, "purger.interval_secs must be at least 1");
        if let Some(u) = &self.notify_url {
            ensure!(u.starts_with("https://") || u.starts_with("http://"), "purger.notify_url isn't an http(s) URL");
        }
        Ok(())
    }
}

fn annotation(cell: &Cell, key: &str) -> Option<Timestamp> {
    cell.annotations().get(key).and_then(|t| t.parse().ok())
}

fn requested_at(cell: &Cell) -> Option<Timestamp> {
    cell.spec.deletion.as_ref()?.requested_at.parse().ok()
}

/// When the purger first saw this deletion, if it has. A mark it can't read, or one older than the deletion (left by
/// an earlier one: an undelete takes it off), is an error, never a reason to purge sooner.
pub fn seen(cell: &Cell) -> anyhow::Result<Option<Timestamp>> {
    let Some(text) = cell.annotations().get(PURGE_SEEN_AT) else { return Ok(None) };
    let at: Timestamp = text.parse().with_context(|| format!("its {PURGE_SEEN_AT} isn't a time"))?;
    let requested = requested_at(cell).context("its deletion's requestedAt isn't a time")?;
    // A few minutes' grace for clocks that differ: an undelete takes a stale mark off, so one can't be this close.
    ensure!(
        at >= requested - SignedDuration::from_mins(SEEN_SKEW_MINS),
        "its {PURGE_SEEN_AT} is older than its deletion: left from an earlier one"
    );
    Ok(Some(at))
}

/// When the purge may begin, on the purger's own clocks: 30 days after it first saw the cell suspended (the account
/// service's delete erases a cell that has been suspended that long), and at least a day after it first saw the
/// deletion. The provisioner's `purge_at` only ever makes it later: no time the provisioner writes brings a purge
/// sooner. (A delete confirmed on the owner's device, sc-9493, will have its own clock, from its signature.)
pub fn due(cell: &Cell) -> Option<Timestamp> {
    let purge_at: Timestamp = cell.spec.deletion.as_ref()?.purge_at.parse().ok()?;
    let seen = seen(cell).ok()??;
    let since = annotation(cell, SUSPENDED_SINCE)?;
    Some(
        purge_at
            .max(seen + SignedDuration::from_hours(OBSERVE_HOURS))
            .max(since + SignedDuration::from_hours(24 * REPLICA_LIMIT_DAYS)),
    )
}

/// When the replica's objects go, for a purge that began at `began`: `keep` days later, but no later than 30 days
/// after the purger first saw the cell suspended (its own clock, never a time the provisioner wrote), and never before
/// the purge began. An account-service delete purges at that point already, so its replica goes at once.
pub fn replica_at(cell: &Cell, began: Timestamp, keep_days: u32) -> Timestamp {
    let earliest = annotation(cell, SUSPENDED_SINCE).unwrap_or(began).min(began);
    let limit = earliest + SignedDuration::from_hours(24 * REPLICA_LIMIT_DAYS);
    (began + SignedDuration::from_hours(24 * i64::from(keep_days))).min(limit).max(began)
}

fn purging(cell: &Cell) -> bool {
    cell.metadata.deletion_timestamp.is_some() || cell.annotations().contains_key(PURGING)
}

/// The deleted Cells, not yet purging, that the purger first saw in the 24 hours before `now`.
fn seen_in_a_day(cells: &[Cell], now: Timestamp) -> Vec<&Cell> {
    let day_ago = now - SignedDuration::from_hours(24);
    cells
        .iter()
        .filter(|c| c.spec.deletion.is_some() && !purging(c))
        .filter(|c| annotation(c, PURGE_SEEN_AT).is_some_and(|t| t > day_ago && t <= now))
        .collect()
}

/// The Cells to hold now: every deletion seen in the last day not held yet, when there are more than `max` of them. A
/// cell is due a day after it was seen at the soonest, so the whole burst is still here when its last is seen.
pub fn to_hold(cells: &[Cell], now: Timestamp, max: usize) -> Vec<&Cell> {
    let burst = seen_in_a_day(cells, now);
    if burst.len() <= max {
        return Vec::new();
    }
    burst.into_iter().filter(|c| !c.annotations().contains_key(PURGE_HELD)).collect()
}

/// The namespace label the manager mirrors a deletion with: its request's time in Unix seconds (a label value can't
/// hold an RFC 3339 time).
pub fn deleting_label(cell: &Cell) -> Option<String> {
    let at: Timestamp = cell.spec.deletion.as_ref()?.requested_at.parse().ok()?;
    Some(at.as_second().to_string())
}

fn has_finalizer(cell: &Cell) -> bool {
    cell.finalizers().iter().any(|f| f == PURGE_FINALIZER)
}

pub struct Purger {
    pub client: Client,
    pub config: Config,
    pub settings: Settings,
    pub key: crate::creds::Key,
    pub http: reqwest::Client,
    pub s3: reqwest::Client,
}

impl Purger {
    async fn notify(&self, event: &str, cell: &Cell, extra: serde_json::Value) -> anyhow::Result<()> {
        let d = cell.spec.deletion.as_ref();
        let mut body = json!({
            "event": event, "cell": cell.name_any(), "reason": d.map(|d| &d.reason),
            "requested_at": d.map(|d| &d.requested_at), "purge_at": d.map(|d| &d.purge_at)
        });
        if let (Some(b), Some(e)) = (body.as_object_mut(), extra.as_object()) {
            b.extend(e.clone());
        }
        tracing::warn!(target: "purge", "{body}");
        if let Some(url) = &self.settings.notify_url {
            let answer = self
                .http
                .post(url)
                .header("content-type", "application/json")
                .body(body.to_string())
                .send()
                .await
                .context("telling notify_url")?;
            ensure!(answer.status().is_success(), "notify_url answered {}", answer.status());
        }
        Ok(())
    }

    /// Patches a Cell's metadata only if it's still the version read: false when it changed (look again next pass).
    async fn mark(&self, cell: &Cell, metadata: serde_json::Value) -> anyhow::Result<bool> {
        let mut patch = json!({ "metadata": metadata });
        patch["metadata"]["resourceVersion"] = json!(cell.resource_version());
        let cells: Api<Cell> = Api::all(self.client.clone());
        match cells.patch(&cell.name_any(), &PatchParams::default(), &Patch::Merge(&patch)).await {
            Ok(_) => Ok(true),
            Err(kube::Error::Api(e)) if e.code == 409 => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// One pass over every Cell. Answers what's wrong, for the heartbeat; an empty list is a healthy pass.
    async fn list(&self) -> anyhow::Result<Vec<Cell>> {
        let cells: Api<Cell> = Api::all(self.client.clone());
        Ok(cells.list(&ListParams::default()).await.context("listing cells")?.items)
    }

    pub async fn pass(&self, now: Timestamp) -> Vec<String> {
        let mut problems = Vec::new();
        let mut all = match self.list().await {
            Ok(l) => l,
            Err(e) => return vec![format!("{e:#}")],
        };
        // First the purger's own clock on every Cell: when it first saw it suspended, taken off once nothing is.
        let mut marked = false;
        for cell in &all {
            let suspended = !cell.spec.suspensions.is_empty();
            let has = cell.annotations().contains_key(SUSPENDED_SINCE);
            let change = match (suspended, has) {
                (true, false) => Some(json!(now.to_string())),
                (false, true) => Some(serde_json::Value::Null),
                _ => None,
            };
            if let Some(value) = change {
                match self.mark(cell, json!({ "annotations": { SUSPENDED_SINCE: value } })).await {
                    Ok(m) => marked |= m,
                    Err(e) => problems.push(format!("{}: its suspended-since: {e:#}", cell.name_any())),
                }
            }
        }
        if marked {
            all = match self.list().await {
                Ok(l) => l,
                Err(e) => return vec![format!("{e:#}")],
            };
            marked = false;
        }
        // Then every new deletion is seen, then a burst of them is held, before anything is purged: so a burst's
        // hold is written in the same pass as its last deletion is seen.
        for cell in all.iter().filter(|c| c.spec.deletion.is_some() && !purging(c)) {
            match self.see(cell, now).await {
                Ok(m) => marked |= m,
                Err(e) => problems.push(format!("{}: {e:#}", cell.name_any())),
            }
        }
        if marked {
            all = match self.list().await {
                Ok(l) => l,
                Err(e) => return vec![format!("{e:#}")],
            };
        }
        let hold = to_hold(&all, now, self.settings.max_per_day);
        if !hold.is_empty() {
            for cell in &hold {
                self.notify("deletion-held", cell, json!({ "max_per_day": self.settings.max_per_day })).await.ok();
                if let Err(e) = self.mark(cell, json!({ "annotations": { PURGE_HELD: now.to_string() } })).await {
                    problems.push(format!("{}: holding it: {e:#}", cell.name_any()));
                }
            }
            all = match self.list().await {
                Ok(l) => l,
                Err(e) => return vec![format!("{e:#}")],
            };
        }
        for cell in all.iter().filter(|c| c.spec.deletion.is_some() || has_finalizer(c)) {
            if let Err(e) = self.one(cell, now).await {
                problems.push(format!("{}: {e:#}", cell.name_any()));
            }
        }
        problems
    }

    /// Notes a deletion the first time it's seen (telling `notify_url` first): true when it marked one.
    async fn see(&self, cell: &Cell, now: Timestamp) -> anyhow::Result<bool> {
        crate::config::check_cell_name(&cell.name_any())?;
        if seen(cell)?.is_some() {
            return Ok(false);
        }
        self.notify(
            "deletion-seen",
            cell,
            json!({ "purge_not_before": (now + SignedDuration::from_hours(OBSERVE_HOURS)).to_string() }),
        )
        .await?;
        self.mark(cell, json!({ "annotations": { PURGE_SEEN_AT: now.to_string() } })).await
    }

    async fn one(&self, cell: &Cell, now: Timestamp) -> anyhow::Result<()> {
        let name = cell.name_any();
        crate::config::check_cell_name(&name)?;
        let purging = annotation(cell, PURGING);
        let Some(began) = purging else {
            if cell.metadata.deletion_timestamp.is_some() {
                // Deleted by someone else (an operator) with our finalizer on it: nothing of ours to finish.
                return Ok(());
            }
            if seen(cell)?.is_none() || !cell.annotations().contains_key(SUSPENDED_SINCE) {
                return Ok(());
            }
            let Some(due) = due(cell) else {
                anyhow::bail!("its deletion's purge_at or its suspended-since isn't a time")
            };
            if now < due {
                return Ok(());
            }
            ensure!(
                !cell.annotations().contains_key(PURGE_HELD) || cell.annotations().contains_key(PURGE_CONFIRMED),
                "held with more than purger.max_per_day ({}) deletions seen in a day: not purged until a person \
                 confirms it (kubectl annotate cell {name} {PURGE_CONFIRMED}=<your name>)",
                self.settings.max_per_day
            );
            let want = deleting_label(cell).context("its deletion's requestedAt isn't a time")?;
            let namespaces: Api<Namespace> = Api::all(self.client.clone());
            if let Some(ns) = namespaces.get_opt(&namespace(&name)).await? {
                ensure!(
                    ns.labels().get(DELETING_LABEL) == Some(&want),
                    "the manager hasn't labelled its namespace for this deletion yet"
                );
            }
            let mut finalizers: Vec<String> = cell.finalizers().to_vec();
            finalizers.push(PURGE_FINALIZER.into());
            let marked = json!({ "annotations": { PURGING: now.to_string() }, "finalizers": finalizers });
            if !self.mark(cell, marked).await? {
                return Ok(());
            }
            self.notify(
                "purge-begun",
                cell,
                json!({ "replica_at": replica_at(cell, now, self.settings.keep_replica_days).to_string() }),
            )
            .await
            .ok();
            let cells: Api<Cell> = Api::all(self.client.clone());
            cells.delete(&name, &DeleteParams::default()).await?;
            return Ok(());
        };
        if cell.metadata.deletion_timestamp.is_none() {
            let cells: Api<Cell> = Api::all(self.client.clone());
            cells.delete(&name, &DeleteParams::default()).await?;
        }
        let ns = namespace(&name);
        let namespaces: Api<Namespace> = Api::all(self.client.clone());
        if let Some(n) = namespaces.get_opt(&ns).await? {
            if n.metadata.deletion_timestamp.is_none() {
                namespaces.delete(&ns, &DeleteParams::default()).await?;
            }
            // Gone next pass, once Kubernetes has deleted what's in it.
            return Ok(());
        }
        let volumes: Api<PersistentVolume> = Api::all(self.client.clone());
        let left: Vec<String> = volumes
            .list(&ListParams::default())
            .await?
            .items
            .into_iter()
            .filter(|v| {
                v.spec.as_ref().and_then(|s| s.claim_ref.as_ref()).and_then(|r| r.namespace.as_deref()) == Some(&ns)
            })
            .map(|v| v.name_any())
            .collect();
        ensure!(
            left.is_empty(),
            "its namespace is gone but its volumes {} are left (their storage class retains them): delete them by hand",
            left.join(", ")
        );
        if now < replica_at(cell, began, self.settings.keep_replica_days) {
            return Ok(());
        }
        self.delete_replica(&name, now).await?;
        let finalizers: Vec<&String> = cell.finalizers().iter().filter(|f| *f != PURGE_FINALIZER).collect();
        self.mark(cell, json!({ "finalizers": finalizers })).await?;
        self.notify("purged", cell, json!({})).await.ok();
        Ok(())
    }

    /// Deletes every object under the cell's replica prefix, then lists again: done only when nothing is left.
    async fn delete_replica(&self, cell: &str, now: Timestamp) -> anyhow::Result<()> {
        let r = &self.config.replica;
        let (bucket, prefix) = (self.config.bucket(cell), self.config.prefix(cell));
        let host = crate::creds::endpoint_host(&r.endpoint)?;
        let creds = crate::creds::mint(&r.credentials, &self.key, host, &bucket, &prefix, now)?;
        let s3 = crate::s3::Bucket::new(self.s3.clone(), &r.endpoint, &r.region, &bucket, &creds)?;
        let keys = s3.list(&prefix).await?;
        // The bucket answers for its own listing, but a key outside the prefix, or with a `.` or `..` segment (which a
        // URL would resolve to another key), is never deleted: a person looks.
        if let Some(odd) = keys.iter().find(|k| !k.starts_with(&prefix) || k.split('/').any(|s| s == "." || s == ".."))
        {
            anyhow::bail!("the listing of {prefix} has {odd:?}, which it won't delete: delete it by hand");
        }
        for key in keys {
            s3.delete(&key).await?;
        }
        let left = s3.list(&prefix).await?;
        ensure!(left.is_empty(), "{} objects are still under {prefix} after deleting them", left.len());
        Ok(())
    }
}

/// `fleetlayer-cells purge`: a pass every `interval_secs`, pushing `heartbeat.purger_url` after each.
pub async fn run(config: Config, once: bool) -> anyhow::Result<()> {
    let settings = config.purger.clone().context("the settings have no purger: section")?;
    let dir = std::path::PathBuf::from(&settings.key_dir);
    let key = crate::creds::Key::read(&dir.join("access-key-id"), &dir.join("secret-access-key"))?;
    let token = match config.heartbeat.as_ref().and_then(|h| h.token_file.as_ref()) {
        Some(f) => Some(std::fs::read_to_string(f).with_context(|| format!("reading {f}"))?.trim().to_string()),
        None => None,
    };
    let heartbeat = config.heartbeat.as_ref().and_then(|h| h.purger_url.clone());
    let s3 = reqwest::Client::builder()
        .danger_accept_invalid_certs(config.replica.skip_verify)
        .timeout(Duration::from_secs(60))
        .build()?;
    let purger = Purger {
        client: Client::try_default().await?,
        http: reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?,
        s3,
        key,
        settings,
        config,
    };
    loop {
        let problems = purger.pass(Timestamp::now()).await;
        for p in &problems {
            tracing::error!(target: "purge", "{p}");
        }
        if let Some(url) = &heartbeat {
            crate::reconcile::push_with(&purger.http, token.as_deref(), url, problems.is_empty(), &problems.join("; "))
                .await;
        }
        if once {
            anyhow::ensure!(problems.is_empty(), "{}", problems.join("; "));
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(purger.settings.interval_secs)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crd::{CellSpec, Deletion};

    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn deleted(purge_at: &str, seen: Option<&str>) -> Cell {
        let mut cell = deleted_since(purge_at, seen);
        // Seen suspended when the deletion was asked for, as for a cell with no earlier suspension.
        cell.annotations_mut().insert(SUSPENDED_SINCE.into(), "2026-12-08T09:00:00Z".into());
        cell
    }

    fn deleted_since(purge_at: &str, seen: Option<&str>) -> Cell {
        let mut cell = Cell::new("acme", CellSpec { release: "1".into(), ..Default::default() });
        cell.spec.suspensions.insert("deleted".into(), "2026-12-08T09:00:00Z".into());
        cell.spec.deletion = Some(Deletion {
            reason: "owner".into(),
            requested_at: "2026-12-08T09:00:00Z".into(),
            purge_at: purge_at.into(),
        });
        if let Some(s) = seen {
            cell.annotations_mut().insert(PURGE_SEEN_AT.into(), s.into());
        }
        cell
    }

    #[test]
    fn nothing_is_due_before_the_purger_has_seen_it_and_a_day_has_passed() {
        assert_eq!(due(&deleted("2027-01-07T09:00:00Z", None)), None);
        assert_eq!(
            due(&deleted("2027-01-07T09:00:00Z", Some("2026-12-08T09:05:00Z"))),
            Some(at("2027-01-07T09:00:00Z"))
        );
        // A purge_at that's too soon (a provisioner gone wrong) still waits a day from when the purger saw it, even
        // for a cell the purger has seen suspended for long enough.
        let mut soon = deleted_since("2026-12-08T09:00:00Z", Some("2026-12-08T10:00:00Z"));
        soon.annotations_mut().insert(SUSPENDED_SINCE.into(), "2026-10-01T00:00:00Z".into());
        assert_eq!(due(&soon), Some(at("2026-12-09T10:00:00Z")));
    }

    #[test]
    fn a_purge_from_the_account_services_key_takes_the_replica_at_once() {
        // Deleted with no earlier suspension: purged 30 days later, which is the replica's limit too.
        let cell = deleted("2027-01-07T09:00:00Z", Some("2026-12-08T09:05:00Z"));
        let began = at("2027-01-07T09:05:00Z");
        assert_eq!(replica_at(&cell, began, 7), began);
    }

    #[test]
    fn a_replica_is_kept_after_an_early_purge_but_never_past_thirty_days() {
        // A delete confirmed on the owner's device, purged after 14 days: the replica stays 7 more.
        let cell = deleted("2026-12-22T09:00:00Z", Some("2026-12-08T09:05:00Z"));
        assert_eq!(replica_at(&cell, at("2026-12-22T09:00:00Z"), 7), at("2026-12-29T09:00:00Z"));
        // Kept 16 days from day 20 would reach day 36: capped at day 30.
        assert_eq!(replica_at(&cell, at("2026-12-28T09:00:00Z"), 16), at("2027-01-07T09:00:00Z"));
    }

    #[test]
    fn the_settings_keep_every_replica_within_thirty_days() {
        let s = |keep| Settings {
            keep_replica_days: keep,
            max_per_day: 3,
            interval_secs: 300,
            notify_url: None,
            key_dir: "/k".into(),
        };
        assert!(s(7).check().is_ok());
        assert!(s(16).check().is_ok());
        assert!(s(17).check().is_err());
    }

    #[test]
    fn a_burst_past_the_daily_limit_is_held_whole_when_seen() {
        let now = at("2026-12-09T09:00:00Z");
        let cells = [
            deleted("x", Some("2026-12-09T08:00:00Z")),
            deleted("x", Some("2026-12-08T10:00:00Z")),
            deleted("x", Some("2026-12-08T08:00:00Z")),
            deleted("x", None),
        ];
        assert!(to_hold(&cells, now, 2).is_empty(), "two seen in the last day: within the limit");
        assert_eq!(to_hold(&cells, now, 1).len(), 2);
        // Four seen in the same pass, with a limit of three: all four are held, and stay held a day later, when
        // they're due and the burst has left the day.
        let mut burst: Vec<Cell> =
            (0..4).map(|_| deleted("2026-12-09T09:00:00Z", Some("2026-12-08T09:30:00Z"))).collect();
        assert_eq!(to_hold(&burst, at("2026-12-08T09:30:00Z"), 3).len(), 4);
        for c in &mut burst {
            c.annotations_mut().insert(PURGE_HELD.into(), "2026-12-08T09:30:00Z".into());
        }
        assert!(to_hold(&burst, at("2026-12-08T09:30:00Z"), 3).is_empty(), "held already");
        assert!(burst.iter().all(|c| c.annotations().contains_key(PURGE_HELD)));
    }

    #[test]
    fn a_seen_mark_older_than_its_deletion_is_never_believed() {
        let stale = deleted("2026-12-08T09:00:00Z", Some("2026-12-01T09:00:00Z"));
        assert!(seen(&stale).is_err());
        let skewed = deleted("2026-12-08T09:00:00Z", Some("2026-12-08T08:58:30Z"));
        assert_eq!(seen(&skewed).unwrap(), Some(at("2026-12-08T08:58:30Z")), "a clock a little behind");
        assert_eq!(due(&stale), None);
        let mut bad = deleted("2026-12-08T09:00:00Z", Some("soon"));
        assert!(seen(&bad).is_err());
        bad.annotations_mut().remove(PURGE_SEEN_AT);
        assert_eq!(seen(&bad).unwrap(), None);
    }

    #[test]
    fn only_the_purgers_own_clocks_count_never_the_provisioners_times() {
        // A provisioner gone wrong: every time it writes is long past (a suspension, the deletion, its purge_at).
        let mut cell = deleted_since("1970-01-31T00:00:00Z", Some("2026-12-08T09:05:00Z"));
        cell.spec.suspensions.insert("unpaid".into(), "1970-01-01T00:00:00Z".into());
        cell.spec.deletion.as_mut().unwrap().requested_at = "1970-01-01T00:00:00Z".into();
        assert_eq!(due(&cell), None, "not due before the purger has seen it suspended");
        cell.annotations_mut().insert(SUSPENDED_SINCE.into(), "2026-12-08T09:05:00Z".into());
        // 30 days from when the purger saw it suspended, not from 1970.
        assert_eq!(due(&cell), Some(at("2027-01-07T09:05:00Z")));
        assert_eq!(replica_at(&cell, at("2026-12-20T09:00:00Z"), 7), at("2026-12-27T09:00:00Z"));
        // The unpaid lapse: seen suspended on day 0, deleted on day 37, purged a day later with its replica at once.
        let mut lapsed = deleted_since("2027-01-15T09:00:00Z", Some("2027-01-14T09:05:00Z"));
        lapsed.spec.deletion.as_mut().unwrap().requested_at = "2027-01-14T09:00:00Z".into();
        lapsed.annotations_mut().insert(SUSPENDED_SINCE.into(), "2026-12-08T09:05:00Z".into());
        assert_eq!(due(&lapsed), Some(at("2027-01-15T09:05:00Z")));
        assert_eq!(replica_at(&lapsed, at("2027-01-15T09:05:00Z"), 7), at("2027-01-15T09:05:00Z"));
    }

    #[test]
    fn the_namespace_label_is_the_requests_time_in_seconds() {
        let mut cell = deleted("x", None);
        assert_eq!(deleting_label(&cell).as_deref(), Some(at("2026-12-08T09:00:00Z").as_second().to_string().as_str()));
        cell.spec.deletion.as_mut().unwrap().requested_at = "yesterday".into();
        assert_eq!(deleting_label(&cell), None);
    }
}
