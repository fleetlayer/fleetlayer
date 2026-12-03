//! Sync and sealed secrets (`docs/protocol.md` section 8). A `sync_source` plugin publishes a bundle through this
//! node: the node seals the items to each target node's age key and sends the copies through the control plane,
//! which relays them and keeps none. On a target, the node opens its copy and hands the items to the local plugin that
//! applies that bundle (`sync_target`), and the result flows back. Status travels, content never does.
//!
//! The source pins each target's key the first time it sees it (`~/.local/state/fleetlayer/known-keys.json`) and
//! refuses to seal to a changed key until a person removes the old pin. The target applies only versions newer than
//! the last it applied (`~/.local/state/fleetlayer/applied.json`). The node keeps the last publication of each
//! bundle in memory, so when a target that was offline comes back (`link/sync_wanted`), it seals a copy for it again.
//!
//! The source also keeps how the latest version went for each target. A target that's waiting for the person's
//! approval, whose key changed or that failed gets it again with backoff (a minute, doubling to an hour), at once when
//! the control plane says it's wanted (the approval came, the target came back) and when this node's own link comes
//! back. One refused by access control isn't retried on a timer (that would ask the person again each time a denial
//! lapses). Each change is published as a `sync.status` reading, saying what to do, and anything only a person can fix
//! that lasts over an hour fails the node's heartbeat. A target that's merely offline is the control plane's to track
//! (`sync_pending`): it isn't retried from here and doesn't fail the heartbeat.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fleetlayer_protocol::ext::{self, SyncApply, SyncItem, SyncPublish};
use fleetlayer_protocol::link::{self as l, SealedCopy, SyncDeliver, SyncPublishSealed};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::Node;

#[derive(Default)]
pub struct Sync {
    /// The last publication of each bundle to each target, by (bundle, target), for targets that come back: a plugin
    /// may publish a bundle to each target on its own, with items for that target alone.
    last: Mutex<HashMap<(String, String), SyncPublish>>,
    lock: Mutex<()>,
    /// How the latest version of each bundle went for each target, by (bundle, target).
    deliveries: Mutex<HashMap<(String, String), Delivery>>,
    /// Targets this node sealed to with the X25519 layer alone, and when (`crate::pq`).
    classical: Mutex<HashMap<String, i64>>,
    /// The bundles whose latest copy went to a target with the X25519 layer alone, by (bundle, target): sent again,
    /// with both layers, once the target lists a post-quantum key, without waiting for the plugin's next version
    /// (sc-9118: a hub restarted before its targets had upgraded stayed classical, its heartbeat failing, until a
    /// restart).
    classical_sent: Mutex<HashSet<(String, String)>>,
    /// Sources that sent this node secrets with the X25519 layer alone, and when.
    downgraded: Mutex<HashMap<String, i64>>,
    /// Targets whose binding was missing or couldn't be fetched, and when to look again (an hour later).
    anchor_wait: Mutex<HashMap<String, Instant>>,
}

/// What became of a version sent to a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Got {
    Applied,
    /// Offline: the control plane sends for it when it's back.
    Offline,
    /// Waiting for the person to approve the request with this ID.
    Approval(String),
    /// Access control refused it (a rule, or the person refused the request).
    Refused(String),
    /// The target's key changed since it was pinned.
    KeyChanged(String),
    /// Anything else (not linked, a plugin error): tried again.
    Failed(String),
}

impl Got {
    /// Read a target's result.
    fn of(ok: bool, error: Option<&str>) -> Got {
        let Some(e) = error.filter(|_| !ok) else { return Got::Applied };
        if e.contains("is offline") {
            Got::Offline
        } else if e.contains("is not linked now and has no post-quantum key") {
            // Away on an older version: retried, not a person's to fix while it's away.
            Got::Failed(e.into())
        } else if e.contains("key changed") || e.contains("post-quantum") {
            Got::KeyChanged(e.into())
        } else if e.contains("waiting for the person to approve request") {
            Got::Approval(approval_id(e).unwrap_or_default())
        } else if e.contains("may not") || e.contains("refused request") || e.contains("only with a reason") {
            Got::Refused(e.into())
        } else {
            Got::Failed(e.into())
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Got::Applied => "applied",
            Got::Offline => "offline",
            Got::Approval(_) => "waiting_for_approval",
            Got::Refused(_) => "refused",
            Got::KeyChanged(_) => "key_changed",
            Got::Failed(_) => "failed",
        }
    }

    /// Something only a person can fix, which fails the heartbeat when it lasts.
    fn needs_person(&self) -> bool {
        matches!(self, Got::Approval(_) | Got::Refused(_) | Got::KeyChanged(_))
    }

    /// Tried again on a timer. Not a refusal: retrying one would ask the person again every time it lapses (a denial
    /// stands an hour); the next version, or changing the rules and restarting the plugin, sends it again.
    fn retried(&self) -> bool {
        !matches!(self, Got::Applied | Got::Offline | Got::Refused(_))
    }

    /// The error, and what to do about it.
    fn explain(&self, bundle: &str, target: &str) -> (Option<String>, Option<String>) {
        match self {
            Got::Applied | Got::Offline => (None, None),
            Got::Approval(id) => (
                Some(format!("{bundle} for {target} is waiting for the person's approval (request {id})")),
                Some(format!("approve it with `fleetlayer-control approvals approve {id}` (or in the hub)")),
            ),
            Got::Refused(e) => {
                (Some(e.clone()), Some("change the access rules for sync, or the publishing plugin's targets".into()))
            }
            Got::KeyChanged(e) => (
                Some(e.clone()),
                Some(format!(
                    "the target's key changed: if {target} was re-enrolled, remove its pin from known-keys.json"
                )),
            ),
            Got::Failed(e) => (Some(e.clone()), None),
        }
    }
}

/// `ap_…` in an error.
fn approval_id(e: &str) -> Option<String> {
    let at = e.find("ap_")?;
    Some(e[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect())
}

#[derive(Debug, Clone)]
pub struct Delivery {
    pub version: u64,
    pub got: Got,
    /// When it came to this state.
    pub since: jiff::Timestamp,
    tries: u32,
    next: Option<Instant>,
}

/// How long before trying a target again after `tries` failures: a minute, doubling to an hour.
fn backoff(tries: u32) -> Duration {
    Duration::from_secs((60u64 << tries.min(6)).min(3600))
}

impl Sync {
    /// Keep a publication as the latest for each of its targets, and forget the bundle for every target outside its
    /// set, so a target dropped from it never gets its old copy, not when it comes back and not on a retry. The set is
    /// `all_targets` when given; else `targets` when that's several targets or none. A publication to one target that
    /// doesn't name its set (a bundle sent to each target on its own by a plugin that doesn't say) forgets nothing.
    /// Answers the targets forgotten.
    async fn remember(&self, p: &SyncPublish) -> Vec<String> {
        let set: Option<Vec<&str>> = match &p.all_targets {
            Some(all) => Some(all.iter().map(String::as_str).collect()),
            None if p.targets.len() != 1 => Some(p.targets.iter().map(|t| t.node.as_str()).collect()),
            None => None,
        };
        let mut last = self.last.lock().await;
        let mut dropped = vec![];
        if let Some(set) = &set {
            last.retain(|(b, t), _| {
                let keep = b != &p.bundle || set.contains(&t.as_str());
                if !keep {
                    dropped.push(t.clone());
                }
                keep
            });
        }
        for t in &p.targets {
            last.insert((p.bundle.clone(), t.node.clone()), p.clone());
        }
        drop(last);
        if let Some(set) = &set {
            self.deliveries.lock().await.retain(|(b, t), _| b != &p.bundle || set.contains(&t.as_str()));
        }
        dropped
    }

    /// The latest publication of `bundle` to `target`, if it has one.
    async fn last_for(&self, bundle: &str, target: &str) -> Option<SyncPublish> {
        self.last.lock().await.get(&(bundle.to_string(), target.to_string())).cloned()
    }

    /// Record how `version` of `bundle` went for each target; the readings to publish for those that changed.
    async fn record(&self, bundle: &str, version: u64, results: &[(String, Got)]) -> Vec<Value> {
        let mut out = vec![];
        let mut d = self.deliveries.lock().await;
        for (target, got) in results {
            let key = (bundle.to_string(), target.clone());
            let prev = d.get(&key).cloned();
            if prev.as_ref().is_some_and(|p| p.version > version) {
                continue;
            }
            let same = prev.as_ref().is_some_and(|p| p.got == *got);
            let tries = if got.retried() { prev.as_ref().filter(|_| same).map_or(0, |p| p.tries + 1) } else { 0 };
            let since = prev.as_ref().filter(|_| same).map_or_else(jiff::Timestamp::now, |p| p.since);
            let next = got.retried().then(|| Instant::now() + backoff(tries));
            let changed = !same || prev.as_ref().is_some_and(|p| p.version != version);
            d.insert(key, Delivery { version, got: got.clone(), since, tries, next });
            match got {
                Got::Applied | Got::Offline => tracing::info!(bundle, target, version, state = got.name(), "sync"),
                _ => {
                    tracing::warn!(bundle, target, version, state = got.name(), error = ?got.explain(bundle, target).0, "sync didn't reach a target; trying again")
                }
            }
            if changed {
                let (error, action) = got.explain(bundle, target);
                out.push(
                    json!({"kind": "sync.status", "key": format!("{bundle}@{target}"), "at": jiff::Timestamp::now(),
                    "data": {"bundle": bundle, "target": target, "version": version, "ok": *got == Got::Applied,
                             "state": got.name(), "error": error, "action": action, "since": since}}),
                );
            }
        }
        out
    }

    /// Targets due for another try: (bundle, target).
    async fn due(&self, now: Instant) -> Vec<(String, String)> {
        let d = self.deliveries.lock().await;
        d.iter().filter(|(_, v)| v.next.is_some_and(|n| n <= now)).map(|(k, _)| k.clone()).collect()
    }

    /// Try every target that hasn't got its version again at once (the link came back).
    async fn all_due_now(&self) {
        let now = Instant::now();
        for v in self.deliveries.lock().await.values_mut() {
            if v.next.is_some() {
                v.next = Some(now);
            }
        }
    }

    /// What post-quantum sealing needs a person for, for the heartbeat (`crate::pq::problems`).
    pub async fn pq_problems(&self, node: &Node) -> Vec<String> {
        let pins = read_map(&state_dir(node).join("known-keys.json"));
        let classical = self.classical.lock().await.clone();
        let downgraded = self.downgraded.lock().await.clone();
        crate::pq::problems(&pins, &classical, &downgraded, now_s())
    }

    /// A copy of `bundle` was sealed to `target` by `plan`: an X25519-only one is remembered to send again; one with
    /// both layers forgets it, and once no bundle of the target's is X25519-only, its heartbeat problem clears.
    async fn sealed(&self, bundle: &str, target: &str, plan: &crate::pq::Plan) {
        let mut sent = self.classical_sent.lock().await;
        match plan {
            crate::pq::Plan::Classical { .. } => {
                sent.insert((bundle.to_string(), target.to_string()));
            }
            crate::pq::Plan::Nested { proven: true, .. } => {
                sent.remove(&(bundle.to_string(), target.to_string()));
                if !sent.iter().any(|(_, t)| t == target) {
                    self.classical.lock().await.remove(target);
                }
            }
            crate::pq::Plan::Nested { .. } => {}
        }
    }

    /// The bundles sent X25519-only to a target that now lists a post-quantum key: to send again.
    async fn upgraded(&self, offered: &HashMap<String, crate::pq::Offered>) -> Vec<(String, String)> {
        let sent = self.classical_sent.lock().await;
        let mut out: Vec<(String, String)> =
            sent.iter().filter(|(_, t)| offered.get(t).is_some_and(|o| o.pq.is_some())).cloned().collect();
        out.sort();
        out
    }

    /// Problems a person must fix that have lasted over `longer_than`, for the heartbeat.
    pub async fn problems(&self, longer_than: Duration) -> Vec<String> {
        let cutoff = jiff::Timestamp::now() - jiff::SignedDuration::try_from(longer_than).unwrap_or_default();
        let d = self.deliveries.lock().await;
        let mut out: Vec<String> = d
            .iter()
            .filter(|(_, v)| v.got.needs_person() && v.since < cutoff)
            .map(|((b, t), v)| {
                let (error, action) = v.got.explain(b, t);
                format!(
                    "sync {b} to {t}: {}{}",
                    error.unwrap_or_default(),
                    action.map(|a| format!("; {a}")).unwrap_or_default()
                )
            })
            .collect();
        out.sort();
        out
    }
}

fn state_dir(node: &Node) -> PathBuf {
    node.home.join(".local/state/fleetlayer")
}

fn read_map(path: &std::path::Path) -> HashMap<String, Value> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write_map(path: &std::path::Path, map: &HashMap<String, Value>) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(map).unwrap_or_default())?;
    std::fs::rename(tmp, path)
}

/// Open a sealed copy with this node's keys (`crate::pq::open`): its items, and whether it had both layers.
pub fn open(node: &Node, sealed: &str) -> anyhow::Result<(Vec<SyncItem>, bool)> {
    let o = crate::pq::open(&node.identity, &node.pq_identity, sealed)?;
    Ok((serde_json::from_slice(&o.plain)?, o.nested))
}

fn now_s() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Each node's keys as the fleet lists them.
async fn offered_keys(peer: &fleetlayer_plugin::Peer) -> Result<HashMap<String, crate::pq::Offered>, RpcError> {
    let fleet: Value = peer.request(l::method::FLEET, &json!({})).await?;
    Ok(fleet["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| {
            Some((
                n["name"].as_str()?.to_string(),
                crate::pq::Offered {
                    x25519: n["publicKey"].as_str()?.to_string(),
                    pq: n["pqPublicKey"].as_str().map(str::to_string),
                    online: n["online"].as_bool().unwrap_or(false),
                },
            ))
        })
        .collect())
}

/// How to seal to each target, from the pins (updated and saved): the one place pins are decided, for bundles and
/// `seal_for` alike. A target refused (no key, a changed or stripped key, no post-quantum key past the grace) goes into
/// `results` with why.
async fn plan(
    node: &Node,
    targets: &[String],
    offered: &HashMap<String, crate::pq::Offered>,
    results: &mut Vec<Value>,
) -> Result<Vec<(String, crate::pq::Plan)>, RpcError> {
    let now = now_s();
    let grace = crate::pq::in_grace(&state_dir(node), now);
    let _guard = node.sync.lock.lock().await;
    let pins_path = state_dir(node).join("known-keys.json");
    let mut pins = read_map(&pins_path);
    let mut out = vec![];
    for t in targets {
        let Some(keys) = offered.get(t) else {
            results.push(json!({"target": t, "ok": false, "error": format!("node {t} has no key yet (it hasn't linked since keys arrived)")}));
            continue;
        };
        match crate::pq::decide(&mut pins, &pins_path, t, keys, grace, now) {
            Ok(p) => out.push((t.clone(), p)),
            Err(e) => {
                tracing::error!(target = %t, "refusing to seal: {e}");
                results.push(json!({"target": t, "ok": false, "error": e}));
            }
        }
    }
    write_map(&pins_path, &pins).map_err(RpcError::internal)?;
    drop(_guard);
    anchor(node, out, results).await
}

/// Check each planned target's sealing keys once against its binding in this node's tenant at its identity issuer
/// (the sign-in service, never the control plane), if its pin isn't anchored yet. Fetched together, five seconds each
/// and ten in all. Both keys matching anchors the pin, for good; either differing refuses the target, kept on the pin
/// until a person removes it; no binding, or a fetch that fails, leaves the pin unanchored and waits an hour before
/// looking again. Nothing without an identity issuer.
async fn anchor(
    node: &Node,
    plans: Vec<(String, crate::pq::Plan)>,
    results: &mut Vec<Value>,
) -> Result<Vec<(String, crate::pq::Plan)>, RpcError> {
    use crate::pq::{Anchoring, Pin, Plan};
    let Some(issuer) = node.workload_identity.as_ref().map(|i| i.issuer.trim_end_matches('/').to_string()) else {
        return Ok(plans);
    };
    let pins_path = state_dir(node).join("known-keys.json");
    let pins = read_map(&pins_path);
    let now = Instant::now();
    let mut ask: Vec<(String, (String, String), Pin)> = vec![];
    {
        let wait = node.sync.anchor_wait.lock().await;
        for (t, p) in &plans {
            let Plan::Nested { x25519, pq, .. } = p else { continue };
            let Some(pin) = pins.get(t).and_then(Pin::from_value) else { continue };
            if pin.anchored.is_some() || wait.get(t).is_some_and(|until| *until > now) {
                continue;
            }
            ask.push((t.clone(), (x25519.clone(), pq.clone()), pin));
        }
    }
    if ask.is_empty() {
        return Ok(plans);
    }
    let fetches = ask.iter().map(|(t, _, _)| crate::openbao::verified_binding(node, t));
    let fetched =
        tokio::time::timeout(Duration::from_secs(10), futures::future::join_all(fetches)).await.unwrap_or_else(|_| {
            ask.iter().map(|_| Err("checking at the sign-in service took too long".to_string())).collect()
        });
    let mut decided = vec![];
    {
        let mut wait = node.sync.anchor_wait.lock().await;
        for ((t, keys, pin), got) in ask.into_iter().zip(fetched) {
            match got {
                Ok(binding) => {
                    let a = crate::pq::anchoring(&pin, binding.as_ref(), &issuer, now_s());
                    if a == Anchoring::None {
                        tracing::info!(target = %t, "its sealing keys have no binding at the sign-in service (is it enrolled for workload identity?)");
                        wait.insert(t.clone(), now + Duration::from_secs(3600));
                    } else {
                        wait.remove(&t);
                    }
                    decided.push((t, keys, a));
                }
                Err(e) => {
                    tracing::info!(target = %t, "checking its sealing keys at the sign-in service: {e}; looked at again in an hour");
                    wait.insert(t, now + Duration::from_secs(3600));
                }
            }
        }
    }
    let _guard = node.sync.lock.lock().await;
    let mut pins = read_map(&pins_path);
    let mut refused = vec![];
    for (t, (x, q), a) in decided {
        match a {
            Anchoring::Anchor(anchor) => {
                tracing::info!(target = %t, key = %anchor.key, "anchored a node's sealing keys at the sign-in service");
                crate::pq::mark_anchored(&mut pins, &t, (&x, &q), anchor);
            }
            Anchoring::Refuse(why) => {
                tracing::error!(target = %t, "refusing to seal, from now on: {why}");
                crate::pq::mark_refused(&mut pins, &t, &why, now_s());
                results.push(json!({"target": t, "ok": false, "error": format!("node {t}'s post-quantum key: {why}")}));
                refused.push(t);
            }
            Anchoring::None => {}
        }
    }
    write_map(&pins_path, &pins).map_err(RpcError::internal)?;
    Ok(plans.into_iter().filter(|(t, _)| !refused.contains(t)).collect())
}

/// Prove each target whose post-quantum key isn't proven yet, before anything secret goes to it: a probe (a challenge,
/// sealed with both layers) through the control plane as `bundle` (so access control decides it as it does the
/// bundle), answered with a hash over this node, the target, its key and the challenge. Targets that prove themselves
/// are marked proven and kept; the rest go into `results` with why.
async fn prove(
    node: &Node,
    peer: &fleetlayer_plugin::Peer,
    bundle: &str,
    version: u64,
    plans: Vec<(String, crate::pq::Plan)>,
    results: &mut Vec<Value>,
) -> Result<Vec<(String, crate::pq::Plan)>, RpcError> {
    use crate::pq::Plan;
    let mut asked: HashMap<String, (String, [u8; 32])> = HashMap::new();
    let mut copies = vec![];
    for (t, p) in &plans {
        if let Plan::Nested { x25519, pq, proven: false } = p {
            let (c, plain) = crate::pq::challenge(&node.name, t).map_err(|e| RpcError::internal(e.to_string()))?;
            match crate::pq::seal_nested(x25519, pq, &plain) {
                Ok(sealed) => {
                    copies.push(SealedCopy { node: t.clone(), sealed });
                    asked.insert(t.clone(), (pq.clone(), c));
                }
                Err(e) => results.push(json!({"target": t, "ok": false, "error": e.to_string()})),
            }
        }
    }
    if copies.is_empty() {
        return Ok(plans
            .into_iter()
            .filter(|(t, p)| !matches!(p, Plan::Nested { proven: false, .. }) || asked.contains_key(t))
            .collect());
    }
    let r: Value = peer
        .request_within(
            l::method::SYNC_PUBLISH,
            &SyncPublishSealed { bundle: bundle.to_string(), version, copies, probe: true },
            Duration::from_secs(60),
        )
        .await?;
    let mut proven = vec![];
    for x in r["results"].as_array().into_iter().flatten() {
        let Some(t) = x["target"].as_str() else { continue };
        let Some((pq, c)) = asked.get(t) else { continue };
        let expected = crate::pq::answer(&node.name, t, pq, c);
        match x["proof"].as_str() {
            Some(got) if crate::pq::answer_matches(got, &expected) => proven.push((t.to_string(), pq.clone())),
            Some(_) => {
                tracing::error!(target = %t, "a post-quantum proof that doesn't check out");
                results.push(json!({"target": t, "ok": false, "error": format!(
                    "node {t} didn't prove its post-quantum key: the answer doesn't match (a key someone swapped in?); \
                     nothing secret goes to it")}));
            }
            None => results.push(json!({"target": t, "ok": false, "error": x["error"].as_str().map_or_else(
                || format!("node {t} hasn't proven its post-quantum key yet"),
                |e| format!("proving node {t}'s post-quantum key: {e}"))})),
        }
    }
    if !proven.is_empty() {
        let _guard = node.sync.lock.lock().await;
        let pins_path = state_dir(node).join("known-keys.json");
        let mut pins = read_map(&pins_path);
        for (t, pq) in &proven {
            crate::pq::mark_proven(&mut pins, t, pq, now_s());
            tracing::info!(target = %t, "a node proved its post-quantum key");
        }
        write_map(&pins_path, &pins).map_err(RpcError::internal)?;
    }
    Ok(plans
        .into_iter()
        .filter_map(|(t, p)| match p {
            Plan::Nested { x25519, pq, proven: false } => {
                proven.iter().any(|(pt, _)| pt == &t).then_some((t, Plan::Nested { x25519, pq, proven: true }))
            }
            other => Some((t, other)),
        })
        .collect())
}

/// Seal `plain` to a target by its plan: both layers once proven, the X25519 layer alone for a target with no
/// post-quantum key in the grace (recorded, a reading, and the heartbeat fails for an hour).
async fn seal_planned(node: &Node, target: &str, plan: &crate::pq::Plan, plain: &[u8]) -> anyhow::Result<String> {
    use crate::pq::Plan;
    match plan {
        Plan::Nested { x25519, pq, proven: true } => crate::pq::seal_nested(x25519, pq, plain),
        Plan::Nested { .. } => anyhow::bail!("node {target} hasn't proven its post-quantum key"),
        Plan::Classical { x25519 } => {
            tracing::warn!(target, "sealing with the X25519 layer alone: the target has no post-quantum key");
            node.sync.classical.lock().await.insert(target.to_string(), now_s());
            let reading = json!({"kind": "sync.pq", "key": format!("classical@{target}"), "at": jiff::Timestamp::now(),
                "data": {"target": target, "state": "classical", "action": format!("upgrade {target}: it has no post-quantum key")}});
            crate::readings::publish(node, &reading).await;
            crate::pq::seal_classical(x25519, plain)
        }
    }
}

/// A bundle a plugin may publish: it must start with the plugin's name.
fn owns(plugin: &str, bundle: &str) -> bool {
    bundle.strip_prefix(plugin).is_some_and(|rest| rest.starts_with('/'))
}

/// A `sync_source` plugin publishes a bundle.
pub async fn publish(node: &Arc<Node>, plugin: &str, p: SyncPublish) -> Result<Value, RpcError> {
    if !owns(plugin, &p.bundle) {
        return Err(RpcError::refused(format!("plugin {plugin} may publish only bundles named {plugin}/…")));
    }
    if !p.secret {
        return Err(RpcError::refused("only secret (sealed) bundles are supported so far"));
    }
    let dropped = node.sync.remember(&p).await;
    // What the control plane still owed them for this bundle goes too, so a dropped target isn't sent for when it's
    // back. Best effort: a target dropped while unlinked finds nothing here when it's wanted, either.
    if !dropped.is_empty()
        && let Some(peer) = node.link.peer().await
        && let Err(e) = peer
            .request_within::<_, Value>(
                l::method::SYNC_DROPPED,
                &json!({"bundle": p.bundle, "targets": dropped}),
                Duration::from_secs(15),
            )
            .await
    {
        tracing::warn!(bundle = %p.bundle, "telling the control plane to drop what it owed removed targets: {e}");
    }
    let targets: Vec<String> = p.targets.iter().map(|t| t.node.clone()).collect();
    send_and_record(node, &p, &targets).await
}

/// Send, and record how it went for each target (a failure to send at all counts for every target).
async fn send_and_record(node: &Arc<Node>, p: &SyncPublish, targets: &[String]) -> Result<Value, RpcError> {
    let r = send(node, p, targets).await;
    let results: Vec<(String, Got)> = match &r {
        Ok(v) => v["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| {
                Some((x["target"].as_str()?.to_string(), Got::of(x["ok"].as_bool() == Some(true), x["error"].as_str())))
            })
            .collect(),
        Err(e) => targets.iter().map(|t| (t.clone(), Got::Failed(e.message.clone()))).collect(),
    };
    let readings = node.sync.record(&p.bundle, p.version, &results).await;
    if !readings.is_empty() {
        crate::readings::publish(node, &json!({"readings": readings})).await;
    }
    r
}

/// Send again to targets that haven't got their bundle's latest version, as each comes due. Runs for the node's life.
pub async fn retry(node: Arc<Node>) {
    let mut ticks: u32 = 0;
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
        ticks = ticks.wrapping_add(1);
        // Every minute, while some bundle went X25519-only: a target that now lists a post-quantum key gets it again,
        // probed and sealed with both layers (sc-9118).
        if ticks.is_multiple_of(3) && !node.sync.classical_sent.lock().await.is_empty() {
            let offered = match node.link.peer().await {
                Some(peer) => offered_keys(&peer).await.unwrap_or_default(),
                None => HashMap::new(),
            };
            for (bundle, target) in node.sync.upgraded(&offered).await {
                match node.sync.last_for(&bundle, &target).await {
                    Some(p) => {
                        tracing::info!(bundle, target, "the target has a post-quantum key now: sending it again");
                        let _ = send_and_record(&node, &p, std::slice::from_ref(&target)).await;
                    }
                    None => drop(node.sync.classical_sent.lock().await.remove(&(bundle, target))),
                }
            }
        }
        for (bundle, target) in node.sync.due(Instant::now()).await {
            match node.sync.last_for(&bundle, &target).await {
                Some(p) => {
                    let _ = send_and_record(&node, &p, std::slice::from_ref(&target)).await;
                }
                // No longer published to it (the plugin restarted with other targets): forget it.
                _ => {
                    node.sync.deliveries.lock().await.remove(&(bundle, target));
                }
            }
        }
    }
}

/// The link to the control plane is back: try every target that's owed a version.
pub async fn relinked(node: &Node) {
    node.sync.all_due_now().await;
}

/// Seal `p` for `targets` and send it: pins decided, unproven targets proven first, then each copy sealed by its plan.
async fn send(node: &Arc<Node>, p: &SyncPublish, targets: &[String]) -> Result<Value, RpcError> {
    let peer =
        node.link.peer().await.ok_or_else(|| RpcError::not_here("this node isn't linked to a control plane now"))?;
    let offered = offered_keys(&peer).await?;
    let mut results = vec![];
    let plans = plan(node, targets, &offered, &mut results).await?;
    let plans = prove(node, &peer, &p.bundle, p.version, plans, &mut results).await?;
    let plain = serde_json::to_vec(&p.items).map_err(|e| RpcError::internal(e.to_string()))?;
    let mut copies = vec![];
    for (t, plan) in &plans {
        match seal_planned(node, t, plan, &plain).await {
            Ok(sealed) => {
                node.sync.sealed(&p.bundle, t, plan).await;
                copies.push(SealedCopy { node: t.clone(), sealed })
            }
            Err(e) => results.push(json!({"target": t, "ok": false, "error": e.to_string()})),
        }
    }
    if !copies.is_empty() {
        let r: Value = peer
            .request_within(
                l::method::SYNC_PUBLISH,
                &SyncPublishSealed { bundle: p.bundle.clone(), version: p.version, copies, probe: false },
                Duration::from_secs(60),
            )
            .await?;
        results.extend(r["results"].as_array().cloned().unwrap_or_default());
    }
    Ok(json!({"results": results}))
}

/// Seal `items` to `target`'s keys, pinned and proven as for bundles (`_fleetlayer.dev/sync/seal`): a plugin hands
/// the ciphertext back in an answer, and only `target`'s node can open it. The proof goes as the plugin's own name.
pub async fn seal_for(node: &Arc<Node>, plugin: &str, s: ext::SyncSeal) -> Result<Value, RpcError> {
    let peer =
        node.link.peer().await.ok_or_else(|| RpcError::not_here("this node isn't linked to a control plane now"))?;
    let offered = offered_keys(&peer).await?;
    let mut results = vec![];
    let targets = [s.target.clone()];
    let plans = plan(node, &targets, &offered, &mut results).await?;
    let plans = prove(node, &peer, &format!("{plugin}/reveal"), now_s() as u64, plans, &mut results).await?;
    let Some((t, plan)) = plans.into_iter().next() else {
        let why = results.first().and_then(|r| r["error"].as_str()).unwrap_or("refused").to_string();
        tracing::error!(target = %s.target, plugin, "refusing to seal: {why}");
        return Err(RpcError::refused(why));
    };
    let plain = serde_json::to_vec(&s.items).map_err(|e| RpcError::internal(e.to_string()))?;
    let sealed = seal_planned(node, &t, &plan, &plain).await.map_err(|e| RpcError::refused(e.to_string()))?;
    // A reveal is one-off, so nothing to send again; one with both layers still clears the target's problem.
    if matches!(plan, crate::pq::Plan::Nested { .. }) {
        node.sync.sealed(&format!("{plugin}/reveal"), &t, &plan).await;
    }
    Ok(json!({"sealed": sealed}))
}

/// A target that missed a bundle is back.
pub async fn wanted(node: &Arc<Node>, bundle: &str, target: &str) {
    if let Some(p) = node.sync.last_for(bundle, target).await {
        match send_and_record(node, &p, &[target.to_string()]).await {
            Ok(r) => tracing::info!(bundle, target, result = %r, "sent a bundle again to a node that came back"),
            Err(e) => tracing::warn!(bundle, target, "sending a bundle again: {e}"),
        }
    }
}

/// The control plane brings a sealed copy for this node.
pub async fn deliver(node: &Arc<Node>, d: SyncDeliver) -> Result<Value, RpcError> {
    let opened = crate::pq::open(&node.identity, &node.pq_identity, &d.sealed)
        .map_err(|e| RpcError::refused(format!("opening {}: {e}", d.bundle)))?;
    // A probe: prove this node holds its post-quantum key, and apply nothing.
    if d.probe {
        if !opened.nested {
            return Err(RpcError::refused("a post-quantum probe must carry both layers"));
        }
        let (c, source, target) =
            crate::pq::challenge_of(&opened.plain).map_err(|e| RpcError::refused(e.to_string()))?;
        // Only a probe for this node, from the node the control plane says sent it.
        let welcomed = node.link.welcomed().await;
        if (target != node.name && welcomed.as_deref() != Some(target.as_str())) || source != d.from {
            return Err(RpcError::refused("a post-quantum probe for another node, or from another source"));
        }
        // The answer covers the names the source sealed in, and this node's own post-quantum key: it can only be made
        // by a holder of both of this node's keys, for this probe.
        return Ok(json!({"proof": crate::pq::answer(&source, &target, &node.pq_public_key, &c)}));
    }
    if !opened.nested {
        // An upgraded node getting the X25519 layer alone: an old source, or a control plane that stripped this node's
        // post-quantum key. Said loudly either way, and refused once the grace is over.
        tracing::warn!(bundle = %d.bundle, from = %d.from, "secrets arrived with the X25519 layer alone");
        node.sync.downgraded.lock().await.insert(d.from.clone(), now_s());
        let reading = json!({"kind": "sync.pq", "key": format!("downgrade@{}", d.from), "at": jiff::Timestamp::now(),
            "data": {"from": d.from, "bundle": d.bundle, "state": "downgraded"}});
        crate::readings::publish(node, &reading).await;
        if !crate::pq::in_grace(&state_dir(node), now_s()) {
            return Err(RpcError::refused(format!(
                "{} came with the X25519 layer alone, and this node takes secrets only with its post-quantum layer: \
                 upgrade {}",
                d.bundle, d.from
            )));
        }
    }
    let items: Vec<SyncItem> =
        serde_json::from_slice(&opened.plain).map_err(|e| RpcError::refused(format!("opening {}: {e}", d.bundle)))?;
    let _guard = node.sync.lock.lock().await;
    let applied_path = state_dir(node).join("applied.json");
    let mut applied = read_map(&applied_path);
    if applied.get(&d.bundle).and_then(Value::as_u64).is_some_and(|v| v >= d.version) {
        return Ok(json!({"applied": false, "reason": "an equal or newer version is already applied"}));
    }
    let mut target = None;
    for p in &node.plugins {
        if p.roles().await.sync_target.is_some_and(|r| r.bundles.contains(&d.bundle)) {
            target = Some(p.clone());
            break;
        }
    }
    let plugin =
        target.ok_or_else(|| RpcError::not_here(format!("no plugin on {} applies {}", node.name, d.bundle)))?;
    let peer =
        plugin.peer().await.ok_or_else(|| RpcError::not_here(format!("plugin {} isn't running", plugin.name())))?;
    let r: Value = peer
        .request_within(
            ext::method::SYNC_APPLY,
            &SyncApply { bundle: d.bundle.clone(), version: d.version, items, from: Some(d.from.clone()) },
            Duration::from_secs(60),
        )
        .await?;
    if r["applied"].as_bool() == Some(true) {
        applied.insert(d.bundle.clone(), json!(d.version));
        write_map(&applied_path, &applied).map_err(RpcError::internal)?;
    }
    // The bundle's trusted source changed (a source that now signs, pinned by its key from here on): never silently.
    if let Some(c) = r.get("pinChanged").filter(|c| c.is_object()) {
        tracing::warn!(bundle = %d.bundle, from = %d.from, was = %c["was"], now = %c["now"], "a bundle's trusted source changed");
        let reading = json!({"kind": "sync.pin", "key": format!("{}@{}", d.bundle, node.name), "at": jiff::Timestamp::now(),
            "data": {"bundle": d.bundle, "from": d.from, "was": c["was"], "now": c["now"], "version": d.version}});
        crate::readings::publish(node, &reading).await;
    }
    // A plugin that delivers secrets lists them in the registry as it applies: redact them from now on.
    node.secrets.refresh();
    tracing::info!(bundle = %d.bundle, version = d.version, from = %d.from, applied = %r["applied"], "applied a bundle");
    Ok(r)
}

/// Remove everything delivered to this node: each `sync_target` plugin removes the files it wrote and its registry
/// entry, the registry's leftovers go, and the bundles count as never applied, so a later delivery of the same version
/// is applied again. The values stay redacted until the node restarts, since its sessions saw them. Answers how many
/// bundles the plugins forgot; an error names the plugins that couldn't (not running, too old to know the request).
pub async fn forget_all(node: &Arc<Node>) -> anyhow::Result<usize> {
    node.secrets.remember_all();
    let _guard = node.sync.lock.lock().await;
    let mut count = 0;
    let mut failed = vec![];
    let mut forgotten: Vec<String> = vec![];
    for p in &node.plugins {
        let Some(role) = p.roles().await.sync_target else { continue };
        let r = match p.peer().await {
            None => Err(format!("{} isn't running", p.name())),
            Some(peer) => peer
                .request_within::<_, Value>(ext::method::SYNC_FORGET, &json!({}), Duration::from_secs(60))
                .await
                .map_err(|e| format!("{}: {}", p.name(), e.message)),
        };
        match r {
            Ok(v) if v["forgotten"].as_bool() == Some(true) => {
                count += role.bundles.len();
                forgotten.extend(role.bundles);
            }
            Ok(v) => failed.push(format!("{}: {}", p.name(), v["error"].as_str().unwrap_or("didn't forget"))),
            Err(e) => failed.push(e),
        }
    }
    let applied_path = state_dir(node).join("applied.json");
    let mut applied = read_map(&applied_path);
    applied.retain(|b, _| !forgotten.contains(b));
    write_map(&applied_path, &applied)?;
    // Whatever a plugin left in the registry (one that failed, or a source that no longer runs).
    let dir = fleetlayer_secrets::registry::dir(&node.home);
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            if let Err(err) = std::fs::remove_file(e.path()) {
                failed.push(format!("removing {}: {err}", e.path().display()));
            }
        }
    }
    node.secrets.refresh();
    tracing::warn!(bundles = count, failed = failed.len(), "forgot everything delivered to this node");
    if failed.is_empty() { Ok(count) } else { Err(anyhow::anyhow!("{}", failed.join("; "))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sealed_copy_opens_only_with_its_keys() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (Node::for_test(d.path()), Node::for_test(d.path()));
        let items = vec![SyncItem::text("accounts.json", "{\"token\":\"secret\"}")];
        let sealed =
            crate::pq::seal_nested(&a.public_key, &a.pq_public_key, &serde_json::to_vec(&items).unwrap()).unwrap();
        assert!(sealed.starts_with("-----BEGIN AGE ENCRYPTED FILE-----"));
        assert!(!sealed.contains("secret"));
        assert_eq!(open(&a, &sealed).unwrap(), (items, true));
        assert!(open(&b, &sealed).is_err());
    }

    #[test]
    fn results_are_read_into_what_to_do() {
        assert_eq!(Got::of(true, None), Got::Applied);
        // Away on an older version: retried, no person needed; linked on an older version: a person upgrades it.
        let away = Got::of(false, Some("node m is not linked now and has no post-quantum key yet: tried again"));
        assert!(matches!(away, Got::Failed(_)) && !away.needs_person() && away.retried());
        assert!(Got::of(false, Some("node m has no post-quantum key: upgrade it")).needs_person());
        assert_eq!(Got::of(false, Some("node laptop is offline; it gets this version when it's back")), Got::Offline);
        let e = "-@laptop needs its person's approval to sync sync:file-sync/skills@server: waiting for the person to \
                 approve request ap_01JABC. Try again once they've approved it";
        assert_eq!(Got::of(false, Some(e)), Got::Approval("ap_01JABC".into()));
        let (_, action) = Got::of(false, Some(e)).explain("file-sync/skills", "server");
        assert!(action.unwrap().contains("fleetlayer-control approvals approve ap_01JABC"));
        let refused = Got::of(false, Some("-@a may not sync sync:x/y@b (access control: …)"));
        assert!(matches!(refused, Got::Refused(_)) && !refused.retried() && refused.needs_person());
        assert!(matches!(Got::of(false, Some("node b's key changed (k1 → k2); remove …")), Got::KeyChanged(_)));
        assert!(matches!(Got::of(false, Some("plugin files isn't running")), Got::Failed(_)));
    }

    #[tokio::test]
    async fn a_refused_target_is_retried_with_backoff_reported_once_and_cleared_when_it_applies() {
        crate::test_watchdog::watch();
        let s = Sync::default();
        let wait = Got::Approval("ap_1".into());
        let r = s.record("file-sync/skills", 1, &[("server".into(), wait.clone()), ("pi".into(), Got::Applied)]).await;
        assert_eq!(r.len(), 2, "each target's first state is a reading");
        assert_eq!(r[0]["data"]["state"], "waiting_for_approval");
        assert!(r[0]["data"]["action"].as_str().unwrap().contains("approve ap_1"));
        assert!(s.due(Instant::now()).await.is_empty(), "not before its backoff");
        assert_eq!(s.due(Instant::now() + backoff(0)).await, [("file-sync/skills".to_string(), "server".to_string())]);
        // The same refusal again: no new reading, a longer wait.
        assert!(s.record("file-sync/skills", 1, &[("server".into(), wait.clone())]).await.is_empty());
        assert!(s.due(Instant::now() + backoff(0)).await.is_empty());
        assert!(backoff(1) > backoff(0) && backoff(30) == Duration::from_secs(3600));
        // The link comes back: due at once.
        s.all_due_now().await;
        assert_eq!(s.due(Instant::now()).await.len(), 1);
        // Not yet over an hour: no heartbeat problem; then there is one.
        assert!(s.problems(Duration::from_secs(3600)).await.is_empty());
        assert_eq!(s.problems(Duration::ZERO).await.len(), 1);
        // Applied: a reading, nothing due, no problem.
        let r = s.record("file-sync/skills", 1, &[("server".into(), Got::Applied)]).await;
        assert_eq!(r[0]["data"]["ok"], true);
        assert!(s.due(Instant::now() + Duration::from_secs(7200)).await.is_empty());
        assert!(s.problems(Duration::ZERO).await.is_empty());
        // An offline target is the control plane's to track: never retried here.
        s.record("file-sync/skills", 2, &[("pi".into(), Got::Offline)]).await;
        assert!(s.due(Instant::now() + Duration::from_secs(7200)).await.is_empty());
        assert!(s.problems(Duration::ZERO).await.is_empty());
    }

    /// A bundle published to each target on its own, with items for that target alone (the Codex sign-ins): one
    /// target's publication never replaces another's, so a target that was offline gets its own when it's back.
    #[tokio::test]
    async fn each_targets_latest_publication_is_kept_on_its_own() {
        crate::test_watchdog::watch();
        let s = Sync::default();
        let p = |target: &str, version: u64, item: &str| SyncPublish {
            bundle: "claude-auth-manager/codex".into(),
            version,
            secret: true,
            targets: vec![ext::SyncTarget { node: target.into() }],
            items: vec![SyncItem::text("codex.json", item)],
            // Published to each target on its own: the set is both.
            all_targets: Some(vec!["laptop".into(), "server".into()]),
        };
        s.remember(&p("laptop", 1, "[]")).await;
        s.remember(&p("server", 2, "[server's]")).await;
        let laptop = s.last_for("claude-auth-manager/codex", "laptop").await.unwrap();
        assert_eq!((laptop.version, laptop.items[0].content.as_str()), (1, "[]"));
        assert_eq!(s.last_for("claude-auth-manager/codex", "server").await.unwrap().items[0].content, "[server's]");
        assert!(s.last_for("claude-auth-manager/codex", "pi").await.is_none());
        // A publication to several targets is each one's latest.
        let mut both = p("laptop", 3, "[both]");
        both.targets.push(ext::SyncTarget { node: "server".into() });
        s.remember(&both).await;
        assert_eq!(s.last_for("claude-auth-manager/codex", "server").await.unwrap().version, 3);
        // A target dropped from the set: nothing kept for it, nothing owed to it.
        s.record("claude-auth-manager/codex", 3, &[("laptop".into(), Got::Approval("ap_1".into()))]).await;
        let mut only_server = p("server", 4, "[server's]");
        only_server.all_targets = Some(vec!["server".into()]);
        s.remember(&only_server).await;
        assert!(s.last_for("claude-auth-manager/codex", "laptop").await.is_none());
        assert!(s.due(Instant::now() + Duration::from_secs(7200)).await.is_empty(), "no retry for a dropped target");
        // Two single-target publications that don't name their set keep both.
        let lone = |target: &str, version: u64| {
            let mut x = p(target, version, "[]");
            x.bundle = "cookies/x".into();
            x.all_targets = None;
            x
        };
        s.remember(&lone("laptop", 1)).await;
        s.remember(&lone("server", 2)).await;
        assert!(s.last_for("cookies/x", "laptop").await.is_some() && s.last_for("cookies/x", "server").await.is_some());
        // A plugin that publishes to nobody drops everything for that bundle.
        let mut nobody = p("server", 5, "[]");
        nobody.targets.clear();
        nobody.all_targets = None;
        s.remember(&nobody).await;
        assert!(s.last_for("claude-auth-manager/codex", "server").await.is_none());
    }

    #[test]
    fn plugins_publish_only_their_own_bundles() {
        assert!(owns("claude-auth-manager", "claude-auth-manager/tokens"));
        assert!(!owns("claude-auth-manager", "other/tokens"));
        assert!(!owns("claude", "claude-auth-manager/tokens"));
    }

    /// A control plane in the test: lists target `b`'s keys (as given) and relays each copy to `b`'s own `deliver`,
    /// passing a probe's proof back, keeping the real copies.
    struct FakeControl {
        b: Arc<Node>,
        listed: (String, Option<String>),
        kept: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl fleetlayer_plugin::Handler for FakeControl {
        async fn request(&self, _p: &fleetlayer_plugin::Peer, method: &str, p: Value) -> Result<Value, RpcError> {
            match method {
                l::method::FLEET => {
                    Ok(json!({"nodes": [{"name": "b", "publicKey": self.listed.0, "pqPublicKey": self.listed.1}]}))
                }
                l::method::SYNC_PUBLISH => {
                    let s: SyncPublishSealed = serde_json::from_value(p).map_err(RpcError::invalid_params)?;
                    let mut results = vec![];
                    for c in s.copies {
                        let d = SyncDeliver {
                            bundle: s.bundle.clone(),
                            version: s.version,
                            from: "n".into(),
                            sealed: c.sealed.clone(),
                            probe: s.probe,
                        };
                        let r = deliver(&self.b, d).await;
                        if !s.probe {
                            self.kept.lock().unwrap().push(c.sealed);
                        }
                        results.push(match r {
                            Ok(v) => json!({"target": "b", "ok": true, "proof": v["proof"]}),
                            Err(e) => json!({"target": "b", "ok": false, "error": e.message}),
                        });
                    }
                    Ok(json!({"results": results}))
                }
                _ => Err(RpcError::method_not_found(method)),
            }
        }
    }

    struct Quiet;
    #[async_trait::async_trait]
    impl fleetlayer_plugin::Handler for Quiet {
        async fn request(&self, _p: &fleetlayer_plugin::Peer, m: &str, _v: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found(m))
        }
    }

    /// A peer for node `a` whose other end is `control`.
    fn peer_to(control: Arc<FakeControl>) -> fleetlayer_plugin::Peer {
        let (a_side, c_side) = tokio::io::duplex(1 << 20);
        let (ar, aw) = tokio::io::split(a_side);
        let (cr, cw) = tokio::io::split(c_side);
        let (_c, _) = fleetlayer_plugin::connect(cr, cw, control);
        let (peer, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Quiet));
        std::mem::forget(_c);
        peer
    }

    /// The whole way, through a control plane: a target with a post-quantum key is probed first and proves it holds the
    /// key (nothing secret has gone yet), is then marked proven, and the real copy carries both layers and opens only
    /// with both of its keys. A target listed with a post-quantum key it doesn't hold (swapped in) fails the probe, and
    /// gets nothing; once pinned, a listing without the key (stripped) is refused before anything is sealed.
    #[tokio::test]
    async fn a_target_proves_its_post_quantum_key_before_any_secret_goes() {
        let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (a, b) = (Node::for_test(da.path()), Node::for_test(db.path()));
        // The control plane knows b as "b" (its node.yaml says "n"): a probe for "b" is for it.
        b.link.set_welcomed("b").await;
        let control = Arc::new(FakeControl {
            b: b.clone(),
            listed: (b.public_key.clone(), Some(b.pq_public_key.clone())),
            kept: Default::default(),
        });
        let peer = peer_to(control.clone());
        let targets = ["b".to_string()];
        let offered = offered_keys(&peer).await.unwrap();
        let mut results = vec![];
        let plans = plan(&a, &targets, &offered, &mut results).await.unwrap();
        assert!(matches!(plans[0].1, crate::pq::Plan::Nested { proven: false, .. }));
        let plans = prove(&a, &peer, "x/bundle", 1, plans, &mut results).await.unwrap();
        assert!(results.is_empty(), "{results:?}");
        assert!(matches!(plans[0].1, crate::pq::Plan::Nested { proven: true, .. }));
        assert!(control.kept.lock().unwrap().is_empty(), "only the probe went");
        let items = vec![SyncItem::text("token", "secret")];
        let sealed = seal_planned(&a, "b", &plans[0].1, &serde_json::to_vec(&items).unwrap()).await.unwrap();
        assert_eq!(open(&b, &sealed).unwrap(), (items, true));
        // Proven now: a later plan needs no probe.
        let again = plan(&a, &targets, &offered, &mut results).await.unwrap();
        assert!(matches!(again[0].1, crate::pq::Plan::Nested { proven: true, .. }));
        // Stripped: once pinned, a listing without the post-quantum key is refused.
        let stripped = HashMap::from([(
            "b".to_string(),
            crate::pq::Offered { x25519: b.public_key.clone(), pq: None, online: true },
        )]);
        let mut r = vec![];
        assert!(plan(&a, &targets, &stripped, &mut r).await.unwrap().is_empty());
        assert!(r[0]["error"].as_str().unwrap().contains("missing"), "{r:?}");

        // Swapped: a fresh source sees b listed with a post-quantum key b doesn't hold.
        let dc = tempfile::tempdir().unwrap();
        let c = Node::for_test(dc.path());
        let impostor = age::pq::Identity::generate().to_public().to_string();
        let control = Arc::new(FakeControl {
            b: b.clone(),
            listed: (b.public_key.clone(), Some(impostor)),
            kept: Default::default(),
        });
        let peer = peer_to(control.clone());
        let offered = offered_keys(&peer).await.unwrap();
        let mut results = vec![];
        let plans = plan(&c, &targets, &offered, &mut results).await.unwrap();
        let plans = prove(&c, &peer, "x/bundle", 1, plans, &mut results).await.unwrap();
        assert!(plans.is_empty(), "nothing to seal to");
        assert!(results[0]["error"].as_str().unwrap().contains("post-quantum"), "{results:?}");
        assert!(control.kept.lock().unwrap().is_empty());
    }

    /// A sign-in service in the test: `whoami` says tenant "t", and it serves `binding` for node "b" in "t".
    async fn issuer_serving(binding: Value) -> String {
        let app = axum::Router::new()
            .route(
                "/workload/whoami",
                axum::routing::post(|| async { axum::Json(json!({"tenant": "t", "node": "n"})) }),
            )
            .route(
                "/workload/node_keys/{tenant}/{node}",
                axum::routing::get(
                    move |axum::extract::Path((tenant, node)): axum::extract::Path<(String, String)>| {
                        let b = binding.clone();
                        async move {
                            let found = if tenant == "t" && node == "b" { b } else { Value::Null };
                            axum::Json(json!({"binding": found}))
                        }
                    },
                ),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(l, app).await });
        format!("http://127.0.0.1:{port}")
    }

    fn with_issuer(dir: &std::path::Path, issuer: Option<String>) -> Arc<Node> {
        let mut n = Node::for_test(dir);
        Arc::get_mut(&mut n).unwrap().workload_identity = issuer.map(|issuer| crate::config::IdentityConfig { issuer });
        n
    }

    /// Anchoring: a target's sealing keys checked once against its binding at the source's own identity issuer. A
    /// binding with both keys anchors the pin, for good; a listing whose post-quantum key the binding doesn't name is
    /// refused; an issuer that's down leaves the pin unanchored and refuses nothing.
    #[tokio::test]
    async fn a_pin_is_anchored_at_the_sign_in_service_or_refused_on_a_mismatch() {
        use fleetlayer_secrets::workload as wl;
        let dirs: Vec<_> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
        let b = Node::for_test(dirs[0].path());
        let kb = wl::NodeKey::load_or_create(&dirs[0].path().join("node-sign-key")).unwrap();
        let (body, sig) = kb.sign_binding(&wl::Binding {
            tenant: "t".into(),
            node: "b".into(),
            kid: kb.fingerprint(),
            x25519: b.public_key.clone(),
            pq: b.pq_public_key.clone(),
            at: 100,
        });
        let issuer =
            issuer_serving(json!({"tenant": "t", "node": "b", "kid": kb.fingerprint(), "publicKey": kb.public(),
            "binding": body, "signature": sig}))
            .await;
        let targets = ["b".to_string()];
        let listed = |pq: &str| {
            HashMap::from([(
                "b".to_string(),
                crate::pq::Offered { x25519: b.public_key.clone(), pq: Some(pq.into()), online: true },
            )])
        };

        // Matching keys: anchored, with the binding's time and the key's fingerprint.
        let a = with_issuer(dirs[1].path(), Some(issuer.clone()));
        let mut results = vec![];
        let plans = plan(&a, &targets, &listed(&b.pq_public_key), &mut results).await.unwrap();
        assert_eq!((plans.len(), results.len()), (1, 0), "{results:?}");
        let pins = read_map(&state_dir(&a).join("known-keys.json"));
        let anchor = crate::pq::Pin::from_value(&pins["b"]).unwrap().anchored.expect("anchored");
        assert_eq!(
            (anchor.binding_at, anchor.key.as_str(), anchor.issuer.as_str()),
            (100, kb.fingerprint().as_str(), issuer.as_str())
        );

        // A swapped post-quantum key in the listing: the binding names the real one, so the target is refused.
        let c = with_issuer(dirs[2].path(), Some(issuer.clone()));
        let impostor = age::pq::Identity::generate().to_public().to_string();
        let mut results = vec![];
        let plans = plan(&c, &targets, &listed(&impostor), &mut results).await.unwrap();
        assert!(plans.is_empty());
        assert!(results[0]["error"].as_str().unwrap().contains("names other keys"), "{results:?}");
        // The refusal is kept: refused at the next seal, before anything is fetched (an issuer down can't undo it).
        let mut results = vec![];
        assert!(plan(&c, &targets, &listed(&impostor), &mut results).await.unwrap().is_empty());
        assert!(results[0]["error"].as_str().unwrap().contains("refused since"), "{results:?}");

        // The issuer down: nothing refused, the pin unanchored (tried again next time).
        let d = with_issuer(dirs[3].path(), Some("http://127.0.0.1:9".into()));
        let mut results = vec![];
        let plans = plan(&d, &targets, &listed(&b.pq_public_key), &mut results).await.unwrap();
        assert_eq!((plans.len(), results.len()), (1, 0));
        let pins = read_map(&state_dir(&d).join("known-keys.json"));
        assert!(crate::pq::Pin::from_value(&pins["b"]).unwrap().anchored.is_none());
    }

    /// sc-9118: a bundle sealed X25519-only (its target had no post-quantum key) is remembered and listed to send
    /// again once the target lists one; a copy with both layers forgets it, and once none of the target's bundles is
    /// X25519-only its heartbeat problem clears without a restart.
    #[tokio::test]
    async fn a_bundle_sealed_classical_goes_again_once_the_target_has_a_post_quantum_key() {
        crate::test_watchdog::watch();
        let s = Sync::default();
        let classical = crate::pq::Plan::Classical { x25519: "age1x".into() };
        let nested = crate::pq::Plan::Nested { x25519: "age1x".into(), pq: "age1pq1y".into(), proven: true };
        s.classical.lock().await.insert("b".into(), now_s());
        s.sealed("claude-auth-manager/tokens", "b", &classical).await;
        s.sealed("claude-auth-manager/codex", "b", &classical).await;
        let offered = |pq: Option<&str>| {
            HashMap::from([(
                "b".to_string(),
                crate::pq::Offered { x25519: "age1x".into(), pq: pq.map(str::to_string), online: true },
            )])
        };
        assert!(s.upgraded(&offered(None)).await.is_empty(), "nothing to send while b has no post-quantum key");
        assert_eq!(s.upgraded(&offered(Some("age1pq1y"))).await.len(), 2, "both bundles, once it has one");
        // One goes again with both layers: the other is still X25519-only, so the problem stays.
        s.sealed("claude-auth-manager/tokens", "b", &nested).await;
        assert!(s.classical.lock().await.contains_key("b"));
        s.sealed("claude-auth-manager/codex", "b", &nested).await;
        assert!(s.upgraded(&offered(Some("age1pq1y"))).await.is_empty());
        assert!(!s.classical.lock().await.contains_key("b"), "the heartbeat problem clears");
        let pins = HashMap::new();
        assert!(crate::pq::problems(&pins, &s.classical.lock().await.clone(), &HashMap::new(), now_s()).is_empty());
    }
}
