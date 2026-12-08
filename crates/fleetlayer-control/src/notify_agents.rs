//! `link/notify`: an agent reads or changes a person's notification settings, within the rules in `notify.rs`.

use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use super::{Change, Settings, effective, write};
use crate::App;
use crate::audit::Entry;

fn internal(e: impl std::fmt::Display) -> RpcError {
    RpcError::internal(e)
}

/// A session a caller on `from_node` named: `<tab or ID>@<node>`, a tab or ID on its own node, or `@<node>` with a
/// sealed address. Answers (ID, node, tab, whether it was sealed). A session ID matches any session the plane lists;
/// a tab only a running one, and only when one session has it.
pub async fn resolve(
    app: &App,
    tenant: &str,
    from_node: &str,
    caller: &str,
    to: &str,
    address: Option<&Value>,
) -> Result<(String, String, Option<String>, bool), RpcError> {
    let (mut name, node) = match to.rsplit_once('@') {
        Some((n, node)) if !node.is_empty() => (n.to_string(), node.to_string()),
        _ => (to.to_string(), from_node.to_string()),
    };
    let sealed =
        crate::route::unseal_target(app, tenant, &format!("{caller}@{from_node}"), &node, &mut name, address).await?;
    // On another node, one answer whether it's missing, ambiguous or not the caller's to read (checked after): nothing
    // tells it what's there.
    let elsewhere = node != from_node;
    let unknown = || RpcError::no_such(&format!("no session named '{name}' on {node} that you may read"), vec![]);
    let sessions = crate::db::node_sessions(&app.db, tenant, &node).await.map_err(internal)?;
    let by_id = sessions.iter().find(|s| s["sessionId"].as_str() == Some(name.as_str()));
    let s = match by_id {
        Some(s) => s,
        None => {
            let running = |s: &&Value| s["meta"]["running"] != json!(false) && s["ended"].is_null();
            let tabbed: Vec<&Value> =
                sessions.iter().filter(running).filter(|s| s["meta"]["tab"].as_str() == Some(name.as_str())).collect();
            match tabbed.as_slice() {
                [one] => *one,
                _ if elsewhere => return Err(unknown()),
                [] => return Err(RpcError::no_such(&format!("no session named '{name}' on {node}"), vec![])),
                _ => return Err(RpcError::refused(format!("{name} is ambiguous on {node}: give its session ID"))),
            }
        }
    };
    let id = s["sessionId"].as_str().unwrap_or_default().to_string();
    Ok((id, node, s["meta"]["tab"].as_str().map(str::to_string), sealed))
}

/// `link/notify` from `from_node`: read or change the settings of the person named (or the node's owner).
pub async fn from_agent(app: &App, tenant: &str, from_node: &str, r: l::NotifySettings) -> Result<Value, RpcError> {
    let plain = |c: &str| !c.is_empty() && !c.contains([':', '@']);
    if r.caller != "-" && !r.caller.strip_prefix("plugin:").map_or(plain(&r.caller), plain) {
        return Err(RpcError::invalid_params(format!("{} isn't a caller a node can name", r.caller)));
    }
    let caller = format!("{}@{from_node}", r.caller);
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let t = fleet.tenant(tenant).ok_or_else(|| RpcError::refused("this node's tenant has no people"))?;
    if t.foreign(&fleet, &caller) {
        return Err(RpcError::refused(format!("{from_node}'s owner isn't one of this control plane's people")));
    }
    let owner = t.node_owner(&fleet, &caller);
    let handle = match r.person.as_deref().map(|p| p.trim().trim_start_matches("person:")) {
        Some(h) if !h.is_empty() => h.to_string(),
        _ => owner.strip_prefix("person:").map(str::to_string).ok_or_else(|| {
            RpcError::refused(format!("{from_node} isn't one person's node: say whose notifications (--for <handle>)"))
        })?,
    };
    let person = t
        .people
        .get(&handle)
        .map(|p| p.id.clone())
        .ok_or_else(|| RpcError::no_such(&format!("no person called {handle}"), vec![]))?;
    let who = format!("person:{handle}");
    let for_owner = owner == who;
    let session = match &r.session {
        Some(s) => Some(resolve(app, tenant, from_node, &r.caller, s, r.address.as_ref()).await?),
        None => None,
    };
    let refused = |why: String| RpcError::refused(why);
    if let Some((id, node, tab, _)) = &session {
        let about = format!("{}@{node}", tab.as_deref().unwrap_or(id));
        // Both must be able to read it: the agent to name it, the person for it to notify them at all.
        if !crate::authz::may_read(app, tenant, &caller, &about).await {
            return Err(RpcError::no_such(&format!("no session named '{about}' that you may read"), vec![]));
        }
        if !crate::route::may_read_session(app, tenant, &who, &about, Some(id), node).await {
            return Err(refused(format!("{handle} may not read {about}, so it never notifies them")));
        }
    }
    let settings = Settings::of(&app.db, tenant, &person).await.map_err(internal)?;
    if !for_owner {
        let Some((id, node, _, _)) = &session else {
            return Err(refused(format!(
                "an agent sets someone else's notifications only for a session shared with them: name it (--session); \
                 {handle}'s defaults are theirs, or their own agents', to set"
            )));
        };
        if !settings.agents_may() {
            return Err(refused(format!("{handle} doesn't let agents set their notifications")));
        }
        let started = match crate::authz::caller_session(&r.caller, r.caller_session_id.as_deref()) {
            Some(me) => crate::parents::started_by_id(app, tenant, node, id).await == Some(format!("{me}@{from_node}")),
            None => false,
        };
        // A session it started, or one on its own node shared with them: never any session it can merely read.
        let shared = *node == from_node && crate::shares::shared_by(app, tenant, &who, node, id).await.is_some();
        if !shared && !started {
            return Err(refused(format!(
                "an agent sets {handle}'s notifications only for a session it started, or one on its own node shared \
                 with them"
            )));
        }
    }
    let change = Change { events: r.events, devices: r.devices, muted: r.muted, reset: r.reset, agents_may: None };
    let change = change.clean(session.is_some()).map_err(RpcError::invalid_params)?;
    let at = session.as_ref().map(|(id, node, _, _)| (node.as_str(), id.as_str()));
    if !change.is_empty() {
        let scope = at.map(|(node, id)| format!(" session:{id}@{node}")).unwrap_or_default();
        let entry = Entry {
            decision: "changed".into(),
            subject: caller.clone(),
            verb: "notify".into(),
            target: format!("{who}{scope}"),
            reason: format!("{}{}", change.describe(), r.justification.map(|j| format!(" ({j})")).unwrap_or_default()),
        };
        app.audit.record(&app.db, tenant, entry).await.map_err(internal)?;
        write(&app.db, tenant, &person, at, &change, &caller).await.map_err(internal)?;
        app.links.fleet_touched();
    }
    let mut out = json!({"person": handle});
    match at {
        Some((node, id)) => {
            let e = effective(&app.db, tenant, &person, node, id).await.map_err(internal)?;
            out["session"] = json!(format!("{id}@{node}"));
            out["settings"] = e.json();
        }
        None => {
            let s = Settings::of(&app.db, tenant, &person).await.map_err(internal)?;
            out["settings"] = s.json()["defaults"].clone();
            out["agentsMay"] = json!(s.agents_may());
        }
    }
    Ok(out)
}
