//! A person takes over a session's browser tab from their phone (sc-9817): `POST /v1/sessions/browser/view` makes a
//! browser view, a stream between the person's device and the node serving the session's browser, which shows the tab
//! the session works in and takes the person's taps and typing.
//!
//! Who may: only from the person's own device, as their `attach` on the session decided with shares left out (a share
//! opens a say, never a takeover) and always asked, so it's a strong approval of this one view on the person's device,
//! and as their own `use_tool` on the browser (the sensitive-tool rules apply when the browser isn't theirs). Both are
//! decided again while it runs, with the device still signed in, and it ends after
//! [`l::BROWSER_VIEW_FOR_MS`] at the latest. One tab has one view at a time; a person has at most
//! [`VIEWS_A_PERSON`].
//!
//! The control plane copies what passes unread, as it does every tool stream. Sealing it between the device and the
//! node (Noise, to the node's own key, which the device anchors at the sign-in service) comes with the node's half
//! (sc-9817's later stages); until then nodes refuse to show a tab.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};

use sha2::Digest;

use crate::App;
use crate::db::now_ms;

/// The most browser views one person has open at once.
pub const VIEWS_A_PERSON: usize = 2;
/// The most browser views open at once in a tenant.
pub const VIEWS_A_TENANT: usize = 20;
/// How long an approved takeover waits to be used: the person approves on the device that's asking, so a few minutes
/// is plenty, and an approval nobody used soon isn't one anybody should spend later (sc-10109).
pub const APPROVAL_WAITS_MS: i64 = 5 * 60_000;
/// What marks an approval request as a browser takeover's: the bound part of its target (`<target>#browser-view:…`).
const BOUND: &str = "browser-view:";

/// Whether an approval request (its verb, and its target as kept, `<target>#<bound>`) is a browser takeover's: only its
/// own person approves it, never an admin for them (sc-10109). Only an `attach` counts: a tool call's bound part is the
/// hash its node sends, which a node could make look like a takeover's.
pub fn is_takeover(verb: &str, held: &str) -> bool {
    verb == "attach" && held.split_once('#').is_some_and(|(_, bound)| bound.starts_with(BOUND))
}

/// Of several connections to the same browser (`tool@node`), the newest: the one the session opened last, which it
/// works in. Different browsers stay apart, for the device to choose between.
async fn newest_of_each(app: &App, open: Vec<(String, String, String)>) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = vec![];
    let mut opened_at = std::collections::HashMap::new();
    for o in &open {
        let at: Option<i64> = sqlx::query_scalar("SELECT opened_at FROM tool_connections WHERE stream_id = ?")
            .bind(&o.0)
            .fetch_optional(&app.db)
            .await
            .ok()
            .flatten();
        opened_at.insert(o.0.clone(), at.unwrap_or(0));
    }
    for o in open {
        match out.iter_mut().find(|k| k.1 == o.1 && k.2 == o.2) {
            Some(k) if (opened_at[&o.0], &o.0) > (opened_at[&k.0], &k.0) => *k = o,
            Some(_) => {}
            None => out.push(o),
        }
    }
    out
}

#[cfg(test)]
#[test]
fn a_takeover_request_is_known_by_its_bound_target() {
    assert!(is_takeover("attach", "review@home#browser-view:browser@home:dev1:0123456789abcdef"));
    assert!(!is_takeover("attach", "review@home"));
    assert!(!is_takeover("use_tool", "tool:browser-view:x@home#9f86d081884c7d65"), "only the bound part counts");
    assert!(!is_takeover("use_tool", "tool:browser@home#browser-view:x"), "a node's own hash never makes one");
}

/// The session ID a node gives when one of its sessions opens a tool (`link/tool_open`'s `callerSessionId`): what a view
/// later finds the session's browser by (sc-10111). Not looked up now (a new session's first tool can come before its
/// node's word that it exists): a view matches it only against the IDs of that node's sessions at the time.
pub fn vouched_session(id: Option<&str>) -> Option<String> {
    let id = id.filter(|i| !i.is_empty() && i.len() <= 200 && !i.contains('@') && !i.chars().any(char::is_control))?;
    Some(id.to_string())
}

/// The IDs of the sessions on `node` that go by `name` now: the one whose ID it is, else those whose tab it is. And
/// whether the one session's tab is another's too.
async fn sessions_now(app: &App, tenant: &str, name: &str, node: &str) -> (Vec<String>, bool) {
    let sessions = crate::db::node_sessions(&app.db, tenant, node).await.unwrap_or_default();
    let id = |s: &Value| s["sessionId"].as_str().unwrap_or_default().to_string();
    if let Some(one) = sessions.iter().find(|s| s["sessionId"] == name) {
        let tab = one["meta"]["tab"].as_str().filter(|t| !t.is_empty());
        let shared = tab.is_some_and(|t| sessions.iter().any(|s| s["sessionId"] != name && s["meta"]["tab"] == t));
        return (vec![name.to_string()], shared);
    }
    let ids: Vec<_> = sessions.iter().filter(|s| s["meta"]["tab"] == name).map(id).filter(|i| !i.is_empty()).collect();
    let shared = ids.len() > 1;
    (ids, shared)
}

/// What a device asks for.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewRequest {
    /// The session, `<tab>@<node>`.
    pub session: String,
    /// Which browser, `<tool>@<node>`, when the session has more than one open.
    #[serde(default)]
    pub browser: Option<String>,
}

/// `POST /v1/sessions/browser/view`, from a person's own device only.
pub async fn post_view(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<ViewRequest>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let Some(device) = crate::devices::of(&app, &headers).await? else {
        return Err((StatusCode::FORBIDDEN, "a browser tab is taken over from a person's own signed-in device".into()));
    };
    let on = OnDevice { id: &device.id, person_id: &device.person, label: &device.label };
    // Boxed: deciding a takeover goes through several policy checks, and the evaluator needs the stack.
    let opened = Box::pin(open(&app, crate::db::DEFAULT_TENANT, &device.who(), on, &r)).await;
    Ok(Json(opened.map_err(crate::api::rpc_status)?))
}

/// The device asking: its ID, its person's ID and its label (shown in the approval request).
#[derive(Clone, Copy)]
pub struct OnDevice<'a> {
    pub id: &'a str,
    pub person_id: &'a str,
    pub label: &'a str,
}

/// Make a browser view for `person` (`person:<handle>`) on device `on`: the decision, the session's browser, the
/// stream, and the serving node told to show it. Answers `{streamId, browser, node, until}`.
pub async fn open(
    app: &Arc<App>,
    tenant: &str,
    person: &str,
    on: OnDevice<'_>,
    r: &ViewRequest,
) -> Result<Value, RpcError> {
    let (device, person_id) = (on.id, on.person_id);
    let (name, node) = r
        .session
        .rsplit_once('@')
        .filter(|(n, d)| !n.is_empty() && !d.is_empty() && *n != "-" && !n.contains(':'))
        .ok_or_else(|| RpcError::invalid_params(format!("{} isn't <tab>@<node>", r.session)))?;
    let asked = format!("{name}@{node}");
    crate::authz::act_rate(app, person, &asked)?;
    // The session by its canonical name: its tab now, never one it had before (another session may have that tab).
    let names = crate::authz::session_names(app, tenant, &asked).await;
    let mut target = names.first().cloned().unwrap_or_else(|| asked.clone());
    // The session's browser is found by the session's own ID, as its node vouched when the browser opened: never by a
    // tab name it had then, which another session may have now (sc-10111). A session asked for by its ID whose tab
    // another session has too is decided (and its approval worded) by its ID, so what's approved is what's shown.
    let (ids, shared_tab) = sessions_now(app, tenant, name, node).await;
    if shared_tab && let [one] = ids.as_slice() {
        target = format!("{one}@{node}");
    }
    // Nothing about the session (whether it exists, what it has open, who's watching) to someone who couldn't take
    // it over anyway: decided quietly first (no audit entry, no approval request).
    let refused = || RpcError::refused(format!("you can't take over {asked}'s browser tab"));
    let quiet = crate::shares::without(crate::authz::dry(app, tenant, person, "attach", &target)).await;
    if matches!(quiet, crate::authz::Dry::Denied) {
        return Err(refused());
    }
    // The session's own connection to a browser, found before anything is asked: no approval for a view of nothing.
    let browsers = app.links.tools.lock().await.clone();
    let is_browser = |tool: &str, on: &str| {
        browsers
            .get(&(tenant.to_string(), on.to_string()))
            .is_some_and(|ts| ts.iter().any(|t| t.name == tool && t.browser))
    };
    // One session only: two going by one tab would have the view decided (and approved) on one and given the other's
    // browser.
    if ids.len() > 1 {
        return Err(RpcError::refused(format!(
            "{} sessions on {node} are called {name}: ask for one by its session ID",
            ids.len()
        )));
    }
    let open: Vec<_> = app
        .streams
        .of_sessions(tenant, node, &ids)
        .await
        .into_iter()
        .filter(|(_, tool, on)| !tool.contains(':') && is_browser(tool, on))
        .collect();
    // Only the browsers they may use count, decided quietly: someone who couldn't use one learns nothing more about it
    // (which it is, whether someone watches it) than that the session has a browser open.
    let mut usable = vec![];
    for o in &open {
        let b = format!("tool:{}@{}", o.1, o.2);
        if !matches!(
            crate::shares::without(crate::authz::dry(app, tenant, person, "use_tool", &b)).await,
            crate::authz::Dry::Denied
        ) {
            usable.push(o.clone());
        }
    }
    if usable.is_empty() && !open.is_empty() {
        return Err(refused());
    }
    let mut open = newest_of_each(app, usable).await;
    if let Some(b) = &r.browser {
        open.retain(|(_, tool, on)| format!("{tool}@{on}") == *b);
    }
    let (tool_stream, tool, serve_node) = match open.as_slice() {
        [] => {
            return Err(RpcError::refused(format!(
                "{target} has no browser open now: it opens one the next time it uses a browser tool"
            )));
        }
        [one] => one.clone(),
        many => {
            let list: Vec<String> = many.iter().map(|(_, t, n)| format!("{t}@{n}")).collect();
            return Err(RpcError::invalid_params(format!(
                "{target} has more than one browser open: say which with browser (one of {})",
                list.join(", ")
            )));
        }
    };
    let browser = format!("tool:{tool}@{serve_node}");
    // Their own access to the browser, as for any tool (a sensitive tool's rules included), shares left out.
    crate::shares::without(crate::authz::check_why(app, tenant, person, "use_tool", &browser, None)).await?;
    // Nobody approves a view that would be refused anyway: the same check, decided again as the view is made.
    let limits = crate::streams::ViewLimits { a_person: VIEWS_A_PERSON, a_tenant: VIEWS_A_TENANT };
    if let Err(why) = app.streams.may_view(tenant, person, &tool_stream, limits).await {
        return Err(RpcError::refused(why));
    }
    // Nor a view of a node that's offline: the approval would be spent on nothing.
    if app.links.peer(tenant, &serve_node).await.is_none() {
        return Err(RpcError::not_here(format!("node {serve_node} is offline")));
    }
    // The takeover itself: always asked and approved once, a strong approval of this one view, never through a share.
    // The request names the person as its owner, so they approve it themselves (never an admin for them), and it's
    // bound to this device and this browser connection: another device of theirs, or another connection, can't spend it
    // (sc-10109).
    let detail = format!(
        "take over {target}'s browser tab ({tool} on {serve_node}) on your device {}: see it live, tap and type in it, \
         while the agent waits",
        on.label
    );
    let connection = &hex::encode(sha2::Sha256::digest(tool_stream.as_bytes()))[..16];
    crate::shares::without(crate::route::check_bound_asking(
        app,
        tenant,
        person,
        "attach",
        &target,
        &format!("{BOUND}{tool}@{serve_node}:{device}:{connection}"),
        &detail,
    ))
    .await?;
    // The takeover's own approval is spent above (once); an approval of the browser for a while (a sensitive tool's)
    // that ends sooner ends the view sooner.
    let mut until = now_ms() + l::BROWSER_VIEW_FOR_MS;
    if let Some(at) =
        crate::authz::strong_until(app, tenant, person, "use_tool", &browser).await.map_err(RpcError::internal)?
    {
        until = until.min(at);
    }
    let record = |decision: &str, reason: String| crate::audit::Entry {
        decision: decision.into(),
        subject: person.into(),
        verb: "browser.view".into(),
        target: target.clone(),
        reason,
    };
    let failed = |why: String| async {
        if let Err(e) = app.audit.record(&app.db, tenant, record("failed", why)).await {
            tracing::error!("recording a browser view that failed: {e}");
        }
    };
    // On record before the node shows anything.
    let taking = format!("taking over its browser tab ({tool} on {serve_node})");
    app.audit.record(&app.db, tenant, record("allowed", taking)).await.map_err(|e| {
        tracing::error!("the audit log can't be written, so {target}'s browser tab isn't shown: {e}");
        RpcError::refused("the control plane's audit log can't be written now, so the tab isn't shown")
    })?;
    let Some(server) = app.links.peer(tenant, &serve_node).await else {
        failed(format!("{serve_node} is offline")).await;
        return Err(RpcError::not_here(format!("node {serve_node} is offline")));
    };
    // Decided again while it runs on the session by its ID, so a renamed session is still the one checked, never
    // another that now has its old tab.
    let session_id = app.streams.session_of(&tool_stream).await;
    let recheck = session_id.as_ref().map_or_else(|| target.clone(), |s| format!("{s}@{node}"));
    let grants = vec![
        (person.to_string(), "attach".to_string(), recheck),
        (person.to_string(), "use_tool".to_string(), browser.clone()),
    ];
    let view = crate::streams::NewView { person, device, of: &tool_stream, grants, until, limits };
    let made = app.streams.create_view(&app.db, tenant, &tool, &serve_node, view).await;
    let id = match made {
        Ok(Ok(id)) => id,
        Ok(Err(why)) => {
            failed(why.to_string()).await;
            return Err(RpcError::refused(why));
        }
        Err(e) => {
            failed(format!("the control plane couldn't make the view: {e}")).await;
            return Err(RpcError::internal(e));
        }
    };
    // A view nobody opens is forgotten.
    let (app2, id2) = (app.clone(), id.clone());
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        app2.streams.forget(&id2).await;
    });
    let caller = app.streams.caller_of(&tool_stream).await.unwrap_or_else(|| target.clone());
    let session = caller.clone();
    let serve = l::BrowserViewServe {
        stream_id: id.clone(),
        tool_stream_id: tool_stream,
        tool: tool.clone(),
        caller,
        person: person.into(),
        until,
        tenant: tenant.into(),
        person_id: person_id.into(),
    };
    let asked_node = server
        .request_within::<_, Value>(l::method::BROWSER_VIEW_SERVE, &serve, std::time::Duration::from_secs(20))
        .await;
    if let Err(e) = asked_node {
        app.streams.forget(&id).await;
        crate::streams::finish(app, &id, 0, 0, &format!("refused: {}", e.message)).await;
        failed(format!("refused by {serve_node}: {}", e.message)).await;
        return Err(e);
    }
    // What the device describes the view as in its handshake, the same as the node is told: a plane that tells them
    // different things breaks the seal (`fleetlayer_plane::view::View`).
    Ok(json!({"streamId": id, "browser": format!("{tool}@{serve_node}"), "node": serve_node, "until": until,
        "session": session, "tenant": tenant, "personId": person_id}))
}
