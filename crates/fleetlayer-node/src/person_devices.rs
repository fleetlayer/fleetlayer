//! A person's own devices as readers of her machines' summaries (sc-10321): a node owned by a person seals each
//! summary to the devices she recorded at the sign-in service, so her phone opens her own sessions' summaries.
//!
//! The trust root is the sign-in service, as for owners ([`crate::openbao::owner_of`]), never the control plane:
//!
//! - **Whose devices:** this node's own owner, as an admin confirmed it there, and only a person (`p_…`). A node owned
//!   by a team, the organisation or nobody, or whose owner isn't known, asks for none.
//! - **Which devices:** the ones she recorded there herself, each key signed by her device's pinned approver key and
//!   confirmed with her passkey (the sign-in service checks both; the node takes its word, as for owners). A node asks with a signed request (`POST /workload/devices`, purpose `devices`, `aud`
//!   her ID), answered only to her own machines, and checks the answer is for her.
//! - **Rollback:** each answer carries her set's version, bumped on every add and removal. The newest version seen,
//!   with its set, is kept on disk (`person-devices-seen.json`): a lower version is refused, and so is the same version
//!   with another set.
//! - **Freshness:** asked again every 15 minutes, so a removed phone stops getting new summaries within 15 minutes.
//!   While the sign-in service can't be asked, the last answer serves for an hour after it was fetched, then none: a
//!   phone removed during an outage can get new summaries for up to an hour. A failed ask is tried again a minute
//!   later, not at every summary. A refusal (any other 4xx) means no devices at once.
//! - A sign-in service that doesn't know the request (404, an older release) means no devices, quietly, asked again
//!   15 minutes later.
//! - A sign-in service restored from a backup with an older version is refused until `person-devices-seen.json` (in
//!   the node's state folder) is deleted.

use std::collections::{BTreeSet, HashMap};

use fleetlayer_plane::envelope::Reader;
use fleetlayer_secrets::workload as wl;
use serde_json::{Value, json};

use crate::Node;

/// Asked again after this long (seconds).
const FRESH: i64 = 900;
/// The last answer serves this long after it was fetched while the sign-in service can't be asked (seconds).
const MAX_AGE: i64 = 3600;
/// The most devices taken for one person.
const MAX_DEVICES: usize = 10;
/// The longest recipient taken (an ML-KEM hybrid age recipient is about 2,000 characters).
const MAX_RECIPIENT: usize = 4096;

/// A person's devices as the sign-in service last told this node.
#[derive(Debug, Clone, PartialEq)]
struct Held {
    version: u64,
    recipients: BTreeSet<String>,
    /// When this node asked (Unix seconds).
    fetched: i64,
}

/// What the sign-in service answered: a version and its set, that it doesn't know the request, or a refusal.
#[derive(Debug, PartialEq)]
enum Answer {
    Devices(u64, BTreeSet<String>),
    Unknown,
    Refused(String),
}

/// How long after a failed ask before the next (seconds).
const RETRY: i64 = 60;

/// The readers this node adds for its owner's own devices: none unless its owner is a person, confirmed.
pub(crate) async fn readers(node: &Node) -> Vec<Reader> {
    if node.workload_identity.is_none() {
        return vec![];
    }
    let Ok(Some(owner)) = crate::openbao::owner_of(node, &node.name, MAX_AGE).await else { return vec![] };
    if !is_person(&owner) {
        return vec![];
    }
    match devices(node, &owner).await {
        Ok(set) => set.iter().filter_map(|r| Reader::trusted(r).ok()).collect(),
        Err(e) => {
            tracing::warn!("{owner}'s devices aren't sealed to: {e}");
            vec![]
        }
    }
}

fn is_person(owner: &str) -> bool {
    owner.starts_with("p_")
}

async fn devices(node: &Node, owner: &str) -> Result<BTreeSet<String>, String> {
    static HELD: std::sync::LazyLock<tokio::sync::Mutex<HashMap<String, Held>>> =
        std::sync::LazyLock::new(Default::default);
    static FAILED: std::sync::LazyLock<tokio::sync::Mutex<HashMap<String, (i64, String)>>> =
        std::sync::LazyLock::new(Default::default);
    let now = jiff::Timestamp::now().as_second();
    if let Some(h) = HELD.lock().await.get(owner)
        && now - h.fetched <= FRESH
    {
        return Ok(h.recipients.clone());
    }
    // Asked and failed within the last minute: the same answer as then, without asking.
    let recent = FAILED.lock().await.get(owner).filter(|(at, _)| now - at < RETRY).map(|(_, e)| e.clone());
    let got = match recent {
        Some(e) => Err(e),
        None => {
            let got = ask(node, owner).await;
            if let Err(e) = &got {
                FAILED.lock().await.insert(owner.to_string(), (now, e.clone()));
            }
            got
        }
    };
    let mut held = HELD.lock().await;
    let path = crate::sync::state_dir(node).join("person-devices-seen.json");
    let mut floors = crate::sync::read_map(&path);
    let floor = floors.get(owner).and_then(floor_of);
    let next = settle(held.get(owner), floor.as_ref(), got, now).inspect_err(|_| {
        held.remove(owner);
    });
    // Unknown there: none, remembered like an answer, so it's asked again in 15 minutes.
    let h = next?.unwrap_or(Held { version: 0, recipients: BTreeSet::new(), fetched: now });
    if h.recipients.is_empty() && h.version == 0 {
        held.insert(owner.to_string(), h);
        return Ok(BTreeSet::new());
    }
    if floor.as_ref().is_none_or(|(v, _)| h.version > *v) {
        floors.insert(owner.to_string(), json!({"version": h.version, "recipients": h.recipients}));
        crate::sync::write_map(&path, &floors).map_err(|e| format!("keeping the newest set seen: {e}"))?;
    }
    held.insert(owner.to_string(), h.clone());
    Ok(h.recipients)
}

fn floor_of(v: &Value) -> Option<(u64, BTreeSet<String>)> {
    let version = v["version"].as_u64()?;
    let set = v["recipients"].as_array()?.iter().filter_map(|r| r.as_str().map(str::to_string)).collect();
    Some((version, set))
}

/// What an answer (or a failed ask) means, given the last answer and the newest version kept on disk: Some(set) to
/// seal to, None for no devices (the sign-in service doesn't know the request), or why none can be trusted.
fn settle(
    prev: Option<&Held>,
    floor: Option<&(u64, BTreeSet<String>)>,
    got: Result<Answer, String>,
    now: i64,
) -> Result<Option<Held>, String> {
    match got {
        Ok(Answer::Unknown) => Ok(None),
        Ok(Answer::Refused(e)) => Err(e),
        Ok(Answer::Devices(version, recipients)) => {
            if let Some((v, set)) = floor {
                if version < *v {
                    return Err("the sign-in service named an older set of devices than it did before: refused".into());
                }
                if version == *v && recipients != *set {
                    return Err("the sign-in service named another set of devices under the same version: refused".into());
                }
            }
            Ok(Some(Held { version, recipients, fetched: now }))
        }
        Err(e) => match prev {
            Some(p) if now - p.fetched <= MAX_AGE => Ok(Some(p.clone())),
            _ => Err(format!("they can't be checked at the sign-in service: {e}")),
        },
    }
}

async fn ask(node: &Node, owner: &str) -> Result<Answer, String> {
    let issuer = crate::openbao::issuer(node)?;
    let key = wl::NodeKey::load_or_create(&crate::openbao::key_path(node))?;
    let req = wl::Request {
        purpose: "devices".into(),
        node: node.name.clone(),
        kid: key.fingerprint(),
        aud: owner.to_string(),
        iat: jiff::Timestamp::now().as_second(),
        nonce: wl::nonce(),
        public_key: None,
        approval: None,
    };
    let (status, v) = crate::openbao::post_answer(&format!("{issuer}/workload/devices"), &key, &req).await?;
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(Answer::Unknown);
    }
    let why = || v["error"].as_str().unwrap_or("no reason given").to_string();
    if status.is_client_error() {
        return Ok(Answer::Refused(format!("the sign-in service refused ({status}): {}", why())));
    }
    if !status.is_success() {
        return Err(format!("the sign-in service failed ({status}): {}", why()));
    }
    read_answer(&v, owner).or_else(|e| Ok(Answer::Refused(e)))
}

/// An answer's version and recipients, checked: for the person asked about, a version, at most [`MAX_DEVICES`]
/// post-quantum age recipients of a sane length.
fn read_answer(v: &Value, owner: &str) -> Result<Answer, String> {
    if v["owner"].as_str() != Some(owner) {
        return Err("the sign-in service answered for someone else".into());
    }
    let version = v["version"].as_u64().ok_or("the answer has no version")?;
    let list = v["devices"].as_array().ok_or("the answer has no devices")?;
    if list.len() > MAX_DEVICES {
        return Err(format!("the answer lists {} devices, more than {MAX_DEVICES}", list.len()));
    }
    let mut set = BTreeSet::new();
    for d in list {
        let r = d["recipient"].as_str().ok_or("a device has no key")?;
        if !r.starts_with("age1pq1") || r.len() > MAX_RECIPIENT || Reader::trusted(r).is_err() {
            return Err("a device's key isn't a post-quantum age recipient".into());
        }
        set.insert(r.to_string());
    }
    Ok(Answer::Devices(version, set))
}

#[cfg(test)]
#[path = "person_devices_tests.rs"]
mod tests;
