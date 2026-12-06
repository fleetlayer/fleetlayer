//! `POST /v1/sessions/send-anyway`: a person sends a message of theirs that a say left in a session's input box as it
//! stands there (sc-10153).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde_json::json;

use crate::App;
use crate::api::{ApiResult, acting_person, internal, rpc_status, speak_for_page};

#[derive(Debug, serde::Deserialize)]
pub struct PostSendAnyway {
    /// `<tab>@<node>`.
    pub(crate) to: String,
    #[serde(rename = "messageId")]
    pub(crate) message_id: String,
}

/// `POST /v1/sessions/send-anyway` `{to, messageId}`: the person sends a message of theirs that a say typed into the
/// session's input box and didn't submit (`left`) as it stands there: the node presses Enter, so whatever the box holds
/// goes, their message and anything typed beside it. From their own device, or a delegate token naming them in
/// `Fleetlayer-Person` (the web chat); checked as their `attach` on the session, rate-limited and audited as them.
/// `{done}`: `sent` (with `with`, the other messages of theirs that were in the box with it: sent too) or `gone` (the
/// box was empty: it was sent or cleared there). 409 with `reason` `prompt` or `menu` while one shows (Enter would
/// answer it); 409 `nothing` when no say of it is left in that box (it never was, or the node restarted); 409
/// `delivered` when it went in already and the node doesn't hold it (one Claude Code put back in the box after it went
/// in is held there, and goes: sc-10445), `in_flight` while a try is on its way.
pub async fn post_send_anyway(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(w): Json<PostSendAnyway>,
) -> ApiResult {
    let (tenant, who, person) = acting_person(&app, &headers, "sends a held message anyway", &w.to).await?;
    speak_for_page(&app, &headers, &tenant, &who, None).await?;
    if !crate::sends::valid_id(&w.message_id) {
        return Err((StatusCode::BAD_REQUEST, "messageId is 8 to 64 letters, digits, - or _".into()));
    }
    let conflict = |error: &str, message: &str| {
        Err((StatusCode::CONFLICT, json!({"error": error, "message": message}).to_string()))
    };
    let known = crate::sends::state(&app.db, &tenant, &person, &w.message_id).await.map_err(internal)?;
    match known.as_ref().map(|(target, state)| (target.as_str(), state.as_str())) {
        Some((target, _)) if target != w.to => {
            return Err((StatusCode::BAD_REQUEST, "this messageId was for another session".into()));
        }
        Some((_, "sending" | "sending_left")) => {
            return conflict("in_flight", "a try of it is on its way: wait for its answer");
        }
        _ => {}
    }
    // Delivered, unless the node holds it in the box: Claude Code put it back there unanswered (sc-10445).
    let delivered = known.as_ref().is_some_and(|(_, state)| state == "sent");
    // In a task of its own, so a phone that hangs up still has the outcome recorded.
    let app2 = app.clone();
    let task = tokio::spawn(async move {
        let node_id = format!("{person}/{}", w.message_id);
        let acted = crate::route::send_left_as_person(&app2, &tenant, &who, &w.to, &node_id).await?;
        let internal = |e: anyhow::Error| fleetlayer_protocol::rpc::RpcError::internal(e.to_string());
        let mine = std::iter::once(w.message_id.clone()).chain(acted.with.iter().cloned());
        match acted.done.as_str() {
            "sent" => {
                for id in mine.filter(|id| crate::sends::valid_id(id)) {
                    crate::sends::mark(&app2.db, &tenant, &person, &id, &w.to, "left").await.map_err(internal)?;
                    crate::sends::sent_from_box(&app2.db, &tenant, &person, &id).await.map_err(internal)?;
                }
            }
            "gone" => {
                for id in mine.filter(|id| crate::sends::valid_id(id)) {
                    crate::sends::mark(&app2.db, &tenant, &person, &id, &w.to, "gone").await.map_err(internal)?;
                }
            }
            _ => {}
        }
        Ok::<_, fleetlayer_protocol::rpc::RpcError>(acted)
    });
    let acted = task.await.map_err(|e| internal(e.into()))?.map_err(rpc_status)?;
    if acted.done == "nothing" && delivered {
        return conflict("delivered", "it was delivered already");
    }
    if acted.done == "nothing" {
        return conflict("nothing", "nothing of this message is waiting in that input line");
    }
    Ok(Json(json!({"done": acted.done, "with": acted.with})))
}
