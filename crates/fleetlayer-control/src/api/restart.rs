//! `POST /v1/sessions/restart`: a person's Restart (sc-10353), from the dashboard and the phone.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use fleetlayer_protocol::link::SessionAction;

use super::{ApiResult, acting_person, rpc_status, speak_for_page};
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

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;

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
        let e = post_restart(State(app.clone()), dash, ask()).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("close"), "decided as close: {}", e.1);
    }
}
