//! `link/fleet`: the fleet as a node sees it, its own sessions and those its policy lets it see. With `forms: true`
//! only the sessions with a question waiting for a person (`meta.forms`, sc-10149) come back, and with
//! `unless: <etag>` and `wait: <seconds>` the answer waits until that view differs from the one the etag named
//! (sc-10596: a terminal shows every question waiting, live, without polling).

use std::time::Duration;

use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use crate::App;

/// The longest a node's `link/fleet` waits for a change: well inside the link's 30-second request timeout.
pub const MAX_WAIT_S: u64 = 20;
/// How long changes are gathered before the view is made again: sessions change in bursts.
const SETTLE: Duration = Duration::from_millis(200);

/// `link/fleet` for `node`: `{summaries?, forms?, unless?, wait?}`.
pub async fn for_node(app: &App, tenant: &str, node: &str, p: Value) -> Result<Value, RpcError> {
    let forms = p.get("forms").and_then(Value::as_bool).unwrap_or(false);
    // `{"summaries": false}` leaves them out: a plugin polling for status changes needs only the sessions.
    let summaries = !forms && p.get("summaries").and_then(Value::as_bool).unwrap_or(true);
    let unless = p.get("unless").and_then(Value::as_str).map(str::to_string);
    let wait = Duration::from_secs(p.get("wait").and_then(Value::as_u64).unwrap_or(0).min(MAX_WAIT_S));
    // The node's sealing key ID: a session's sealed directory entry comes only when it's sealed to that key, as a
    // device's do (sc-10475). Each is about 1.6 KB per reader, and most callers (a start, a drain) open none.
    let reader = p.get("reader").and_then(Value::as_str).map(str::to_string);
    when_changed(app, unless.as_deref(), wait, || view(app, tenant, node, summaries, forms, reader.as_deref())).await
}

/// `GET /v1/fleet` for a reader that isn't a device (the dashboard, as a person; a read token): the fleet they may
/// read, with `unless` and `wait` as a device's, and with `forms=true` only what waits on a person ([`forms_only`]),
/// so the dashboard's live Questions wake only when a question does (sc-10659). The reader is checked at every read.
pub async fn for_reader(
    app: &App,
    headers: &axum::http::HeaderMap,
    q: &crate::api::FleetQuery,
) -> Result<Value, (axum::http::StatusCode, String)> {
    let forms = q.forms == Some(true);
    if q.unless.is_none() && q.wait.is_none() && !forms {
        return crate::devices::fleet_of(app, headers).await;
    }
    let wait = Duration::from_secs(q.wait.unwrap_or(0).min(crate::api::MAX_EVENTS_WAIT_S));
    let make = || async {
        let fleet = crate::devices::fleet_of(app, headers).await?;
        Ok(if forms { forms_only(fleet) } else { fleet })
    };
    when_changed(app, q.unless.as_deref(), wait, make).await
}

/// The view `make` reads, with its `etag`; with `unless` naming the etag of the view the caller holds, it waits up to
/// `wait` for a view that differs (on the plane's `fleet_changed` signal, each burst gathered for [`SETTLE`]), and
/// answers with the same view once the wait is over. `GET /v1/fleet?unless=&wait=` uses it for readers that aren't a
/// device, `link/fleet` for nodes.
pub async fn when_changed<E, F, Fut>(app: &App, unless: Option<&str>, wait: Duration, make: F) -> Result<Value, E>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<Value, E>>,
{
    // Subscribed before the first read, so a change in between still wakes the wait.
    let mut changed = app.links.fleet_changed.subscribe();
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        changed.borrow_and_update();
        let mut fleet = make().await?;
        let etag = etag(&fleet);
        let now = tokio::time::Instant::now();
        if unless != Some(etag.as_str()) || now >= deadline {
            fleet["etag"] = json!(etag);
            return Ok(fleet);
        }
        if tokio::time::timeout_at(deadline, changed.changed()).await.is_err() {
            fleet["etag"] = json!(etag);
            return Ok(fleet);
        }
        tokio::time::sleep(SETTLE.min(deadline.saturating_duration_since(tokio::time::Instant::now()))).await;
    }
}

/// `GET /v1/fleet?forms=true`: only the sessions with something waiting on a person, a question (`meta.forms`, on a
/// session that has ended too: a question outlives its session, and answering resumes it) or a live session's harness
/// prompt (`meta.prompt`), each as [`questions_only`] with its prompt, and no nodes. Its etag moves only when one of
/// those does.
pub fn forms_only(mut fleet: Value) -> Value {
    let waiting = |s: &Value| {
        let live = s["ended"].is_null() && s["meta"]["running"] != json!(false);
        let forms = s["meta"]["forms"].as_array().is_some_and(|f| !f.is_empty());
        forms || (live && s["meta"]["prompt"].is_object())
    };
    if let Some(list) = fleet["sessions"].as_array_mut() {
        let all = std::mem::take(list);
        list.extend(all.into_iter().filter(waiting).map(|s| {
            let prompt = s["meta"]["prompt"].clone();
            let mut q = questions_only(s);
            if prompt.is_object() {
                q["meta"]["prompt"] = prompt;
            }
            q
        }));
    }
    fleet.as_object_mut().map(|o| o.remove("nodes"));
    fleet
}

/// A short digest of what the view shows, without what changes every few seconds (a node's `lastSeenAt`).
pub(crate) fn etag(fleet: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut shown = fleet.clone();
    for n in shown["nodes"].as_array_mut().into_iter().flatten() {
        n.as_object_mut().map(|o| o.remove("lastSeenAt"));
    }
    hex::encode(&Sha256::digest(shown.to_string().as_bytes())[..8])
}

async fn view(
    app: &App,
    tenant: &str,
    node: &str,
    summaries: bool,
    forms: bool,
    reader: Option<&str>,
) -> Result<Value, RpcError> {
    // A decision per session, on one view of the policy and directory (sc-11652).
    crate::authz::consistently(view_now(app, tenant, node, summaries, forms, reader)).await
}

async fn view_now(
    app: &App,
    tenant: &str,
    node: &str,
    summaries: bool,
    forms: bool,
    reader: Option<&str>,
) -> Result<Value, RpcError> {
    let mut fleet = crate::api::fleet_with(app, tenant, summaries).await.map_err(RpcError::internal)?;
    let me = format!("-@{node}");
    if let Some(list) = fleet["sessions"].as_array_mut() {
        let all = std::mem::take(list);
        for s in all {
            if forms && s["meta"]["forms"].as_array().is_none_or(Vec::is_empty) {
                continue;
            }
            let at = s["node"].as_str().unwrap_or_default().to_string();
            let name = s["meta"]["tab"].as_str().or(s["sessionId"].as_str()).unwrap_or_default().to_string();
            let target = format!("{name}@{at}");
            let id = s["sessionId"].as_str().unwrap_or_default();
            if at == node || crate::authz::may_see_session(app, tenant, &me, &target, id).await {
                let mut s = s;
                // Its parent's name only to a caller that may see the parent too.
                if let Some(parent) = s["parent"]["subject"].as_str().map(str::to_string) {
                    let theirs = crate::route::split_target(&parent).is_some_and(|(_, n)| n == node);
                    if !theirs && !crate::authz::may_see(app, tenant, &me, &parent).await {
                        s.as_object_mut().map(|o| o.remove("parent"));
                    }
                }
                if !reader.is_some_and(|r| crate::devices::sealed_to(s.get("directory"), r)) {
                    s.as_object_mut().map(|o| o.remove("directory"));
                }
                if forms {
                    s = questions_only(s);
                }
                list.push(s);
            }
        }
    }
    if forms {
        // The questions' view names no nodes: what it shows is in the sessions.
        fleet.as_object_mut().map(|o| o.remove("nodes"));
        return Ok(fleet);
    }
    // Whether this node may seal its summaries to the admins' devices (sc-9683): only a machine that's
    // the admins'. A member's own sessions stay hers.
    fleet["adminDevices"] = json!(crate::authz::admins_node(app, tenant, node).await);
    // Nodes too: one this node may read nothing of (not even `-@<node>`) isn't shown at all.
    if let Some(nodes) = fleet["nodes"].as_array_mut() {
        let all = std::mem::take(nodes);
        for n in all {
            let name = n["name"].as_str().unwrap_or_default().to_string();
            if name == node || crate::authz::may_read(app, tenant, &me, &format!("-@{name}")).await {
                nodes.push(n);
            }
        }
    }
    Ok(fleet)
}

/// A session as the questions' view shows it: who it is and its questions, nothing that changes with its work (its
/// status, last activity, usage), so the view's etag changes only when a question does. A session that has ended keeps
/// its `ended`, so a screen can say answering resumes it.
fn questions_only(s: Value) -> Value {
    let meta = &s["meta"];
    let mut m = serde_json::Map::new();
    for k in ["tab", "title", "forms", "cwd"] {
        if let Some(v) = meta.get(k) {
            m.insert(k.into(), v.clone());
        }
    }
    let mut q = json!({"sessionId": s["sessionId"], "node": s["node"], "meta": m});
    if !s["ended"].is_null() {
        q["ended"] = s["ended"].clone();
    }
    // Its names sealed to the reading nodes (sc-9581), which the node opens (`sealed_directory`).
    if let Some(d) = s.get("directory") {
        q["directory"] = d.clone();
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A node gets a session's sealed directory entry only when it names its sealing key (`reader`) and the entry is
    /// sealed to that key, as a device does; asking without one, as a start or a drain does, it gets none (sc-10475).
    #[tokio::test]
    async fn a_node_gets_only_the_directory_entries_sealed_to_it() {
        use crate::db::{self, DEFAULT_TENANT};
        let (app, _, _) = crate::notify::tests::family().await;
        let live = |id: &str, to: &str| {
            json!({"sessionId": id, "meta": {"running": true}, "ended": null,
                   "directory": {"v": 1, "kind": "session.directory", "to": [to], "sealed": "x"}})
        };
        let sessions = [live("s1", "LAPTOPKID0000000"), live("s2", "SOMEONEELSE00000")];
        db::replace_sessions(&app.db, DEFAULT_TENANT, "laptop", &sessions).await.unwrap();
        let with = |p: Value| {
            let app = app.clone();
            async move {
                let fleet = for_node(&app, DEFAULT_TENANT, "laptop", p).await.unwrap();
                let list = fleet["sessions"].as_array().unwrap().clone();
                assert_eq!(list.len(), 2, "every session still comes: {list:?}");
                list.iter()
                    .filter(|s| s.get("directory").is_some())
                    .map(|s| s["sessionId"].as_str().unwrap().to_string())
                    .collect::<Vec<_>>()
            }
        };
        assert_eq!(with(json!({"reader": "LAPTOPKID0000000"})).await, ["s1"]);
        assert!(with(json!({})).await.is_empty());
        assert!(with(json!({"reader": "UNKNOWN000000000"})).await.is_empty());
    }

    #[test]
    fn the_questions_view_keeps_only_who_and_what_is_asked() {
        let s = json!({"sessionId": "s1", "node": "laptop", "status": "working", "lastActiveAt": "x",
            "directory": {"sealed": 1},
            "meta": {"tab": "api", "forms": [{"id": "q_1"}], "usage": {"tokens": 5}, "cwd": "/w"}});
        let q = questions_only(s);
        let want = json!({"sessionId": "s1", "node": "laptop", "directory": {"sealed": 1},
            "meta": {"tab": "api", "forms": [{"id": "q_1"}], "cwd": "/w"}});
        assert_eq!(q, want);
    }

    #[test]
    fn the_http_questions_view_keeps_sessions_with_a_question_and_live_ones_with_a_prompt() {
        let fleet = json!({"nodes": [{"name": "laptop"}], "sessions": [
            {"sessionId": "a", "node": "laptop", "status": "working", "meta": {"tab": "api", "forms": [{"id": "q_1"}]}},
            {"sessionId": "b", "node": "laptop", "meta": {"tab": "web", "prompt": {"id": "p1", "kind": "permission"}}},
            {"sessionId": "c", "node": "laptop", "meta": {"tab": "idle", "forms": []}},
            {"sessionId": "d", "node": "laptop", "ended": "2026-12-07T00:00:00Z", "meta": {"forms": [{"id": "q_2"}]}},
            {"sessionId": "e", "node": "laptop", "meta": {"running": false, "prompt": {"id": "p2"}}},
        ]});
        let v = forms_only(fleet);
        assert!(v.get("nodes").is_none());
        let want = json!([
            {"sessionId": "a", "node": "laptop", "meta": {"tab": "api", "forms": [{"id": "q_1"}]}},
            {"sessionId": "b", "node": "laptop", "meta": {"tab": "web", "prompt": {"id": "p1", "kind": "permission"}}},
            // A question outlives its session, marked ended: answering resumes it.
            {"sessionId": "d", "node": "laptop", "ended": "2026-12-07T00:00:00Z", "meta": {"forms": [{"id": "q_2"}]}},
        ]);
        assert_eq!(v["sessions"], want);
    }

    #[test]
    fn the_etag_ignores_when_a_node_was_last_seen() {
        let a = json!({"nodes": [{"name": "n", "lastSeenAt": "1"}], "sessions": []});
        let b = json!({"nodes": [{"name": "n", "lastSeenAt": "2"}], "sessions": []});
        assert_eq!(etag(&a), etag(&b));
        let c = json!({"nodes": [{"name": "m", "lastSeenAt": "2"}], "sessions": []});
        assert_ne!(etag(&a), etag(&c));
    }
}
