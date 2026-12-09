//! Who gets an event on `access` or `secrets` (sc-10254): requests, their answers, refusals and redacted secrets are
//! about someone's agents and machines, and the agent's own words go with a request. On a plane with more than one
//! person, an agent subscribed to those channels gets only what's about its own person (or team): their agents' requests
//! and refusals, the requests they decide, and their machines' secrets. One person's agents never read another's.
//!
//! A person's own view of the same events is `api::Reader::show`; this is the same rule for delivery to agents.

use serde_json::Value;

use crate::App;
use crate::directory::node_of;
use crate::people::Owner;

/// The channels this rule covers.
pub const CHANNELS: &[&str] = &["access", "secrets"];

/// Whether agent (or plugin) `target` may have event `kind` (`body`) on `channel`, about `subject`.
pub async fn may_have(
    app: &App,
    tenant: &str,
    channel: &str,
    kind: &str,
    subject: Option<&str>,
    body: &Value,
    target: &str,
) -> bool {
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return false };
    let Some(t) = fleet.tenant(tenant) else { return false };
    // One person who signs in, and no machine of someone outside the tenant's: everything on the plane is theirs.
    let people = t.people.values().filter(|p| p.role != crate::people::AUTOMATION).count();
    let outsider = fleet
        .node_owners
        .iter()
        .any(|((tn, _), o)| tn == tenant && matches!(o, Some(Owner::Person(id)) if !t.handles.contains_key(id)));
    if people <= 1 && !outsider {
        return true;
    }
    // A person's own events are theirs; an agent's or a machine's, its machine's owner's.
    let owner_of = |name: &str| -> Option<Owner> {
        if let Some(handle) = name.strip_prefix("person:") {
            return t.people.get(handle).map(|p| Owner::Person(p.id.clone()));
        }
        t.owner_of_node(&fleet, node_of(name)?).cloned()
    };
    let mine = node_of(target).and_then(|n| t.owner_of_node(&fleet, n)).cloned();
    // A tenant's own machine (a server the plane runs) is the admins'.
    let admin = match &mine {
        Some(Owner::Person(id)) => t.handles.get(id).and_then(|h| t.people.get(h)).is_some_and(|p| p.role == "admin"),
        Some(Owner::Tenant(_)) => true,
        _ => false,
    };
    // What the event is about: the agent that asked or was refused, the person it names, or the machine it's on.
    let handle = body["handle"].as_str().map(|h| format!("person:{h}"));
    let about = [body["from"].as_str(), body["by"].as_str(), handle.as_deref(), subject, body["node"].as_str()]
        .into_iter()
        .flatten()
        .find(|a| !a.is_empty());
    let theirs = about.map(owner_of);
    if let (Some(m), Some(Some(o))) = (&mine, &theirs)
        && m == o
    {
        return true;
    }
    // A request, its answer, or an approval revoked: also the agents of whoever decides it.
    if matches!(kind, "access.ask" | "access.decided" | "access.revoked") {
        let route = crate::stepup::Route {
            owner: body["owner"].as_str().map(str::to_string),
            goes_to: body["goes_to"].as_str().map(str::to_string),
        };
        let decides = |o: &str| match &mine {
            Some(Owner::Person(id)) => t.handles.get(id).is_some_and(|h| crate::stepup::owns(t, h, o)),
            Some(Owner::Team { team, .. }) => o.strip_prefix("team:") == Some(team.as_str()),
            _ => false,
        };
        return route.decided_by(admin, decides);
    }
    // A subscription that stopped or applies again (sc-10305): the agent's owner's (above), and the admins' when the
    // agent's machine is nobody's or the tenant's, as with refusals: never another person's agent to them.
    if matches!(kind, super::lapses::STOPPED | super::lapses::RESUMED) {
        return admin && matches!(theirs, None | Some(None) | Some(Some(Owner::Tenant(_))));
    }
    // Anything else about a machine nobody owns (a secret redacted on a shared build box, a key that doesn't match)
    // is the admins' to act on: they'd hear nothing of it otherwise.
    channel == "secrets" && admin && !matches!(theirs, Some(Some(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use serde_json::json;
    use std::sync::Arc;

    /// Nathan (an admin) owns `laptop`, Masha (a member) owns `mac`; `box` is nobody's.
    async fn household() -> Arc<App> {
        let app = Arc::new(App {
            db: db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        for node in ["laptop", "mac", "box"] {
            db::enrol(&app.db, db::DEFAULT_TENANT, node).await.unwrap();
        }
        let mut ids = vec![];
        for (handle, role) in [("nathan", "admin"), ("masha", "member")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(&app.db, "default", i, "admin").await.unwrap();
            let who = crate::people::Redeemer::New { display_name: handle };
            ids.push(crate::people::invite_redeem(&app.db, &code, who).await.unwrap().person);
        }
        for (node, id) in [("laptop", &ids[0]), ("mac", &ids[1])] {
            let owner = Owner::Person(id.clone());
            crate::people::node_owner(&app.db, "default", node, Some(&owner), "admin", "default").await.unwrap();
        }
        app
    }

    /// The kind the test bodies stand for: a request (it names who decides), a refusal, or a redacted secret.
    fn kind_of(channel: &str, body: &Value) -> &'static str {
        match (channel, body.get("approved").is_some(), body.get("to").is_some()) {
            ("secrets", ..) => "secrets.redacted",
            (_, true, _) => "access.decided",
            (_, _, true) => "access.denied",
            _ => "access.ask",
        }
    }

    async fn has(app: &App, channel: &str, subject: Option<&str>, body: Value, target: &str) -> bool {
        may_have(app, "default", channel, kind_of(channel, &body), subject, &body, target).await
    }

    #[tokio::test]
    async fn a_request_reaches_only_its_askers_and_its_deciders_agents() {
        let app = household().await;
        // Masha's agent asks for something of hers: it goes to her.
        let hers = json!({"from": "helper@mac", "detail": "read the bank statement", "goes_to": "person:masha"});
        assert!(has(&app, "access", None, hers.clone(), "approve@mac").await, "her own agents");
        assert!(!has(&app, "access", None, hers.clone(), "approve-mac@laptop").await, "not his machine");
        assert!(!has(&app, "access", None, hers, "anything@box").await, "nor a machine nobody owns");
        // Something nobody in particular owns goes to the admins: his agents decide it, and hers asked.
        let tenants = json!({"from": "helper@mac", "detail": "deploy"});
        assert!(has(&app, "access", None, tenants.clone(), "approve-mac@laptop").await, "an admin decides");
        assert!(has(&app, "access", None, tenants, "approve@mac").await, "her agent asked");
        // His agent's request never reaches hers, nor its answer.
        let his = json!({"from": "finances@laptop", "detail": "the tax return", "goes_to": "person:nathan"});
        assert!(!has(&app, "access", None, his.clone(), "approve@mac").await);
        let decided = json!({"from": "finances@laptop", "approved": true, "by": "person:nathan"});
        assert!(!has(&app, "access", None, decided, "approve@mac").await);
        // A refusal of his agent is his.
        let denied = json!({"from": "finances@laptop", "to": "tool:1password@laptop", "verb": "call"});
        assert!(has(&app, "access", None, denied.clone(), "approve-mac@laptop").await);
        assert!(!has(&app, "access", None, denied, "approve@mac").await);
    }

    #[tokio::test]
    async fn a_redacted_secret_reaches_only_its_machines_owners_agents() {
        let app = household().await;
        let leak = json!({"reference": "op://Private/bank/password"});
        assert!(has(&app, "secrets", Some("-@mac"), leak.clone(), "keeper@mac").await);
        assert!(!has(&app, "secrets", Some("-@mac"), leak, "keeper@laptop").await);
    }

    /// What the review of sc-10254 found: a secret on a machine nobody owns goes to the admins' agents (or nobody
    /// would rotate it); another person's refusals don't (as `GET /v1/events` hides them from the admin); an event that
    /// names a person by handle is theirs.
    #[tokio::test]
    async fn unowned_secrets_go_to_admins_and_refusals_stay_their_persons() {
        let app = household().await;
        let leak = json!({"reference": "op://Shared/deploy/token"});
        assert!(has(&app, "secrets", Some("-@box"), leak.clone(), "keeper@laptop").await, "the admin's agents");
        assert!(!has(&app, "secrets", Some("-@box"), leak, "keeper@mac").await, "not a member's");
        let denied = json!({"from": "helper@mac", "to": "tool:1password@laptop", "verb": "call"});
        assert!(!has(&app, "access", None, denied, "approve-mac@laptop").await, "her refusal isn't his");
        let approver = json!({"handle": "masha", "fingerprint": "ab:cd"});
        let e = may_have(&app, "default", "access", "access.approver", Some("person:masha"), &approver, "approve@mac");
        assert!(e.await, "her new approver key: her agents are told");
        let e = may_have(&app, "default", "access", "access.approver", Some("person:masha"), &approver, "x@laptop");
        assert!(!e.await, "not his");
    }

    /// sc-10305: a subscription that stopped is its agent's owner's, and the admins' only when the agent's machine is
    /// nobody's: never another person's agent to them.
    #[tokio::test]
    async fn a_stopped_subscription_is_its_owners_and_an_unowned_machines_the_admins() {
        let app = household().await;
        let stopped = async |from: &str, to: &str| {
            let b = json!({"from": from, "channel": "ci"});
            may_have(&app, "default", "access", crate::route::SUBSCRIPTION_STOPPED, Some(from), &b, to).await
        };
        assert!(stopped("helper@mac", "approve@mac").await, "her own agents");
        assert!(!stopped("helper@mac", "approve-mac@laptop").await, "not the admin's: her agent is hers");
        assert!(stopped("ci@box", "approve-mac@laptop").await, "a machine nobody owns: the admins'");
        assert!(!stopped("ci@box", "approve@mac").await, "not a member's");
    }

    #[tokio::test]
    async fn with_one_person_every_agent_hears_everything_as_before() {
        let app = Arc::new(App {
            db: db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        db::enrol(&app.db, db::DEFAULT_TENANT, "box").await.unwrap();
        let i = crate::people::NewInvite { handle: "nathan", role: "admin", teams: &[], person: None };
        let code = crate::people::invite(&app.db, "default", i, "admin").await.unwrap();
        let who = crate::people::Redeemer::New { display_name: "nathan" };
        crate::people::invite_redeem(&app.db, &code, who).await.unwrap();
        // Someone who never signs in (an automation person) doesn't make it two.
        crate::people::person_add(&app.db, "default", "ci", None, "admin").await.unwrap();
        let req = json!({"from": "helper@box", "detail": "deploy"});
        assert!(has(&app, "access", None, req, "keeper@box").await, "a machine nobody owns, with one person");
    }
}
