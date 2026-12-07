//! The manager's loop for each cell: read it fresh, look at its pods, check its health, decide (`plan::decide`),
//! commit the status (the cell's resourceVersion makes it the writer lease: a second manager's commit fails), then
//! apply what that status renders, delete pods and volumes the decision retired, and push the cell's heartbeat.
//!
//! The manager has no rights outside a cell's namespace, and no rights there until `fleetlayer-cells create` has made
//! its RoleBinding: a Cell made some other way waits, saying so in its status. It never deletes a namespace either:
//! `fleetlayer-cells delete` does that with the administrator's credentials, so deleting a Cell resource alone leaves
//! the cell's volume and secrets where they are.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use jiff::Timestamp;
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{ConfigMap, Namespace, PersistentVolumeClaim, Pod, Service, ServiceAccount};
use k8s_openapi::api::networking::v1::NetworkPolicy;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};
use kube::runtime::controller::{Action, Controller};
use kube::runtime::watcher;
use kube::{Client, Resource, ResourceExt};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::config::{Config, namespace};
use crate::crd::{Cell, CellStatus};
use crate::plan::{self, Observed};
use crate::render::{self, CELL_LABEL, FIELD_MANAGER, GENERATION_LABEL, TEMPLATE_LABEL};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Kube(#[from] kube::Error),
    #[error("{0}")]
    Other(String),
}

impl From<anyhow::Error> for Error {
    fn from(e: anyhow::Error) -> Self {
        Error::Other(format!("{e:#}"))
    }
}

pub struct Ctx {
    pub client: Client,
    pub config: Config,
    pub http: reqwest::Client,
    pub heartbeat_token: Option<String>,
    /// When each cell was last reconciled to the end, for the manager's own health.
    pub checked: Mutex<BTreeMap<String, Instant>>,
}

/// Every cell, on a change to its Cell and then on a timer (every few seconds during an operation, every health
/// interval otherwise). Pods aren't watched: the manager can't list pods across the cluster, only in each cell's
/// namespace.
pub async fn run(ctx: Arc<Ctx>) -> anyhow::Result<()> {
    let cells: Api<Cell> = Api::all(ctx.client.clone());
    Controller::new(cells, watcher::Config::default())
        .shutdown_on_signal()
        .run(reconcile, error_policy, ctx)
        .for_each(|res| async move {
            match res {
                Ok((cell, _)) => tracing::debug!(cell = %cell.name, "reconciled"),
                Err(e) => tracing::warn!("reconcile failed: {e}"),
            }
        })
        .await;
    Ok(())
}

fn error_policy(cell: Arc<Cell>, e: &Error, _ctx: Arc<Ctx>) -> Action {
    tracing::warn!(cell = %cell.name_any(), "{e}");
    Action::requeue(Duration::from_secs(15))
}

async fn reconcile(cell: Arc<Cell>, ctx: Arc<Ctx>) -> Result<Action, Error> {
    if cell.meta().deletion_timestamp.is_some() {
        ctx.checked.lock().expect("checked lock").remove(&cell.name_any());
        return Ok(Action::await_change());
    }
    let name = cell.name_any();
    crate::config::check_cell_name(&name)?;
    let api: Api<Cell> = Api::all(ctx.client.clone());
    // The watch cache can be behind; decide on the cell as it is now.
    let Some(cell) = api.get_opt(&name).await? else { return Ok(Action::await_change()) };
    apply(&cell, &api, &ctx).await
}

async fn apply(cell: &Cell, api: &Api<Cell>, ctx: &Ctx) -> Result<Action, Error> {
    let name = cell.name_any();
    let ns = namespace(&name);
    let config = &ctx.config;
    let current = cell.status.clone().unwrap_or_default();
    label_namespace(&ctx.client, &ns, cell).await?;

    let seen = match observe(&ctx.client, &ctx.http, &ns, current.generation).await {
        Ok(seen) => seen,
        Err(Error::Kube(kube::Error::Api(e))) if e.code == 403 || e.code == 404 => {
            return not_reachable(cell, api, &current, ctx).await;
        }
        Err(e) => return Err(e),
    };
    let decision = plan::decide(&cell.spec, &current, &seen, config, Timestamp::now());

    // Commit the status first: it's the lease. A conflict means someone else changed the cell; look again.
    if differs(&current, &decision.status) {
        let mut next = cell.clone();
        next.status = Some(decision.status.clone());
        match api.replace_status(&name, &PostParams::default(), &next).await {
            Ok(_) => {}
            Err(kube::Error::Api(e)) if e.code == 409 => return Ok(Action::requeue(Duration::from_secs(1))),
            Err(e) => return Err(e.into()),
        }
    }
    let status = &decision.status;

    if status.generation > 0 {
        let rendered = render::render(&name, status, cell.spec.storage.as_deref(), decision.replicas, config)?;
        let owner = owner_label(cell);
        apply_in::<ServiceAccount>(&ctx.client, &ns, &rendered.service_account, &owner).await?;
        for np in &rendered.network_policies {
            apply_in::<NetworkPolicy>(&ctx.client, &ns, np, &owner).await?;
        }
        apply_in::<ConfigMap>(&ctx.client, &ns, &rendered.config_map, &owner).await?;
        apply_in::<PersistentVolumeClaim>(&ctx.client, &ns, &rendered.volume, &owner).await?;
        apply_in::<Service>(&ctx.client, &ns, &rendered.service, &owner).await?;
        apply_in::<Deployment>(&ctx.client, &ns, &rendered.deployment, &owner).await?;
        if let Some(signer) = &rendered.signer {
            apply_in::<ServiceAccount>(&ctx.client, &ns, &signer.service_account, &owner).await?;
            apply_in::<PersistentVolumeClaim>(&ctx.client, &ns, &signer.volume, &owner).await?;
            apply_in::<Deployment>(&ctx.client, &ns, &signer.deployment, &owner).await?;
        }
        if let Some(dashboard) = &rendered.dashboard {
            apply_in::<ServiceAccount>(&ctx.client, &ns, &dashboard.service_account, &owner).await?;
            apply_in::<Deployment>(&ctx.client, &ns, &dashboard.deployment, &owner).await?;
            apply_in::<Service>(&ctx.client, &ns, &dashboard.service, &owner).await?;
        } else {
            // A release without a dashboard: the one an earlier release ran goes (it holds nothing to keep).
            remove_dashboard(&ctx.client, &ns).await?;
        }
    }

    if decision.force_delete_old_pods {
        let pods: Api<Pod> = Api::namespaced(ctx.client.clone(), &ns);
        for pod in pods.list(&ListParams::default().labels(&format!("{TEMPLATE_LABEL}=control"))).await? {
            if pod_generation(&pod) != Some(status.generation) {
                tracing::info!(cell = %name, pod = %pod.name_any(), "failover: deleting a pod of an older generation now");
                let dp = DeleteParams { grace_period_seconds: Some(0), ..DeleteParams::default() };
                let _ = pods.delete(&pod.name_any(), &dp).await;
            }
        }
    }
    for v in &decision.delete_volumes {
        let pvcs: Api<PersistentVolumeClaim> = Api::namespaced(ctx.client.clone(), &ns);
        tracing::info!(cell = %name, volume = v, "deleting the volume of an earlier placement");
        if let Err(e) = pvcs.delete(&render::volume_name(*v), &DeleteParams::default()).await
            && !is_not_found(&e)
        {
            return Err(e.into());
        }
    }
    if status.op.is_none() && !seen.old_pods {
        prune_config_maps(&ctx.client, &ns, status.generation).await?;
    }

    heartbeat_cell(ctx, &name, status).await;
    ctx.checked.lock().expect("checked lock").insert(name, Instant::now());
    let soon = status.op.is_some();
    Ok(Action::requeue(if soon { Duration::from_secs(5) } else { config.health.interval() }))
}

/// Mirrors a Cell's deletion onto its namespace (`fleetlayer.dev/deleting`, the request's time in Unix seconds), and
/// takes it off after an undelete. The purger may delete only a namespace with that label, and only the manager sets
/// it, from the Cell: a purger gone wrong can't reach a live cell's namespace.
async fn label_namespace(client: &Client, ns: &str, cell: &Cell) -> Result<(), Error> {
    let want = crate::purge::deleting_label(cell);
    let namespaces: Api<Namespace> = Api::all(client.clone());
    let Some(current) = namespaces.get_opt(ns).await? else { return Ok(()) };
    if current.labels().get(crate::crd::DELETING_LABEL) == want.as_ref() {
        return Ok(());
    }
    tracing::info!(cell = %cell.name_any(), label = ?want, "labelling the namespace for the cell's deletion");
    let patch = serde_json::json!({ "metadata": { "labels": { crate::crd::DELETING_LABEL: want } } });
    namespaces.patch(ns, &PatchParams::default(), &Patch::Merge(&patch)).await?;
    Ok(())
}

/// A Cell whose namespace the manager can't reach: made without `fleetlayer-cells create`, or its namespace deleted.
async fn not_reachable(cell: &Cell, api: &Api<Cell>, current: &CellStatus, ctx: &Ctx) -> Result<Action, Error> {
    let name = cell.name_any();
    let message = format!(
        "the manager can't reach the namespace {}: make a cell with `fleetlayer-cells create`, which makes its \
         namespace, secrets and the manager's access to it",
        namespace(&name)
    );
    if current.message.as_deref() != Some(message.as_str()) {
        let mut next = cell.clone();
        next.status = Some(CellStatus { message: Some(message), healthy: false, ..current.clone() });
        let _ = api.replace_status(&name, &PostParams::default(), &next).await;
    }
    ctx.checked.lock().expect("checked lock").insert(name, Instant::now());
    Ok(Action::requeue(Duration::from_secs(60)))
}

/// Everything except the time of the check, which changes every pass and would otherwise write the status (and wake
/// the controller) every time.
fn differs(a: &CellStatus, b: &CellStatus) -> bool {
    let strip = |s: &CellStatus| CellStatus { last_check: None, ..s.clone() };
    strip(a) != strip(b)
}

fn owner_label(cell: &Cell) -> String {
    cell.meta().uid.clone().unwrap_or_default()
}

async fn apply_in<K>(client: &Client, ns: &str, obj: &K, cell_uid: &str) -> Result<(), Error>
where
    K: Resource<Scope = k8s_openapi::NamespaceResourceScope> + Clone + Serialize + DeserializeOwned + std::fmt::Debug,
    K::DynamicType: Default,
{
    let mut obj = obj.clone();
    obj.meta_mut()
        .annotations
        .get_or_insert_with(Default::default)
        .insert("fleetlayer.dev/cell-uid".into(), cell_uid.into());
    let api: Api<K> = Api::namespaced(client.clone(), ns);
    let name = obj.meta().name.clone().unwrap_or_default();
    api.patch(&name, &PatchParams::apply(FIELD_MANAGER).force(), &Patch::Apply(&obj)).await?;
    Ok(())
}

async fn remove_dashboard(client: &Client, ns: &str) -> Result<(), Error> {
    async fn gone<K>(client: &Client, ns: &str) -> Result<(), Error>
    where
        K: kube::Resource<Scope = k8s_openapi::NamespaceResourceScope>
            + Clone
            + serde::de::DeserializeOwned
            + std::fmt::Debug,
        K::DynamicType: Default,
    {
        match Api::<K>::namespaced(client.clone(), ns).delete(render::DASHBOARD, &DeleteParams::default()).await {
            Ok(_) => Ok(()),
            Err(e) if is_not_found(&e) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    gone::<Deployment>(client, ns).await?;
    gone::<Service>(client, ns).await?;
    gone::<NetworkPolicy>(client, ns).await?;
    gone::<ServiceAccount>(client, ns).await
}

fn is_not_found(e: &kube::Error) -> bool {
    matches!(e, kube::Error::Api(a) if a.code == 404)
}

fn pod_generation(pod: &Pod) -> Option<u64> {
    pod.labels().get(GENERATION_LABEL).and_then(|g| g.parse().ok())
}

/// What the cell's pods show, and its health check when a pod of this generation is ready.
pub async fn observe(client: &Client, http: &reqwest::Client, ns: &str, generation: u64) -> Result<Observed, Error> {
    let pods: Api<Pod> = Api::namespaced(client.clone(), ns);
    let list = match pods.list(&ListParams::default().labels(&format!("{TEMPLATE_LABEL}=control"))).await {
        Ok(l) => l.items,
        Err(e) if is_not_found(&e) => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let mut seen = Observed::default();
    for pod in &list {
        let current = pod_generation(pod) == Some(generation);
        let node = pod.spec.as_ref().and_then(|s| s.node_name.clone());
        if !current {
            seen.old_pods = true;
            continue;
        }
        if node.is_some() {
            seen.node = node;
        }
        let status = pod.status.clone().unwrap_or_default();
        let ready =
            status.conditions.as_deref().unwrap_or_default().iter().any(|c| c.type_ == "Ready" && c.status == "True");
        if ready && pod.metadata.deletion_timestamp.is_none() {
            seen.ready = true;
        } else {
            seen.problem = pod_problem(pod).or(seen.problem);
        }
    }
    if seen.ready {
        let url = format!("http://control.{ns}.svc:{}/healthz?strict", render::API_PORT);
        match http.get(&url).timeout(Duration::from_secs(5)).send().await {
            Ok(r) if r.status().is_success() => {
                seen.strict_healthy = Some(true);
                if let Some(body) = capped_body(r, HEALTH_BODY_MAX).await
                    && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body)
                {
                    seen.plane = Some(plan::PlaneSeen::from_health(&v));
                }
            }
            Ok(r) => {
                // Only the code: the body is the cell's own text, and this goes to alerts that agents read.
                seen.strict_healthy = Some(false);
                seen.problem = Some(format!(
                    "/healthz?strict answered {} (kubectl exec into the cell's control container for why)",
                    r.status()
                ));
            }
            Err(e) => {
                seen.strict_healthy = Some(false);
                seen.problem = Some(format!("/healthz?strict didn't answer: {e}"));
            }
        }
    }
    Ok(seen)
}

/// The most of a cell's `/healthz` answer read: the answer is the cell's own, so a cell taken over can't make the
/// manager, which every cell shares, hold more.
const HEALTH_BODY_MAX: usize = 64 * 1024;

/// A body read chunk by chunk, None once it passes `max` (nothing more is read).
async fn capped_body(mut r: reqwest::Response, max: usize) -> Option<Vec<u8>> {
    if r.content_length().is_some_and(|n| n > max as u64) {
        return None;
    }
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = r.chunk().await {
        if body.len() + chunk.len() > max {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

/// Why a pod isn't ready, in the cluster's words: a container's waiting or terminated reason, or the scheduler's.
fn pod_problem(pod: &Pod) -> Option<String> {
    let status = pod.status.as_ref()?;
    let statuses = status.init_container_statuses.iter().flatten().chain(status.container_statuses.iter().flatten());
    for c in statuses {
        if let Some(state) = &c.state {
            if let Some(w) = &state.waiting
                && let Some(reason) = &w.reason
                && reason != "PodInitializing"
            {
                return Some(format!(
                    "{}: {reason}{}",
                    c.name,
                    w.message.as_deref().map(|m| format!(" ({m})")).unwrap_or_default()
                ));
            }
            if let Some(t) = &state.terminated
                && t.exit_code != 0
            {
                return Some(format!(
                    "{}: exited {}{}",
                    c.name,
                    t.exit_code,
                    t.reason.as_deref().map(|r| format!(" ({r})")).unwrap_or_default()
                ));
            }
        }
    }
    status
        .conditions
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|c| c.type_ == "PodScheduled" && c.status == "False")
        .map(|c| format!("not scheduled: {}", c.message.as_deref().unwrap_or("no reason given")))
}

/// Delete the ConfigMaps of earlier generations once nothing runs them.
async fn prune_config_maps(client: &Client, ns: &str, generation: u64) -> Result<(), Error> {
    let cms: Api<ConfigMap> = Api::namespaced(client.clone(), ns);
    let list = match cms.list(&ListParams::default().labels(CELL_LABEL)).await {
        Ok(l) => l.items,
        Err(e) if is_not_found(&e) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let keep = render::config_map_name(generation);
    for cm in list {
        let name = cm.name_any();
        if name.starts_with("cell-g") && name != keep {
            let _ = cms.delete(&name, &DeleteParams::default()).await;
        }
    }
    Ok(())
}

async fn heartbeat_cell(ctx: &Ctx, cell: &str, status: &CellStatus) {
    let Some(url) = ctx.config.heartbeat.as_ref().and_then(|h| h.cell_url.clone()) else { return };
    let ok = status.healthy && status.phase != crate::crd::Phase::Failed;
    let error =
        if ok { String::new() } else { status.message.clone().unwrap_or_else(|| format!("{:?}", status.phase)) };
    push(ctx, &url.replace("{cell}", cell), ok, &error).await;
}

pub async fn push(ctx: &Ctx, template: &str, ok: bool, error: &str) {
    push_with(&ctx.http, ctx.heartbeat_token.as_deref(), template, ok, error).await
}

/// Pushes one heartbeat to a Gatus-style URL with `{success}` and `{error}`.
pub async fn push_with(http: &reqwest::Client, token: Option<&str>, template: &str, ok: bool, error: &str) {
    let url = template.replace("{success}", if ok { "true" } else { "false" }).replace("{error}", &encode(error));
    let mut req = http.post(&url).timeout(Duration::from_secs(10));
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    if let Err(e) = req.send().await.and_then(|r| r.error_for_status()) {
        tracing::warn!("heartbeat to {} failed: {e}", template.split('?').next().unwrap_or(template));
    }
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The manager's own health, every interval: every cell it knows was reconciled within three intervals. A manager
/// whose loop has stalled (lost its connection to the API server, stuck on one cell) fails this, not only one that
/// stopped running.
pub async fn watch_health(ctx: Arc<Ctx>, health: Arc<Mutex<ManagerHealth>>) {
    let interval = ctx.config.health.interval();
    let api: Api<Cell> = Api::all(ctx.client.clone());
    loop {
        tokio::time::sleep(interval).await;
        let (ok, problem) = match api.list(&ListParams::default()).await {
            Err(e) => (false, format!("can't list cells: {e}")),
            Ok(list) => {
                let checked = ctx.checked.lock().expect("checked lock").clone();
                let stale: Vec<String> = list
                    .items
                    .iter()
                    .filter(|c| c.meta().deletion_timestamp.is_none())
                    .map(|c| c.name_any())
                    .filter(|n| checked.get(n).is_none_or(|t| t.elapsed() > interval * 3))
                    .collect();
                if stale.is_empty() {
                    (true, String::new())
                } else {
                    (false, format!("not checked within {}s: {}", (interval * 3).as_secs(), stale.join(", ")))
                }
            }
        };
        // The node watcher must be running too: failover from a lost node depends on it.
        let (ok, problem) = {
            let mut h = health.lock().expect("health lock");
            let watching = h.nodes_at.is_some_and(|t| t.elapsed() <= interval * 3);
            let (ok, problem) = if ok && !watching {
                (false, format!("the node watcher hasn't finished a pass within {}s", (interval * 3).as_secs()))
            } else {
                (ok, problem)
            };
            h.ok = ok;
            h.problem = problem.clone();
            h.at = Some(Instant::now());
            (ok, problem)
        };
        if let Some(url) = ctx.config.heartbeat.as_ref().and_then(|h| h.manager_url.clone()) {
            push(&ctx, &url, ok, &problem).await;
        }
    }
}

#[derive(Debug, Default)]
pub struct ManagerHealth {
    pub ok: bool,
    pub problem: String,
    pub at: Option<Instant>,
    /// When the node watcher last finished a pass: the manager's health fails when it stops.
    pub nodes_at: Option<Instant>,
}

/// The node watcher: every health interval, which nodes are lost, and fail their cells over (`failover::decide`).
pub async fn watch_nodes(ctx: Arc<Ctx>, health: Arc<Mutex<ManagerHealth>>) {
    let interval = ctx.config.health.interval();
    let nodes: Api<k8s_openapi::api::core::v1::Node> = Api::all(ctx.client.clone());
    let cells: Api<Cell> = Api::all(ctx.client.clone());
    let mut memory = crate::failover::Memory::default();
    loop {
        let result: anyhow::Result<crate::failover::Decision> = async {
            let now = Instant::now();
            let wall = Timestamp::now();
            let listed: Vec<crate::failover::NodeSeen> = nodes
                .list(&ListParams::default())
                .await?
                .items
                .iter()
                .map(|n| {
                    let ready = n
                        .status
                        .as_ref()
                        .and_then(|s| s.conditions.as_ref())
                        .and_then(|cs| cs.iter().find(|c| c.type_ == "Ready"));
                    let is_ready = ready.is_some_and(|c| c.status == "True");
                    let down_for = match ready.and_then(|c| c.last_transition_time.as_ref()) {
                        _ if is_ready => Duration::ZERO,
                        // k8s-openapi's own jiff: compare by unix seconds.
                        Some(t) => Duration::from_secs(wall.as_second().saturating_sub(t.0.as_second()).max(0) as u64),
                        // No Ready condition at all: a node that never came up, not one that went down.
                        None => Duration::ZERO,
                    };
                    crate::failover::NodeSeen { name: n.name_any(), ready: is_ready, down_for }
                })
                .collect();
            let seen: Vec<crate::failover::CellSeen> = cells
                .list(&ListParams::default())
                .await?
                .items
                .iter()
                .filter(|c| c.meta().deletion_timestamp.is_none())
                .map(|c| {
                    let s = c.status.clone().unwrap_or_default();
                    crate::failover::CellSeen {
                        name: c.name_any(),
                        node: s.node.clone(),
                        stopped: c.spec.stopped(),
                        failing_over: c.spec.failover > s.failover_seen
                            || s.op.as_ref().is_some_and(|o| o.kind == crate::crd::OpKind::Failover),
                        failover: c.spec.failover,
                        auto_failover_at: c
                            .annotations()
                            .get(crate::failover::AUTO_FAILOVER_AT)
                            .and_then(|t| t.parse().ok()),
                        auto_failover_from: c.annotations().get(crate::failover::AUTO_FAILOVER_FROM).cloned(),
                        auto_failovers: c
                            .annotations()
                            .get(crate::failover::AUTO_FAILOVERS)
                            .map(|t| crate::failover::parse_failovers(t))
                            .unwrap_or_default(),
                    }
                })
                .collect();
            let mut all = listed.clone();
            all.extend(memory.missing_nodes(&listed, &seen, now));
            let mut d = crate::failover::decide(&ctx.config.failover, &all, &seen, wall);
            let mut failed = vec![];
            for (cell, failover) in &d.fail_over {
                tracing::warn!(cell = %cell, "failing over from a lost node");
                // As `fleetlayer-cells failover` does: a new volume wherever the scheduler puts it. The annotations in
                // the same patch are what the hourly cap counts.
                let this = seen.iter().find(|c| &c.name == cell);
                let from = this.and_then(|c| c.node.clone());
                let moves = this.map(|c| c.failovers_with(wall)).unwrap_or_else(|| wall.to_string());
                let patch = serde_json::json!({
                    "metadata": { "annotations": {
                        crate::failover::AUTO_FAILOVER_AT: wall.to_string(),
                        crate::failover::AUTO_FAILOVER_FROM: from,
                        crate::failover::AUTO_FAILOVERS: moves,
                    } },
                    "spec": { "failover": failover, "node": null }
                });
                if let Err(e) = cells.patch(cell, &PatchParams::default(), &Patch::Merge(&patch)).await {
                    failed.push(format!("{cell}: {e}"));
                }
            }
            if !failed.is_empty() {
                d.problems.push(format!("failing over didn't work for {}", failed.join("; ")));
            }
            Ok(d)
        }
        .await;
        let (ok, problem) = match &result {
            Ok(d) => (d.problems.is_empty(), d.problems.join("; ")),
            Err(e) => (false, format!("the node watcher: {e:#}")),
        };
        if !ok {
            tracing::warn!("{problem}");
        }
        if result.is_ok() {
            health.lock().expect("health lock").nodes_at = Some(Instant::now());
        }
        if let Some(url) = ctx.config.heartbeat.as_ref().and_then(|h| h.nodes_url.clone()) {
            push(&ctx, &url, ok, &problem).await;
        }
        tokio::time::sleep(interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_errors_are_url_encoded() {
        assert_eq!(encode("a b/c&d"), "a%20b%2Fc%26d");
    }

    #[test]
    fn a_new_check_time_alone_writes_nothing() {
        let a = CellStatus { last_check: Some("1".into()), ..Default::default() };
        let b = CellStatus { last_check: Some("2".into()), ..Default::default() };
        assert!(!differs(&a, &b));
        let c = CellStatus { healthy: true, ..b.clone() };
        assert!(differs(&a, &c));
    }
}
