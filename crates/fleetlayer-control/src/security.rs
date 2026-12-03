//! The `security` channel: what happened to a person's sign-in and access (a sign-in, a passkey added or removed, an
//! approver key that became active or was removed, sign-out everywhere, a node's workload key), each with the person's
//! verified address, for a mail plugin to tell them (sc-8997). Its events carry addresses, client addresses and
//! device labels, so only a plugin an `allow` rule names exactly may subscribe (as for `people`), and only the control
//! plane publishes on it.

use serde_json::{Value, json};

use crate::App;

pub const CHANNEL: &str = "security";

/// The source its events are published under, which a mail plugin checks.
pub const SOURCE: &str = "fleetlayer security";

/// A device label or client as it may appear in an event: one plain line, at most 80 characters.
pub fn label(s: &str) -> Option<String> {
    let s: String = s.chars().filter(|c| !c.is_control()).take(80).collect();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// An IP address, checked: anything that doesn't parse as one isn't passed on.
pub fn ip(s: &str) -> Option<String> {
    s.trim().parse::<std::net::IpAddr>().ok().map(|a| a.to_string())
}

/// Publish `kind` about the person `handle` (`person:<handle>` is the subject), with their name and verified address
/// added to `body`. `dedupe` keeps one event per thing that happened (an approver key's activation).
pub async fn publish(
    app: &App,
    tenant: &str,
    kind: &str,
    handle: &str,
    summary: String,
    mut body: Value,
    dedupe: Option<String>,
) {
    let people = crate::people::people(&app.db).await.unwrap_or_default();
    let fleet = app.authz.fleet(&app.db).await.ok();
    let id = fleet
        .as_ref()
        .and_then(|f| f.tenant(tenant))
        .and_then(|t| t.handles.iter().find(|(_, h)| h.as_str() == handle).map(|(id, _)| id.clone()));
    let person = id.as_deref().and_then(|id| people.iter().find(|p| p.id == id));
    body["handle"] = json!(handle);
    body["personId"] = json!(id);
    body["name"] = json!(person.map(|p| p.display_name.clone()).filter(|n| !n.is_empty()));
    body["email"] = json!(person.and_then(|p| p.email.clone()));
    let e = fleetlayer_protocol::ext::Event {
        channel: CHANNEL.into(),
        kind: kind.into(),
        subject: Some(format!("person:{handle}")),
        at: jiff::Timestamp::now(),
        dedupe_key: dedupe,
        summary,
        body,
    };
    if let Err(e) = crate::route::publish(app, tenant, e, SOURCE).await {
        tracing::warn!(kind, "publishing a security event: {}", e.message);
    }
}

/// An approver key stopped deciding: removed by its person or an admin, or refused at enrolment.
pub async fn approver_removed(app: &App, tenant: &str, key: &str, by: &str) {
    let Ok(Some(k)) = crate::approvers::get(&app.db, tenant, key).await else { return };
    publish(
        app,
        tenant,
        "approver.removed",
        &k.handle,
        format!("Approver key {:?} from {} was removed by {by}", k.name, k.node),
        json!({"id": k.id, "device": k.name, "node": k.node, "by": by}),
        Some(format!("{}/removed", k.id)),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_addresses_are_checked() {
        assert_eq!(label("  Nathan's iPhone\n").as_deref(), Some("Nathan's iPhone"));
        assert_eq!(label(&"x".repeat(200)).map(|l| l.len()), Some(80));
        assert_eq!(label(" \u{7} "), None);
        assert_eq!(ip("203.0.113.9").as_deref(), Some("203.0.113.9"));
        assert_eq!(ip("2001:db8::1").as_deref(), Some("2001:db8::1"));
        assert_eq!(ip("203.0.113.9, 10.0.0.1"), None);
    }
}
