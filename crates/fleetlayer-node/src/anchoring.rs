//! Which other nodes' sealing keys this node has anchored at the sign-in service (sc-10511), for `fleetlayer identity
//! status` and the `node.status` reading, so an admin can see before switching on `sealed_names` which nodes can name
//! which sessions: while names are sealed, a node seals a session's name only to a node it anchored, and refuses the
//! send otherwise (`sealed_names::seal`).
//!
//! Read from the pins (`known-keys.json`) against the nodes the control plane lists. The list only says which nodes to
//! show: what counts as anchored is the pin's own record, never the plane's word.
//!
//! [`run`] anchors every node the fleet lists (sc-9685), every ten minutes, without waiting for a secret to be sealed
//! to it: it asks the sign-in service for each unanchored node's binding and applies [`crate::pq::anchor_listed`], so a
//! node is pinned only with keys the sign-in service vouches for, and an existing pin is never changed.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::Node;
use crate::pq::Pin;

/// How old the plane's fleet answer may be for this view: it changes only when a node joins or leaves.
const FLEET_AGE: Duration = Duration::from_secs(600);
/// How often every listed node is checked at the sign-in service.
const EVERY: Duration = Duration::from_secs(600);
/// How long without a complete pass before the heartbeat says so.
const STALE_AFTER: i64 = 2 * 3600;
/// When the last complete pass ended (Unix seconds; 0 before the first), and when the loop started.
static LAST_PASS: AtomicI64 = AtomicI64::new(0);
static STARTED: AtomicI64 = AtomicI64::new(0);
/// Why each listed node the last pass looked at isn't anchored, by name: for `fleetlayer identity status`.
static WHY: std::sync::Mutex<Option<HashMap<String, String>>> = std::sync::Mutex::new(None);
/// Since when (Unix seconds) the sign-in service hasn't answered for each node that keeps failing, by name. One node
/// failing is named on its own: it doesn't make the whole check read as stale (8 Dec 2026, one node's lookup failing
/// every pass on every node turned each heartbeat red as "hasn't checked the fleet's nodes").
static FAILING: std::sync::Mutex<Option<HashMap<String, i64>>> = std::sync::Mutex::new(None);
/// Whether the last pass's lookups were refused because this node's own key isn't confirmed at the sign-in service:
/// then no lookup can work, and the heartbeat says what to do instead of naming the nodes it looked up.
static OWN_UNCONFIRMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The sign-in service's last refusal to list this node's unconfirmed key for an admin (a full list answers 429), until
/// it lists it again: the node's health says so at once, since no admin will see it waiting (hosted audit, sc-11713).
static ENROL_REFUSED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Where an admin confirms this node's key: the sign-in service's list of nodes waiting.
static CONFIRM_AT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// The sign-in service's words when it refuses a node whose key no admin has confirmed (plugins/signin/src/workload.rs;
/// a test below keeps the two in step).
const NOT_CONFIRMED: &str = "this node's key isn't confirmed here";

fn now_s() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Anchor every node the fleet lists, for the node's life: a pass soon after it starts, then every ten minutes. Nothing
/// without an identity issuer in node.yaml.
pub async fn run(node: Arc<Node>) {
    if node.workload_identity.is_none() || node.control.is_none() {
        return;
    }
    STARTED.store(now_s(), Ordering::Relaxed);
    if let Some(w) = &node.workload_identity {
        let _ = CONFIRM_AT.set(format!("{}/workload/confirm", w.issuer.trim_end_matches('/')));
    }
    tokio::time::sleep(Duration::from_secs(30)).await;
    loop {
        match pass(&node).await {
            Ok(n) if n > 0 => tracing::info!(anchored = n, "anchored nodes the fleet lists at the sign-in service"),
            Ok(_) => {}
            Err(e) => tracing::info!("anchoring the fleet's nodes: {e}; tried again in ten minutes"),
        }
        tokio::time::sleep(EVERY).await;
    }
}

/// One pass: each listed node that isn't anchored or refused yet, checked at the sign-in service (eight at a time,
/// five seconds each), then the rule applied to the pins as they are then, under the sync lock, so a seal that pinned
/// a node meanwhile is anchored by its own keys, never replaced. How many were anchored; an error when the fleet
/// couldn't be listed (the heartbeat then counts the pass as not done) or a check didn't answer (the pass still
/// counts, and the nodes that keep failing are named by the heartbeat on their own).
async fn pass(node: &Node) -> Result<usize, String> {
    use futures::StreamExt;
    let issuer = node.workload_identity.as_ref().ok_or("no identity issuer")?.issuer.trim_end_matches('/').to_string();
    let peer = node.link.peer().await.ok_or("not linked to a control plane")?;
    let offered = crate::sync::offered_keys(&peer).await.map_err(|e| e.message)?;
    let pins_path = crate::sync::state_dir(node).join("known-keys.json");
    let todo: Vec<String> = {
        let _guard = node.sync.lock.lock().await;
        let pins = crate::sync::read_map(&pins_path);
        let mut v: Vec<String> = offered
            .keys()
            .filter(|t| **t != node.name)
            .filter(|t| {
                !pins.get(*t).and_then(Pin::from_value).is_some_and(|p| p.anchored.is_some() || p.refused.is_some())
            })
            .cloned()
            .collect();
        v.sort();
        v
    };
    let fetched: Vec<_> = futures::stream::iter(todo.clone())
        .map(|t| async move { crate::openbao::verified_binding(node, &t).await })
        .buffered(8)
        .collect()
        .await;
    let mut why = HashMap::new();
    let mut failed = vec![];
    let mut anchored = 0;
    let mut own_unconfirmed = false;
    {
        let _guard = node.sync.lock.lock().await;
        let mut pins = crate::sync::read_map(&pins_path);
        let now = now_s();
        for (t, got) in todo.iter().zip(fetched) {
            let binding = match got {
                Ok(b) => b,
                Err(e) => {
                    own_unconfirmed |= e.contains(NOT_CONFIRMED);
                    why.insert(t.clone(), format!("the sign-in service didn't answer: {e}"));
                    failed.push(t.clone());
                    continue;
                }
            };
            match crate::pq::anchor_listed(&mut pins, t, &offered[t], binding.as_ref(), &issuer, now) {
                crate::pq::Listed::Anchored => {
                    tracing::info!(target = %t, "anchored a node's sealing keys at the sign-in service");
                    anchored += 1;
                }
                crate::pq::Listed::Refused(w) => {
                    tracing::error!(target = %t, "refusing its keys, from now on: {w}");
                    why.insert(t.clone(), w);
                }
                crate::pq::Listed::Left(w) => {
                    why.insert(t.clone(), w);
                }
                crate::pq::Listed::Settled => {}
            }
        }
        crate::sync::write_map(&pins_path, &pins).map_err(|e| e.to_string())?;
    }
    *WHY.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
    let now = now_s();
    note_failures(&failed, now);
    OWN_UNCONFIRMED.store(own_unconfirmed, Ordering::Relaxed);
    // Its own key isn't confirmed: ask (again), so it waits on the sign-in service's list for an admin, rather than
    // until someone runs `fleetlayer identity enrol` and opens a link in time (sc-11680). Asking again only keeps the
    // same request waiting.
    if own_unconfirmed {
        let refused = match crate::openbao::enrol(node).await {
            Ok(v) if v["pinned"] == true => None,
            Ok(v) => {
                tracing::info!(at = %v["confirmUrl"], "this node's key waits for an admin to confirm it");
                None
            }
            // Refused (a full list, a rate limit): said in the node's health. Not answering is the pass's own problem.
            Err(e) if e.contains("refused (") => {
                tracing::warn!("asking the sign-in service to confirm this node's key: {e}");
                Some(e)
            }
            Err(e) => {
                tracing::info!("asking the sign-in service to confirm this node's key: {e}");
                None
            }
        };
        *ENROL_REFUSED.lock().unwrap_or_else(|e| e.into_inner()) = refused;
    } else {
        *ENROL_REFUSED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    // Every lookup failing means the sign-in service itself isn't answering (unless it's refusing this node's own
    // key): the pass doesn't count, so the heartbeat asks whether the service is reachable instead of naming every node.
    if pass_counts(todo.len(), failed.len(), own_unconfirmed) {
        LAST_PASS.store(now, Ordering::Relaxed);
    }
    if !failed.is_empty() {
        return Err(format!("the sign-in service didn't answer for {}", failed.join(", ")));
    }
    Ok(anchored)
}

/// Keeps [`FAILING`]: a node that failed this pass keeps the time it first failed; one that answered, or wasn't looked
/// up (anchored, refused, gone from the fleet), is forgotten.
fn note_failures(failed: &[String], now: i64) {
    let mut guard = FAILING.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    map.retain(|t, _| failed.contains(t));
    for t in failed {
        map.entry(t.clone()).or_insert(now);
    }
}

/// Whether a pass that looked up `looked` nodes, of which `failed` didn't answer, counts as done for the heartbeat.
fn pass_counts(looked: usize, failed: usize, own_unconfirmed: bool) -> bool {
    own_unconfirmed || failed < looked || looked == 0
}

/// Names for a message: the first five, then how many more.
fn some_names(names: &[String]) -> String {
    match names.len() {
        0..=5 => names.join(", "),
        n => format!("{} and {} more", names[..5].join(", "), n - 5),
    }
}

/// The nodes the sign-in service hasn't answered for since longer than [`STALE_AFTER`], with the longest wait in
/// minutes, or None.
fn failing_long(now: i64) -> Option<(Vec<String>, i64)> {
    let guard = FAILING.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.as_ref()?;
    let mut names: Vec<String> =
        map.iter().filter(|(_, since)| now - **since > STALE_AFTER).map(|(t, _)| t.clone()).collect();
    if names.is_empty() {
        return None;
    }
    names.sort();
    let longest = names.iter().filter_map(|t| map.get(t)).map(|since| now - since).max().unwrap_or(0);
    Some((names, longest / 60))
}

/// The heartbeat's problem when no pass has completed for two hours (the sign-in service or the plane unreachable,
/// or the loop stopped).
pub fn problem() -> Option<String> {
    let started = STARTED.load(Ordering::Relaxed);
    if started == 0 {
        return None;
    }
    if OWN_UNCONFIRMED.load(Ordering::Relaxed)
        && let Some(e) = ENROL_REFUSED.lock().unwrap_or_else(|e| e.into_inner()).clone()
    {
        return Some(refused_words(&e));
    }
    let now = now_s();
    let since = LAST_PASS.load(Ordering::Relaxed).max(started);
    let late = now - since;
    if late <= STALE_AFTER {
        return failing_long(now).map(|(names, minutes)| {
            if OWN_UNCONFIRMED.load(Ordering::Relaxed) {
                return format!(
                    "Waiting {minutes} min for an admin to confirm this node's key at {}. Until then it can't check \
                     other nodes there.",
                    CONFIRM_AT.get().map_or("the sign-in service", String::as_str)
                );
            }
            format!(
                "the sign-in service hasn't answered for {} for {minutes} minutes, so {} anchored here (the other \
                 nodes are checked; `fleetlayer identity status` says why)",
                some_names(&names),
                if names.len() == 1 { "it isn't" } else { "they aren't" }
            )
        });
    }
    (late > STALE_AFTER).then(|| {
        format!(
            "this node hasn't checked the fleet's nodes at the sign-in service for {} minutes, so new nodes aren't \
             anchored (anchoring.rs; is the sign-in service reachable?)",
            late / 60
        )
    })
}

/// What the node's health says while the sign-in service won't list its key for an admin to confirm.
fn refused_words(e: &str) -> String {
    format!(
        "The sign-in service won't list this node's key for an admin to confirm ({e}), so no admin sees it waiting. \
         This node asks again on every pass; an admin's list of waiting nodes says how many requests fill it, and each \
         lapses a day after it was made."
    )
}

/// Where one other node stands.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Its keys checked against its binding at the sign-in service, at this time (Unix seconds).
    Anchored(i64),
    /// The sign-in service's binding named other keys: refused until a person removes the pin.
    Refused(String),
    /// Its keys pinned (something was sealed to it), but not anchored: no binding at the sign-in service yet, or not
    /// checked yet.
    Pinned,
    /// Never pinned here: not anchored yet (no binding at the sign-in service, or not checked yet).
    NotPinned,
    /// The plane lists it with no post-quantum key: it hasn't linked since keys arrived.
    NoKey,
}

impl State {
    fn word(&self) -> &'static str {
        match self {
            State::Anchored(_) => "anchored",
            State::Refused(_) => "refused",
            State::Pinned => "pinned",
            State::NotPinned => "not_pinned",
            State::NoKey => "no_key",
        }
    }
}

/// Each other node, by name, with where it stands: every node the fleet lists (`nodes[].name` of a `link/fleet`
/// answer) and every node pinned here, without this node itself.
pub fn states(own: &str, fleet: Option<&Value>, pins: &HashMap<String, Value>) -> Vec<(String, State)> {
    let mut listed: HashMap<String, bool> = HashMap::new();
    for n in fleet.and_then(|f| f["nodes"].as_array()).into_iter().flatten() {
        if let Some(name) = n["name"].as_str() {
            listed.insert(name.to_string(), n["pqPublicKey"].as_str().is_some_and(|k| !k.is_empty()));
        }
    }
    let mut names: Vec<&String> = listed.keys().chain(pins.keys()).filter(|n| *n != own).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            let pin = pins.get(name).and_then(Pin::from_value);
            let state = match pin {
                Some(Pin { refused: Some(r), .. }) => State::Refused(r.why),
                Some(Pin { anchored: Some(a), pq: Some(_), .. }) => State::Anchored(a.checked),
                Some(_) => State::Pinned,
                None if listed.get(name) == Some(&false) => State::NoKey,
                None => State::NotPinned,
            };
            (name.clone(), state)
        })
        .collect()
}

/// The `anchoring` part of `node/identity_status`: each other node with its state, and whether this node anchors at
/// all (an identity issuer in node.yaml) and could list the fleet.
pub async fn detail(node: &Node) -> Value {
    let (list, listed) = current(node).await;
    let nodes: Vec<Value> = list
        .iter()
        .map(|(name, s)| {
            let mut v = json!({"node": name, "state": s.word()});
            match s {
                State::Anchored(at) => v["checked"] = json!(at),
                State::Refused(why) => v["why"] = json!(why),
                _ => {
                    if let Some(w) = WHY.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(name)) {
                        v["why"] = json!(w);
                    }
                }
            }
            v
        })
        .collect();
    json!({"issuer": node.workload_identity.is_some(), "fleetListed": listed, "nodes": nodes})
}

/// The `anchoring` part of the `node.status` reading: the names it anchored and the names it didn't, for the fleet-wide
/// view (`fleetlayer identity status --fleet`).
pub async fn summary(node: &Node) -> Value {
    let (list, listed) = current(node).await;
    let (anchored, missing): (Vec<_>, Vec<_>) = list.into_iter().partition(|(_, s)| matches!(s, State::Anchored(_)));
    let names = |l: Vec<(String, State)>| l.into_iter().map(|(n, _)| n).collect::<Vec<_>>();
    json!({"issuer": node.workload_identity.is_some(), "fleetListed": listed,
           "anchored": names(anchored), "missing": names(missing)})
}

async fn current(node: &Node) -> (Vec<(String, State)>, bool) {
    let fleet = crate::sealed::fleet_within(node, FLEET_AGE).await;
    let pins = {
        let _guard = node.sync.lock.lock().await;
        crate::sync::read_map(&crate::sync::state_dir(node).join("known-keys.json"))
    };
    (states(&node.name, fleet.as_ref(), &pins), fleet.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_that_keeps_failing_is_named_after_two_hours_and_forgotten_once_it_answers() {
        note_failures(&["b".to_string()], 1_000);
        assert_eq!(failing_long(1_000 + STALE_AFTER), None);
        note_failures(&["b".to_string()], 1_000 + STALE_AFTER);
        assert_eq!(failing_long(1_001 + STALE_AFTER), Some((vec!["b".to_string()], (STALE_AFTER + 1) / 60)));
        note_failures(&[], 1_002 + STALE_AFTER);
        assert_eq!(failing_long(1_003 + STALE_AFTER), None);
    }

    /// A refused ask to be listed for an admin is the node's health problem at once (hosted audit, sc-11713).
    #[test]
    fn a_refused_enrolment_says_so() {
        let w = refused_words("the sign-in service refused (429 Too Many Requests): too many nodes are waiting");
        assert!(w.contains("429") && w.contains("no admin sees it waiting"), "{w}");
    }

    #[test]
    fn a_pass_where_every_lookup_failed_doesnt_count_unless_this_nodes_key_is_unconfirmed() {
        assert!(pass_counts(0, 0, false));
        assert!(pass_counts(3, 1, false));
        assert!(!pass_counts(3, 3, false), "the sign-in service isn't answering at all");
        assert!(pass_counts(1, 1, true));
    }

    #[test]
    fn a_long_list_of_names_is_cut_to_five() {
        let names: Vec<String> = (1..=8).map(|i| format!("n{i}")).collect();
        assert_eq!(some_names(&names[..2]), "n1, n2");
        assert_eq!(some_names(&names), "n1, n2, n3, n4, n5 and 3 more");
    }

    #[test]
    fn the_sign_in_service_still_refuses_an_unconfirmed_node_in_these_words() {
        assert!(include_str!("../../../plugins/signin/src/workload.rs").contains(NOT_CONFIRMED));
    }
    use crate::pq::{Anchor, Refused};

    fn pin(anchored: bool, refused: bool) -> Value {
        Pin {
            x25519: "age1x".into(),
            pq: Some("age1pq1y".into()),
            anchored: anchored.then(|| Anchor {
                checked: 7,
                binding_at: 1,
                issuer: "https://s".into(),
                key: "k".into(),
            }),
            refused: refused.then(|| Refused { at: 2, why: "other keys".into() }),
            ..Default::default()
        }
        .to_value()
    }

    #[test]
    fn every_listed_and_pinned_node_but_itself_with_where_it_stands() {
        let fleet = json!({"nodes": [
            {"name": "home", "pqPublicKey": "age1pq1h"},
            {"name": "laptop", "pqPublicKey": "age1pq1l"},
            {"name": "build", "pqPublicKey": "age1pq1b"},
            {"name": "fresh"},
            {"name": "phone", "pqPublicKey": "age1pq1p"},
        ]});
        let pins: HashMap<String, Value> = [
            ("laptop".to_string(), pin(true, false)),
            ("build".to_string(), pin(false, false)),
            ("old".to_string(), pin(true, true)),
            // A pin from before post-quantum keys: the X25519 key alone is never anchored.
            ("phone".to_string(), json!("age1x")),
        ]
        .into();
        let got = states("home", Some(&fleet), &pins);
        assert_eq!(
            got,
            vec![
                ("build".into(), State::Pinned),
                ("fresh".into(), State::NoKey),
                ("laptop".into(), State::Anchored(7)),
                ("old".into(), State::Refused("other keys".into())),
                ("phone".into(), State::Pinned),
            ]
        );
    }

    #[test]
    fn without_the_fleet_the_pins_alone_and_a_listed_node_never_sealed_to() {
        let pins: HashMap<String, Value> = [("laptop".to_string(), pin(true, false))].into();
        assert_eq!(states("home", None, &pins), vec![("laptop".into(), State::Anchored(7))]);
        let fleet = json!({"nodes": [{"name": "build", "pqPublicKey": "age1pq1b"}]});
        assert_eq!(
            states("home", Some(&fleet), &HashMap::new()),
            vec![("build".into(), State::NotPinned)],
            "listed, with keys, nothing sealed to it yet"
        );
    }
}
