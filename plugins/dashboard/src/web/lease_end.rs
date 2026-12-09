//! The Leases page as the person looking at it (sc-10266): ending a lease (Release, or Cancel while it waits) and what
//! each lease claims, both through the control plane as that person (`POST /v1/plugins/call` to the leases plugin,
//! which asks the access policy). Ending one is for whoever may close its holder's session (its owner, an admin); what
//! another person's lease claims shows only to someone the policy lets read the holder's session.

use std::collections::HashMap;

use super::*;
use crate::model::Snapshot;

#[derive(Deserialize)]
pub(crate) struct LeaseEndForm {
    csrf: String,
    /// The kind's tab to come back to.
    #[serde(default)]
    kind: Option<String>,
}

/// What each lease claims, as the leases plugin answers this person: by (the plugin's node, lease ID), each lease as
/// `list` gives it (`hidden: true` with its payload, reason and detail taken out when it isn't theirs to read).
pub(crate) type Claims = HashMap<(String, u64), Value>;

/// Why this viewer can't act on leases here, if they can't.
fn can_end(app: &App, v: &Viewer) -> Result<(), &'static str> {
    if app.view_only {
        return Err(crate::view_only::SAYS);
    }
    match (&app.source, app.acting_as(v)) {
        (Source::Demo(_), _) | (Source::Control(_), Some(_)) => Ok(()),
        (Source::Control(_), None) if v.person.is_none() => {
            Err("Ending a lease needs a person: sign in with your passkey rather than the login key.")
        }
        (Source::Control(_), None) => Err(
            "Ending a lease needs the dashboard's token to act as you: give it a delegate token (fleetlayer admin token add dashboard --scope delegate).",
        ),
    }
}

/// The plugin on `node` that keeps leases, as its readings name it.
fn plugin_on(snap: &Snapshot, node: &str) -> Option<String> {
    crate::capacity::newest(snap, "lease.kind")
        .into_iter()
        .find(|r| r.node == node)
        .map(|r| r.data["plugin"].as_str().unwrap_or("leases").to_string())
}

/// `POST /_/leases/<node>/<id>/end`: end a lease as the person, and come back to its tab saying how it went.
pub(crate) async fn lease_end(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, u64)>,
    Form(f): Form<LeaseEndForm>,
) -> Response {
    let tab = f
        .kind
        .as_deref()
        .map(|k| format!("kind={}&", form_urlencoded::byte_serialize(k.as_bytes()).collect::<String>()));
    let back = |ok: bool, words: &str| {
        let qs = flash_qs(&headers, if ok { "msg" } else { "err" }, words);
        Redirect::to(&format!("/leases?{}{qs}", tab.as_deref().unwrap_or(""))).into_response()
    };
    let v = match viewer(&app, &headers, "/leases").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !auth_eq(&v.csrf, &f.csrf) {
        return simple(
            StatusCode::FORBIDDEN,
            "Try again",
            "<p>That form had expired. Go back, reload and try again.</p>",
        );
    }
    if let Err(why) = can_end(&app, &v) {
        return back(false, why);
    }
    let (snap, _) = app.readings_for(&v, app.snapshot(&v).await).await;
    let Some(plugin) = plugin_on(&snap, &node) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let body = serde_json::json!({"node": node, "plugin": plugin, "method": "release", "args": {"id": id}});
    let answer = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => Ok(serde_json::json!({"ended": id})),
        (Source::Control(c), person) => c.post_for("/v1/plugins/call", &body, person).await,
    };
    match answer {
        Ok(_) => {
            tracing::info!(who = %v.label(), %node, lease = id, "ended a lease from the dashboard");
            app.cache.forget().await;
            back(true, &format!("Ended lease #{id}. Its holder is told."))
        }
        Err(Failed::Refused(m) | Failed::Unauthorized(m) | Failed::Missing(m)) => {
            back(false, &format!("Not ended: {}.", m.trim_end_matches('.')))
        }
        Err(e) => back(false, &failed_words(&e)),
    }
}

/// What the leases on the page claim, asked of each leases plugin as this person; None when the dashboard can't act
/// as them (the page then shows what the readings carry).
pub(crate) async fn claims(app: &App, v: &Viewer, snap: &Snapshot) -> Option<Claims> {
    let Source::Control(c) = &app.source else { return None };
    let person = app.acting_as(v)?;
    let mut plugins: Vec<(String, String)> = crate::capacity::newest(snap, "lease.kind")
        .into_iter()
        .map(|r| (r.node.clone(), r.data["plugin"].as_str().unwrap_or("leases").to_string()))
        .collect();
    plugins.sort();
    plugins.dedup();
    let mut out = Claims::new();
    for (node, plugin) in plugins {
        let body = serde_json::json!({"node": node, "plugin": plugin, "method": "list", "args": {"all": true}});
        match c.post_for("/v1/plugins/call", &body, Some(person)).await {
            Ok(list) => {
                for l in leases_in(&list) {
                    if let Some(id) = l["id"].as_u64() {
                        out.insert((node.clone(), id), l.clone());
                    }
                }
            }
            Err(e) => tracing::info!(%node, "couldn't ask the leases plugin what its leases claim: {e}"),
        }
    }
    Some(out)
}

/// Every lease in a `list` answer: each kind's held, waiting and asking ones, and the ended ones.
fn leases_in(list: &Value) -> Vec<&Value> {
    let mut out = vec![];
    for k in list["kinds"].as_array().into_iter().flatten() {
        for phase in ["held", "waiting", "asking"] {
            out.extend(k[phase].as_array().into_iter().flatten());
        }
    }
    out.extend(list["ended"].as_array().into_iter().flatten());
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_lease_in_a_list_is_found() {
        let list = serde_json::json!({"kinds": [{"held": [{"id": 1}], "waiting": [{"id": 2}], "asking": [{"id": 3}]}],
                                      "ended": [{"id": 4}], "unlisted": []});
        let ids: Vec<u64> = super::leases_in(&list).iter().filter_map(|l| l["id"].as_u64()).collect();
        assert_eq!(ids, [1, 2, 3, 4]);
    }
}
