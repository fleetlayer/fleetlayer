//! Restart sessions on a node in the Machines page (sc-10469): a rolling restart of the node's Claude Code and Codex
//! sessions, one at a time, by the control plane as the person (`POST /v1/nodes/restart`, each checked as their
//! `close`), with its progress on the node's row while it runs, and a Stop button there for whoever started it
//! (`DELETE /v1/nodes/restart`, sc-10491).

use super::*;
use crate::model::{Node, Snapshot};

#[derive(Deserialize)]
pub(crate) struct NodeRestartForm {
    csrf: String,
    /// Only the sessions that say they need a restart.
    needed: Option<String>,
}

/// `POST /_/nodes/<node>/restart`: start the node's rolling restart as the person, and come back to Machines saying so.
pub(crate) async fn node_restart(
    State(app): St,
    headers: HeaderMap,
    UrlPath(node): UrlPath<String>,
    Form(f): Form<NodeRestartForm>,
) -> Response {
    let back = |ok: bool, words: &str| to_machines(&headers, ok, words);
    let v = match machines_viewer(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !app.snapshot(&v).await.nodes.iter().any(|n| n.name == node) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(why) = can_say(&app, &v) {
        return back(false, why);
    }
    let body = serde_json::json!({"node": node, "needed": f.needed.is_some()});
    let answer = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => Ok(serde_json::json!({"node": node, "sessions": 1})),
        (Source::Control(c), person) => c.post_for("/v1/nodes/restart", &body, person).await,
    };
    match answer {
        Ok(a) => {
            tracing::info!(who = %v.label(), %node, sessions = %a["sessions"], "a node's sessions restarting, from the dashboard");
            app.cache.forget().await;
            let n = a["sessions"].as_u64().unwrap_or_default();
            let words = format!(
                "Restarting {} on {node}, one at a time: each comes back in its tab before the next.",
                if n == 1 { "1 session".to_string() } else { format!("{n} sessions") }
            );
            back(true, &words)
        }
        Err(Failed::Refused(m) | Failed::Missing(m)) => {
            back(false, &format!("Not restarted: {}.", m.trim_end_matches('.')))
        }
        Err(Failed::Down(m)) => back(false, &format!("That didn't go through: {m}. Try again.")),
    }
}

/// `POST /_/nodes/<node>/restart/stop`: stop the node's rolling restart the person started. The session being
/// restarted finishes; no other starts.
pub(crate) async fn node_restart_stop(
    State(app): St,
    headers: HeaderMap,
    UrlPath(node): UrlPath<String>,
    Form(f): Form<CsrfForm>,
) -> Response {
    let back = |ok: bool, words: &str| to_machines(&headers, ok, words);
    let v = match machines_viewer(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !app.snapshot(&v).await.nodes.iter().any(|n| n.name == node) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(why) = can_say(&app, &v) {
        return back(false, why);
    }
    let path = format!("/v1/nodes/restart?node={}", enc(&node));
    let answer = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => Ok(serde_json::json!({"node": node, "done": 1, "of": 3})),
        (Source::Control(c), person) => c.delete_for(&path, person).await,
    };
    match answer {
        Ok(a) => {
            tracing::info!(who = %v.label(), %node, "a node's restart stopped, from the dashboard");
            app.cache.forget().await;
            let (done, of) = (a["done"].as_u64().unwrap_or_default(), a["of"].as_u64().unwrap_or_default());
            back(true, &format!("Stopping on {node}: {done} of {of} restarted. The one under way finishes first."))
        }
        Err(Failed::Refused(m) | Failed::Missing(m)) => {
            back(false, &format!("Not stopped: {}.", m.trim_end_matches('.')))
        }
        Err(Failed::Down(m)) => back(false, &format!("That didn't go through: {m}. Try again.")),
    }
}

#[derive(Deserialize)]
pub(crate) struct CsrfForm {
    csrf: String,
}

/// Back to Machines, saying how a form there went.
pub(crate) fn to_machines(headers: &HeaderMap, ok: bool, words: &str) -> Response {
    Redirect::to(&format!("/machines?{}", flash_qs(headers, if ok { "msg" } else { "err" }, words))).into_response()
}

/// Who sent a form on Machines, once its CSRF token checks out.
#[allow(clippy::result_large_err, reason = "an axum Response as the error, as viewer returns it, never stored")]
pub(crate) async fn machines_viewer(app: &App, headers: &HeaderMap, csrf: &str) -> Result<Viewer, Response> {
    let v = viewer(app, headers, "/machines").await?;
    if !auth_eq(&v.csrf, csrf) {
        return Err(simple(
            StatusCode::FORBIDDEN,
            "Try again",
            "<p>That form had expired. Go back, reload and try again.</p>",
        ));
    }
    Ok(v)
}

/// The node's Restart sessions on its row in Machines: how far a rolling restart got while one runs (and its outcome a
/// while after), else the buttons, for a linked node with sessions. Shown to anyone: the control plane restarts only
/// the sessions they may close, and passes over the rest.
pub(crate) fn row(s: &Snapshot, n: &Node, csrf: &str) -> String {
    if let Some(r) = n.restarting.as_ref().filter(|r| r.is_object()) {
        let name = |id: &str| s.sessions.iter().find(|x| x.node == n.name && x.session_id == id).map(|x| x.name());
        // Whoever started it may stop it while it runs (the fleet marks it `yours` only for them).
        let stop = if r["yours"] == true && r["ended"] != true && r["stopped"] != true {
            format!(
                r#"<form method="post" action="/_/nodes/{}/restart/stop"><input type="hidden" name="csrf" value="{}"><button class="btn btn-sm">Stop</button></form>"#,
                enc(&n.name),
                esc(csrf)
            )
        } else {
            String::new()
        };
        return format!(
            r#"<div class="node-restart is-running sub" role="status"><span>{}</span>{stop}</div>"#,
            esc(&progress(r, name))
        );
    }
    let agents = |needed: bool| {
        s.sessions_on(&n.name)
            .iter()
            .filter(|x| matches!(x.meta.harness.as_deref().unwrap_or("claude"), "claude" | "codex"))
            .filter(|x| !needed || x.meta.restart_needed.as_ref().is_some_and(|r| !r.is_empty()))
            .count()
    };
    let (all, needed) = (agents(false), agents(true));
    if !n.online || all == 0 {
        return String::new();
    }
    let need = if needed > 0 {
        format!(
            r#"<button class="btn btn-sm btn-primary" name="needed" value="1">Restart the {needed} that need it</button>"#
        )
    } else {
        String::new()
    };
    format!(
        r#"<details class="node-restart"><summary class="sub">Restart sessions…</summary><form method="post" action="/_/nodes/{}/restart"><input type="hidden" name="csrf" value="{}"><p class="hint">Each closes and resumes by its ID in the same tab, one at a time; a working one waits for its turn to end. For an upgrade or a new MCP server.</p>{need}<button class="btn btn-sm">{}Restart all {all}</button></form></details>"#,
        enc(&n.name),
        esc(csrf),
        crate::icons::icon("refresh"),
    )
}

/// A rolling restart's progress in words: a session the viewer may see by its name, any other as "a session" (the fleet
/// gives the viewer only the IDs of sessions they may read).
fn progress(r: &Value, name: impl Fn(&str) -> Option<String>) -> String {
    let (of, done) = (r["of"].as_u64().unwrap_or_default(), r["done"].as_u64().unwrap_or_default());
    let named = |v: &Value| v.as_str().and_then(&name);
    let skipped = r["skipped"].as_array().map(Vec::len).unwrap_or_default();
    let mut words = if r["stopped"] == true && r["ended"] == true {
        format!("Stopped after restarting {done} of {of} sessions")
    } else if r["stopped"] == true {
        format!("Stopping once the session under way is back: {done} of {of} done")
    } else if r["ended"] == true {
        format!("Restarted {done} of {of} sessions")
    } else {
        let now = named(&r["current"]).map(|c| format!(", now {c}")).unwrap_or_default();
        format!("Restarting sessions: {done} of {of} done{now}")
    };
    if skipped > 0 {
        words.push_str(&format!("; {skipped} passed over"));
    }
    if !r["failed"].is_null() {
        words.push_str(&format!("; stopped at {}", named(&r["failed"]).unwrap_or_else(|| "a session".into())));
    }
    words + "."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_says_how_far_it_got_naming_only_the_sessions_the_viewer_sees() {
        let name = |id: &str| (id == "s1").then(|| "worker".to_string());
        let r = serde_json::json!({"of": 3, "done": 1, "current": "s1", "skipped": [], "ended": false});
        assert_eq!(progress(&r, name), "Restarting sessions: 1 of 3 done, now worker.");
        let r = serde_json::json!({"of": 3, "done": 1, "current": null, "skipped": ["s1"], "ended": false});
        assert_eq!(progress(&r, name), "Restarting sessions: 1 of 3 done; 1 passed over.");
        let r = serde_json::json!({"of": 3, "done": 1, "skipped": [], "failed": "s9", "ended": true});
        assert_eq!(progress(&r, name), "Restarted 1 of 3 sessions; stopped at a session.");
        let r =
            serde_json::json!({"of": 3, "done": 1, "current": "s1", "skipped": [], "stopped": true, "ended": false});
        assert_eq!(progress(&r, name), "Stopping once the session under way is back: 1 of 3 done.");
        let r = serde_json::json!({"of": 3, "done": 2, "skipped": [], "stopped": true, "ended": true});
        assert_eq!(progress(&r, name), "Stopped after restarting 2 of 3 sessions.");
    }

    #[test]
    fn only_whoever_started_a_roll_gets_its_stop_button_while_it_runs() {
        let n = |r: Value| Node { name: "box".into(), online: true, restarting: Some(r), ..Default::default() };
        let s = Snapshot::default();
        let running = serde_json::json!({"of": 3, "done": 1, "skipped": [], "ended": false, "yours": true});
        assert!(row(&s, &n(running.clone()), "tok").contains(r#"action="/_/nodes/box/restart/stop""#));
        let mut theirs = running.clone();
        theirs["yours"] = false.into();
        assert!(!row(&s, &n(theirs), "tok").contains("restart/stop"), "someone else's: counts only");
        let mut stopping = running.clone();
        stopping["stopped"] = true.into();
        assert!(!row(&s, &n(stopping), "tok").contains("restart/stop"), "already stopping");
        let mut over = running;
        over["ended"] = true.into();
        assert!(!row(&s, &n(over), "tok").contains("restart/stop"), "over");
    }
}
