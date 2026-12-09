//! The plane's admin devices as readers of what this node seals (sc-9683): a summary sealed while `sealed_summaries`
//! is on opens on the phone and Mac apps of the plane's admins, not only on nodes.
//!
//! A device counts only through its binding (`GET /v1/seal-keys`): its sealing key signed by one of the admins of the
//! plane root this node's Unix user pinned (`fleetlayer plane root show --root fr_…`, in
//! `~/.config/fleetlayer/plane-roots.json`), the chain checked from version 1 against that pin, and never older than
//! a binding this node has already seen from the same admin (kept in `seal-key-newest.json` in its state folder), so
//! a control plane can't add a key of its own or bring back one its owner replaced. The node keeps how far it has
//! checked the root's chain (`plane-root-seen.json`): a plane can't hide an admin's removal from it by serving an
//! older chain, and once it has used a root it picks its pin by that root, never by an address the plane can move it
//! to. With no pin for this plane, or when the plane can't be asked and nothing learnt in the last 15 minutes,
//! summaries go to nodes only, as before.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fleetlayer_plane::envelope::{Binding, Reader};
use fleetlayer_plane::root::{self, State, Version};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Node;

/// How long the devices learnt are used before asking again.
const FRESH: Duration = Duration::from_secs(300);
/// How long they're still used when the plane can't be asked.
const STALE_OK: Duration = Duration::from_secs(900);
/// How long after a failed attempt before the next.
const RETRY: Duration = Duration::from_secs(60);
/// The most a reply may be.
const MAX_BODY: usize = 1 << 20;

/// A pin as the command line keeps it (`fleetlayer plane root show`), or how far this node has checked the chain
/// itself: only what the check needs.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Pin {
    root: String,
    version: u64,
    hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    url: String,
}

#[derive(Default)]
struct Learnt {
    at: Option<Instant>,
    tried: Option<Instant>,
    readers: Vec<Reader>,
    /// Why there are none, said once until it changes.
    told: Option<String>,
}

static LEARNT: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, Learnt>>> =
    std::sync::LazyLock::new(Default::default);
/// One refresh at a time; a summary sealed meanwhile uses what was learnt before.
static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The admin devices to seal to besides the nodes: none when this node pinned no root for its plane.
pub(crate) async fn readers(node: &Node) -> Vec<Reader> {
    let cached = |node: &Node| {
        let mut all = LEARNT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let l = all.entry(node.home.clone()).or_default();
        if l.at.is_some_and(|at| at.elapsed() >= STALE_OK) {
            l.readers.clear();
            l.at = None;
        }
        let due = l.at.is_none_or(|at| at.elapsed() >= FRESH) && l.tried.is_none_or(|t| t.elapsed() >= RETRY);
        (l.readers.clone(), due)
    };
    let (readers, due) = cached(node);
    if !due {
        return readers;
    }
    let Ok(_one) = REFRESH.try_lock() else { return readers };
    // Another refresh may have finished between the look and the lock.
    let (readers, due) = cached(node);
    if !due {
        return readers;
    }
    let learnt = learn(node, &pin_places(&node.home)).await;
    let mut all = LEARNT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let l = all.entry(node.home.clone()).or_default();
    l.tried = Some(Instant::now());
    match learnt {
        Ok(readers) => {
            l.at = Some(Instant::now());
            l.readers = readers;
            l.told = None;
        }
        Err(Failed { why, chain }) => {
            if l.told.as_deref() != Some(why.as_str()) {
                if chain {
                    tracing::warn!("the fleet key doesn't check out, so summaries aren't sealed to its devices: {why}");
                } else {
                    tracing::info!("summaries are sealed to nodes only, not the control plane's admin devices: {why}");
                }
                l.told = Some(why);
            }
        }
    }
    l.readers.clone()
}

/// Why no devices were learnt; `chain` when the plane's root failed its checks (a plane that may have been taken over).
struct Failed {
    why: String,
    chain: bool,
}

impl From<String> for Failed {
    fn from(why: String) -> Failed {
        Failed { why, chain: false }
    }
}

impl From<&str> for Failed {
    fn from(why: &str) -> Failed {
        Failed { why: why.to_string(), chain: false }
    }
}

fn bad_root(why: String) -> Failed {
    Failed { why, chain: true }
}

async fn learn(node: &Node, places: &[PathBuf]) -> Result<Vec<Reader>, Failed> {
    let (states, client, base) = checked_root(node, places).await?;
    let s = states.last().ok_or("there's no fleet key yet")?;
    let state = crate::sync::state_dir(node);
    let keys = get(&client, &format!("{base}/v1/seal-keys")).await?;
    let bindings: Vec<Binding> = serde_json::from_value(keys["bindings"].clone())
        .map_err(|e| format!("the control plane's sealing keys: {e}"))?;
    let newest_path = state.join("seal-key-newest.json");
    let mut newest: BTreeMap<String, i64> = read_json(&newest_path)?.unwrap_or_default();
    let before = newest.clone();
    let readers = admit(s, &bindings, &mut newest);
    if newest != before {
        write_json(&newest_path, &newest)?;
    }
    Ok(readers)
}

/// The plane root this node's user pinned for its plane, checked from version 1 against that pin and against how far
/// this node has checked it before: its state after each version, oldest first, the last the root now. Signed
/// policies are checked against it too (`crate::session_rules`), each against the root version it names.
pub(crate) async fn root_states(node: &Node) -> Result<Vec<State>, String> {
    checked_root(node, &pin_places(&node.home)).await.map(|(s, ..)| s).map_err(|f| f.why)
}

/// Whether this node's user pinned a root for the plane node.yaml names: it can check what the plane's admins sign.
pub(crate) fn pinned(node: &Node) -> bool {
    let Some(first) = node.control.as_ref().and_then(|c| base_of(&c.url)) else { return false };
    read_pins(&pin_places(&node.home)).is_ok_and(|(_, pins)| pin_at(&pins, &first).is_some())
}

async fn checked_root(node: &Node, places: &[PathBuf]) -> Result<(Vec<State>, reqwest::Client, String), Failed> {
    let link = match node.link.url().await {
        Some(u) => u,
        None => node.control.as_ref().map(|c| c.url.clone()).ok_or("this node has no control plane")?,
    };
    let base = base_of(&link).ok_or("its control plane's address isn't one to ask")?;
    let state = crate::sync::state_dir(node);
    let seen_path = state.join("plane-root-seen.json");
    let mut seen: Option<Pin> = read_json(&seen_path)?;
    let (pins_at, pins) = read_pins(places)?;
    // Once a root was used, its pin is found by that root; before, by the address node.yaml names, never one the plane
    // moved the node to. A person who re-pinned that address to another root (the plane was replaced) is followed.
    let first = node.control.as_ref().and_then(|c| base_of(&c.url)).unwrap_or_else(|| base.clone());
    let at_first = pin_at(&pins, &first);
    if let (Some(s), Some(p)) = (&seen, at_first)
        && p.root != s.root
    {
        tracing::info!(old = %s.root, new = %p.root, "this node's user re-pinned its control plane to another fleet \
            key: following it");
        seen = None;
    }
    let pin = match &seen {
        Some(s) => pins.values().find(|p| p.root == s.root),
        None => at_first,
    }
    .ok_or_else(|| {
        format!(
            "no fleet key is pinned for {first} in {} (fleetlayer plane root show --url {first} --root fr_…, as this \
             node's user; this node last used root {}, kept in {})",
            pins_at.display(),
            seen.as_ref().map_or("none", |s| s.root.as_str()),
            seen_path.display()
        )
    })?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let chain = get(&client, &format!("{base}/.well-known/fleetlayer-plane-root")).await?;
    let versions: Vec<Version> =
        serde_json::from_value(chain["versions"].clone()).map_err(|e| format!("the fleet key: {e}"))?;
    let now = jiff::Timestamp::now().as_second();
    let states = fleetlayer_plane::chain::root_states(&versions, Some(&pin.root), now).map_err(bad_root)?;
    let s = states.last().ok_or("there's no fleet key yet")?.clone();
    root::check_pin((&pin.root, pin.version, &pin.hash), &versions, &s).map_err(bad_root)?;
    if let Some(seen) = &seen {
        root::check_pin((&seen.root, seen.version, &seen.hash), &versions, &s).map_err(bad_root)?;
    }
    let mark = Pin { root: s.root.clone(), version: s.version, hash: s.hash.clone(), url: String::new() };
    // The root's head only as the key log's newest root version (`crate::key_log`), so this node sees the root everyone
    // else sees and learns of an admin removed in a version the plane holds back; the versions before it are bound to
    // it by their hashes. One it took before is checked again each time, and stops counting once a newer one has
    // been logged for longer than the log's lag.
    let head = crate::key_log::Record {
        kind: fleetlayer_tlog::key_leaf::Kind::Root.name().into(),
        subject: s.root.clone(),
        seq: s.version,
        hash: s.hash.clone(),
        held: seen.as_ref() == Some(&mark),
    };
    crate::key_log::prove(node, &s, vec![head]).await.map_err(|why| format!("the plane's root: {why}"))?;
    if seen.as_ref() != Some(&mark) {
        write_json(&seen_path, &mark)?;
    }
    Ok((states, client, base))
}

/// One reader per admin of the root: its binding with the latest `at` among those that check out, never older than
/// the newest seen from that admin before (which it moves on). Two at the same moment: the one whose key sorts first.
fn admit(s: &State, bindings: &[Binding], newest: &mut BTreeMap<String, i64>) -> Vec<Reader> {
    let mut best: BTreeMap<String, (i64, String, Reader)> = BTreeMap::new();
    for b in bindings {
        let Some(admin) = s.admins.iter().find(|a| a.kid == b.signer.kid) else { continue };
        match b.check_newer(&s.root, admin, newest.get(&admin.kid).copied()) {
            Ok(r) => {
                let later =
                    best.get(&admin.kid).is_none_or(|(at, key, _)| b.at > *at || (b.at == *at && b.recipient < *key));
                if later {
                    best.insert(admin.kid.clone(), (b.at, b.recipient.clone(), r));
                }
            }
            Err(e) => tracing::warn!(admin = %admin.kid, "a sealing key the control plane serves isn't used: {e}"),
        }
    }
    let mut out: Vec<Reader> = vec![];
    for (kid, (at, _, r)) in best {
        newest.insert(kid, at);
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// Where the command line keeps its pins: `$XDG_CONFIG_HOME/fleetlayer`, else `~/.config/fleetlayer`.
fn pin_places(home: &Path) -> Vec<PathBuf> {
    let mut places: Vec<PathBuf> = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).into_iter().collect();
    places.push(home.join(".config"));
    places.into_iter().map(|d| d.join("fleetlayer").join("plane-roots.json")).collect()
}

/// The first of `paths` that has pins, with its path.
fn read_pins(paths: &[PathBuf]) -> Result<(PathBuf, BTreeMap<String, Pin>), String> {
    for path in paths {
        if let Some(pins) = read_json(path)? {
            return Ok((path.clone(), pins));
        }
    }
    Ok((paths.last().cloned().unwrap_or_default(), BTreeMap::new()))
}

/// A JSON file: None when it isn't there, an error when it can't be read (never taken as empty, which would forget
/// what it keeps).
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).map(Some).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn write_json<T: Serialize>(path: &Path, v: &T) -> Result<(), String> {
    let text = serde_json::to_string(v).map_err(|e| e.to_string())?;
    fleetlayer_secrets::write::atomic(path, &text).map_err(|e| format!("can't keep {}: {e}", path.display()))
}

/// The pin made at the control plane's address, compared as the command line does.
fn pin_at<'a>(pins: &'a BTreeMap<String, Pin>, base: &str) -> Option<&'a Pin> {
    let key = address_key(base);
    pins.values().find(|p| !p.url.is_empty() && address_key(&p.url) == key)
}

fn address_key(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(u) => u.as_str().trim_end_matches('/').to_string(),
        Err(_) => url.trim_end_matches('/').to_ascii_lowercase(),
    }
}

/// The control plane's address from its link URL, keeping a path it's served under: `wss://h/fleet/v1/link` →
/// `https://h/fleet`.
pub(crate) fn base_of(link: &str) -> Option<String> {
    let (scheme, rest) = link.split_once("://")?;
    let scheme = match scheme {
        "wss" | "https" => "https",
        "ws" | "http" => "http",
        _ => return None,
    };
    let rest = rest.split(['?', '#']).next()?.trim_end_matches('/');
    let rest = rest.strip_suffix("/v1/link").unwrap_or(rest);
    (!rest.is_empty()).then(|| format!("{scheme}://{rest}"))
}

async fn get(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let mut r = client.get(url).send().await.map_err(|e| format!("{url}: {e}"))?;
    if !r.status().is_success() {
        return Err(format!("{url}: {}", r.status()));
    }
    let mut body = vec![];
    while let Some(chunk) = r.chunk().await.map_err(|e| format!("{url}: {e}"))? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_BODY {
            return Err(format!("{url}: a reply larger than {MAX_BODY} bytes"));
        }
    }
    serde_json::from_slice(&body).map_err(|e| format!("{url}: {e}"))
}

#[cfg(test)]
#[path = "seal_devices_tests.rs"]
mod tests;
