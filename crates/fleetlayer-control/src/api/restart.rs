//! `POST /v1/sessions/restart`: a person's Restart (sc-10353), and `POST /v1/nodes/restart`, their Restart sessions
//! on a node (sc-10469), from the dashboard and the phone, which `DELETE /v1/nodes/restart` stops (sc-10491).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_protocol::link::SessionAction;

use super::{ApiResult, Speak, acting_person, acting_person_by, internal, rpc_status, speak_for_page};
use crate::App;

#[derive(Debug, serde::Deserialize)]
pub struct PostRestart {
    /// `<tab>@<node>`.
    to: String,
    /// Why, for the line the session reads when it comes back (only if it was working or lost background work).
    #[serde(default)]
    reason: Option<String>,
    /// Restart it even while it's working, cutting its turn short; otherwise it restarts when the turn ends.
    #[serde(default)]
    now: bool,
}

/// `POST /v1/sessions/restart` `{to, reason?, now?}`: a signed-in person restarts a session (its Restart action),
/// closed and resumed by its ID in the same tab and folder (docs/usage.md, "Restarting sessions"). Checked as their
/// `close` on it and audited as them, as a restart from `/v1/sessions/act` is. Answers `SessionActed` with `done`
/// `restarted`, `restarting` (it's working: it restarts when its turn ends), `skipped` or `failed` (why in `note`).
pub async fn post_restart(State(app): State<Arc<App>>, headers: HeaderMap, Json(r): Json<PostRestart>) -> ApiResult {
    let (tenant, who, _) = acting_person(&app, &headers, "restarts a session", &r.to).await?;
    speak_for_page(&app, &headers, &tenant, &who, None).await?;
    let action = SessionAction::Restart { reason: r.reason, now: r.now, idle_within: None };
    let done = crate::route::act_as_person(&app, &tenant, &who, &r.to, action).await.map_err(rpc_status)?;
    Ok(Json(serde_json::to_value(done).unwrap_or_default()))
}

#[derive(Debug, serde::Deserialize)]
pub struct PostNodeRestart {
    node: String,
    /// Only the sessions that say they need a restart to pick up a change (`meta.restartNeeded`).
    #[serde(default)]
    needed: bool,
    #[serde(default)]
    reason: Option<String>,
}

/// `POST /v1/nodes/restart` `{node, needed?, reason?}`: a signed-in person restarts a node's sessions (its Restart
/// sessions button, sc-10469), one at a time in the background (`crate::rolling`): those they may close (checked dry
/// first, then each decided as their `close` when its turn comes). Answers `{node, sessions}` at once; the node's
/// `restarting` in the fleet says how far it got. Never for a page's chat.
pub async fn post_node_restart(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<PostNodeRestart>,
) -> ApiResult {
    let refused = Speak::Refused("a page's chat doesn't restart a node's sessions");
    let (tenant, who, _) = acting_person_by(&app, &headers, "restarts a node's sessions", &r.node, refused).await?;
    // Only the sessions they may close: a node with none of those is answered the same whether it's linked or not,
    // and whatever runs on it, so the answer tells them nothing about a node they may not see.
    let all = crate::db::sessions(&app.db, &tenant).await.map_err(internal)?;
    let mut chosen = vec![];
    for s in crate::rolling::chosen(&all, &r.node, r.needed) {
        let target = format!("{}@{}", s["sessionId"].as_str().unwrap_or_default(), r.node);
        let names = crate::authz::session_names(&app, &tenant, &target).await;
        let canonical = names.first().map(String::as_str).unwrap_or(&target);
        if !matches!(crate::authz::dry(&app, &tenant, &who, "close", canonical).await, crate::authz::Dry::Denied) {
            chosen.push(s);
        }
    }
    if chosen.is_empty() {
        let none = if r.needed { "none that need a restart" } else { "none" };
        return Err((StatusCode::CONFLICT, format!("{}: {none} of the sessions you may restart are there", r.node)));
    }
    if !app.links.online(&tenant).await.contains(&r.node) {
        return Err((StatusCode::CONFLICT, format!("{} isn't linked now: its sessions can't be restarted", r.node)));
    }
    let n = crate::rolling::start(app.clone(), tenant, who, r.node.clone(), chosen, r.reason)
        .map_err(|e| (StatusCode::CONFLICT, format!("{}: {e}", r.node)))?;
    Ok(Json(serde_json::json!({"node": r.node, "sessions": n})))
}

/// `DELETE /v1/nodes/restart?node=<node>`: stop a node's Restart sessions under way (sc-10491), for the person who
/// started it or an admin. The session being restarted finishes, and no other starts; the node's `restarting` then
/// says `stopped`. Answers `{node, done, of}`: how far it got; 409 when none they may stop is under way there (someone
/// else's roll is answered the same, so the answer tells nothing of a node they may not see). Never for a page's chat.
pub async fn delete_node_restart(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<NodeQuery>,
) -> ApiResult {
    let refused = Speak::Refused("a page's chat doesn't stop a node's restart");
    let (tenant, who, _) = acting_person_by(&app, &headers, "stops a node's restart", &q.node, refused).await?;
    let handle = who.strip_prefix("person:").unwrap_or_default();
    let admin = crate::security::admins(&app, &tenant).await.iter().any(|a| a == handle);
    let (done, of) = crate::rolling::stop(&app, &tenant, &q.node, &who, admin)
        .map_err(|e| (StatusCode::CONFLICT, format!("{}: {e}", q.node)))?;
    Ok(Json(serde_json::json!({"node": q.node, "done": done, "of": of})))
}

#[derive(serde::Deserialize)]
pub struct NodeQuery {
    node: String,
}

#[cfg(test)]
mod tests {
    use super::super::PERSON_HEADER;
    use super::super::tests::{app, bearer};
    use super::*;
    use crate::db::{self, DEFAULT_TENANT};

    /// A person's Restart is decided as their `close` on the session, and never from a page's speak token.
    #[tokio::test]
    async fn a_person_restarts_as_their_close_and_a_speak_token_never_does() {
        let app = app().await;
        let db = &app.db;
        let i = crate::people::NewInvite { handle: "sam", role: "member", teams: &[], person: None };
        let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
        let r = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: "sam" });
        let sam = r.await.unwrap().person;
        let as_sam = |scope: &str, name: &str| {
            let db = db.clone();
            let (scope, name, sam) = (scope.to_string(), name.to_string(), sam.clone());
            async move {
                let mut h = bearer(&db::add_token(&db, DEFAULT_TENANT, &name, &scope).await.unwrap());
                h.insert(PERSON_HEADER, sam.parse().unwrap());
                h
            }
        };
        let ask = || Json(PostRestart { to: "worker@laptop".into(), reason: None, now: false });
        let speak = as_sam("speak", "pages-chat").await;
        let e = post_restart(State(app.clone()), speak, ask()).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("only from a page's chat"), "{}", e.1);
        let dash = as_sam("delegate", "dashboard").await;
        crate::authz::store(db, DEFAULT_TENANT, "version: 2\ndefault: deny\n").await.unwrap();
        let e = post_restart(State(app.clone()), dash.clone(), ask()).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("close"), "decided as close: {}", e.1);

        // A node's Restart sessions: never from a page's chat, and refused, unlinked or not, with none of theirs there.
        let node = || Json(PostNodeRestart { node: "laptop".into(), needed: false, reason: None });
        let speak = as_sam("speak", "pages-chat-2").await;
        let e = post_node_restart(State(app.clone()), speak, node()).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("doesn't restart a node's"), "{}", e.1);
        let e = post_node_restart(State(app.clone()), dash.clone(), node()).await.unwrap_err();
        assert!(e.0 == StatusCode::CONFLICT && e.1.contains("none of the sessions you may restart"), "{}", e.1);

        // Stopping one (sc-10491): only who started it, or an admin; never from a page's chat.
        let stop = |h: HeaderMap| {
            let q = axum::extract::Query(NodeQuery { node: "laptop".into() });
            delete_node_restart(State(app.clone()), h, q)
        };
        let speak = as_sam("speak", "pages-chat-3").await;
        let e = stop(speak).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("doesn't stop"), "{}", e.1);
        let nothing = stop(dash.clone()).await.unwrap_err();
        assert!(
            nothing.0 == StatusCode::CONFLICT && nothing.1.contains("no restart"),
            "nothing under way: {}",
            nothing.1
        );
        crate::rolling::under_way(DEFAULT_TENANT, "laptop", "person:someone", 4);
        let e = stop(dash.clone()).await.unwrap_err();
        assert_eq!(e, nothing, "someone else's is answered as none: it says nothing of a node they may not see");
        // An admin stops anyone's.
        let i = crate::people::NewInvite { handle: "ada", role: "admin", teams: &[], person: None };
        let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
        let r = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: "ada" });
        let ada = r.await.unwrap().person;
        let mut as_ada = bearer(&db::add_token(db, DEFAULT_TENANT, "dashboard-ada", "delegate").await.unwrap());
        as_ada.insert(PERSON_HEADER, ada.parse().unwrap());
        let Json(ok) = stop(as_ada).await.unwrap();
        assert_eq!(ok, serde_json::json!({"node": "laptop", "done": 0, "of": 4}));
        // Its starter stops their own.
        crate::rolling::under_way(DEFAULT_TENANT, "laptop", "person:sam", 4);
        let Json(ok) = stop(dash.clone()).await.unwrap();
        assert_eq!(ok, serde_json::json!({"node": "laptop", "done": 0, "of": 4}));
        let shown = crate::rolling::shown(DEFAULT_TENANT, "laptop").unwrap();
        crate::rolling::forget(DEFAULT_TENANT, "laptop");
        assert_eq!(shown["stopped"], true);
    }
}
