//! Sync and sealed secrets (`docs/protocol.md` section 8). A `sync_source` plugin publishes a bundle through this
//! node: the node seals the items to each target node's age key and sends the copies through the control plane,
//! which relays them and keeps none. On a target, the node opens its copy and hands the items to the local plugin that
//! applies that bundle (`sync_target`), and the result flows back. Status travels, content never does.
//!
//! The source pins each target's key the first time it sees it (`~/.local/state/fleetlayer/known-keys.json`) and
//! refuses to seal to a changed key until a person removes the old pin. The target applies only versions newer than
//! the last it applied from the same publisher (`~/.local/state/fleetlayer/applied.json`). The node keeps the last publication of each
//! bundle in memory, so when a target that was offline comes back (`link/sync_wanted`), it seals a copy for it again.
//!
//! The source also keeps how the latest version went for each target. A target that's waiting for the person's
//! approval, whose key changed or that failed gets it again with backoff (a minute, doubling to an hour), at once when
//! the control plane says it's wanted (the approval came, the target came back) and when this node's own link comes
//! back. One refused by access control isn't retried on a timer (that would ask the person again each time a denial
//! lapses). Each change is published as a `sync.status` reading, saying what to do, and anything only a person can fix
//! that lasts over an hour fails the node's heartbeat. A target that's merely offline is the control plane's to track
//! (`sync_pending`): it isn't retried from here and doesn't fail the heartbeat.

use std::collections::HashMap;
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
    pub(crate) lock: Mutex<()>,
    /// How the latest version of each bundle went for each target, by (bundle, target).
    deliveries: Mutex<HashMap<(String, String), Delivery>>,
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
            // Away with no post-quantum key: retried, not a person's to fix while it's away.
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
                Some(format!("approve it with `fleetlayer admin approvals approve {id}` (or in the hub)")),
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
        crate::pq::problems(&pins, now_s())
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

pub(crate) fn state_dir(node: &Node) -> PathBuf {
    node.home.join(".local/state/fleetlayer")
}

pub(crate) fn read_map(path: &std::path::Path) -> HashMap<String, Value> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub(crate) fn write_map(path: &std::path::Path, map: &HashMap<String, Value>) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(map).unwrap_or_default())?;
    std::fs::rename(tmp, path)
}

/// Open a sealed copy with this node's keys (`crate::pq::open`, both layers or refused): its items, in the bare form.
#[cfg(test)]
pub fn open(node: &Node, sealed: &str) -> anyhow::Result<Vec<SyncItem>> {
    let plain = crate::pq::open(&node.identity, &node.pq_identity, sealed)?;
    Ok(serde_json::from_slice(&plain)?)
}

fn now_s() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Each node's keys as the fleet lists them.
pub(crate) async fn offered_keys(
    peer: &fleetlayer_plugin::Peer,
) -> Result<HashMap<String, crate::pq::Offered>, RpcError> {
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
/// `seal_for` alike. A target refused (no key, a changed or stripped key, or no post-quantum key) goes into `results`,
/// with why.
pub(crate) async fn plan(
    node: &Node,
    targets: &[String],
    offered: &HashMap<String, crate::pq::Offered>,
    results: &mut Vec<Value>,
) -> Result<Vec<(String, crate::pq::Plan)>, RpcError> {
    let out = decide(node, targets, offered, results).await?;
    let (plans, held) = anchor(node, out, results, false).await?;
    debug_assert!(held.0.is_empty());
    Ok(plans)
}

/// Each target's pin decided (and saved), before anchoring.
async fn decide(
    node: &Node,
    targets: &[String],
    offered: &HashMap<String, crate::pq::Offered>,
    results: &mut Vec<Value>,
) -> Result<Vec<(String, crate::pq::Plan)>, RpcError> {
    let now = now_s();
    let _guard = node.sync.lock.lock().await;
    let pins_path = state_dir(node).join("known-keys.json");
    let mut pins = read_map(&pins_path);
    let mut out = vec![];
    for t in targets {
        let Some(keys) = offered.get(t) else {
            results.push(json!({"target": t, "ok": false, "error": format!("node {t} has no key yet (it hasn't linked since keys arrived)")}));
            continue;
        };
        match crate::pq::decide(&mut pins, &pins_path, t, keys, now) {
            Ok(p) => out.push((t.clone(), p)),
            Err(e) => {
                tracing::error!(target = %t, "refusing to seal: {e}");
                results.push(json!({"target": t, "ok": false, "error": e}));
            }
        }
    }
    write_map(&pins_path, &pins).map_err(RpcError::internal)?;
    drop(_guard);
    Ok(out)
}

/// Anchors checked but not recorded yet: `plan_held`'s, recorded by [`record_anchors`] once the send is known to have
/// arrived.
#[derive(Default)]
pub(crate) struct HeldAnchors(Vec<(String, (String, String), crate::pq::Anchor)>);

/// [`plan`], with an anchor it checks held back instead of recorded (a refusal is still recorded at once). An anchored
/// node reads this node's sealed summaries and session names (`sealed::anchored`), so a send the control plane then
/// refuses (a `secrets put` it doesn't allow) mustn't make one (sc-10322): the caller records them with
/// [`record_anchors`] after the target's receipt.
pub(crate) async fn plan_held(
    node: &Node,
    targets: &[String],
    offered: &HashMap<String, crate::pq::Offered>,
    results: &mut Vec<Value>,
) -> Result<(Vec<(String, crate::pq::Plan)>, HeldAnchors), RpcError> {
    let out = decide(node, targets, offered, results).await?;
    anchor(node, out, results, true).await
}

/// Record anchors [`plan_held`] checked, once what was sealed with them arrived.
pub(crate) async fn record_anchors(node: &Node, held: HeldAnchors) -> Result<(), RpcError> {
    if held.0.is_empty() {
        return Ok(());
    }
    let pins_path = state_dir(node).join("known-keys.json");
    let _guard = node.sync.lock.lock().await;
    let mut pins = read_map(&pins_path);
    for (t, (x, q), anchor) in held.0 {
        tracing::info!(target = %t, key = %anchor.key, "anchored a node's sealing keys at the sign-in service");
        crate::pq::mark_anchored(&mut pins, &t, (&x, &q), anchor);
    }
    write_map(&pins_path, &pins).map_err(RpcError::internal)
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
    hold: bool,
) -> Result<(Vec<(String, crate::pq::Plan)>, HeldAnchors), RpcError> {
    use crate::pq::{Anchoring, Pin, Plan};
    let mut held = HeldAnchors::default();
    let pins_path = state_dir(node).join("known-keys.json");
    let pins = read_map(&pins_path);
    let Some(issuer) = node.workload_identity.as_ref().map(|i| i.issuer.trim_end_matches('/').to_string()) else {
        return Ok((only_anchored(node, plans, &pins, &held, results), held));
    };
    let now = Instant::now();
    let mut ask: Vec<(String, (String, String), Pin)> = vec![];
    {
        let wait = node.sync.anchor_wait.lock().await;
        for (t, p) in &plans {
            let Plan::Nested { x25519, pq, .. } = p;
            let Some(pin) = pins.get(t).and_then(Pin::from_value) else { continue };
            if pin.anchored.is_some() || wait.get(t).is_some_and(|until| *until > now) {
                continue;
            }
            ask.push((t.clone(), (x25519.clone(), pq.clone()), pin));
        }
    }
    if ask.is_empty() {
        return Ok((only_anchored(node, plans, &pins, &held, results), held));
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
            Anchoring::Anchor(anchor) if hold => held.0.push((t, (x, q), anchor)),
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
    let plans: Vec<_> = plans.into_iter().filter(|(t, _)| !refused.contains(t)).collect();
    Ok((only_anchored(node, plans, &pins, &held, results), held))
}

/// On a node whose control plane it doesn't trust (`crate::hosted`), seal only to targets anchored at the sign-in
/// service (or held to be, `plan_held`): a key the plane offers for a target is only its word, so a target it invented
/// would read what's sealed (sc-10787). Elsewhere, every target as planned.
fn only_anchored(
    node: &Node,
    plans: Vec<(String, crate::pq::Plan)>,
    pins: &HashMap<String, Value>,
    held: &HeldAnchors,
    results: &mut Vec<Value>,
) -> Vec<(String, crate::pq::Plan)> {
    if !crate::hosted::untrusted(node) {
        return plans;
    }
    let anchored = |t: &str| {
        pins.get(t).and_then(crate::pq::Pin::from_value).is_some_and(|p| p.anchored.is_some())
            || held.0.iter().any(|(h, _, _)| h == t)
    };
    let (keep, unanchored): (Vec<_>, Vec<_>) = plans.into_iter().partition(|(t, _)| anchored(t));
    for (t, _) in unanchored {
        let e = crate::hosted::refuse(
            node,
            "a node's keys to seal to",
            &format!(
                "node {t} isn't anchored at the sign-in service, so its keys are only the control plane's word: \
                 nothing is sealed to it until a person confirms it there"
            ),
        );
        results.push(json!({"target": t, "ok": false, "error": e.message}));
    }
    keep
}

/// Prove each target whose post-quantum key isn't proven yet, before anything secret goes to it: a probe (a challenge,
/// sealed with both layers) through the control plane as `bundle` (so access control decides it as it does the
/// bundle), answered with a hash over this node, the target, its key and the challenge. Targets that prove themselves
/// are marked proven and kept; the rest go into `results` with why.
pub(crate) async fn prove(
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

/// Seal `plain` to a target by its plan: both layers, once the target has proven its post-quantum key.
pub(crate) fn seal_planned(target: &str, plan: &crate::pq::Plan, plain: &[u8]) -> anyhow::Result<String> {
    use crate::pq::Plan;
    match plan {
        Plan::Nested { x25519, pq, proven: true } => crate::pq::seal_nested(x25519, pq, plain),
        Plan::Nested { .. } => anyhow::bail!("node {target} hasn't proven its post-quantum key"),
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
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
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
    if !plans.is_empty() {
        // Journaled for the audit log (sc-9601): which bundle, which version, to whom, by item name only.
        let to: Vec<&String> = plans.iter().map(|(t, _)| t).collect();
        let names: Vec<&str> = p.items.iter().map(|i| i.name.as_str()).collect();
        let detail = json!({"version": p.version, "to": to, "items": names}).to_string();
        node.audit.note("send", &format!("sync:{}", p.bundle), &detail);
    }
    let plain = sealed_items(node, &p.bundle, p.version, &p.items)?;
    let mut copies = vec![];
    for (t, plan) in &plans {
        match seal_planned(t, plan, &plain) {
            Ok(sealed) => copies.push(SealedCopy { node: t.clone(), sealed }),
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
    // Signed into the audit log before it's sealed, and not sealed without a receipt (sc-9601): what the plugin hands
    // to whom, by item name. Never the content, nor a hash of it (a weak secret could be guessed from its hash).
    let names: Vec<&str> = s.items.iter().map(|i| i.name.as_str()).collect();
    let detail = json!({"items": names}).to_string();
    if let Err(why) = crate::audit::record(node, "seal", &format!("sync:{plugin}/reveal@{}", s.target), &detail).await {
        tracing::error!(target = %s.target, plugin, "refusing to seal: {why}");
        return Err(RpcError::refused(format!("{} couldn't record this in the audit log: {why}", node.name)));
    }
    let plain = reveal_plain(node, plugin, &t, &s.items)?;
    let sealed = seal_planned(&t, &plan, &plain).map_err(|e| RpcError::refused(e.to_string()))?;
    Ok(json!({"sealed": sealed}))
}

/// What a reveal seals for `target`: on a node that doesn't trust its plane, `{body, sig}`, the body naming this node,
/// the plugin, the target and the items, signed with this node's sign key (`NodeKey::sign_reveal`), since the plane
/// could seal an answer of its own to the target's public key (sc-10787); elsewhere the bare items, which nodes on older
/// builds read (sc-10830).
fn reveal_plain(node: &Node, plugin: &str, target: &str, items: &[SyncItem]) -> Result<Vec<u8>, RpcError> {
    let internal = |e: serde_json::Error| RpcError::internal(e.to_string());
    if !crate::hosted::untrusted(node) {
        return serde_json::to_vec(items).map_err(internal);
    }
    let body = serde_json::to_string(&json!({"from": node.name, "plugin": plugin, "target": target, "items": items}))
        .map_err(internal)?;
    let key = fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(node))
        .map_err(RpcError::internal)?;
    serde_json::to_vec(&json!({"body": body, "sig": key.sign_reveal(body.as_bytes())})).map_err(internal)
}

/// Open a revealed answer `source`'s node sealed for this one (`seal_for`): its items. A node that doesn't trust its
/// plane takes it only signed by `source` with a key anchored at the sign-in service; a signed answer must name this
/// node, the `plugin` asked and, where the asker knows it, `source` (sc-10787). How fresh the answer is, the asker
/// checks in the items (the 1Password source's `readAt`), since the plane could replay an older one (sc-10854).
pub(crate) async fn open_reveal(
    node: &Node,
    sealed: &str,
    source: Option<&str>,
    plugin: &str,
) -> Result<Vec<SyncItem>, String> {
    let plain = crate::pq::open(&node.identity, &node.pq_identity, sealed).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_slice(&plain).map_err(|e| e.to_string())?;
    let untrusted = crate::hosted::untrusted(node);
    let refuse = |why: String| crate::hosted::refuse(node, "a revealed answer it can't check", &why).message;
    if v.is_array() {
        if untrusted {
            return Err(refuse("it came unsigned, so who sealed it is only the control plane's word".into()));
        }
        return serde_json::from_value(v).map_err(|e| e.to_string());
    }
    let (Some(body), Some(sig)) = (v["body"].as_str(), v["sig"].as_str()) else {
        return Err("neither items nor a signed answer".into());
    };
    let b: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    if b["target"] != node.name.as_str() || b["plugin"] != plugin || source.is_some_and(|s| b["from"] != s) {
        return Err(
            "an answer sealed for another node, by another plugin, or by another source than the one asked".into()
        );
    }
    if untrusted {
        let Some(source) = source else { return Err(refuse("the asker didn't say which node it asked".into())) };
        let key = crate::secret_put::signer_key(node, source).await.map_err(refuse)?;
        fleetlayer_secrets::workload::verify_reveal(body.as_bytes(), sig, &key).map_err(refuse)?;
    }
    serde_json::from_value(b["items"].clone()).map_err(|e| e.to_string())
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

/// What a bundle's sealed copies hold: `{body, sig}`, the body naming the publishing node, the bundle, its version and
/// its items, signed with the publishing node's sign key (sc-10787). Sealing alone says nothing of who sealed it: the
/// control plane holds every node's public keys.
///
/// For now only a node that doesn't trust its plane sends this form, and every node reads both: a node on an older build
/// reads only the bare array, and a fleet runs mixed builds on every rollout (laptops update when awake, a node can roll
/// back). Remove the bare form once every node of the fleets we know of reads `{body, sig}` (sc-10830).
fn sealed_items(node: &Node, bundle: &str, version: u64, items: &[SyncItem]) -> Result<Vec<u8>, RpcError> {
    if crate::hosted::untrusted(node) {
        signed_bundle(node, bundle, version, items)
    } else {
        serde_json::to_vec(items).map_err(|e| RpcError::internal(e.to_string()))
    }
}

/// The signed form, `{body, sig}`.
fn signed_bundle(node: &Node, bundle: &str, version: u64, items: &[SyncItem]) -> Result<Vec<u8>, RpcError> {
    let body = serde_json::to_string(&json!({"from": node.name, "bundle": bundle, "version": version, "items": items}))
        .map_err(|e| RpcError::internal(e.to_string()))?;
    let key = fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(node))
        .map_err(RpcError::internal)?;
    let sig = key.sign_bundle(body.as_bytes());
    serde_json::to_vec(&json!({"body": body, "sig": sig})).map_err(|e| RpcError::internal(e.to_string()))
}

/// A delivered bundle's items, from what opened. A node that doesn't trust its control plane takes only a bundle signed
/// by its publisher with a key anchored at the sign-in service: otherwise the plane could hand it files and secrets of
/// its own, as from any node (sc-10787). Elsewhere, an unsigned copy (from a node before signatures) is taken as before.
async fn delivered_items(node: &Node, d: &SyncDeliver, opened: &[u8]) -> Result<Vec<SyncItem>, RpcError> {
    let unreadable = |e: serde_json::Error| RpcError::refused(format!("opening {}: {e}", d.bundle));
    let v: Value = serde_json::from_slice(opened).map_err(unreadable)?;
    let untrusted = crate::hosted::untrusted(node);
    if v.is_array() {
        if untrusted {
            return Err(crate::hosted::refuse(
                node,
                "an unsigned bundle",
                &format!("{} came unsigned, so that {} sent it is only the control plane's word", d.bundle, d.from),
            ));
        }
        return serde_json::from_value(v).map_err(unreadable);
    }
    let (Some(body), Some(sig)) = (v["body"].as_str(), v["sig"].as_str()) else {
        return Err(RpcError::refused(format!("opening {}: neither items nor a signed bundle", d.bundle)));
    };
    let b: Value = serde_json::from_str(body).map_err(unreadable)?;
    if b["from"] != d.from.as_str() || b["bundle"] != d.bundle.as_str() || b["version"] != d.version {
        return Err(RpcError::refused(format!(
            "{} was signed as another bundle, version or sender than the control plane delivers it as",
            d.bundle
        )));
    }
    if untrusted {
        let key = crate::secret_put::signer_key(node, &d.from).await.map_err(|why| {
            crate::hosted::refuse(node, "a bundle from a node that isn't anchored", &format!("{}: {why}", d.bundle))
        })?;
        fleetlayer_secrets::workload::verify_bundle(body.as_bytes(), sig, &key).map_err(|why| {
            crate::hosted::refuse(node, "a bundle whose signature doesn't hold", &format!("{}: {why}", d.bundle))
        })?;
        // Signed says who sent it, not that they may: only this node itself, or a node with its owner (as the sign-in
        // service shows them), publishes to it, so another person's node can't write into its skills or secrets.
        if d.from != node.name && !crate::sealed::same_owner(node).await.iter().any(|(n, _)| *n == d.from) {
            return Err(crate::hosted::refuse(
                node,
                "a bundle from another owner's node",
                &format!(
                    "{} comes from {}, which the sign-in service doesn't show with this node's owner",
                    d.bundle, d.from
                ),
            ));
        }
    }
    serde_json::from_value(b["items"].clone()).map_err(unreadable)
}

/// A bundle's entry in `applied.json`: the bundle and the node that published it (`<bundle>@<node>`).
fn applied_key(bundle: &str, from: &str) -> String {
    format!("{bundle}@{from}")
}

/// The control plane brings a sealed copy for this node.
pub async fn deliver(node: &Arc<Node>, d: SyncDeliver) -> Result<Value, RpcError> {
    // Both layers, or refused: a copy with the X25519 layer alone doesn't open.
    let opened = crate::pq::open(&node.identity, &node.pq_identity, &d.sealed)
        .map_err(|e| RpcError::refused(format!("opening {}: {e}", d.bundle)))?;
    // A probe: prove this node holds its post-quantum key, and apply nothing.
    if d.probe {
        let (c, source, target) = crate::pq::challenge_of(&opened).map_err(|e| RpcError::refused(e.to_string()))?;
        // Only a probe for this node, from the node the control plane says sent it.
        let welcomed = node.link.welcomed().await;
        if (target != node.name && welcomed.as_deref() != Some(target.as_str())) || source != d.from {
            return Err(RpcError::refused("a post-quantum probe for another node, or from another source"));
        }
        // The answer covers the names the source sealed in, and this node's own post-quantum key: it can only be made
        // by a holder of both of this node's keys, for this probe.
        return Ok(json!({"proof": crate::pq::answer(&source, &target, &node.pq_public_key, &c)}));
    }
    let items = delivered_items(node, &d, &opened).await?;
    let _guard = node.sync.lock.lock().await;
    let applied_path = state_dir(node).join("applied.json");
    let mut applied = read_map(&applied_path);
    // Kept per publisher, so one publisher's version, however high, never stops another's.
    let key = applied_key(&d.bundle, &d.from);
    if applied.get(&key).and_then(Value::as_u64).is_some_and(|v| v >= d.version) {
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
            &SyncApply { bundle: d.bundle.clone(), version: d.version, items, from: d.from.clone() },
            Duration::from_secs(60),
        )
        .await?;
    if r["applied"].as_bool() == Some(true) {
        node.audit.note("apply", &format!("sync:{}", d.bundle), &format!("from {}; version {}", d.from, d.version));
        applied.remove(&d.bundle);
        applied.insert(key, json!(d.version));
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
/// bundles the plugins forgot; an error names the plugins that couldn't (not running, or not knowing the request).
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
    applied.retain(|k, _| !forgotten.iter().any(|b| k == b || k.starts_with(&format!("{b}@"))));
    write_map(&applied_path, &applied)?;
    // Secrets people put here: their files and metadata (their values are in the registry, below).
    if crate::secret_put::forget(&node.home) {
        count += 1;
    }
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
        assert_eq!(open(&a, &sealed).unwrap(), items);
        assert!(open(&b, &sealed).is_err());
    }

    #[test]
    fn results_are_read_into_what_to_do() {
        assert_eq!(Got::of(true, None), Got::Applied);
        // Away with no post-quantum key: retried, no person needed; linked with none: a person upgrades it.
        let away = Got::of(false, Some("node m is not linked now and has no post-quantum key yet: tried again"));
        assert!(matches!(away, Got::Failed(_)) && !away.needs_person() && away.retried());
        assert!(Got::of(false, Some("node m has no post-quantum key: upgrade it")).needs_person());
        assert_eq!(Got::of(false, Some("node laptop is offline; it gets this version when it's back")), Got::Offline);
        let e = "-@laptop needs its person's approval to sync sync:file-sync/skills@server: waiting for the person to \
                 approve request ap_01JABC. Try again once they've approved it";
        assert_eq!(Got::of(false, Some(e)), Got::Approval("ap_01JABC".into()));
        let (_, action) = Got::of(false, Some(e)).explain("file-sync/skills", "server");
        assert!(action.unwrap().contains("fleetlayer admin approvals approve ap_01JABC"));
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
            bundle: "ai-auth/codex".into(),
            version,
            secret: true,
            targets: vec![ext::SyncTarget { node: target.into() }],
            items: vec![SyncItem::text("codex.json", item)],
            // Published to each target on its own: the set is both.
            all_targets: Some(vec!["laptop".into(), "server".into()]),
        };
        s.remember(&p("laptop", 1, "[]")).await;
        s.remember(&p("server", 2, "[server's]")).await;
        let laptop = s.last_for("ai-auth/codex", "laptop").await.unwrap();
        assert_eq!((laptop.version, laptop.items[0].content.as_str()), (1, "[]"));
        assert_eq!(s.last_for("ai-auth/codex", "server").await.unwrap().items[0].content, "[server's]");
        assert!(s.last_for("ai-auth/codex", "pi").await.is_none());
        // A publication to several targets is each one's latest.
        let mut both = p("laptop", 3, "[both]");
        both.targets.push(ext::SyncTarget { node: "server".into() });
        s.remember(&both).await;
        assert_eq!(s.last_for("ai-auth/codex", "server").await.unwrap().version, 3);
        // A target dropped from the set: nothing kept for it, nothing owed to it.
        s.record("ai-auth/codex", 3, &[("laptop".into(), Got::Approval("ap_1".into()))]).await;
        let mut only_server = p("server", 4, "[server's]");
        only_server.all_targets = Some(vec!["server".into()]);
        s.remember(&only_server).await;
        assert!(s.last_for("ai-auth/codex", "laptop").await.is_none());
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
        assert!(s.last_for("ai-auth/codex", "server").await.is_none());
    }

    #[test]
    fn plugins_publish_only_their_own_bundles() {
        assert!(owns("ai-auth", "ai-auth/tokens"));
        assert!(!owns("ai-auth", "other/tokens"));
        assert!(!owns("claude", "ai-auth/tokens"));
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
        let sealed = seal_planned("b", &plans[0].1, &serde_json::to_vec(&items).unwrap()).unwrap();
        assert_eq!(open(&b, &sealed).unwrap(), items);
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
        Arc::get_mut(&mut n).unwrap().workload_identity =
            issuer.map(|issuer| crate::config::IdentityConfig { issuer, ..Default::default() });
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

        // Held (a `secrets put`): matching keys plan the seal, but the anchor waits for the target's receipt, so a put
        // the control plane refuses makes no reader of this node's sealed summaries (sc-10322).
        let e_dir = tempfile::tempdir().unwrap();
        let e = with_issuer(e_dir.path(), Some(issuer.clone()));
        let mut results = vec![];
        let (plans, held) = plan_held(&e, &targets, &listed(&b.pq_public_key), &mut results).await.unwrap();
        assert_eq!((plans.len(), results.len()), (1, 0), "{results:?}");
        let anchored = || {
            let pins = read_map(&state_dir(&e).join("known-keys.json"));
            crate::pq::Pin::from_value(&pins["b"]).unwrap().anchored.is_some()
        };
        assert!(!anchored(), "not anchored before the receipt");
        assert!(crate::sealed::anchored(&e).await.is_empty());
        record_anchors(&e, held).await.unwrap();
        assert!(anchored(), "anchored once it arrived");
        // A held swap is still refused at once: refusing only narrows what this node trusts.
        let f_dir = tempfile::tempdir().unwrap();
        let f = with_issuer(f_dir.path(), Some(issuer.clone()));
        let mut results = vec![];
        let (plans, _) = plan_held(&f, &targets, &listed(&impostor), &mut results).await.unwrap();
        assert!(plans.is_empty() && results[0]["error"].as_str().unwrap().contains("names other keys"));

        // The issuer down: nothing refused, the pin unanchored (tried again next time).
        let d = with_issuer(dirs[3].path(), Some("http://127.0.0.1:9".into()));
        let mut results = vec![];
        let plans = plan(&d, &targets, &listed(&b.pq_public_key), &mut results).await.unwrap();
        assert_eq!((plans.len(), results.len()), (1, 0));
        let pins = read_map(&state_dir(&d).join("known-keys.json"));
        assert!(crate::pq::Pin::from_value(&pins["b"]).unwrap().anchored.is_none());
    }

    /// sc-10787: on a node that doesn't trust its plane, only anchored targets (or ones held to be) are sealed to.
    #[test]
    fn an_untrusted_node_seals_only_to_anchored_targets() {
        use crate::pq::{Anchor, Pin, Plan};
        let dir = tempfile::tempdir().unwrap();
        let mut node = crate::Node::for_test(dir.path());
        let plan = || Plan::Nested { x25519: "age1x".into(), pq: "age1pq".into(), proven: true };
        let anchor = Anchor { checked: 1, binding_at: 1, issuer: "https://signin".into(), key: "k".into() };
        let pin = |anchored: bool| {
            Pin {
                x25519: "age1x".into(),
                pq: Some("age1pq".into()),
                anchored: anchored.then(|| anchor.clone()),
                ..Default::default()
            }
            .to_value()
        };
        let pins =
            HashMap::from([("a".to_string(), pin(true)), ("b".to_string(), pin(false)), ("c".to_string(), pin(false))]);
        let held = HeldAnchors(vec![("c".into(), ("age1x".into(), "age1pq".into()), anchor.clone())]);
        let plans = || vec![("a".to_string(), plan()), ("b".to_string(), plan()), ("c".to_string(), plan())];
        let names = |p: &[(String, Plan)]| p.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>();
        let mut results = vec![];
        assert_eq!(
            names(&only_anchored(&node, plans(), &pins, &held, &mut results)),
            ["a", "b", "c"],
            "no control plane"
        );
        Arc::get_mut(&mut node).unwrap().control = Some(crate::config::ControlConfig {
            url: "wss://acme.fleetlayer.cloud/v1/link".into(),
            token_file: "/t".into(),
            untrusted: None,
        });
        assert_eq!(names(&only_anchored(&node, plans(), &pins, &held, &mut results)), ["a", "c"]);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["target"], "b");
        assert!(results[0]["error"].as_str().unwrap().contains("isn't anchored"), "{}", results[0]);
    }

    /// sc-10787: a bundle carries its publisher's signature; a node that doesn't trust its plane needs it, from an
    /// anchored node, and every node checks the body names what the plane delivers it as.
    #[tokio::test]
    async fn a_bundle_is_signed_and_an_untrusted_node_needs_the_signature() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let publisher = Node::for_test(d.path());
        let items = vec![SyncItem::text("SKILL.md", "hello")];
        let signed = signed_bundle(&publisher, "file-sync/skills", 3, &items).unwrap();
        let unsigned = serde_json::to_vec(&items).unwrap();
        // A trusted plane's nodes still send the bare items (older builds read only those, sc-10830); an untrusted
        // plane's sign them.
        assert_eq!(sealed_items(&publisher, "file-sync/skills", 3, &items).unwrap(), unsigned);
        let mut hosted = Node::for_test(d.path());
        Arc::get_mut(&mut hosted).unwrap().control = Some(crate::config::ControlConfig {
            url: "wss://acme.fleetlayer.cloud/v1/link".into(),
            token_file: "/t".into(),
            untrusted: None,
        });
        let sent: Value =
            serde_json::from_slice(&sealed_items(&hosted, "file-sync/skills", 3, &items).unwrap()).unwrap();
        assert!(sent["body"].is_string() && sent["sig"].is_string(), "{sent}");
        let deliver = |from: &str, version: u64| SyncDeliver {
            bundle: "file-sync/skills".into(),
            version,
            from: from.into(),
            sealed: String::new(),
            probe: false,
        };
        let r = tempfile::tempdir().unwrap();
        let mut reader = Node::for_test(r.path());
        // A trusted plane: both forms, as before; a body naming another sender or version is refused all the same.
        assert_eq!(delivered_items(&reader, &deliver("n", 3), &signed).await.unwrap(), items);
        assert_eq!(delivered_items(&reader, &deliver("n", 3), &unsigned).await.unwrap(), items);
        for wrong in [deliver("other", 3), deliver("n", 4)] {
            let e = delivered_items(&reader, &wrong, &signed).await.unwrap_err();
            assert!(e.message.contains("signed as another bundle"), "{}", e.message);
        }
        Arc::get_mut(&mut reader).unwrap().control = Some(crate::config::ControlConfig {
            url: "wss://acme.fleetlayer.cloud/v1/link".into(),
            token_file: "/t".into(),
            untrusted: None,
        });
        let e = delivered_items(&reader, &deliver("n", 3), &unsigned).await.unwrap_err();
        assert!(e.message.contains("doesn't take an unsigned bundle"), "{}", e.message);
        // Its own bundle, signed with its own key: taken.
        let own = signed_bundle(&reader, "file-sync/skills", 3, &items).unwrap();
        assert_eq!(delivered_items(&reader, &deliver("n", 3), &own).await.unwrap(), items);
        // Signed with another key in its name: refused.
        let e = delivered_items(&reader, &deliver("n", 3), &signed).await.unwrap_err();
        assert!(e.message.contains("signature doesn't hold"), "{}", e.message);
        // Signed, but by a node this one can't anchor (not linked, nothing pinned): refused.
        let e = delivered_items(&reader, &deliver("peer", 3), &signed_bundle_as(&publisher, "peer", &items)).await;
        assert!(e.unwrap_err().message.contains("a bundle from a node that isn't anchored"));
    }

    /// [`signed_bundle`], naming `from` as its publisher.
    fn signed_bundle_as(node: &Node, from: &str, items: &[SyncItem]) -> Vec<u8> {
        let body = json!({"from": from, "bundle": "file-sync/skills", "version": 3, "items": items}).to_string();
        let key = fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(node)).unwrap();
        serde_json::to_vec(&json!({"body": body, "sig": key.sign_bundle(body.as_bytes())})).unwrap()
    }

    #[test]
    fn applied_versions_are_kept_per_publisher() {
        assert_eq!(applied_key("file-sync/skills", "laptop"), "file-sync/skills@laptop");
        assert_ne!(applied_key("file-sync/skills", "laptop"), applied_key("file-sync/skills", "server"));
    }

    /// sc-10787: a reveal is signed by the revealing node on an untrusted plane, and an untrusted node needs that
    /// signature, from the node it asked; elsewhere the bare items go and are read as before.
    #[tokio::test]
    async fn a_revealed_answer_is_signed_and_checked_where_the_plane_isnt_trusted() {
        crate::test_watchdog::watch();
        let hosted = |node: &mut Arc<Node>| {
            Arc::get_mut(node).unwrap().control = Some(crate::config::ControlConfig {
                url: "wss://acme.fleetlayer.cloud/v1/link".into(),
                token_file: "/t".into(),
                untrusted: None,
            });
        };
        let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut source = Node::for_test(d1.path());
        let mut asker = Node::for_test(d2.path());
        let items = vec![SyncItem::text("answer.json", "{\"secrets\":[]}")];
        let pq =
            crate::pq::Plan::Nested { x25519: asker.public_key.clone(), pq: asker.pq_public_key.clone(), proven: true };
        let seal = |plain: &[u8]| seal_planned("n", &pq, plain).unwrap();
        // Trusted: the bare items, read as before.
        let bare = seal(&reveal_plain(&source, "1password", "n", &items).unwrap());
        assert_eq!(open_reveal(&asker, &bare, Some("n"), "1password").await.unwrap(), items);
        // Untrusted source: signed; a trusted asker reads it and checks it names it and the source asked.
        hosted(&mut source);
        let signed = seal(&reveal_plain(&source, "1password", "n", &items).unwrap());
        assert_eq!(open_reveal(&asker, &signed, Some("n"), "1password").await.unwrap(), items);
        assert!(open_reveal(&asker, &signed, Some("other"), "1password").await.unwrap_err().contains("another source"));
        assert!(open_reveal(&asker, &signed, Some("n"), "files").await.unwrap_err().contains("another plugin"));
        // Untrusted asker: refuses the bare form, and one whose source it can't anchor or doesn't know.
        hosted(&mut asker);
        assert!(open_reveal(&asker, &bare, Some("n"), "1password").await.unwrap_err().contains("unsigned"));
        assert!(open_reveal(&asker, &signed, None, "1password").await.unwrap_err().contains("didn't say which node"));
        let e = open_reveal(&asker, &signed, Some("n"), "1password").await.unwrap_err();
        assert!(e.contains("signature doesn't match"), "its own name, but another node's key: {e}");
    }
}
