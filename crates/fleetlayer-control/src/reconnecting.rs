//! A reconnecting node's sessions stay listed (sc-10119). When a node or the control plane restarts (often, with a
//! deploy per commit), `/v1/fleet` used to answer for a while without sessions that were still running: a restarted
//! node's first lists hold only what its session managers have reported so far, and each list replaced the last. A
//! phone's chat then said "This session is gone" mid-typing. The plane now says what it knows instead:
//!
//! - **A node that isn't linked:** its last known sessions stay listed, marked `reconnecting: true` with `lastSeen` (when
//!   the node last answered, milliseconds), for [`grace`] after that (`reconnect_minutes` in `control.yaml`, 5 by
//!   default). After that they're listed unmarked, as they always were, under a node that's offline: a machine that's
//!   off shows what it last ran. That covers the control plane's own restart too: every node is unlinked until it links
//!   again, and its sessions are listed from the database meanwhile.
//! - **A node that just linked:** a session its list leaves out within [`LINK_GRACE_MS`] of linking stays listed,
//!   marked the same way, until a list names it again or that minute is up. After that a list is believed as it is.
//!
//! Ended sessions are never marked: they're listed as ended, as before.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::App;
use crate::db::now_ms;

/// How long after linking a node's lists may still be missing sessions its managers haven't reported yet.
pub const LINK_GRACE_MS: i64 = 60_000;
/// How long an unlinked node's sessions stay listed when `control.yaml` doesn't say.
pub const DEFAULT_MINUTES: u32 = 5;

static GRACE_MS: AtomicI64 = AtomicI64::new(DEFAULT_MINUTES as i64 * 60_000);

/// `reconnect_minutes` from `control.yaml`, set once at start.
pub fn configure(minutes: Option<u32>) {
    GRACE_MS.store(i64::from(minutes.unwrap_or(DEFAULT_MINUTES)) * 60_000, Ordering::Relaxed);
}

/// How long an unlinked node's sessions stay listed, in milliseconds.
pub fn grace() -> i64 {
    GRACE_MS.load(Ordering::Relaxed)
}

/// Per (tenant, node): when it last linked, and the sessions its lists left out since, while it may still be catching
/// up.
#[derive(Default)]
pub struct Held {
    nodes: Mutex<HashMap<(String, String), Linked>>,
}

#[derive(Default)]
struct Linked {
    at: i64,
    /// By session ID: the session as last listed.
    missing: HashMap<String, Value>,
}

fn id(s: &Value) -> Option<&str> {
    s.get("sessionId").and_then(Value::as_str)
}

/// Whether a listed session has ended (nothing to wait for).
fn ended(s: &Value) -> bool {
    !s.get("ended").is_none_or(Value::is_null) || s["meta"]["running"] == json!(false)
}

impl Held {
    /// `node` linked now.
    pub fn linked(&self, tenant: &str, node: &str) {
        let mut n = self.nodes.lock().unwrap_or_else(|e| e.into_inner());
        n.insert((tenant.into(), node.into()), Linked { at: now_ms(), missing: HashMap::new() });
    }

    /// `node` listed `new` in place of `old`: within a minute of linking, what it left out is held. When anything is,
    /// the fleet is touched again once that minute is up, so a client waiting on a change sees them go.
    pub fn listed(&self, app: &Arc<App>, tenant: &str, node: &str, old: &[Value], new: &[Value]) {
        let now = now_ms();
        let until = {
            let mut n = self.nodes.lock().unwrap_or_else(|e| e.into_inner());
            let Some(l) = n.get_mut(&(tenant.to_string(), node.to_string())) else { return };
            if now - l.at >= LINK_GRACE_MS {
                l.missing.clear();
                return;
            }
            let named: std::collections::HashSet<&str> = new.iter().filter_map(id).collect();
            l.missing.retain(|k, _| !named.contains(k.as_str()));
            for s in old.iter().filter(|s| !ended(s)) {
                if let Some(k) = id(s).filter(|k| !named.contains(k)) {
                    l.missing.insert(k.to_string(), s.clone());
                }
            }
            if l.missing.is_empty() {
                return;
            }
            l.at + LINK_GRACE_MS
        };
        touch_at(app, until);
    }

    /// The sessions `node`'s lists left out that are still held at `now`, and when it linked.
    fn missing(&self, tenant: &str, node: &str, now: i64) -> Option<(i64, Vec<Value>)> {
        let n = self.nodes.lock().unwrap_or_else(|e| e.into_inner());
        let l = n.get(&(tenant.to_string(), node.to_string()))?;
        (now - l.at < LINK_GRACE_MS && !l.missing.is_empty()).then(|| (l.at, l.missing.values().cloned().collect()))
    }
}

/// Touch the fleet at `when` (milliseconds), so a client waiting for a change hears that held sessions went.
pub fn touch_at(app: &Arc<App>, when: i64) {
    let app = app.clone();
    let wait = u64::try_from(when - now_ms()).unwrap_or(0);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(wait + 10)).await;
        app.links.fleet_touched();
    });
}

/// Mark the sessions of nodes that aren't linked and were seen within [`grace`] (`online` names the linked ones;
/// `seen` gives each node's last answer, when it ever answered), and add back what a just-linked node's lists left out.
/// `sessions` each carry their `node`.
pub fn mark(app: &App, tenant: &str, online: &[String], seen: &HashMap<String, i64>, sessions: &mut Vec<Value>) {
    let now = now_ms();
    let grace = grace();
    for s in sessions.iter_mut() {
        let node = s["node"].as_str().unwrap_or_default();
        if online.iter().any(|n| n == node) || ended(s) {
            continue;
        }
        if let Some(&last) = seen.get(node).filter(|&&last| now - last <= grace) {
            s["reconnecting"] = json!(true);
            s["lastSeen"] = json!(last);
        }
    }
    for node in online {
        let Some((linked, missing)) = app.links.held.missing(tenant, node, now) else { continue };
        for mut s in missing {
            if sessions.iter().any(|x| id(x) == id(&s) && x["node"] == json!(node)) {
                continue;
            }
            s["node"] = json!(node);
            s["reconnecting"] = json!(true);
            s["lastSeen"] = json!(linked);
            sessions.push(s);
        }
    }
}

#[cfg(test)]
#[path = "reconnecting_tests.rs"]
mod tests;
