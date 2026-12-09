//! A person's rolling restart of one node's sessions (sc-10469): the Restart sessions button on a node in the
//! dashboard and the phone. Each session is restarted as the person (their `close` on it, as one session's Restart
//! is), one at a time: the next starts once the plane's own view shows the last one back, as `fleetlayer session
//! restart --on <node>` does from a terminal. Its progress shows on the node in the fleet (`restarting`) while it runs
//! and for a while after, as counts and session IDs only: anyone who may see the node sees it, and names each session
//! only if they may see that session. Who started it and why each was passed over go to the log; the fleet tells only
//! them that it's theirs (`yours`), for its Stop button. Whoever started it, or an admin, can stop it (sc-10491): the
//! session under way finishes, and no other starts. It lives in this process: a control plane restarted mid-roll leaves
//! the sessions already restarted as they are and the rest untouched.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use fleetlayer_protocol::link::SessionAction;
use serde_json::{Value, json};

use crate::App;

/// How long a working session's turn may take to end before it's skipped (as the CLI's `--idle-wait`).
const IDLE_WITHIN: u64 = 10 * 60;
/// How long a session takes to come back once its turn is over: the close, the resume and a margin.
const BACK_AFTER_IDLE: Duration = Duration::from_secs(6 * 60);
/// How long a finished roll's outcome stays on its node.
const SHOWN_AFTER: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Default)]
struct Roll {
    /// Who started it: never shown, only said to them when they try to start another.
    by: String,
    of: usize,
    done: usize,
    /// The session ID being restarted now.
    current: Option<String>,
    /// Session IDs passed over (refused, a prompt or a draft, a turn that didn't end).
    skipped: Vec<String>,
    /// The session ID it stopped at.
    failed: Option<String>,
    /// Someone stopped it: no session starts after the one under way.
    stopped: bool,
    ended: Option<Instant>,
}

static ROLLS: LazyLock<Mutex<HashMap<(String, String), Roll>>> = LazyLock::new(Default::default);

fn rolls() -> std::sync::MutexGuard<'static, HashMap<(String, String), Roll>> {
    ROLLS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The node's roll for the fleet's node entry, `{of, done, current?, skipped, failed?, ended}` (session IDs), while it
/// runs and for [`SHOWN_AFTER`] after it ends.
pub fn shown(tenant: &str, node: &str) -> Option<Value> {
    let mut all = rolls();
    all.retain(|_, r| r.ended.is_none_or(|e| e.elapsed() < SHOWN_AFTER));
    let r = all.get(&(tenant.to_string(), node.to_string()))?;
    Some(json!({"of": r.of, "done": r.done, "current": r.current, "skipped": r.skipped, "failed": r.failed,
        "stopped": r.stopped, "ended": r.ended.is_some()}))
}

/// Marks each node's roll in a viewer's fleet `yours` when `who` started it: only they see its Stop button.
pub fn mark_yours(fleet: &mut Value, tenant: &str, who: &str) {
    let all = rolls();
    for n in fleet["nodes"].as_array_mut().into_iter().flatten() {
        let node = n["name"].as_str().unwrap_or_default().to_string();
        let Some(r) = n.get_mut("restarting").and_then(Value::as_object_mut) else { continue };
        let yours = all.get(&(tenant.to_string(), node)).is_some_and(|roll| roll.by == who);
        r.insert("yours".into(), json!(yours));
    }
}

/// Stop `node`'s roll under way, for `who` who started it or for an admin: the session being restarted finishes, no
/// other starts. Answers how far it got, `(done, of)`.
pub fn stop(app: &App, tenant: &str, node: &str, who: &str, admin: bool) -> Result<(usize, usize), &'static str> {
    let answer = {
        let mut all = rolls();
        // Someone else's roll is answered as none at all: the answer says nothing about a node they may not see.
        let none = "no restart of its sessions that you started is under way";
        let Some(r) = all.get_mut(&(tenant.to_string(), node.to_string())).filter(|r| r.ended.is_none()) else {
            return Err(none);
        };
        if r.by != who && !admin {
            return Err(none);
        }
        r.stopped = true;
        (r.done, r.of)
    };
    tracing::info!(%node, by = %who, "a rolling restart stopped");
    app.links.fleet_touched();
    Ok(answer)
}

/// A roll under way on `node`, started by `by`, as if `start` had begun it: for tests.
#[cfg(test)]
pub fn under_way(tenant: &str, node: &str, by: &str, of: usize) {
    rolls().insert((tenant.into(), node.into()), Roll { by: by.into(), of, ..Default::default() });
}

/// Forget `node`'s roll: for tests, which share this process's rolls.
#[cfg(test)]
pub fn forget(tenant: &str, node: &str) {
    rolls().remove(&(tenant.to_string(), node.to_string()));
}

/// Take session `id` as the roll's next, unless it was stopped: one step, so a stop never lands between the check and
/// the session starting.
fn take_next(tenant: &str, node: &str, id: &str) -> bool {
    let mut all = rolls();
    let Some(r) = all.get_mut(&(tenant.to_string(), node.to_string())) else { return false };
    if r.stopped {
        return false;
    }
    r.current = Some(id.to_string());
    true
}

/// Each node's roll in a fleet as one viewer reads it (`devices::fleet_as`): the session IDs they may not read (not in
/// `fleet.sessions`, which is already theirs) are left out, the counts kept.
pub fn only_seen(fleet: &mut Value) {
    let seen: std::collections::HashSet<(String, String)> = fleet["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| (s["node"].as_str().unwrap_or_default().into(), s["sessionId"].as_str().unwrap_or_default().into()))
        .collect();
    for n in fleet["nodes"].as_array_mut().into_iter().flatten() {
        let node = n["name"].as_str().unwrap_or_default().to_string();
        let Some(r) = n.get_mut("restarting").and_then(Value::as_object_mut) else { continue };
        let ok = |v: &Value| v.as_str().is_some_and(|id| seen.contains(&(node.clone(), id.to_string())));
        for one in ["current", "failed"] {
            if r.get(one).is_some_and(|v| !ok(v)) {
                r.insert(one.into(), Value::Null);
            }
        }
        if let Some(Value::Array(ids)) = r.get_mut("skipped") {
            ids.retain(ok);
        }
    }
}

/// The sessions a roll of `node` takes: running Claude Code and Codex sessions, only those saying they need a restart
/// when `needed`.
pub fn chosen(sessions: &[(String, Value)], node: &str, needed: bool) -> Vec<Value> {
    sessions
        .iter()
        .filter(|(n, _)| n == node)
        .map(|(_, s)| s)
        .filter(|s| {
            let m = &s["meta"];
            let harness = m["harness"].as_str().unwrap_or("claude").split('-').next().unwrap_or_default();
            s["ended"].is_null()
                && m["running"].as_bool() != Some(false)
                && matches!(harness, "claude" | "codex")
                && (!needed || m["restartNeeded"].as_array().is_some_and(|r| !r.is_empty()))
        })
        .cloned()
        .collect()
}

/// Start rolling through `sessions` of `node` for `who`, in the background. Refused while one is under way there.
pub fn start(
    app: Arc<App>,
    tenant: String,
    who: String,
    node: String,
    sessions: Vec<Value>,
    reason: Option<String>,
) -> Result<usize, &'static str> {
    {
        let mut all = rolls();
        let key = (tenant.clone(), node.clone());
        if let Some(r) = all.get(&key).filter(|r| r.ended.is_none()) {
            return Err(if r.by == who {
                "you're restarting its sessions already"
            } else {
                "someone else is restarting its sessions: try again when that's done"
            });
        }
        all.insert(key, Roll { by: who.clone(), of: sessions.len(), ..Default::default() });
    }
    let of = sessions.len();
    app.links.fleet_touched();
    tokio::spawn(async move {
        for s in &sessions {
            let id = s["sessionId"].as_str().unwrap_or_default().to_string();
            if !take_next(&tenant, &node, &id) {
                break;
            }
            app.links.fleet_touched();
            let v = one(&app, &tenant, &who, &node, s, reason.clone()).await;
            tracing::info!(%node, session = %id, result = %v["result"], detail = %v["detail"], by = %who,
                "a rolling restart's session");
            let failed = v["result"] == "failed";
            set(&app, &tenant, &node, |r| match v["result"].as_str() {
                Some("restarted") => r.done += 1,
                Some("failed") => r.failed = Some(id.clone()),
                _ => r.skipped.push(id.clone()),
            });
            // Stopped at the first failure, as the CLI's rolling restart is: something is wrong with the node.
            if failed {
                break;
            }
        }
        set(&app, &tenant, &node, |r| (r.current, r.ended) = (None, Some(Instant::now())));
    });
    Ok(of)
}

fn set(app: &App, tenant: &str, node: &str, f: impl FnOnce(&mut Roll)) {
    if let Some(r) = rolls().get_mut(&(tenant.to_string(), node.to_string())) {
        f(r);
    }
    app.links.fleet_touched();
}

/// Restart one session as the person and wait until the plane's view shows it back: `{result, detail?}`.
async fn one(app: &App, tenant: &str, who: &str, node: &str, s: &Value, reason: Option<String>) -> Value {
    let id = s["sessionId"].as_str().unwrap_or_default();
    let started = s["meta"]["startedAt"].clone();
    let action = SessionAction::Restart { reason, now: false, idle_within: Some(IDLE_WITHIN) };
    match crate::route::act_as_person(app, tenant, who, &format!("{id}@{node}"), action).await {
        // Refused (their access, no tab, a harness it can't restart): passed over, the rest go on.
        Err(e) => return json!({"result": "skipped", "detail": e.message}),
        Ok(d) if d.done != "restarting" => return json!({"result": d.done, "detail": d.note}),
        Ok(_) => {}
    }
    let (until, mut seen) = (Instant::now() + Duration::from_secs(IDLE_WITHIN) + BACK_AFTER_IDLE, false);
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let Ok(all) = crate::db::sessions(&app.db, tenant).await else { continue };
        let Some((_, now)) = all.iter().find(|(n, x)| n == node && x["sessionId"] == id) else { continue };
        let m = &now["meta"];
        let (restarting, running) = (m["restarting"] == true, now["ended"].is_null() && m["running"] != false);
        seen |= restarting;
        match back(seen, restarting, running, m["startedAt"] != started) {
            Some(true) => return json!({"result": "restarted"}),
            Some(false) => {
                let detail = format!("closed, and it didn't resume: fleetlayer session resume {id} --on {node}");
                return json!({"result": "failed", "detail": detail});
            }
            None => {}
        }
    }
    if !seen {
        return json!({"result": "skipped", "detail": "it didn't go idle in time"});
    }
    json!({"result": "failed", "detail": "it didn't come back in time"})
}

/// From the plane's view of a session restarting: back (`true`), closed and not back (`false`), or not yet.
fn back(seen_restarting: bool, restarting: bool, running: bool, new_process: bool) -> Option<bool> {
    match (restarting, running) {
        (false, true) if seen_restarting || new_process => Some(true),
        (false, false) if seen_restarting => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_roll_takes_running_agents_on_its_node_and_with_needed_only_those_that_say_so() {
        let s = |node: &str, id: &str, meta: Value, ended: Value| {
            (node.to_string(), json!({"sessionId": id, "meta": meta, "ended": ended}))
        };
        let all = vec![
            s("a", "1", json!({"harness": "claude", "restartNeeded": ["a newer Claude Code"]}), Value::Null),
            s("a", "2", json!({"harness": "codex"}), Value::Null),
            s("a", "3", json!({"harness": "shell"}), Value::Null),
            s("a", "4", json!({"running": false}), Value::Null),
            s("a", "5", json!({}), json!("2026-12-07T00:00:00Z")),
            s("b", "6", json!({"restartNeeded": ["x"]}), Value::Null),
            s("a", "7", json!({"harness": "claude-code", "restartNeeded": []}), Value::Null),
        ];
        let ids = |v: Vec<Value>| v.iter().map(|s| s["sessionId"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(chosen(&all, "a", false)), ["1", "2", "7"]);
        assert_eq!(ids(chosen(&all, "a", true)), ["1"]);
    }

    #[test]
    fn a_viewer_sees_only_the_session_ids_they_may_read() {
        let mut f = json!({"sessions": [{"node": "a", "sessionId": "1"}],
            "nodes": [{"name": "a", "restarting": {"of": 3, "done": 1, "current": "2", "skipped": ["1", "3"],
                "failed": "1"}}]});
        only_seen(&mut f);
        assert_eq!(
            f["nodes"][0]["restarting"],
            json!({"of": 3, "done": 1, "current": null, "skipped": ["1"], "failed": "1"})
        );
    }

    #[test]
    fn a_stopped_roll_takes_no_next_session_and_says_so() {
        under_way("t-stop", "box", "person:sam", 3);
        assert!(take_next("t-stop", "box", "1"), "under way: the first is taken");
        rolls().get_mut(&("t-stop".into(), "box".into())).unwrap().stopped = true;
        assert!(!take_next("t-stop", "box", "2"), "stopped: no session after the one under way");
        let shown = shown("t-stop", "box").unwrap();
        assert_eq!((shown["stopped"].as_bool(), shown["current"].as_str()), (Some(true), Some("1")));
        let mut fleet = json!({"nodes": [{"name": "box", "restarting": shown}, {"name": "other"}]});
        mark_yours(&mut fleet, "t-stop", "person:sam");
        assert_eq!(fleet["nodes"][0]["restarting"]["yours"], true);
        assert!(fleet["nodes"][1].get("restarting").is_none(), "a node with no roll gets nothing");
        mark_yours(&mut fleet, "t-stop", "person:lee");
        forget("t-stop", "box");
        assert_eq!(fleet["nodes"][0]["restarting"]["yours"], false, "only who started it");
    }

    #[test]
    fn back_once_it_restarted_or_runs_a_new_process() {
        assert_eq!(back(true, false, true, false), Some(true));
        assert_eq!(back(false, false, true, true), Some(true));
        assert_eq!(back(true, false, false, false), Some(false));
        assert_eq!(back(false, false, true, false), None, "not begun yet");
        assert_eq!(back(true, true, true, false), None, "under way");
    }
}
