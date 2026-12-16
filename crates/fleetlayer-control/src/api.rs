//! The control plane's API, for programs that read the fleet (the dashboard, the web and phone apps, Quietdeck's deck):
//! `GET /v1/fleet`, `/v1/handoffs`, `/v1/events`, `/v1/subscriptions`, `/v1/endpoints`, `/v1/summaries`, `/v1/readings`, `/v1/tools`,
//! and `POST
//! /v1/sessions/<id>/catchup`. Each needs a bearer token: the admin token file's, or an API token
//! (`fleetlayer admin token add <name> --scope read`). A self-hosted control plane has one tenant; the
//! hosted one will sign people in instead.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::App;
use crate::db::{self, DEFAULT_TENANT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Read,
    Admin,
    /// A service that only sends messages, as `service:<token name>`.
    Send,
    /// A deck that reads approvals and windows, decides approvals and closes windows (`stepup.rs`).
    Approve,
    /// A service that people sign in to (the dashboard): reads like `Read`, and acts only for the person it names in
    /// `Fleetlayer-Person`, as that person.
    Delegate,
    /// A service that speaks for people and nothing else (a page's chat and Share pane): says something in a session,
    /// resumes one and shares a page (`/v1/shares`) as the person it names, and reads the fleet's sessions. No
    /// approvals, events, people or audit.
    Speak,
    /// A service that shows people the fleet and nothing else (a view-only dashboard, sc-9994): reads like `Delegate`,
    /// as the person it names in `Fleetlayer-Person` and only as them (a request naming nobody is refused), and is
    /// refused by every route that changes something: approvals, saying and resuming, sharing, people, notification
    /// settings, approver keys, policy. The refusal is here in the control plane, not only in the dashboard's routes.
    View,
}

/// The header a delegate token names the signed-in person in (their person ID, the sign-in's `sub`).
pub const PERSON_HEADER: &str = "fleetlayer-person";

/// The header a delegate token names the signed-in person's sign-in session in (the `sid` of the ID token the
/// dashboard verified when they signed in), for the changes that need a passkey used in that same session.
pub const SID_HEADER: &str = "fleetlayer-sid";

/// The sign-in session the request acts in, for `people::passkey_fresh`: a device token's own (stored when it was
/// issued; the device never presents one), or the `Fleetlayer-Sid` a delegate token sends beside Fleetlayer-Person.
/// Any other token, or a header that isn't a sid: none, so no passkey use counts.
pub(crate) async fn acting_sid(app: &App, headers: &HeaderMap) -> Result<Option<String>, (StatusCode, String)> {
    if let Some(device) = crate::devices::of(app, headers).await? {
        return Ok(device.sid);
    }
    if scope_of(app, headers).await != Some(Scope::Delegate) {
        return Ok(None);
    }
    let sid = headers.get(SID_HEADER).and_then(|v| v.to_str().ok()).filter(|s| crate::people::valid_sid(s));
    Ok(sid.map(str::to_string))
}

/// The scope the request's bearer token has: the admin token file's, or an API token's.
pub(crate) async fn scope_of(app: &App, headers: &HeaderMap) -> Option<Scope> {
    let token = headers.get("authorization")?.to_str().ok()?.strip_prefix("Bearer ")?;
    if let Some(expected) = &app.admin_token_hash.hash()
        && bool::from(db::hash(token).as_bytes().ct_eq(expected.as_bytes()))
    {
        return Some(Scope::Admin);
    }
    match db::token_scope(&app.db, token).await.ok().flatten() {
        Some((tenant, scope)) if tenant == DEFAULT_TENANT => match scope.as_str() {
            "read" => Some(Scope::Read),
            "admin" => Some(Scope::Admin),
            "send" => Some(Scope::Send),
            "approve" => Some(Scope::Approve),
            "delegate" => Some(Scope::Delegate),
            "speak" => Some(Scope::Speak),
            "view" => Some(Scope::View),
            // A key-log token reads the key log's subjects and nothing else: no scope here, so every route but that
            // one refuses it (`key_subjects::is_key_log_token`, sc-12369)
            db::KEY_LOG_SCOPE => None,
            // A scope this release doesn't know (a newer one's, after a rollback) reads nothing
            _ => None,
        },
        _ => None,
    }
}

#[path = "api_outside.rs"]
pub(crate) mod outside;

#[path = "api_overflow_cap.rs"]
pub(crate) mod overflow_cap;

pub(crate) type ApiResult = Result<Json<Value>, (StatusCode, String)>;

/// Who a read of the fleet or events is for (sc-7961).
#[derive(Debug, Clone, PartialEq)]
pub enum Reader {
    /// Everything: the admin token, a read token without an owner, a delegate token naming no person.
    All,
    /// What one person (`person:<handle>`) may read: a read token scoped to them (on `channels` when it has them), or
    /// a delegate token whose request names them (Fleetlayer-Person).
    As { who: String, channels: Option<Vec<String>> },
}

pub(crate) fn bearer_of(headers: &HeaderMap) -> &str {
    headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("")
}

/// The policy's name for a person of the default tenant, by their ID: `person:<handle>`.
async fn person_name(app: &App, id: &str) -> Result<String, (StatusCode, String)> {
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    fleet
        .tenant(DEFAULT_TENANT)
        .and_then(|t| t.handles.get(id))
        .map(|h| format!("person:{h}"))
        .ok_or((StatusCode::FORBIDDEN, format!("{id} isn't one of this tenant's people")))
}

/// Who the request reads the fleet and events as.
pub(crate) async fn reader(app: &App, headers: &HeaderMap) -> Result<Reader, (StatusCode, String)> {
    match scope_of(app, headers).await {
        Some(Scope::Read) => match db::read_token_scope(&app.db, bearer_of(headers)).await.map_err(internal)? {
            Some((Some(owner), channels)) => Ok(Reader::As { who: person_name(app, &owner).await?, channels }),
            _ => Ok(Reader::All),
        },
        Some(Scope::Delegate) => {
            match headers.get(PERSON_HEADER).and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty()) {
                Some(id) => Ok(Reader::As { who: person_name(app, id).await?, channels: None }),
                None => Ok(Reader::All),
            }
        }
        Some(Scope::View) => Ok(Reader::As { who: viewing_person(app, headers).await?, channels: None }),
        _ => Ok(Reader::All),
    }
}

/// A read token scoped to a person reads the fleet and events only (`GET /v1/fleet`, `/v1/events`), filtered to
/// what that person may read; every other route refuses it until it filters per person too. Delegate tokens aren't
/// held to this: a route that doesn't filter keeps answering them as before (the dashboard's pages).
async fn refuse_scoped(app: &App, headers: &HeaderMap) -> Result<(), (StatusCode, String)> {
    if scope_of(app, headers).await == Some(Scope::Read)
        && let Some((Some(owner), _)) = db::read_token_scope(&app.db, bearer_of(headers)).await.map_err(internal)?
    {
        let who = person_name(app, &owner).await.unwrap_or_else(|_| owner.clone());
        return Err((
            StatusCode::FORBIDDEN,
            format!(
                "a read token scoped to {who} reads only /v1/fleet, /v1/events, /v1/summaries, /v1/handoffs, \
                 /v1/readings, /v1/search and a session's catch-up"
            ),
        ));
    }
    // A view token reads only as its person, so not the routes that don't filter to one (tools, subscriptions,
    // endpoints, links, ownerless nodes, a handoff by ID)
    if scope_of(app, headers).await == Some(Scope::View) {
        return Err((
            StatusCode::FORBIDDEN,
            "a view token reads only what its person may read: the fleet, events, summaries, handoffs, readings, \
             search, approvals and transcripts"
                .into(),
        ));
    }
    Ok(())
}

/// The person a delegate token acts for (`person:<handle>`), when the request names one in Fleetlayer-Person: the
/// dashboard reading a session's transcript or handoffs for the person signed in. None for any other token, and for a
/// delegate request that names nobody (which keeps the token's own rights where a route allows that).
pub async fn delegated_person(app: &App, headers: &HeaderMap) -> Result<Option<String>, (StatusCode, String)> {
    if scope_of(app, headers).await != Some(Scope::Delegate) {
        return Ok(None);
    }
    match headers.get(PERSON_HEADER).and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty()) {
        Some(id) => Ok(Some(person_name(app, id).await?)),
        None => Ok(None),
    }
}

/// The person a view token reads as (`person:<handle>`): the one it names in Fleetlayer-Person, who must be one of the
/// tenant's people. A view token never reads with its own rights, so a request naming nobody is refused.
pub(crate) async fn viewing_person(app: &App, headers: &HeaderMap) -> Result<String, (StatusCode, String)> {
    match headers.get(PERSON_HEADER).and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty()) {
        Some(id) => person_name(app, id).await,
        None => {
            Err((StatusCode::FORBIDDEN, "a view token reads as a person: send their ID in Fleetlayer-Person".into()))
        }
    }
}

/// The person a request reads as when a delegate or view token names one ([`delegated_person`], [`viewing_person`]):
/// for the routes that only read (transcripts, handoffs, summaries, endpoints). Never for a change: those take
/// [`delegated_person`], which a view token doesn't have.
pub(crate) async fn reading_person(app: &App, headers: &HeaderMap) -> Result<Option<String>, (StatusCode, String)> {
    match scope_of(app, headers).await {
        Some(Scope::View) => viewing_person(app, headers).await.map(Some),
        _ => delegated_person(app, headers).await,
    }
}

/// The person a read token is scoped to (`person:<handle>`), if it is one: the routes that filter to a person
/// (summaries, handoffs, catch-up) do so for it. A delegate token keeps its own rules there.
async fn scoped_person(app: &App, headers: &HeaderMap) -> Result<Option<String>, (StatusCode, String)> {
    if let Some(who) = reading_person(app, headers).await? {
        return Ok(Some(who));
    }
    if scope_of(app, headers).await != Some(Scope::Read) {
        return Ok(None);
    }
    match db::read_token_scope(&app.db, bearer_of(headers)).await.map_err(internal)? {
        Some((Some(owner), _)) => Ok(Some(person_name(app, &owner).await?)),
        _ => Ok(None),
    }
}

/// Of `hits` (summaries, each with its `node` and `sessionId`), the ones `who` may read: decided by the session's own
/// ID on its node, never by a tab name another session may have had (sc-8109), once per session.
async fn summaries_for(app: &App, who: &str, hits: Vec<Value>) -> Vec<Value> {
    let mut may: HashMap<(String, String), bool> = HashMap::new();
    let mut out = vec![];
    for h in hits {
        let (node, sid) = (h["node"].as_str().unwrap_or_default(), h["sessionId"].as_str().unwrap_or_default());
        let key = (node.to_string(), sid.to_string());
        let ok = match may.get(&key) {
            Some(ok) => *ok,
            None => {
                let ok = !node.is_empty()
                    && !sid.is_empty()
                    && crate::route::may_read_session(
                        app,
                        DEFAULT_TENANT,
                        who,
                        &format!("{sid}@{node}"),
                        Some(sid),
                        node,
                    )
                    .await;
                may.insert(key, ok);
                ok
            }
        };
        if ok {
            out.push(h);
        }
    }
    out
}

/// May `who` read the session `name` (`<tab or ID>@<node>`, with its ID when known)? Each answer kept in `may`.
async fn may_read_end(
    app: &App,
    who: &str,
    may: &mut HashMap<(String, Option<String>), bool>,
    name: &str,
    id: Option<&str>,
) -> bool {
    let key = (name.to_string(), id.map(str::to_string));
    if let Some(ok) = may.get(&key) {
        return *ok;
    }
    let node = crate::route::split_target(name).map(|(_, n)| n).unwrap_or_default();
    let ok = !node.is_empty() && crate::route::may_read_session(app, DEFAULT_TENANT, who, name, id, node).await;
    may.insert(key, ok);
    ok
}

/// Of `handoffs`, the ones `who` may read at least one end of, with the end they can't read (and who handed off,
/// when they can't read that) left blank, and never a note. One with both ends hidden isn't sent.
async fn handoffs_for(app: &App, who: &str, handoffs: Vec<fleetlayer_protocol::link::Handoff>) -> Vec<Value> {
    let mut may = HashMap::new();
    let mut out = vec![];
    for mut h in handoffs {
        let from = may_read_end(app, who, &mut may, &h.from, h.from_session_id.as_deref()).await;
        let to = may_read_end(app, who, &mut may, &h.to, h.to_session_id.as_deref()).await;
        if !from && !to {
            continue;
        }
        h.note = None;
        let by_known = (from && h.by == h.from) || (to && h.by == h.to) || h.by.starts_with("person:");
        if !by_known && !may_read_end(app, who, &mut may, &h.by.clone(), None).await {
            h.by = String::new();
        }
        if !from {
            h.from = String::new();
            h.from_session_id = None;
        }
        if !to {
            h.to = String::new();
            h.to_session_id = None;
        }
        out.push(serde_json::to_value(h).unwrap_or_default());
    }
    out
}

/// Every route here needs at least the read scope.
async fn guard(app: &App, headers: &HeaderMap) -> Result<(), (StatusCode, String)> {
    refuse_scoped(app, headers).await?;
    guard_reader(app, headers).await
}

/// [`guard`] without refusing a scoped read token: for the routes that filter to its person.
pub(crate) async fn guard_reader(app: &App, headers: &HeaderMap) -> Result<(), (StatusCode, String)> {
    match scope_of(app, headers).await {
        Some(Scope::Read | Scope::Admin | Scope::Delegate) => Ok(()),
        Some(Scope::View) => viewing_person(app, headers).await.map(|_| ()),
        Some(Scope::Send) => {
            Err((StatusCode::FORBIDDEN, "a send token only sends messages (POST /v1/messages)".into()))
        }
        Some(Scope::Approve) => Err((
            StatusCode::FORBIDDEN,
            "an approve token only reads and decides approvals and windows (/v1/approvals, /v1/windows)".into(),
        )),
        Some(Scope::Speak) => Err((
            StatusCode::FORBIDDEN,
            "a speak token only says something in a session or resumes one as a person, and reads the fleet".into(),
        )),
        None => Err((StatusCode::UNAUTHORIZED, "a read or admin token is needed".into())),
    }
}

/// The routes an approve token reaches too: reading approvals and windows.
async fn guard_approvals(app: &App, headers: &HeaderMap) -> Result<(), (StatusCode, String)> {
    match scope_of(app, headers).await {
        Some(Scope::Approve) => Ok(()),
        _ => guard(app, headers).await,
    }
}

/// Who decides with the request's token.
struct Approver {
    /// As recorded: `admin token`, `person:<handle> (token <name>)`, or `person:<handle> (via <name>)`.
    by: String,
    /// An approve token's owner, or the person a delegate token acts for (a person ID); None for the admin token.
    person: Option<String>,
    /// A sensitive tool's request decided by one of the tenant's admins (or the admin token), not by the tool's owner:
    /// the audit entry says so (sc-9039).
    as_admin: bool,
}

/// Write a refused deck decision to the audit log (an approve token refused by its owner's standing or a missing
/// passkey), so attempts with a stolen token show.
pub(crate) async fn audit_refusal(app: &App, subject: &str, target: &str, reason: String) {
    let entry = crate::audit::Entry {
        decision: "denied".into(),
        subject: subject.into(),
        verb: "approve".into(),
        target: target.into(),
        reason,
    };
    if let Err(e) = app.audit.record(&app.db, DEFAULT_TENANT, entry).await {
        tracing::error!(target, "a refused approval's audit entry couldn't be written: {e}");
    }
}

/// Who decides with the request's token: the admin token, or an approve token's owner, checked to be one of the
/// tenant's admins now. Anything else is refused; an approve token refused for its owner is audited, as about `target`.
/// `route`: whose the request is to decide (sc-9039, sc-10116); `as_admin` says when someone else decides it as one
/// of the tenant's admins, or with the admin token.
async fn approver(
    app: &App,
    headers: &HeaderMap,
    what: &str,
    target: &str,
    route: &crate::stepup::Route,
) -> Result<Approver, (StatusCode, String)> {
    match scope_of(app, headers).await {
        Some(Scope::Admin) => Ok(Approver {
            by: "admin token".into(),
            person: None,
            as_admin: route.owner.is_some() || route.goes_to.is_some(),
        }),
        Some(Scope::Approve) => {
            let token = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .unwrap_or_default();
            let (_, _, name, token_owner) = db::token_owner(&app.db, token)
                .await
                .map_err(internal)?
                .ok_or((StatusCode::UNAUTHORIZED, "unknown token".to_string()))?;
            let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
            // Its owner decides what's theirs to decide, as with their device (sc-10116).
            let decides = match token_owner.as_deref() {
                Some(p) => crate::stepup::person_may_decide(&fleet, DEFAULT_TENANT, p, Some(route)),
                None => Err("this approve token has no owner: mint it again with --owner".to_string()),
            };
            match decides {
                Ok((id, handle, as_admin)) => {
                    Ok(Approver { by: format!("{handle} (token {name})"), person: Some(id), as_admin })
                }
                Err(e) => {
                    audit_refusal(app, &format!("token {name}"), target, e.clone()).await;
                    Err((StatusCode::FORBIDDEN, e))
                }
            }
        }
        Some(Scope::Delegate) => {
            let token = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .unwrap_or_default();
            let (_, _, name) = db::token_info(&app.db, token)
                .await
                .map_err(internal)?
                .ok_or((StatusCode::UNAUTHORIZED, "unknown token".to_string()))?;
            let Some(person) = headers.get(PERSON_HEADER).and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty())
            else {
                let why = format!("a delegate token acts for a person: {what} needs their ID in Fleetlayer-Person");
                audit_refusal(app, &format!("token {name}"), target, why.clone()).await;
                return Err((StatusCode::FORBIDDEN, why));
            };
            let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
            match crate::stepup::person_may_decide(&fleet, DEFAULT_TENANT, person, Some(route)) {
                Ok((id, handle, as_admin)) => {
                    Ok(Approver { by: format!("{handle} (via {name})"), person: Some(id), as_admin })
                }
                Err(e) => {
                    audit_refusal(app, &format!("{person} (via {name})"), target, e.clone()).await;
                    Err((StatusCode::FORBIDDEN, e))
                }
            }
        }
        Some(_) => Err((StatusCode::FORBIDDEN, format!("{what} needs an admin, approve or delegate token"))),
        None => Err((StatusCode::UNAUTHORIZED, format!("{what} needs an admin, approve or delegate token"))),
    }
}

pub(crate) fn internal(e: anyhow::Error) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// Every node (with whether it's linked now) and every session, as last pushed.
pub async fn fleet(app: &App, tenant: &str) -> anyhow::Result<Value> {
    fleet_with(app, tenant, true).await
}

/// The fleet, with each session's latest summary when `summaries` is set: shared by every caller until it changes
/// (`fleet_view::whole`, sc-13078).
pub async fn fleet_with(app: &App, tenant: &str, summaries: bool) -> anyhow::Result<Value> {
    Ok(std::sync::Arc::unwrap_or_clone(fleet_shared(app, tenant, summaries).await?))
}

/// [`fleet_with`] as it's shared, for a reader that only reads it (a node's view) and so needn't copy it.
pub async fn fleet_shared(app: &App, tenant: &str, summaries: bool) -> anyhow::Result<std::sync::Arc<Value>> {
    crate::fleet_view::whole(app, tenant, summaries, || fleet_fresh(app, tenant, summaries)).await
}

async fn fleet_fresh(app: &App, tenant: &str, summaries: bool) -> anyhow::Result<Value> {
    let online = app.links.online(tenant).await;
    // Each linked node's room (`room.rs`), for nodes whose node.yaml sets `capacity:`.
    let any_limits = app.links.capacity.lock().await.keys().any(|(t, _)| t == tenant)
        || !crate::room::drains(&app.db, tenant).await?.is_empty();
    let rooms: std::collections::HashMap<String, Value> = if any_limits {
        crate::room::table(app, tenant)
            .await?
            .into_iter()
            .filter(|r| !r.limits.is_empty() || r.drain.is_some())
            .map(|r| (r.node.clone(), crate::room::listing(&r)))
            .collect()
    } else {
        Default::default()
    };
    let rows = db::nodes(&app.db, tenant).await?;
    let contracts = app.links.contracts.lock().await.clone();
    // When each node last answered, for its sessions while it reconnects.
    let seen: std::collections::HashMap<String, i64> =
        rows.iter().filter_map(|n| Some((n.name.clone(), n.last_seen_at?))).collect();
    let nodes: Vec<Value> = rows
        .into_iter()
        .map(|n| {
            let linked = online.contains(&n.name);
            let room = rooms.get(&n.name).cloned();
            let agreed = contracts.get(&(tenant.to_string(), n.name.clone())).cloned();
            let mut v = serde_json::to_value(n).unwrap_or_default();
            v["online"] = json!(linked);
            // Why its latest hello was refused, until one is welcomed (sc-10329): a node refused for its keys can't
            // link whatever build it runs, which a deploy's health check tells apart from a build that breaks linking.
            // `unproven`: the refused link was never the node's, so anyone holding its token could have sent it.
            if let Some((reason, at, was_linked)) =
                app.links.link_refused(tenant, v["name"].as_str().unwrap_or_default())
            {
                v["linkRefused"] = json!({"reason": reason, "at": at});
                if !was_linked {
                    v["linkRefused"]["unproven"] = json!(true);
                }
            }
            // What its link settled on (docs/compatibility.md): a feature's buttons show only where it's agreed.
            if let Some(a) = agreed {
                v["link"] = json!(a);
            }
            if let Some(r) = room {
                v["capacity"] = r;
            }
            if let Some(r) = crate::rolling::shown(tenant, v["name"].as_str().unwrap_or_default()) {
                v["restarting"] = r;
            }
            v
        })
        .collect();
    let latest = if summaries { crate::summaries::latest(&app.db, tenant).await? } else { Default::default() };
    let mut sessions: Vec<Value> = db::sessions(&app.db, tenant)
        .await?
        .into_iter()
        .map(|(node, mut s)| {
            s["node"] = json!(node);
            if let Some(l) = s["sessionId"].as_str().and_then(|id| latest.get(id)) {
                s["summary"] = l.clone();
            }
            s
        })
        .collect();
    crate::reconnecting::mark(app, tenant, &online, &seen, &mut sessions);
    crate::handoffs::link_sessions(&mut sessions, &crate::handoffs::recent(&app.db, tenant, 1000).await?);
    crate::parents::link_sessions(&mut sessions, &crate::parents::all(app, tenant).await?);
    crate::pausing::mark_sessions(app, tenant, &mut sessions).await?;
    crate::icon_rules::apply(&app.db, tenant, &mut sessions).await?;
    // The account rotation's latest move of each session, while its event is kept (sc-12966).
    let moves = crate::status::latest_moves(&app.db, tenant).await?;
    for s in sessions.iter_mut().filter(|_| !moves.is_empty()) {
        let key = (
            s["node"].as_str().unwrap_or_default().to_string(),
            s["sessionId"].as_str().unwrap_or_default().to_string(),
        );
        if let Some(m) = moves.get(&key) {
            s["moved"] = m.clone();
        }
    }
    let mut out = json!({"nodes": nodes, "sessions": sessions});
    if crate::summaries::sealed() {
        // Nodes seal summaries while this is on (docs/envelopes.md).
        out["sealedSummaries"] = json!(true);
    }
    if crate::route::names_sealed() {
        // Nodes name sessions on other nodes by sealed addresses while this is on (sc-9581).
        out["sealedNames"] = json!(true);
    }
    Ok(out)
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct FleetQuery {
    /// The `etag` of the fleet the caller holds. With `wait`, the answer comes when its fleet differs.
    #[serde(default)]
    pub unless: Option<String>,
    /// Seconds to wait for a change, at most [`MAX_EVENTS_WAIT_S`].
    #[serde(default)]
    pub wait: Option<u64>,
    /// From a device: its sealing key's ID, so the sealed directory entries it's a reader of come with its fleet
    /// (sc-10403). Without it, none do.
    #[serde(default)]
    pub reader: Option<String>,
    /// Not from a device: only what waits on a person (`fleet_view::forms_only`).
    #[serde(default)]
    pub forms: Option<bool>,
}

pub async fn get_fleet(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<FleetQuery>) -> ApiResult {
    // A person's own device sees what the policy lets that person read, with their marks.
    if let Some(device) = crate::devices::of(&app, &headers).await? {
        return Ok(Json(crate::devices::fleet_when_changed(&app, &device, &headers, &q).await?));
    }
    Ok(Json(crate::fleet_view::for_reader(&app, &headers, &q).await?))
}

#[derive(serde::Deserialize)]
pub struct HandoffQuery {
    since: Option<String>,
    limit: Option<i64>,
}

/// `GET /v1/handoffs`: the newest 200 handoffs (without their notes). `?since=<cursor>` is the feed of those written
/// after it, oldest first, with `nextCursor` (`?since=` with nothing starts from the first).
pub async fn get_handoffs(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<HandoffQuery>,
) -> ApiResult {
    guard_reader(&app, &headers).await?;
    let person = scoped_person(&app, &headers).await?;
    let shown = async |list: Vec<fleetlayer_protocol::link::Handoff>| match &person {
        Some(who) => handoffs_for(&app, who, list).await,
        None => list.into_iter().map(|h| serde_json::to_value(h).unwrap_or_default()).collect(),
    };
    if let Some(since) = &q.since {
        let limit = q.limit.unwrap_or(500).clamp(1, 5000);
        let (handoffs, next) = crate::handoffs::feed(&app.db, DEFAULT_TENANT, since, limit)
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("since: {e}")))?;
        return Ok(Json(json!({"handoffs": shown(handoffs).await, "nextCursor": next})));
    }
    let handoffs = crate::handoffs::recent(&app.db, DEFAULT_TENANT, q.limit.unwrap_or(200).clamp(1, 1000))
        .await
        .map_err(internal)?;
    Ok(Json(json!({"handoffs": shown(handoffs).await})))
}

/// `GET /v1/handoffs/<id>`: one handoff. Its note (the old session's own words) comes only with the admin token: a
/// read or delegate token can't be checked for `read` on the session it came from, so it gets the handoff without it.
pub async fn get_handoff(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult {
    guard(&app, &headers).await?;
    let admin = matches!(scope_of(&app, &headers).await, Some(Scope::Admin));
    match crate::handoffs::by_id(&app.db, DEFAULT_TENANT, &id).await.map_err(internal)? {
        Some(h) if admin => Ok(Json(json!(h))),
        Some(h) => Ok(Json(json!(fleetlayer_protocol::link::Handoff { note: None, ..h }))),
        None => Err((StatusCode::NOT_FOUND, format!("there's no handoff {id}"))),
    }
}

#[derive(serde::Deserialize, Default)]
pub struct EventsQuery {
    /// The cursor: the last event ID the reader has, or `latest` to start from now.
    after: Option<String>,
    /// Only these channels (a comma-separated list).
    channel: Option<String>,
    subject: Option<String>,
    limit: Option<i64>,
    /// Seconds to wait for an event when there's none yet (long-poll), at most [`MAX_EVENTS_WAIT_S`].
    wait: Option<u64>,
}

impl EventsQuery {
    /// A long-poll on `channel` after event `after`, waiting up to `wait` seconds (the revocation canary).
    pub(crate) fn long_poll(after: i64, channel: &str, wait: u64) -> Self {
        EventsQuery {
            after: Some(after.to_string()),
            channel: Some(channel.to_string()),
            subject: None,
            limit: None,
            wait: Some(wait),
        }
    }
}

/// The longest `GET /v1/events?wait=` holds a request open.
pub const MAX_EVENTS_WAIT_S: u64 = 60;

/// `GET /v1/events`: the newest 100 events (without their bodies, with where each was delivered). With `?after=<id>`
/// it's the cursor feed a service reads events with: the events after that ID, oldest first, with their bodies, and
/// `next`, the cursor to pass next time. `after=latest` starts from now (no events, just `next`). `channel=a,b` and
/// `subject=` narrow it; `limit` (default 100, at most 1000); `wait=<seconds>` (at most 60) holds the request until an
/// event arrives when there's none yet.
pub async fn get_events(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<EventsQuery>) -> ApiResult {
    guard_reader(&app, &headers).await?;
    let reader = reader(&app, &headers).await?;
    let Some(after) = q.after.as_deref() else {
        if reader == Reader::All {
            return Ok(Json(
                json!({"events": db::recent_events(&app.db, DEFAULT_TENANT, 100).await.map_err(internal)?}),
            ));
        }
        // A person's newest 100 they may see, among the last thousand; without where each went (other sessions). Up
        // to a thousand decisions, on one view of the policy and directory (sc-11652).
        let recent = db::recent_events_with_bodies(&app.db, DEFAULT_TENANT, 1000).await.map_err(internal)?;
        let seen = crate::authz::consistently(async {
            let mut seen = vec![];
            let mut seer = Seer::new(&app, &reader);
            for mut e in recent {
                if seer.show(&mut e).await {
                    e.as_object_mut().map(|o| {
                        o.remove("body");
                        o.remove("deliveries")
                    });
                    seen.push(e);
                    if seen.len() == 100 {
                        break;
                    }
                }
            }
            seen
        })
        .await;
        return Ok(Json(json!({"events": seen})));
    };
    // Subscribed before the first read, so an event stored in between still wakes the wait.
    let mut newest = app.links.new_events.subscribe();
    let after: i64 = match after {
        "latest" => {
            let id = db::latest_event_id(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
            return Ok(Json(json!({"events": [], "next": id})));
        }
        a => a.parse().ok().filter(|a: &i64| *a >= 0).ok_or((
            StatusCode::BAD_REQUEST,
            "after is an event ID (the `next` of the last answer) or `latest`".to_string(),
        ))?,
    };
    let channels: Vec<String> = q
        .channel
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .collect();
    let limit = q.limit.unwrap_or(100).clamp(1, 1000);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(q.wait.unwrap_or(0).min(MAX_EVENTS_WAIT_S));
    let mut cursor = after;
    // Decisions are kept for the request: one per channel and per session, however many events share them.
    let mut seer = Seer::new(&app, &reader);
    // Pages read in which this reader may see nothing: bounded, so one request never walks the whole log.
    let mut hidden_pages = 0;
    let mut first = true;
    loop {
        // After any wait, what made the request must still be allowed: a token revoked meanwhile (or a scoped one's
        // person removed) is refused here, before anything more is answered (sc-9906).
        if !std::mem::take(&mut first) {
            still_reading(&app, &headers, &reader).await?;
        }
        // Every event up to this ID is stored already (one writer: IDs are committed in order).
        let seen = *newest.borrow_and_update();
        let events = db::events_after(&app.db, DEFAULT_TENANT, cursor, &channels, q.subject.as_deref(), limit)
            .await
            .map_err(internal)?;
        let read = events.len();
        let last = events.last().and_then(|e| e["id"].as_i64());
        let mut shown = vec![];
        for mut e in events {
            if seer.show(&mut e).await {
                shown.push(e);
            }
        }
        if !shown.is_empty() {
            return Ok(Json(json!({"events": shown, "next": last.unwrap_or(cursor)})));
        }
        // Only events this reader may not see: past them, and keep waiting until the deadline rather than answer an
        // empty page at once (a scoped client would spin on a busy fleet). A full page may have more behind it, read
        // at once, up to [`HIDDEN_PAGES`] of them; after that the next request carries on from the cursor.
        if let Some(last) = last {
            cursor = last;
            hidden_pages += 1;
            // The deadline bounds waiting; without `wait` the pages alone bound it.
            let waited_out = q.wait.unwrap_or(0) > 0 && tokio::time::Instant::now() >= deadline;
            if hidden_pages >= HIDDEN_PAGES || waited_out {
                return Ok(Json(json!({"events": [], "next": cursor})));
            }
            if read as i64 == limit {
                continue;
            }
        }
        // Nothing matched: what's stored after the cursor didn't, so the next read starts past it.
        cursor = cursor.max(seen);
        // Woken by a new event, or every [`RECHECK_WAIT`](crate::revocation::RECHECK_WAIT) to check the token.
        let recheck = (tokio::time::Instant::now() + crate::revocation::RECHECK_WAIT).min(deadline);
        if tokio::time::timeout_at(recheck, newest.changed()).await.is_err() && recheck >= deadline {
            still_reading(&app, &headers, &reader).await?;
            return Ok(Json(json!({"events": [], "next": cursor})));
        }
    }
}

/// Refuses a waiting events request whose token no longer reads as it did when the request came in.
async fn still_reading(app: &App, headers: &HeaderMap, was: &Reader) -> Result<(), (StatusCode, String)> {
    guard_reader(app, headers)
        .await
        .map_err(|_| (StatusCode::UNAUTHORIZED, "this token was revoked while the request waited".to_string()))?;
    if reader(app, headers).await? != *was {
        return Err((StatusCode::FORBIDDEN, "what this token may read changed while the request waited".into()));
    }
    Ok(())
}

/// Pages of events a person may see none of that one `GET /v1/events?after=` reads before it answers with only the
/// cursor moved: every event costs a decision, so a request never walks the whole log (sc-7961 review).
const HIDDEN_PAGES: usize = 5;

/// What one request's reader may see of the events, deciding each channel and each session once.
struct Seer<'a> {
    app: &'a App,
    reader: &'a Reader,
    admin: Option<bool>,
    channels: HashMap<String, bool>,
    /// By (channel, subject, session ID, node), as [`crate::route::may_have_event`] decides them.
    sessions: HashMap<(String, Option<String>, Option<String>, String), bool>,
    /// Sessions named in a body (a parent, a turn's sender), by name.
    named: HashMap<String, bool>,
    /// Who filed a request on the `access` channel, by whether it's the reader's own.
    own: HashMap<String, bool>,
}

impl<'a> Seer<'a> {
    fn new(app: &'a App, reader: &'a Reader) -> Self {
        Seer {
            app,
            reader,
            admin: None,
            channels: HashMap::new(),
            sessions: HashMap::new(),
            named: HashMap::new(),
            own: HashMap::new(),
        }
    }

    /// Whether `name` belongs to a person other than `who`, or to a team they aren't in.
    async fn someone_elses(&self, who: &str, name: &str) -> bool {
        let (Ok(fleet), Ok(policy)) =
            (self.app.authz.fleet(&self.app.db).await, self.app.authz.policy(&self.app.db, DEFAULT_TENANT).await)
        else {
            return true;
        };
        let Some(t) = fleet.tenant(DEFAULT_TENANT) else { return true };
        let owner = policy.owner_of(Some(crate::policy::Scope::from_home(&fleet, t, None)), name);
        let handle = who.strip_prefix("person:").unwrap_or_default();
        (owner.starts_with("person:") || owner.starts_with("team:")) && !crate::stepup::owns(t, handle, &owner)
    }

    /// Whether a policy rule lets `who` subscribe to `channel`.
    async fn subscribes(&self, who: &str, channel: &str) -> bool {
        matches!(
            crate::authz::dry(self.app, DEFAULT_TENANT, who, "subscribe", &format!("channel:{channel}")).await,
            crate::authz::Dry::Allowed { .. }
        )
    }

    /// Whether a request filed by `from` is the reader's own ([`crate::approvals::theirs`]).
    async fn theirs(&mut self, who: &str, from: &str) -> bool {
        if from.is_empty() {
            return false;
        }
        if let Some(ok) = self.own.get(from) {
            return *ok;
        }
        let ok = crate::approvals::theirs(self.app, DEFAULT_TENANT, who, from).await;
        self.own.insert(from.to_string(), ok);
        ok
    }

    /// Whether the reader may see stored event `e` (`{channel, subject, summary, body}`), with what it names that they
    /// may not read taken out. Everything for [`Reader::All`]. For a person, an event on a channel of the token's
    /// (when it names them), and then:
    /// - about a session (`session.status`, a parent's notice): only if they may read that session, by
    ///   [`crate::route::may_have_event`], the rule delivery uses; a parent or a turn's sender it names that they may
    ///   not read is left out;
    /// - on any other channel (`access`, `ci`, rooms…): a tenant admin sees it; anyone else only where a policy rule
    ///   lets them `subscribe` to the channel (people match only rules that name them, so a member sees none by
    ///   default), and on `access` their own requests and their answers (`access.ask`, `access.decided`,
    ///   `access.revoked`).
    async fn show(&mut self, e: &mut Value) -> bool {
        let Reader::As { who, channels } = self.reader else { return true };
        let channel = e["channel"].as_str().unwrap_or_default().to_string();
        if let Some(list) = channels
            && !list.iter().any(|p| crate::acl::glob(p, &channel))
        {
            return false;
        }
        // A request and its answer: who it goes to sees them, and whose agent asked, as `GET /v1/approvals` shows them
        // (sc-10116); one of the tenant's admins sees those that go to nobody in particular, never another person's.
        // A rule that lets someone subscribe to the whole `access` channel shows them every one.
        if channel == "access" && matches!(e["kind"].as_str(), Some("access.ask" | "access.decided" | "access.revoked"))
        {
            let route = crate::stepup::Route {
                owner: e["body"]["owner"].as_str().map(str::to_string),
                goes_to: e["body"]["goes_to"].as_str().map(str::to_string),
            };
            let admin = self.is_admin(who).await;
            let handle = who.strip_prefix("person:").unwrap_or_default();
            let routed = match self.app.authz.fleet(&self.app.db).await {
                Ok(f) => f
                    .tenant(DEFAULT_TENANT)
                    .is_some_and(|t| route.decided_by(admin, |o| crate::stepup::owns(t, handle, o))),
                Err(_) => false,
            };
            return routed
                || self.theirs(who, e["body"]["from"].as_str().unwrap_or_default()).await
                || !admin && self.subscribes(who, &channel).await;
        }
        // A subscription that stopped or resumed (sc-10305): its agent's owner's; an admin's unless it's another's.
        use crate::route::{SUBSCRIPTION_RESUMED as RESUMED, SUBSCRIPTION_STOPPED as STOPPED};
        if channel == "access" && matches!(e["kind"].as_str(), Some(STOPPED | RESUMED)) {
            let from = e["body"]["from"].as_str().unwrap_or_default().to_string();
            return self.theirs(who, &from).await || self.is_admin(who).await && !self.someone_elses(who, &from).await;
        }
        // A refusal or an audit rule's warning about another person's agent (or a team's they're not in) isn't an
        // admin's business either, unless they may read that agent (sc-10116).
        if channel == "access"
            && matches!(e["kind"].as_str(), Some("access.denied" | "access.audit"))
            && self.is_admin(who).await
        {
            let from = e["body"]["from"].as_str().unwrap_or_default().to_string();
            let to = e["body"]["to"].as_str().unwrap_or_default().to_string();
            return !self.someone_elses(who, &from).await
                || !self.someone_elses(who, &to).await
                || self.theirs(who, &from).await;
        }
        if channel != crate::status::CHANNEL {
            let ok = match self.channels.get(&channel) {
                Some(ok) => *ok,
                None => {
                    let ok = self.is_admin(who).await
                        || matches!(
                            crate::authz::dry(
                                self.app,
                                DEFAULT_TENANT,
                                who,
                                "subscribe",
                                &format!("channel:{channel}")
                            )
                            .await,
                            crate::authz::Dry::Allowed { .. }
                        );
                    self.channels.insert(channel.clone(), ok);
                    ok
                }
            };
            return ok;
        }
        let subject = e["subject"].as_str().map(str::to_string);
        let key = (
            channel.clone(),
            subject.clone(),
            e["body"]["sessionId"].as_str().map(str::to_string),
            e["body"]["node"].as_str().unwrap_or_default().to_string(),
        );
        let ok = match self.sessions.get(&key) {
            Some(ok) => *ok,
            None => {
                let ok = crate::route::may_have_event(
                    self.app,
                    DEFAULT_TENANT,
                    &channel,
                    e["kind"].as_str().unwrap_or_default(),
                    subject.as_deref(),
                    &e["body"],
                    who,
                )
                .await;
                self.sessions.insert(key, ok);
                ok
            }
        };
        if !ok {
            return false;
        }
        // A child's notice names its parent, in the body and the summary: only for a reader who may read it.
        if let Some(parent) = e["body"]["parent"].as_str().map(str::to_string)
            && !self.may_read_named(who, &parent).await
        {
            if let Some(b) = e["body"].as_object_mut() {
                b.remove("parent");
                b.remove("via");
            }
            let child = subject.as_deref().unwrap_or("a session");
            let status = e["body"]["status"].as_str().unwrap_or("changed").to_string();
            e["summary"] = json!(format!("{child}, started by a session you can't read, is {status}"));
        }
        // The turn's cause may name the session that sent it; a person's name stays.
        if let Some(from) = e["body"]["turn"]["from"].as_str().map(str::to_string)
            && !from.starts_with("person:")
            && !self.may_read_named(who, &from).await
        {
            e["body"]["turn"]["from"] = Value::Null;
        }
        true
    }

    async fn is_admin(&mut self, who: &str) -> bool {
        if let Some(a) = self.admin {
            return a;
        }
        let handle = who.strip_prefix("person:").unwrap_or_default();
        let a = self.app.authz.fleet(&self.app.db).await.ok().is_some_and(|f| {
            f.tenant(DEFAULT_TENANT).and_then(|t| t.people.get(handle)).is_some_and(|p| p.role == "admin")
        });
        self.admin = Some(a);
        a
    }

    /// May the reader read the session `name` (`<tab or ID>@<node>`) names, under every name it goes by?
    async fn may_read_named(&mut self, who: &str, name: &str) -> bool {
        if let Some(ok) = self.named.get(name) {
            return *ok;
        }
        let node = crate::route::split_target(name).map(|(_, n)| n).unwrap_or_default();
        let ok = crate::route::may_read_session(self.app, DEFAULT_TENANT, who, name, None, node).await;
        self.named.insert(name.to_string(), ok);
        ok
    }
}

pub async fn get_subscriptions(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    guard(&app, &headers).await?;
    Ok(Json(json!({"subscriptions": db::subscriptions(&app.db, DEFAULT_TENANT).await.map_err(internal)?})))
}

pub async fn get_endpoints(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    guard(&app, &headers).await?;
    // For the dashboard acting as a signed-in person, only the channels that person may subscribe to.
    let unheard = match reading_person(&app, &headers).await? {
        Some(who) => crate::unheard::listed_for(&app, DEFAULT_TENANT, &who).await,
        None => crate::unheard::list(&app.db, DEFAULT_TENANT)
            .await
            .map(|l| l.into_iter().take(crate::unheard::LISTED).collect()),
    }
    .map_err(internal)?;
    let mut endpoints = db::endpoints(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
    if let Some(who) = reading_person(&app, &headers).await? {
        endpoints = crate::hooks::endpoints_a_person_reads(&app, DEFAULT_TENANT, &who, endpoints).await;
    }
    Ok(Json(json!({"endpoints": endpoints, "unheard": unheard})))
}

#[derive(serde::Deserialize)]
pub struct SummaryQuery {
    q: Option<String>,
    since: Option<String>,
    mentions: Option<String>,
    session: Option<String>,
    limit: Option<i64>,
}

/// `GET /v1/summaries?q=words` searches (best match first); `?mentions=sc-1234` finds the sessions whose summaries
/// mention that exact text (newest mention each); `?session=<id>` is one session's whole timeline, oldest first;
/// `?since=<cursor>` is the feed of every record written after it, oldest first, with `nextCursor`.
pub async fn get_summaries(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<SummaryQuery>,
) -> ApiResult {
    guard_reader(&app, &headers).await?;
    let person = scoped_person(&app, &headers).await?;
    let limit = q.limit.unwrap_or(20).clamp(1, 200);
    if let Some(after) = &q.since {
        let hits = crate::summaries::feed(&app.db, DEFAULT_TENANT, after, q.limit.unwrap_or(500).clamp(1, 5000))
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("since: {e}")))?;
        // The cursor moves past what this reader may not see too.
        let next = hits.last().map(|h| h["cursor"].clone()).unwrap_or(json!(after));
        let hits = match &person {
            Some(who) => summaries_for(&app, who, hits).await,
            None => hits,
        };
        return Ok(Json(json!({"summaries": hits, "nextCursor": next})));
    }
    let hits = if let Some(s) = &q.session {
        crate::summaries::timeline(&app.db, DEFAULT_TENANT, s, q.limit.unwrap_or(10_000).clamp(1, 100_000)).await
    } else if let Some(m) = &q.mentions {
        crate::summaries::mentions(&app.db, DEFAULT_TENANT, m, limit).await
    } else {
        crate::summaries::search(&app.db, DEFAULT_TENANT, q.q.as_deref().unwrap_or_default(), limit).await
    }
    .map_err(internal)?;
    let hits = match &person {
        Some(who) => summaries_for(&app, who, hits).await,
        None => hits,
    };
    Ok(Json(json!({"summaries": hits})))
}

/// `POST /v1/sessions/<id>/catchup`: ask the session's node for its catch-up ("since your last message"). Answers at
/// once from the node's cache when it has one, else waits while it's written (up to 8 minutes).
pub async fn post_catchup(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult {
    guard_reader(&app, &headers).await?;
    let node = db::session_node(&app.db, DEFAULT_TENANT, &id)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::NOT_FOUND, format!("no session {id}")))?;
    // A read token scoped to a person asks only for sessions they may read (writing one uses the summaries plugin's
    // model; nothing reaches the session). Refused like an unknown session, so it says nothing about the others.
    if let Some(who) = scoped_person(&app, &headers).await?
        && !crate::route::may_read_session(&app, DEFAULT_TENANT, &who, &format!("{id}@{node}"), Some(&id), &node).await
    {
        return Err((StatusCode::NOT_FOUND, format!("no session {id}")));
    }
    let peer = app
        .links
        .peer(DEFAULT_TENANT, &node)
        .await
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, format!("node {node} is offline")))?;
    let c: Value = peer
        .request_within(
            fleetlayer_protocol::link::method::CATCHUP,
            &json!({"sessionId": id}),
            std::time::Duration::from_secs(490),
        )
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.message))?;
    Ok(Json(c))
}

#[derive(serde::Deserialize)]
pub struct SearchBody {
    /// The text: words and "quoted phrases", all of them required.
    q: String,
    limit: Option<u32>,
    #[serde(rename = "perSession")]
    per_session: Option<u32>,
    /// A fresh random value a node that seals its transcripts seals each hit for (sc-10323).
    nonce: Option<String>,
}

/// `POST /v1/search` `{q, limit?, perSession?, nonce?}`: every node's transcripts searched as a person, at once, best
/// first: only hits in sessions they may read, and the nodes that couldn't answer named (`missing`). The text is in the body,
/// never the address, so no access log keeps it, and it's never logged here. It runs as a person: a device, a read
/// token scoped to one, or a delegate request naming one; any other token is refused, since a search reads into
/// transcripts and has to be filtered for someone.
pub async fn post_search(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<SearchBody>) -> ApiResult {
    let device = crate::devices::of(&app, &headers).await?;
    let who = match &device {
        Some(d) => d.who(),
        None => {
            guard_reader(&app, &headers).await?;
            match reader(&app, &headers).await? {
                // A token limited to channels was made for events: it doesn't read into transcripts.
                Reader::As { channels: Some(_), .. } => {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "a read token limited to channels reads events only: transcript search needs one without \
                         --channel"
                            .into(),
                    ));
                }
                Reader::As { who, .. } => who,
                Reader::All => {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "a transcript search runs as a person: a device, a read token with --owner, or a delegate \
                         token naming one in Fleetlayer-Person"
                            .into(),
                    ));
                }
            }
        }
    };
    let (text, limit, per_session, nonce) = (b.q, b.limit, b.per_session, b.nonce);
    let q = fleetlayer_protocol::link::TranscriptQuery { text, limit, per_session, nonce };
    if let Some(why) = fleetlayer_protocol::link::transcript_query_problem(&q.text) {
        return Err((StatusCode::BAD_REQUEST, why));
    }
    // Only a device opens what a node seals to it; a token's search is refused by a node that seals.
    let via = if device.is_some() { crate::route::PersonVia::Device } else { crate::route::PersonVia::Delegate };
    let v = crate::route::search_fleet_via(&app, DEFAULT_TENANT, q, &who, via).await.map_err(rpc_status)?;
    Ok(Json(v))
}

/// `GET /v1/nodes/ownerless`: the tenant's nodes with no owner, once something reads as a person (then nobody signed in
/// reads them). `{nodes: [name]}`. The dashboard shows them to its admins. A read, delegate or admin token.
pub async fn get_ownerless(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    guard(&app, &headers).await?;
    let nodes = crate::people::ownerless_that_matter(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
    Ok(Json(json!({"nodes": nodes})))
}

/// `GET /v1/token`: what the request's token is, so a service can show only what it may do, and which tenant it
/// belongs to, so a service people sign in to can turn away someone signed in to another. `{scope, name, tenant,
/// tenantSlug}` (`name` null for the admin token file's). Any token.
pub async fn get_token(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let Some(scope) = scope_of(&app, &headers).await else {
        return Err((StatusCode::UNAUTHORIZED, "a token is needed".into()));
    };
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    let name = db::token_info(&app.db, token).await.map_err(internal)?.map(|(_, _, n)| n);
    let scope = match scope {
        Scope::Read => "read",
        Scope::Admin => "admin",
        Scope::Send => "send",
        Scope::Approve => "approve",
        Scope::Delegate => "delegate",
        Scope::Speak => "speak",
        Scope::View => "view",
    };
    let slug: Option<String> = sqlx::query_scalar("SELECT slug FROM tenants WHERE id = ?")
        .bind(DEFAULT_TENANT)
        .fetch_optional(&app.db)
        .await
        .map_err(|e| internal(e.into()))?;
    Ok(Json(json!({"scope": scope, "name": name, "tenant": DEFAULT_TENANT, "tenantSlug": slug})))
}

#[derive(serde::Deserialize)]
pub struct ReadingsQuery {
    /// Comma-separated kinds (`node.status,plugin.status`); every kind when absent.
    kind: Option<String>,
}

/// `GET /v1/readings?kind=a,b`: the newest reading of each kind, key and source node (`docs/protocol.md`, section 9),
/// every kind when `kind` is absent. `{readings: [{kind, key, node, at, data}]}`.
pub async fn get_readings(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<ReadingsQuery>,
) -> ApiResult {
    if crate::devices::of(&app, &headers).await?.is_none() {
        guard_reader(&app, &headers).await?;
    }
    let kinds: Vec<String> = match q.kind.as_deref().filter(|k| !k.trim().is_empty()) {
        Some(k) => k.split(',').map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect(),
        None => crate::readings::kinds(&app.db, DEFAULT_TENANT).await.map_err(internal)?,
    };
    let readings = crate::readings::latest(&app.db, DEFAULT_TENANT, &kinds).await.map_err(internal)?;
    let readings = visible(&app, &headers, readings).await.map_err(internal)?;
    Ok(Json(json!({"readings": readings})))
}

/// Of `readings` (each with its source `node` and `kind`), the ones the request's viewer may see.
async fn visible(app: &App, headers: &HeaderMap, readings: Vec<Value>) -> anyhow::Result<Vec<Value>> {
    Ok(match reading_viewer(app, headers).await? {
        Viewer::Token => readings,
        // A delegate token on its own is the dashboard's shared view, shown to everyone signed in: never money.
        Viewer::Shared => {
            readings.into_iter().filter(|r| !r["kind"].as_str().unwrap_or("").starts_with("spend.")).collect()
        }
        Viewer::Nobody => vec![],
        Viewer::Person(who) => {
            // Each source node once: whether this person may read it, as the policy says.
            let mut may: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
            let mut out = vec![];
            for r in readings {
                let node = r["node"].as_str().unwrap_or_default().to_string();
                let ok = match may.get(&node) {
                    Some(ok) => *ok,
                    None => {
                        let ok = !node.is_empty()
                            && crate::authz::may_read(app, DEFAULT_TENANT, &who, &format!("-@{node}")).await;
                        may.insert(node, ok);
                        ok
                    }
                };
                if ok {
                    out.push(r);
                }
            }
            out
        }
    })
}

#[derive(serde::Deserialize)]
pub struct TrendQuery {
    /// How far back the series go: `7d`, `24h`, `30d` (7 days when absent; 400 days at most).
    since: Option<String>,
}

/// `GET /v1/usage/trend?since=7d`: each account's usage now with its burn rate and when it runs out, each harness's
/// pool of accounts with its forecast, and their series over time (`crate::usage`), from the sources the viewer may
/// read.
pub async fn get_usage_trend(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<TrendQuery>,
) -> ApiResult {
    if crate::devices::of(&app, &headers).await?.is_none() {
        guard(&app, &headers).await?;
    }
    let span = match q.since.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => 7 * 24,
        Some(s) => {
            let bad = || (StatusCode::BAD_REQUEST, format!("since: {s} isn't like 7d or 24h"));
            let (n, hours) = match (s.strip_suffix('d'), s.strip_suffix('h')) {
                (Some(n), _) => (n, 24),
                (_, Some(n)) => (n, 1),
                _ => return Err(bad()),
            };
            n.parse::<i64>().map_err(|_| bad())?.saturating_mul(hours)
        }
    }
    .clamp(1, 400 * 24);
    let now = db::now_ms();
    let since = now - span * 3600 * 1000;
    // A day before the series start, for the running average at their start.
    let usage = crate::readings::history(&app.db, DEFAULT_TENANT, ".usage", since - 25 * 3600 * 1000)
        .await
        .map_err(internal)?;
    let plans = crate::readings::history(&app.db, DEFAULT_TENANT, ".signin_age", 0).await.map_err(internal)?;
    let tokens = crate::readings::history(&app.db, DEFAULT_TENANT, ".tokens", since - 25 * 3600 * 1000)
        .await
        .map_err(internal)?;
    let as_value =
        |p: crate::readings::Past| json!({"kind": p.kind, "key": p.key, "node": p.node, "at": p.at, "data": p.data});
    let usage: Vec<Value> =
        visible(&app, &headers, usage.into_iter().map(as_value).collect()).await.map_err(internal)?;
    let plans: Vec<Value> =
        visible(&app, &headers, plans.into_iter().map(as_value).collect()).await.map_err(internal)?;
    let tokens: Vec<Value> =
        visible(&app, &headers, tokens.into_iter().map(as_value).collect()).await.map_err(internal)?;
    let back = |v: Vec<Value>| -> Vec<crate::readings::Past> {
        v.into_iter()
            .map(|r| crate::readings::Past {
                kind: r["kind"].as_str().unwrap_or_default().into(),
                key: r["key"].as_str().unwrap_or_default().into(),
                node: r["node"].as_str().unwrap_or_default().into(),
                at: r["at"].as_i64().unwrap_or(0),
                data: r["data"].clone(),
            })
            .collect()
    };
    let kinds: Vec<String> = crate::readings::kinds(&app.db, DEFAULT_TENANT)
        .await
        .map_err(internal)?
        .into_iter()
        .filter(|k| k.ends_with(".signin_age") || k.ends_with(".overflow"))
        .collect();
    let names = crate::readings::latest(&app.db, DEFAULT_TENANT, &kinds).await.map_err(internal)?;
    let names = visible(&app, &headers, names).await.map_err(internal)?;
    let mut t = crate::usage::trend(&back(usage), &back(tokens), &back(plans), &names, now, since);
    // Whether the daily cap has closed each overflow account, so everyone's Usage page says why sessions wait (the cap
    // and its spending are for admins: `/v1/usage/overflow-cap`).
    if let Some(fleets) = t["fleets"].as_object_mut() {
        for (harness, pool) in fleets.iter_mut() {
            if pool["overflow"].is_object() {
                let closed = crate::overflow_cap::closed(&app, DEFAULT_TENANT, harness).await.map_err(internal)?;
                pool["overflow"]["capped"] = json!(closed);
            }
        }
    }
    Ok(Json(t))
}

/// Whose eyes readings are for: a token's (the admin token, a read token: all of them), a delegate token on its own
/// (the dashboard's shared view: everything but `spend.*`), or the person a delegate token names in
/// `Fleetlayer-Person`, who sees only readings from nodes the policy lets them read. A named person who isn't a member
/// of the tenant sees nothing.
enum Viewer {
    Token,
    Shared,
    Person(String),
    Nobody,
}

async fn reading_viewer(app: &App, headers: &HeaderMap) -> anyhow::Result<Viewer> {
    match crate::devices::of(app, headers).await {
        Ok(Some(device)) => return Ok(Viewer::Person(device.who())),
        Ok(None) => {}
        Err(_) => return Ok(Viewer::Nobody),
    }
    // A read token scoped to a person reads as them, like a delegate request naming them.
    if scope_of(app, headers).await == Some(Scope::Read)
        && let Some((Some(owner), _)) = db::read_token_scope(&app.db, bearer_of(headers)).await?
    {
        let fleet = app.authz.fleet(&app.db).await?;
        return Ok(match fleet.tenant(DEFAULT_TENANT).and_then(|t| t.handles.get(&owner).cloned()) {
            Some(h) => Viewer::Person(format!("person:{h}")),
            None => Viewer::Nobody,
        });
    }
    if !matches!(scope_of(app, headers).await, Some(Scope::Delegate | Scope::View)) {
        return Ok(Viewer::Token);
    }
    let Some(person) = headers.get(PERSON_HEADER).and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty()) else {
        return Ok(Viewer::Shared);
    };
    let fleet = app.authz.fleet(&app.db).await?;
    let handle = fleet.tenant(DEFAULT_TENANT).and_then(|t| t.handles.get(person).cloned());
    Ok(match handle {
        Some(h) => Viewer::Person(format!("person:{h}")),
        None => Viewer::Nobody,
    })
}

/// `GET /v1/tools`: the tools each node shares, as it last said (names, descriptions, its own `allow:` patterns and
/// folder names; never paths or secrets), with whether the node is linked now. `{tools: [{node, online, ...ToolInfo}]}`.
pub async fn get_tools(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    guard(&app, &headers).await?;
    let online = app.links.online(DEFAULT_TENANT).await;
    let mut tools: Vec<Value> = vec![];
    for ((tenant, node), list) in app.links.tools.lock().await.iter() {
        if tenant != DEFAULT_TENANT {
            continue;
        }
        for t in list {
            let mut v = serde_json::to_value(t).unwrap_or_default();
            v["node"] = json!(node);
            v["online"] = json!(online.contains(node));
            tools.push(v);
        }
    }
    tools.sort_by(|a, b| (a["node"].as_str(), a["name"].as_str()).cmp(&(b["node"].as_str(), b["name"].as_str())));
    Ok(Json(json!({"tools": tools})))
}

#[derive(serde::Deserialize, Default)]
pub struct ApprovalsQuery {
    /// The approvals that hold now, which `POST /v1/approvals/<id>/revoke` takes back (sc-10504), in place of the
    /// requests waiting. `1` or `true`: serde_urlencoded's own bool takes only `true` and `false`.
    #[serde(default, deserialize_with = "flag")]
    held: bool,
}

/// A query flag: `1` or `true` is set, anything else isn't.
fn flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let s: String = serde::Deserialize::deserialize(d)?;
    Ok(matches!(s.as_str(), "1" | "true"))
}

/// `GET /v1/approvals` (`?held=1`: the approvals holding now): each with `mayDecide`, whether this reader decides it,
/// and so may revoke it once approved.
pub async fn get_approvals(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<ApprovalsQuery>,
) -> ApiResult {
    Ok(Json(json!({"approvals": approvals_shown(&app, &headers, q.held).await?})))
}

/// The requests the caller reads (`GET /v1/approvals`, and Needs you's approvals), each with `mayDecide`: those
/// waiting, or with `held` the approvals holding now.
pub(crate) async fn approvals_shown(
    app: &App,
    headers: &HeaderMap,
    held: bool,
) -> Result<Vec<Value>, (StatusCode, String)> {
    let view = approvals_view(app, headers, "*").await?;
    let viewing = scope_of(app, headers).await == Some(Scope::View);
    // The approver key that signed this read, if one did (approvals_view checked its signature).
    let reader = crate::approvers::presented(headers)
        .then(|| headers.get(crate::approvers::KEY_HEADER).and_then(|v| v.to_str().ok()).map(str::to_string))
        .flatten();
    let mut shown = vec![];
    let listed = if held {
        crate::approvals::held(&app.db, DEFAULT_TENANT).await
    } else {
        crate::approvals::list(&app.db, DEFAULT_TENANT, false).await
    };
    for mut a in listed.map_err(internal)? {
        let (verb, to) = (a["verb"].as_str().unwrap_or_default(), a["to"].as_str().unwrap_or_default());
        if let Some((key, _)) = crate::approvers::enrols(verb, to) {
            // A device never sees the request that enrols its own key: another device, or the passkey, decides it.
            if reader.as_deref() == Some(key.as_str()) {
                continue;
            }
            // An enrolment whose key lapsed or was removed has nothing left to decide: no device shows it, and the
            // control plane closes it within a minute (`approvers::run`). A read changes nothing.
            if crate::approvers::enrolment_over(&app.db, DEFAULT_TENANT, verb, to).await.map_err(internal)? {
                continue;
            }
        }
        // Whoever it goes to, or a sensitive tool's owner, sees and decides it (sc-9039, sc-10116); a person also reads
        // their own agents' requests.
        let route = crate::stepup::Route {
            owner: a["owner"].as_str().map(str::to_string),
            goes_to: a["goesTo"].as_str().map(str::to_string),
        };
        let decides = decides_route(app, &view, &route).await?;
        if !decides
            && let Some(who) = view.person()
            && !crate::approvals::theirs(app, DEFAULT_TENANT, who, a["from"].as_str().unwrap_or_default()).await
        {
            continue;
        }
        // A view token decides nothing, even a request its person's own tool asks about
        a["mayDecide"] = json!(!viewing && view.may_decide() && decides);
        shown.push(a);
    }
    Ok(shown)
}

/// The pending requests `person` may decide, read with no request (a push's badge count): as `GET /v1/approvals`
/// shows their device, enrolments left out.
pub(crate) async fn approvals_person_decides(app: &App, person: &str) -> Result<Vec<Value>, (StatusCode, String)> {
    let view = person_view(app, person).await?;
    let mut out = vec![];
    for a in crate::approvals::list(&app.db, DEFAULT_TENANT, false).await.map_err(internal)? {
        let (verb, to) = (a["verb"].as_str().unwrap_or_default(), a["to"].as_str().unwrap_or_default());
        if crate::approvers::enrols(verb, to).is_some() {
            continue;
        }
        let route = crate::stepup::Route {
            owner: a["owner"].as_str().map(str::to_string),
            goes_to: a["goesTo"].as_str().map(str::to_string),
        };
        if view.may_decide() && decides_route(app, &view, &route).await? {
            out.push(a);
        }
    }
    Ok(out)
}

#[derive(serde::Deserialize)]
pub struct ApprovalBody {
    approve: bool,
    /// How long an approval holds (`10m`, `2h`, `30d`); the request's own when absent.
    #[serde(default, rename = "for")]
    hold: Option<String>,
}

#[cfg(test)]
impl ApprovalBody {
    pub(crate) fn new(approve: bool) -> Json<ApprovalBody> {
        Json(ApprovalBody { approve, hold: None })
    }
}

/// `POST /v1/approvals/<id>` `{approve, for?}`: decide a pending request, with the admin token or an approve token
/// (`stepup.rs`): approving widens what an agent may do. Or signed by an approver key (`approvers.rs`), a device's own
/// key behind a fingerprint or Face ID: the signature covers this very request and the hold it asked for, so `for` isn't
/// taken.
pub async fn post_approval(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(body): Json<ApprovalBody>,
) -> ApiResult {
    // A request whose caller stopped waiting grants nothing, whoever decides it and however (sc-12208).
    if let Some(why) = crate::approvals::withdrawn(&app.db, DEFAULT_TENANT, &id).await.map_err(internal)? {
        return Err((StatusCode::GONE, why));
    }
    // Whose it is to decide: who it goes to, and a sensitive tool's owner (sc-9039, sc-10116).
    let route = crate::stepup::route_of_request(&app.db, DEFAULT_TENANT, &id).await.map_err(internal)?;
    let owner = route.owner.clone();
    // A decision signed with a device on its person's chain (sc-10981); on a plane whose approvals come from chains,
    // nothing else approves.
    let chained = crate::chain_approvals::decision(&app, &headers, &id, body.approve, body.hold.is_some()).await?;
    // A signed decision: the key, checked against the request as it stands.
    let signed = if chained.is_none() && crate::approvers::presented(&headers) {
        let r = crate::approvers::request(&app.db, DEFAULT_TENANT, &id)
            .await
            .map_err(internal)?
            .filter(|r| r.status == "pending")
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("no pending request {id}")))?;
        if body.hold.is_some() {
            return Err((
                StatusCode::BAD_REQUEST,
                "a signed decision holds for what the request asked: leave out `for`".into(),
            ));
        }
        match crate::approvers::check_decision(&app, DEFAULT_TENANT, &headers, &r, body.approve).await {
            Ok(k) => {
                // Kept with the request: the sign-in service checks a device's approval itself (OpenBao).
                if body.approve {
                    let h = |n: &str| headers.get(n).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
                    sqlx::query("UPDATE approvals SET decision_key = ?, decision_sig = ? WHERE tenant = ? AND id = ?")
                        .bind(h(crate::approvers::KEY_HEADER))
                        .bind(h(crate::approvers::SIGNATURE_HEADER))
                        .bind(DEFAULT_TENANT)
                        .bind(&id)
                        .execute(&app.db)
                        .await
                        .map_err(|e| internal(e.into()))?;
                }
                Some(k)
            }
            Err(e) => {
                let key =
                    headers.get(crate::approvers::KEY_HEADER).and_then(|v| v.to_str().ok()).unwrap_or("?").to_string();
                audit_refusal(&app, &format!("approver key {key}"), &id, e.clone()).await;
                return Err((StatusCode::FORBIDDEN, e));
            }
        }
    } else {
        None
    };
    let Approver { by, person, as_admin } = match (&chained, &signed) {
        (Some(c), _) => Approver { by: c.by(), person: Some(c.person.clone()), as_admin: false },
        (None, Some((k, pid, as_admin))) => Approver { by: k.by(), person: Some(pid.clone()), as_admin: *as_admin },
        (None, None) => approver(&app, &headers, "deciding a request", &id, &route).await?,
    };
    // Signed on a device, either way: the device's own check (a fingerprint, Face ID or a passphrase) stands for the
    // passkey a strong request needs.
    let device_signed = signed.is_some() || chained.is_some();
    let asked = body
        .hold
        .as_deref()
        .map(crate::policy::parse_duration_ms)
        .transpose()
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let view = crate::stepup::view(&app.db, DEFAULT_TENANT, &id)
        .await
        .map_err(internal)?
        .filter(|v| v["status"] == "pending")
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("no pending request {id}")))?;
    let (verb, to) = (view["verb"].as_str().unwrap_or("").to_string(), view["to"].as_str().unwrap_or("").to_string());
    // An approve token grants no longer than the request asked for (`stepup::capped_hold`); the admin token may.
    let request_hold = view["holdMs"].as_i64().unwrap_or(0);
    let hold = match person {
        Some(_) => Some(crate::stepup::capped_hold(asked, request_hold)),
        None => asked,
    };
    // Enrolling an approver key is approved only by its own person's passkey on the sign-in page, after they confirm
    // the fingerprints match (`signin::post_enrol_confirm`): never by a token or a key, the admin token included.
    let enrols = crate::approvers::enrols(&verb, &to);
    // Support access is approved only by an owner's signed device decision: never a token, the admin token included.
    if let Some(why) = crate::support::approval_refusal(&verb, &to, body.approve, device_signed) {
        audit_refusal(&app, &by, &id, why.clone()).await;
        return Err((StatusCode::FORBIDDEN, why));
    }
    // An active key of the same person vouching for a new one, signed (Touch ID or Face ID on the device they already
    // have): one half of the enrolment. The other is their passkey and "These match" on the sign-in page.
    if body.approve
        && let (Some((new_key, key_handle)), Some((k, pid, _))) = (&enrols, &signed)
    {
        if k.handle != *key_handle || k.id == *new_key {
            let why = format!("only another device of person:{key_handle} confirms their new key");
            audit_refusal(&app, &by, &id, why.clone()).await;
            return Err((StatusCode::FORBIDDEN, why));
        }
        let step = crate::approvers::confirm(&app.db, DEFAULT_TENANT, new_key, &id, pid, false, Some(&k.id))
            .await
            .map_err(internal)?;
        return match step {
            crate::approvers::Step::Active { usable_at } => {
                let entry = crate::audit::Entry {
                    decision: "approved".into(),
                    subject: by.clone(),
                    verb: "approve".into(),
                    target: id.clone(),
                    reason: format!(
                        "{} may {verb} {to} (signed with approver key {}, after the passkey and matching fingerprints)",
                        view["from"].as_str().unwrap_or("?"),
                        k.id
                    ),
                };
                app.audit.record(&app.db, DEFAULT_TENANT, entry).await.map_err(internal)?;
                if let Some(d) =
                    crate::approvals::decide(&app.db, DEFAULT_TENANT, &id, true, None, &by).await.map_err(internal)?
                {
                    crate::approvals::announce_decided(&app, DEFAULT_TENANT, &id, &d, true, &by).await;
                }
                if let Some(nk) = crate::approvers::get(&app.db, DEFAULT_TENANT, new_key).await.map_err(internal)? {
                    crate::approvers::announce_active(&app, DEFAULT_TENANT, &nk, usable_at).await;
                }
                Ok(Json(json!({"id": id, "approved": true, "enrolled": new_key})))
            }
            crate::approvers::Step::Waiting(w) => Ok(Json(json!({"id": id, "vouched": true, "waiting": w}))),
            crate::approvers::Step::Gone => Err((StatusCode::CONFLICT, format!("the key request {id} enrols lapsed"))),
        };
    }
    if body.approve && enrols.is_some() {
        let why = format!(
            "request {id} enrols an approver key: only its own person approves it, on the sign-in service's page \
             (/stepup?approval={id}), with their passkey and after checking its fingerprints, and with a signed yes \
             from a device of theirs that already approves"
        );
        audit_refusal(&app, &by, &id, why.clone()).await;
        return Err((StatusCode::FORBIDDEN, why));
    }
    // A browser takeover is the person's own to approve, on their own device: an admin may refuse it, never approve it
    // for them (sc-10109).
    if body.approve && as_admin && crate::browser_view::is_takeover(&verb, &to) {
        let why = format!(
            "request {id} takes over a browser tab: only the person taking it over approves it, with their own Touch ID, \
             Face ID or passkey"
        );
        audit_refusal(&app, &by, &id, why.clone()).await;
        return Err((StatusCode::FORBIDDEN, why));
    }
    // Opening a role window, or a request marked strong (a call a tool always asks about), needs the person's passkey
    // on this very request (`stepup.rs`). A signed decision is that already: the device's key behind a fingerprint.
    // A strong request is never approved by a token alone, the admin token included: an agent that can click in the
    // person's dashboard, or reach a token, mustn't approve its own call.
    let strong = view["strong"] == true;
    let stepped = crate::stepup::needs_stepup(&verb, &to, strong);
    if body.approve && strong && !device_signed && person.is_none() {
        let why = format!(
            "request {id} is approved only by its person's own Touch ID, Face ID or passkey on it, never by a token"
        );
        audit_refusal(&app, &by, &id, why.clone()).await;
        return Err((StatusCode::FORBIDDEN, why));
    }
    if body.approve
        && stepped
        && !device_signed
        && let Some(p) = &person
        && !crate::stepup::consume(&app.db, DEFAULT_TENANT, &id, p, hold.unwrap_or(request_hold))
            .await
            .map_err(internal)?
    {
        let why = format!(
            "request {id} needs {} to confirm it with their passkey first, at the sign-in service's /stepup page \
             (or with Touch ID or Face ID on an approver device); then approve within 5 minutes, for no longer than \
             the page showed",
            by.split(' ').next().unwrap_or("its owner")
        );
        audit_refusal(&app, &by, &id, why.clone()).await;
        return Err((StatusCode::FORBIDDEN, why));
    }
    let confirmed = match (&chained, &signed, body.approve && stepped && person.is_some()) {
        (Some(c), _, _) => c.evidence(),
        (None, Some((k, _, _)), _) => format!(" (signed with approver key {}, {})", k.id, k.name),
        (None, None, true) => " (confirmed with a passkey)".to_string(),
        (None, None, false) => String::new(),
    };
    // Fail closed, like every decision: nothing is approved without its entry in the audit log.
    let entry = crate::audit::Entry {
        decision: if body.approve { "approved" } else { "refused" }.into(),
        subject: by.clone(),
        verb: "approve".into(),
        target: id.clone(),
        reason: format!(
            "{} may {verb} {to}{confirmed}{}",
            view["from"].as_str().unwrap_or("?"),
            match (&route.goes_to, &owner, as_admin) {
                (Some(g), _, true) => format!("; decided with the admin token, though it was {g}'s to decide"),
                (None, Some(o), true) => format!(
                    "; decided as one of the tenant's admins, not by the sensitive tool's owner ({})",
                    if o.is_empty() { "nobody" } else { o.as_str() }
                ),
                _ => String::new(),
            }
        ),
    };
    app.audit.record(&app.db, DEFAULT_TENANT, entry).await.map_err(|e| {
        tracing::error!(id, "the audit log can't be written, so refusing to decide a request: {e}");
        (StatusCode::SERVICE_UNAVAILABLE, "the control plane's audit log can't be written now".to_string())
    })?;
    let done = match &chained {
        Some(c) => crate::chain_approvals::decide(&app.db, c, &id, body.approve, &by).await.map_err(internal)?,
        None => {
            crate::approvals::decide(&app.db, DEFAULT_TENANT, &id, body.approve, hold, &by).await.map_err(internal)?
        }
    };
    let Some(d) = done else {
        // Decided by someone else between the check and now: the entry above didn't take effect, and says so here.
        audit_refusal(
            &app,
            &by,
            &id,
            format!(
                "request {id} was decided by someone else first, or the device that signed left its chain; this \
                 decision didn't count"
            ),
        )
        .await;
        return Err((StatusCode::NOT_FOUND, format!("no pending request {id}")));
    };
    // A refused enrolment: the key is gone for good.
    if let Some((key, _)) = &enrols {
        crate::approvers::remove(&app.db, DEFAULT_TENANT, key).await.map_err(internal)?;
        crate::security::approver_removed(&app, DEFAULT_TENANT, key, "a refused enrolment").await;
    }
    crate::approvals::announce_decided(&app, DEFAULT_TENANT, &id, &d, body.approve, &by).await;
    // A proposal's text applies at once, rather than at the loop's next pass.
    if d.verb == "set"
        && d.target.starts_with("instructions:")
        && let Err(e) = crate::proposals::tick(&app).await
    {
        tracing::warn!("acting on a fleet instructions proposal just decided: {e}");
    }
    // A window opens at once, rather than at the loop's next pass.
    if d.verb == "activate"
        && let Err(e) = crate::windows::tick(&app).await
    {
        tracing::warn!("opening a window just approved: {e}");
    }
    // A person's decision goes in their history (sc-11953); a token's has no person to keep it for.
    if let Some(p) = &person {
        let row = crate::todo_done::approval_done(&app, DEFAULT_TENANT, &id, &view, body.approve).await;
        let via = if device_signed { "phone".to_string() } else { crate::todo_done::via(&app, &headers).await };
        crate::todo_done::record(&app, DEFAULT_TENANT, crate::todo_done::Done { person: p.clone(), via, ..row }).await;
    }
    Ok(Json(json!({"id": id, "approved": body.approve, "from": d.subject, "verb": d.verb, "to": d.target})))
}

/// `GET /v1/approvals/<id>`: one request as a device shows it before deciding (`approvers::Request`), whatever its
/// state, read with an approver key's read key, a device token of one of the tenant's admins, or a token that may read
/// approvals.
pub async fn get_approval(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult {
    let view = approvals_view(&app, &headers, &id).await?;
    let r = crate::approvers::request(&app.db, DEFAULT_TENANT, &id)
        .await
        .map_err(internal)?
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("no request {id}")))?;
    let route = crate::stepup::Route { owner: r.owner.clone(), goes_to: r.goes_to.clone() };
    let decides = decides_route(&app, &view, &route).await?;
    let may_decide = scope_of(&app, &headers).await != Some(Scope::View) && view.may_decide() && decides;
    if !decides
        && let Some(who) = view.person()
        && !crate::approvals::theirs(&app, DEFAULT_TENANT, who, &r.from).await
    {
        return Err((StatusCode::NOT_FOUND, format!("no request {id}")));
    }
    // The plain-words line is built from the signed fields alone, so it can't say more than they do.
    let line = fleetlayer_protocol::plain::ask_line(&r.from, &r.verb, &r.to);
    let asked_by = fleetlayer_protocol::plain::asker(&r.from);
    let parts = fleetlayer_protocol::plain::ask_parts(&r.from, &r.verb, &r.to);
    let fleet = approver_fleet(&app).await;
    Ok(Json(
        json!({"request": r, "line": line, "parts": parts, "askedBy": asked_by, "mayDecide": may_decide, "fleet": fleet}),
    ))
}

/// What a request reads of approvals, role windows and approver keys (sc-8671).
#[derive(Debug, Clone, PartialEq)]
enum ApprovalsView {
    /// Everything an admin reads: the admin token or a delegate token naming no one (`admin: None`), or one of the
    /// tenant's admins (`admin: Some(person:<handle>)`: their device, approver key, approve or delegate token), who
    /// sees the approval requests that go to nobody in particular or to them, and their own agents' (sc-10116).
    /// `decide`: whether it may decide requests and close windows.
    All { decide: bool, admin: Option<String> },
    /// A person who isn't one of the tenant's admins (`person:<handle>`): their own, and the requests that go to them,
    /// which they decide.
    Own { who: String },
}

impl ApprovalsView {
    /// Whether it may close windows (and decide requests, where they're its to decide).
    fn decides(&self) -> bool {
        matches!(self, ApprovalsView::All { decide: true, .. })
    }

    /// Whether it may decide a request that's its to decide: a person always, through their device, key or token.
    fn may_decide(&self) -> bool {
        match self {
            ApprovalsView::All { decide, .. } => *decide,
            ApprovalsView::Own { .. } => true,
        }
    }

    /// The person it reads as, if any.
    fn person(&self) -> Option<&str> {
        match self {
            ApprovalsView::All { admin, .. } => admin.as_deref(),
            ApprovalsView::Own { who } => Some(who),
        }
    }
}

/// Who reads approvals, windows and approver keys with this request: a token with that right, an approver key's read
/// signature (for request `id`, or `*` for the list), a person's device token, or a delegate token naming the person in
/// `Fleetlayer-Person`. A tenant admin reads everything; anyone else only their own ([`crate::approvals::theirs`]).
async fn approvals_view(app: &App, headers: &HeaderMap, id: &str) -> Result<ApprovalsView, (StatusCode, String)> {
    if crate::approvers::presented(headers) {
        let k = crate::approvers::check_read(app, DEFAULT_TENANT, headers, id)
            .await
            .map_err(|e| (StatusCode::FORBIDDEN, e))?;
        let person = k.person.ok_or((StatusCode::FORBIDDEN, "this approver key has no person".to_string()))?;
        return person_view(app, &person).await;
    }
    if let Some(d) = crate::devices::of(app, headers).await? {
        return person_view(app, &d.person).await;
    }
    match scope_of(app, headers).await {
        Some(Scope::Delegate) => {
            match headers.get(PERSON_HEADER).and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty()) {
                Some(person) => person_view(app, person).await,
                None => Ok(ApprovalsView::All { decide: false, admin: None }),
            }
        }
        // Read as the person, and never deciding, whoever they are
        Some(Scope::View) => {
            let who = viewing_person(app, headers).await?;
            let id = headers.get(PERSON_HEADER).and_then(|v| v.to_str().ok()).unwrap_or_default();
            match person_view(app, id).await? {
                ApprovalsView::All { admin, .. } => Ok(ApprovalsView::All { decide: false, admin }),
                ApprovalsView::Own { .. } => Ok(ApprovalsView::Own { who }),
            }
        }
        Some(Scope::Admin) => Ok(ApprovalsView::All { decide: true, admin: None }),
        // As its owner, whose requests it decides (sc-10116).
        Some(Scope::Approve) => {
            let (_, _, _, owner) = db::token_owner(&app.db, bearer_of(headers))
                .await
                .map_err(internal)?
                .ok_or((StatusCode::UNAUTHORIZED, "unknown token".to_string()))?;
            match owner {
                Some(p) => person_view(app, &p).await,
                // It decides nothing (`approver` refuses it): it reads as the admins do, deciding nothing.
                None => Ok(ApprovalsView::All { decide: false, admin: None }),
            }
        }
        _ => guard_approvals(app, headers).await.map(|()| ApprovalsView::All { decide: false, admin: None }),
    }
}

/// Whether the reader decides a request whose route is `route` ([`crate::stepup::Route`]), and so sees it: the token
/// that reads everything, the person or team it goes to, a sensitive tool's owner, or one of the tenant's admins when
/// it goes to nobody in particular (sc-9039, sc-10116).
async fn decides_route(
    app: &App,
    view: &ApprovalsView,
    route: &crate::stepup::Route,
) -> Result<bool, (StatusCode, String)> {
    let (who, admin) = match view {
        ApprovalsView::All { admin: None, .. } => return Ok(true),
        ApprovalsView::All { admin: Some(who), .. } => (who, true),
        ApprovalsView::Own { who } => (who, false),
    };
    let handle = who.strip_prefix("person:").unwrap_or_default();
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let Some(t) = fleet.tenant(DEFAULT_TENANT) else { return Ok(false) };
    Ok(route.decided_by(admin, |o| crate::stepup::owns(t, handle, o)))
}

/// Whether `person` (an ID) decides a request whose route is `route` (`get_approvals`' `mayDecide`). Push notifications
/// go to them (`crate::push`).
pub async fn decides_approval(app: &App, person: &str, route: &crate::stepup::Route) -> bool {
    match person_view(app, person).await {
        Ok(view) => decides_route(app, &view, route).await.unwrap_or(false),
        Err(_) => false,
    }
}

/// [`approvals_view`] for one person, by their ID: everything for a tenant admin, their own for anyone else.
async fn person_view(app: &App, person: &str) -> Result<ApprovalsView, (StatusCode, String)> {
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let tenant = fleet.tenant(DEFAULT_TENANT).ok_or((StatusCode::NOT_FOUND, "no tenant".to_string()))?;
    let Some(handle) = tenant.handles.get(person) else {
        return Err((StatusCode::FORBIDDEN, format!("{person} isn't a member of the tenant")));
    };
    if tenant.people.get(handle).is_some_and(|p| p.role == "admin") {
        Ok(ApprovalsView::All { decide: true, admin: Some(format!("person:{handle}")) })
    } else {
        Ok(ApprovalsView::Own { who: format!("person:{handle}") })
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproverKeyBody {
    name: String,
    sign_key: String,
    read_key: String,
}

/// `POST /v1/approver_keys` `{name, signKey, readKey}` with a device token (the phone app): enrol a key for that
/// device's person. It decides nothing until they approve the request it files, with their passkey.
pub async fn post_approver_key(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(b): Json<ApproverKeyBody>,
) -> ApiResult {
    let d = crate::devices::of(&app, &headers)
        .await?
        .ok_or((StatusCode::UNAUTHORIZED, "enrolling a key from a phone needs its device token".to_string()))?;
    let who = format!("person:{}", d.handle);
    let node = format!("device {}", d.label);
    let e = crate::approvers::enroll(
        &app,
        DEFAULT_TENANT,
        &who,
        &node,
        &d.handle,
        &b.name,
        &b.sign_key,
        &b.read_key,
        Some(&d.id),
    )
    .await
    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let mut v = serde_json::to_value(e).map_err(|e| internal(e.into()))?;
    // The fleet the device saves beside its key: what it binds every decision to, and checks requests against.
    v["fleet"] = approver_fleet(&app).await;
    Ok(Json(v))
}

/// `GET /v1/approver_keys`: the tenant's approver keys (admin, approve or delegate token, or an admin's device token).
pub async fn get_approver_keys(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let view = approvals_view(&app, &headers, "*").await?;
    let mut keys = crate::approvers::list(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
    // Anyone but an admin: their own keys only.
    if let ApprovalsView::Own { who } = &view {
        let handle = who.strip_prefix("person:").unwrap_or_default();
        keys.retain(|k| k["handle"] == handle);
    }
    Ok(Json(json!({"keys": keys, "fleet": approver_fleet(&app).await})))
}

/// `DELETE /v1/approver_keys/<id>`: remove a key for good (anyone who may decide requests).
pub async fn delete_approver_key(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(key): axum::extract::Path<String>,
) -> ApiResult {
    // A device removes only its own person's keys; a token that decides requests removes any.
    let by = match crate::devices::of(&app, &headers).await? {
        Some(d) => {
            let k = crate::approvers::get(&app.db, DEFAULT_TENANT, &key).await.map_err(internal)?;
            if k.is_none_or(|k| k.handle != d.handle) {
                return Err((StatusCode::NOT_FOUND, format!("no approver key {key} of yours")));
            }
            format!("person:{} (device {})", d.handle, d.id)
        }
        // A delegate token for someone who isn't an admin: their own keys only, as from their device.
        None if scope_of(&app, &headers).await == Some(Scope::Delegate)
            && let ApprovalsView::Own { who } = approvals_view(&app, &headers, "*").await? =>
        {
            let k = crate::approvers::get(&app.db, DEFAULT_TENANT, &key).await.map_err(internal)?;
            if k.is_none_or(|k| Some(k.handle.as_str()) != who.strip_prefix("person:")) {
                return Err((StatusCode::NOT_FOUND, format!("no approver key {key} of yours")));
            }
            let (_, _, name) = db::token_info(&app.db, bearer_of(&headers))
                .await
                .map_err(internal)?
                .ok_or((StatusCode::UNAUTHORIZED, "unknown token".to_string()))?;
            format!("{who} (via {name})")
        }
        None => approver(&app, &headers, "removing an approver key", &key, &Default::default()).await?.by,
    };
    let entry = crate::audit::Entry {
        decision: "approved".into(),
        subject: by.clone(),
        verb: "approver.remove".into(),
        target: key.clone(),
        reason: "removed: it decides nothing from now on".into(),
    };
    app.audit.record(&app.db, DEFAULT_TENANT, entry).await.map_err(internal)?;
    let removed = crate::approvers::remove(&app.db, DEFAULT_TENANT, &key).await.map_err(internal)?;
    if !removed {
        return Err((StatusCode::NOT_FOUND, format!("no approver key {key}")));
    }
    // A key removed while it waited: its enrolment request has nothing left to decide.
    if let Some(k) = crate::approvers::get(&app.db, DEFAULT_TENANT, &key).await.map_err(internal)? {
        crate::approvers::close(&app, DEFAULT_TENANT, &k.request, &key).await.map_err(internal)?;
    }
    crate::security::approver_removed(&app, DEFAULT_TENANT, &key, &by).await;
    Ok(Json(json!({"removed": key})))
}

/// `GET /v1/windows`: the windowed roles and their state, and the recent windows (`docs/access-control.md`).
pub async fn get_windows(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let view = approvals_view(&app, &headers, "*").await?;
    // Anyone but an admin: the roles whose agents or `asked_by` name them, and those roles' windows.
    let who = match &view {
        ApprovalsView::Own { who } => Some(who.as_str()),
        ApprovalsView::All { .. } => None,
    };
    let p = app.authz.policy(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
    let roles = crate::windows::list_for(&app.db, DEFAULT_TENANT, &p, who).await.map_err(internal)?;
    let names: Vec<String> = roles.iter().map(|r| r.role.clone()).collect();
    let mut recent = crate::windows::history(&app.db, DEFAULT_TENANT, 50).await.map_err(internal)?;
    if who.is_some() {
        recent.retain(|w| w["role"].as_str().is_some_and(|r| names.iter().any(|n| n == r)));
    }
    let roles: Vec<Value> = roles
        .into_iter()
        .map(|r| {
            let mut v = serde_json::to_value(r).unwrap_or_default();
            v["mayClose"] = json!(view.decides());
            v
        })
        .collect();
    Ok(Json(json!({"roles": roles, "windows": recent})))
}

/// Whether this request may see everything an owner sees (support windows' list): the admin, read or approve token, or
/// an admin's device.
pub(crate) async fn owner_reads(app: &App, headers: &HeaderMap) -> Result<(), (StatusCode, String)> {
    match approvals_view(app, headers, "*").await? {
        ApprovalsView::All { .. } => Ok(()),
        ApprovalsView::Own { .. } => {
            Err((StatusCode::FORBIDDEN, "only the control plane's owners see its support windows".into()))
        }
    }
}

/// Who closes something an owner may close (a support window): the admin or approve token, or an admin's device.
pub(crate) async fn owner_decides(
    app: &App,
    headers: &HeaderMap,
    target: &str,
) -> Result<String, (StatusCode, String)> {
    Ok(approver(app, headers, "closing a support window", target, &Default::default()).await?.by)
}

/// `DELETE /v1/windows/<role>` (admin or approve token): close a role's window now. `{closed}`.
pub async fn delete_window(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(role): axum::extract::Path<String>,
) -> ApiResult {
    let Approver { by, .. } =
        approver(&app, &headers, "closing a window", &format!("window:{role}"), &Default::default()).await?;
    let closed = crate::windows::deactivate(&app, DEFAULT_TENANT, &role, &by).await.map_err(internal)?;
    Ok(Json(json!({"role": role, "closed": closed})))
}

/// Who reads or changes the tenant's people with this request.
struct PeopleActor {
    /// As changes are recorded: `admin token`, or `person:<handle> (via <token>)`.
    by: String,
    /// The person a delegate token acts for (their ID); None for the admin token.
    person: Option<String>,
    /// One of the tenant's admins (the admin token counts as one).
    tenant_admin: bool,
}

/// Who reads the tenant's people with this request: the admin token, or a delegate token for the signed-in person it
/// names, when they're one of the tenant's admins or the policy allows them `admin` on `service:dashboard` (which is for
/// using the dashboard: they see people, but only the tenant's admins change them, see `post_people`).
async fn people_actor(app: &App, headers: &HeaderMap, target: &str) -> Result<PeopleActor, (StatusCode, String)> {
    match scope_of(app, headers).await {
        Some(Scope::Admin) => Ok(PeopleActor { by: "admin token".into(), person: None, tenant_admin: true }),
        Some(Scope::Delegate) => {
            let token = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .unwrap_or_default();
            let (_, _, name) = db::token_info(&app.db, token)
                .await
                .map_err(internal)?
                .ok_or((StatusCode::UNAUTHORIZED, "unknown token".to_string()))?;
            let Some(person) = headers.get(PERSON_HEADER).and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty())
            else {
                return Err((
                    StatusCode::FORBIDDEN,
                    "a delegate token acts for a person: send Fleetlayer-Person".into(),
                ));
            };
            let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
            let tenant = fleet.tenant(DEFAULT_TENANT).ok_or((StatusCode::NOT_FOUND, "no tenant".to_string()))?;
            let Some(handle) = tenant.handles.get(person).cloned() else {
                return Err((StatusCode::FORBIDDEN, format!("{person} isn't a member of the tenant")));
            };
            let by = format!("person:{handle} (via {name})");
            let actor = |tenant_admin| PeopleActor { by: by.clone(), person: Some(person.to_string()), tenant_admin };
            if tenant.people.get(&handle).is_some_and(|p| p.role == "admin") {
                return Ok(actor(true));
            }
            let ask = fleetlayer_protocol::link::AccessCheck {
                tenant: tenant.id.clone(),
                who: person.to_string(),
                can: "admin".into(),
                to: "service:dashboard".into(),
                ..Default::default()
            };
            let d = crate::authz::check_as(app, &fleet, tenant, &ask)
                .await
                .map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
            if d.allowed {
                Ok(actor(false))
            } else {
                let why = format!("person:{handle} may not manage the tenant's people: {}", d.reason);
                audit_refusal(app, &by, target, why.clone()).await;
                Err((StatusCode::FORBIDDEN, why))
            }
        }
        Some(_) => Err((StatusCode::FORBIDDEN, "managing people needs an admin or delegate token".into())),
        None => Err((StatusCode::UNAUTHORIZED, "managing people needs an admin or delegate token".into())),
    }
}

/// `GET /v1/people`: the tenant's members, pending invites and teams (admin token, or a delegate token for one of the
/// tenant's admins). `{tenant, slug, name, members, invites, teams}`.
pub async fn get_people(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    people_actor(&app, &headers, "people").await?;
    let (slug, name): (String, String) = sqlx::query_as("SELECT slug, name FROM tenants WHERE id = ?")
        .bind(DEFAULT_TENANT)
        .fetch_one(&app.db)
        .await
        .map_err(|e| internal(e.into()))?;
    let members = crate::people::members(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
    let invites = crate::people::invites(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
    let teams = crate::people::teams(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
    Ok(Json(
        json!({"tenant": DEFAULT_TENANT, "slug": slug, "name": name, "members": members, "invites": invites, "teams": teams}),
    ))
}

/// The tenant's admins only (the admin token, or a delegate token for one), for the guests' endpoints.
async fn guests_admin(app: &App, headers: &HeaderMap, target: &str) -> Result<String, (StatusCode, String)> {
    let actor = people_actor(app, headers, target).await?;
    if !actor.tenant_admin {
        let why = "only the tenant's admins see and decline guests".to_string();
        audit_refusal(app, &actor.by, target, why.clone()).await;
        return Err((StatusCode::FORBIDDEN, why));
    }
    Ok(actor.by)
}

/// `GET /v1/guests`: the guests at doors (`peer list --guests --notes --json`), for the dashboard's Guests page.
/// Notes are under `writtenFromGuestInput`, each `{outsideData: true, at, text}`: the reader frames them.
pub async fn get_guests(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    guests_admin(&app, &headers, "guests").await?;
    let own = crate::plane::own_id();
    Ok(Json(json!({
        "guests": crate::interviews::candidates(&app.db, DEFAULT_TENANT, true, own.as_deref()).await,
        "joined": crate::interviews::joined_planes(&app.db, DEFAULT_TENANT, own.as_deref()).await,
    })))
}

#[derive(serde::Deserialize, Default)]
pub struct DeclineBody {
    #[serde(default)]
    pub message: Option<String>,
}

/// `POST /v1/guests/<name>/decline` `{message?}`: decline a guest, as `peer guests decline` does. Narrowing, so no
/// passkey; recorded as the person who did it.
pub async fn post_guest_decline(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
    Json(b): Json<DeclineBody>,
) -> ApiResult {
    let by = guests_admin(&app, &headers, &format!("guests/{name}/decline")).await?;
    let message = b.message.as_deref().map(str::trim).filter(|m| !m.is_empty());
    if message.is_some_and(|m| m.chars().count() > 500) {
        return Err((StatusCode::BAD_REQUEST, "a parting message is at most 500 characters".into()));
    }
    let why = format!("declined by {by}");
    let g = crate::interviews::Guest::Name(&name);
    if !crate::interviews::decline(&app.db, DEFAULT_TENANT, g, &why, message, &by).await {
        return Err((StatusCode::NOT_FOUND, format!("{name} isn't an active guest")));
    }
    Ok(Json(json!({"declined": name})))
}

/// `POST /v1/guests/<name>/promote`: ask to promote a guest from the person's approver device (sc-9359). The plane
/// signer builds the text and checks the approval itself: this files the request (`{filed: approval}`, or `{waiting:
/// approval}` when one is open), or says why the signer won't take it, with its command to run instead
/// (`{refused, command}`). Only the tenant's admins; the request needs an approver device to approve.
pub async fn post_guest_promote(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> ApiResult {
    let by = guests_admin(&app, &headers, &format!("guests/{name}/promote")).await?;
    let signer = crate::plane::Signer(app.clone());
    match crate::promotions::ask(&app, &signer, DEFAULT_TENANT, &name, &by).await {
        Ok(crate::promotions::Asked::Filed { approval }) => Ok(Json(json!({"filed": approval}))),
        Ok(crate::promotions::Asked::Waiting { approval }) => Ok(Json(json!({"waiting": approval}))),
        Ok(crate::promotions::Asked::Refused { why, command }) => Ok(Json(json!({"refused": why, "command": command}))),
        Err(e) => Err((StatusCode::NOT_FOUND, e)),
    }
}

/// `POST /v1/people/<action>` (`invite`, `invite_revoke`, `member_role`, `member_remove`, `team_add`, `team_remove`,
/// `team_member`) with the change's fields: made with the same functions as the command line and recorded as the
/// person who made it. An invite answers `{code}`.
///
/// Every change grants or takes away rights, so: only the tenant's admins (or the admin token) make them, and through a
/// delegate token only when that person used their passkey in the last ten minutes, as the sign-in service reports
/// over its own token (`POST /v1/signin/passkey`): a session left open in a browser can't. Refused and failed attempts
/// are audited, as well as the changes themselves.
pub async fn post_people(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(action): axum::extract::Path<String>,
    Json(c): Json<crate::people::Change>,
) -> ApiResult {
    let target = format!("people/{action}");
    let actor = people_actor(&app, &headers, &target).await?;
    if !actor.tenant_admin {
        let why = "only the tenant's admins change its people".to_string();
        audit_refusal(&app, &actor.by, &target, why.clone()).await;
        return Err((StatusCode::FORBIDDEN, why));
    }
    if let Some(p) = &actor.person {
        use crate::people::PasskeyUse;
        let sid = acting_sid(&app, &headers).await?;
        let why = match crate::people::passkey_fresh(&app.db, p, sid.as_deref()).await.map_err(internal)? {
            PasskeyUse::Fresh => None,
            PasskeyUse::Held => Some(format!("changing people needs your passkey: {}", crate::people::PASSKEY_HELD)),
            PasskeyUse::Stale => {
                Some("changing people needs your passkey from the last ten minutes: sign in again".to_string())
            }
            PasskeyUse::NotInSession => Some(format!(
                "changing people needs your passkey from the last ten minutes: {}",
                crate::people::PASSKEY_NOT_IN_SESSION
            )),
        };
        if let Some(why) = why {
            audit_refusal(&app, &actor.by, &target, why.clone()).await;
            return Err((StatusCode::FORBIDDEN, why));
        }
    }
    match crate::people::apply(&app.db, DEFAULT_TENANT, &action, &c, &actor.by).await {
        Ok(v) => {
            crate::security::after_people_change(
                &app,
                DEFAULT_TENANT,
                &action,
                c.handle.as_deref(),
                c.role.as_deref(),
                &actor.by,
            )
            .await;
            Ok(Json(v))
        }
        Err(crate::people::ApplyError::NoSuchAction) => Err((StatusCode::NOT_FOUND, format!("no action {action}"))),
        Err(crate::people::ApplyError::Bad(m)) => {
            audit_refusal(&app, &actor.by, &target, format!("failed: {m}")).await;
            Err((StatusCode::BAD_REQUEST, m))
        }
    }
}

/// `GET /v1/links`: links to web services the fleet uses but Fleetlayer doesn't run, for the dashboard's Services page.
/// `{links: [{name, url, description, addedBy, addedAt}]}`. A read token.
pub async fn get_links(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    guard(&app, &headers).await?;
    let rows: Vec<(String, String, Option<String>, String, i64)> = sqlx::query_as(
        "SELECT name, url, description, added_by, added_at FROM service_links WHERE tenant = ? ORDER BY name",
    )
    .bind(DEFAULT_TENANT)
    .fetch_all(&app.db)
    .await
    .map_err(|e| internal(e.into()))?;
    let links: Vec<Value> = rows
        .into_iter()
        .map(|(name, url, description, by, at)| {
            json!({"name": name, "url": url, "description": description, "addedBy": by, "addedAt": at})
        })
        .collect();
    Ok(Json(json!({"links": links})))
}

#[derive(Debug, serde::Deserialize)]
pub struct NewLink {
    name: String,
    url: String,
    #[serde(default)]
    description: Option<String>,
}

/// What's wrong with a link, if anything: a name the policy can use (`service:<name>`), an `https://` (or `http://`)
/// address, a one-line description.
fn link_problem(l: &NewLink) -> Option<String> {
    let name_ok = !l.name.is_empty()
        && l.name.len() <= 63
        && l.name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !l.name.starts_with('-');
    if !name_ok {
        return Some(
            "a link's name is lower-case letters, digits and hyphens (the policy calls it service:<name>)".into(),
        );
    }
    let url_ok = (l.url.starts_with("https://") || l.url.starts_with("http://"))
        && l.url.len() <= 2000
        && !l.url.chars().any(|c| c.is_whitespace() || c.is_control());
    if !url_ok {
        return Some("a link's address starts with https:// (or http://)".into());
    }
    if l.description.as_deref().is_some_and(|d| d.chars().count() > 200 || d.contains('\n')) {
        return Some("a description is one line of at most 200 characters".into());
    }
    None
}

/// `POST /v1/links {name, url, description?}`: add (or replace) a link, as one of the tenant's admins (or the admin
/// token). Recorded in the audit log.
pub async fn post_link(State(app): State<Arc<App>>, headers: HeaderMap, Json(l): Json<NewLink>) -> ApiResult {
    let actor = people_actor(&app, &headers, "links").await?;
    if !actor.tenant_admin {
        let why = "only the tenant's admins add links".to_string();
        audit_refusal(&app, &actor.by, "links", why.clone()).await;
        return Err((StatusCode::FORBIDDEN, why));
    }
    if let Some(why) = link_problem(&l) {
        return Err((StatusCode::BAD_REQUEST, why));
    }
    sqlx::query(
        "INSERT INTO service_links (tenant, name, url, description, added_by, added_at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, name) DO UPDATE SET url = excluded.url, description = excluded.description,
         added_by = excluded.added_by, added_at = excluded.added_at",
    )
    .bind(DEFAULT_TENANT)
    .bind(&l.name)
    .bind(&l.url)
    .bind(l.description.as_deref().filter(|d| !d.trim().is_empty()))
    .bind(&actor.by)
    .bind(db::now_ms())
    .execute(&app.db)
    .await
    .map_err(|e| internal(e.into()))?;
    crate::people::log(&app.db, DEFAULT_TENANT, &actor.by, "link.add", &format!("service:{}", l.name), &l.url)
        .await
        .map_err(internal)?;
    Ok(Json(json!({"name": l.name})))
}

/// `DELETE /v1/links/<name>`: remove a link, as one of the tenant's admins. `{removed}`.
pub async fn delete_link(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> ApiResult {
    let actor = people_actor(&app, &headers, "links").await?;
    if !actor.tenant_admin {
        return Err((StatusCode::FORBIDDEN, "only the tenant's admins remove links".into()));
    }
    let n = sqlx::query("DELETE FROM service_links WHERE tenant = ? AND name = ?")
        .bind(DEFAULT_TENANT)
        .bind(&name)
        .execute(&app.db)
        .await
        .map_err(|e| internal(e.into()))?
        .rows_affected();
    if n > 0 {
        crate::people::log(&app.db, DEFAULT_TENANT, &actor.by, "link.remove", &format!("service:{name}"), "removed")
            .await
            .map_err(internal)?;
    }
    Ok(Json(json!({"removed": n > 0})))
}

/// `GET /v1/policy` (admin token, or a delegate token for one of the tenant's admins): the access policy in force, as
/// its file says it and parsed. `{text, builtin, policy}`; `builtin` when no policy is applied.
pub async fn get_policy(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    people_actor(&app, &headers, "policy").await?;
    let (text, builtin) = crate::authz::effective(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
    let parsed = app.authz.policy(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
    let policy = serde_json::to_value(&parsed.file).unwrap_or_default();
    let signed = crate::signed_policy::signer_of(&app.db, DEFAULT_TENANT).await.map_err(internal)?;
    Ok(Json(json!({"text": text, "builtin": builtin, "policy": policy, "signed": signed})))
}

/// `GET /v1/access` (admin token, or a delegate token for one of the tenant's admins): the access map, each node's
/// reach across the fleet as the policy decides it now ([`crate::access_map`]).
pub async fn get_access(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    people_actor(&app, &headers, "policy").await?;
    let map = crate::access_map::build(&app, DEFAULT_TENANT).await.map_err(internal)?;
    Ok(Json(serde_json::to_value(map).map_err(|e| internal(e.into()))?))
}

/// `/livez`: 200 while the server answers requests at all, touching nothing else (not the database). For a liveness
/// probe: restarting the server doesn't make a busy disk faster, so liveness never depends on the database; readiness
/// and uptime checks use `/healthz`.
pub async fn livez() -> &'static str {
    "ok\n"
}

/// How long the database may stay busy before `/healthz` fails outright (503 for every check, not only `?strict`).
const HEALTH_DB_STUCK: Duration = Duration::from_secs(60);

/// How long `/healthz` waits for a database connection before it reports the database busy.
const HEALTH_DB_WAIT: Duration = Duration::from_secs(2);

static SIGNIN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
static DASHBOARD: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
static OTHER_NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// The sign-in service's address from `control.yaml` (`signin`), set once at start.
pub fn signin_is(address: Option<String>) {
    let _ = SIGNIN.set(address);
}

/// The sign-in service's issuer as approval decisions carry it (v2, sc-8761): `signin` without a trailing `/`.
pub fn signin_issuer() -> Option<String> {
    SIGNIN
        .get()
        .and_then(|s| s.as_deref())
        .map(|s| fleetlayer_secrets::workload::issuer_line(Some(s)))
        .filter(|s| s != "-")
}

/// The fleet an approver device decides for, which it saves when it enrols and checks on every request it signs
/// (sc-8761): `{id, name, issuer}`, where `issuer` is the sign-in service's (null without one).
async fn approver_fleet(app: &App) -> Value {
    let name = crate::people::tenants(&app.db)
        .await
        .ok()
        .and_then(|ts| ts.into_iter().find(|t| t.id == DEFAULT_TENANT).map(|t| t.name))
        .unwrap_or_else(|| DEFAULT_TENANT.to_string());
    // `chainApprovals`: only a decision signed on a device on its person's chain approves here (sc-10981).
    let chained = crate::chain_approvals::on(&app.db).await.unwrap_or(true);
    json!({"id": DEFAULT_TENANT, "name": name, "issuer": signin_issuer(), "chainApprovals": chained})
}

/// The dashboard's address from `control.yaml` (`dashboard`), set once at start.
pub fn dashboard_is(address: Option<String>) {
    let _ = DASHBOARD.set(address);
}

/// The dashboard's address from `control.yaml`, if it names one.
pub fn dashboard() -> Option<&'static str> {
    DASHBOARD.get().and_then(|d| d.as_deref())
}

/// Every other name the fleet's own services answer to, from `control.yaml` (`other_names`), set once at start.
pub fn other_names_are(names: Vec<String>) {
    let _ = OTHER_NAMES.set(names);
}

/// What `/.well-known/fleetlayer` says: where this control plane's sign-in service and dashboard are, when its settings
/// name them, and `hosts`: every name the fleet's own services answer to (theirs, and `other_names`), which shared
/// browsers refuse. Never guessed from the request, so a proxy or a made-up `Host` can't point an app somewhere else.
fn plane(signin: Option<&str>, dashboard: Option<&str>, others: &[String]) -> Value {
    let mut v = json!({});
    let mut hosts: Vec<String> = others.to_vec();
    for (key, address) in [("signin", signin), ("dashboard", dashboard)] {
        if let Some(a) = address {
            v[key] = json!(a);
            if let Some(rest) = a.split("://").nth(1) {
                // `[v6]:port` keeps its brackets; anything else ends at its port or path.
                let h = match rest.strip_prefix('[') {
                    Some(v6) => v6.split(']').next().map(|v| format!("[{v}]")),
                    None => rest.split(['/', ':']).next().map(str::to_string),
                };
                hosts.extend(h.filter(|h| !h.is_empty()).map(|h| h.to_ascii_lowercase()));
            }
        }
    }
    hosts.sort();
    hosts.dedup();
    v["hosts"] = json!(hosts);
    v
}

/// `GET /.well-known/fleetlayer`, without a token: `{signin?, dashboard?, hosts}`, so an app that knows only the
/// control plane's address can find where to sign in, and a node's shared browser knows which of the fleet's own pages
/// to refuse. Nothing here is secret.
pub async fn well_known() -> impl axum::response::IntoResponse {
    let signin = SIGNIN.get().and_then(|s| s.as_deref());
    let dashboard = DASHBOARD.get().and_then(|s| s.as_deref());
    let others = OTHER_NAMES.get().map(Vec::as_slice).unwrap_or_default();
    ([(axum::http::header::CACHE_CONTROL, "public, max-age=300")], Json(plane(signin, dashboard, others)))
}

/// `/healthz`: ok when the database answers, with the number of linked nodes (whose hello was welcomed).
/// `{ok, linkedNodes, degraded: [reason], warnings: [line], memory: {rss, peak, limit}, cpu: {share}, database: {bytes, walBytes, freeBytes, autoVacuum}}` (bytes; the limit is the cgroup's, null without one; `database` as the last checkpoint left it, for an alert on growth). 200 while the server can answer, so Kubernetes' probes don't restart it
/// over a problem a restart won't fix; `ok` is false while something is degraded (an audit write failed within the
/// last five minutes, a policy file couldn't be applied, the database was busy: no connection free within two
/// seconds, a webhook parser failed within the hour or dropped every delivery for a day, or a subscription couldn't
/// start its session within the hour, its memory passed 80% of its cgroup's limit, the database's checkpoints stopped
/// finishing or its WAL grew past about 200 MiB, or a linked node runs a version older than [`crate::node_floor::NODE_FLOOR`], which this control plane no longer fully supports). `warnings` also
/// lists linked nodes older than the control plane itself, and nodes refused at their hello (sc-10344); a node whose
/// token opens links that don't prove its keys is degraded. With `tls`: `tls` is the certificate's state, degraded
/// within a week of its end or when an HTTPS listener stopped, a warning while the first certificate takes over a day, degraded after three. `?strict` answers 503 then, for an uptime check that only reads the status. A database busy for over a
/// minute is an outage: 503 for every check.
pub async fn healthz(
    State(app): State<Arc<App>>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<(StatusCode, Json<Value>), StatusCode> {
    // `SELECT 1` reads no table: it waits only for one of the pool's connections. When every one is held up behind a
    // long write, that's a moment of contention (degraded), not a server to take out of a proxy's rotation, which
    // would turn it into 503s for everyone.
    let mut degraded: Vec<String> = vec![];
    let db_free = match tokio::time::timeout(HEALTH_DB_WAIT, sqlx::query("SELECT 1").execute(&app.db)).await {
        Ok(Ok(_)) => {
            *app.audit.db_busy_since.lock().unwrap_or_else(|e| e.into_inner()) = None;
            true
        }
        Ok(Err(e)) if !matches!(e, sqlx::Error::PoolTimedOut) => return Err(StatusCode::SERVICE_UNAVAILABLE),
        _ => {
            let since = *app
                .audit
                .db_busy_since
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(|| std::time::Instant::now() - HEALTH_DB_WAIT);
            // A short spell is contention; a database busy this long is an outage, and every check fails.
            if since.elapsed() >= HEALTH_DB_STUCK {
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
            degraded.push(format!(
                "the database is busy: no connection free within {} seconds, busy for {} seconds (a long write holds it)",
                HEALTH_DB_WAIT.as_secs(),
                since.elapsed().as_secs()
            ));
            false
        }
    };
    // Only links whose hello was welcomed: a node refused at its hello isn't linked (sc-10344).
    let linked = app.links.welcomed_nodes().await.len();
    degraded.extend(app.audit.degraded());
    degraded.extend(crate::key_log::log().degraded());
    degraded.extend(app.authz.file_errors.lock().unwrap_or_else(|e| e.into_inner()).values().cloned());
    degraded.extend(crate::revocation::problems(&app));
    degraded.extend(crate::push::problems());
    degraded.extend(crate::overflow_cap::problems());
    degraded.extend(crate::streams::problems());
    degraded.extend(crate::outside_inbox::problems());
    degraded.extend(crate::outside_waiting::problems());
    degraded.extend(crate::checkpoint::problems());
    degraded.extend(crate::attestation::lists().problems(jiff::Timestamp::now().as_second()));
    if db_free {
        degraded.extend(crate::windows::problems(&app.db).await);
        degraded.extend(crate::hooks::parser_problems(&app.db).await);
        degraded.extend(crate::hooks::delivery_problems(&app.db).await);
        degraded.extend(crate::pausing::problems(&app.db).await);
        degraded.extend(crate::approvers::problems(&app.db).await);
        degraded.extend(crate::session_rules::problems(&app).await);
        degraded.extend(crate::devices::problems(&app.db).await);
        degraded.extend(crate::chain_enrolments::problems(&app.db).await);
        degraded.extend(crate::instructions::problems(&app).await);
        degraded.extend(crate::peer_link::problems(&app).await);
        degraded.extend(crate::interviews::problems(&app.db).await);
    }
    let (too_old, older) = if db_free { crate::node_floor::problems(&app).await } else { (vec![], vec![]) };
    degraded.extend(too_old);
    degraded.extend(crate::plane::problem(jiff::Timestamp::now().as_second()));
    degraded.extend(crate::room::problem(&app, jiff::Timestamp::now().as_millisecond()));
    let (memory, near_limit) = crate::memory::now();
    degraded.extend(near_limit);
    let (cpu, busy) = crate::cpu::now();
    degraded.extend(busy);
    let (tls_degraded, tls_warnings, tls) = crate::tls::health();
    degraded.extend(tls_degraded);
    let status_waiting = crate::status::waiting(&app);
    if status_waiting > crate::status::WAITING_WARN {
        degraded.push(format!(
            "{status_waiting} session status changes wait to be published: their events go out late (a slow \
             subscriber holds each one up)"
        ));
    }
    for (tenant, node) in app.links.alerts.flagged(None) {
        degraded.push(format!(
            "{node}{}'s token keeps opening links that don't prove its keys: most likely a copy in someone else's \
             hands. Join it again with a join token, which replaces the token",
            if tenant == db::DEFAULT_TENANT { String::new() } else { format!(" (tenant {tenant})") }
        ));
    }
    let ok = degraded.is_empty();
    // What applied policy files grant that needs a second look (sensitive tools for someone else's agents): shown, but
    // not a problem, since the operator wrote it.
    let mut warnings: Vec<String> =
        app.authz.file_warnings.lock().unwrap_or_else(|e| e.into_inner()).values().flatten().cloned().collect();
    // Linked nodes older than this control plane but still supported: worth knowing, not a problem.
    warnings.extend(older);
    warnings.extend(tls_warnings);
    warnings.extend(crate::key_log::warnings());
    warnings.extend(crate::checkpoint::warnings());
    if db_free {
        warnings.extend(crate::link_alerts::refused_warnings(&app).await);
        // One subscription's session that can't start is its owner's to fix, not the plane's health (sc-10725).
        warnings.extend(crate::starts::problems(&app.db).await);
    }
    let status = if !ok && q.contains_key("strict") { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::OK };
    // The plane's ID (public anyway, on its card) and whether its owner made the root: what a hosted cell's manager
    // reports to the account service, which can't reach the cell itself.
    let plane_root = db_free && crate::plane_root::state(&app.db).await.is_ok_and(|s| s.is_some());
    // And whether it has rules of its own, or still runs on the built-in ones (sc-11257): the account service asks
    // its owner to sign a first policy until it does.
    let plane_policy =
        db_free && crate::authz::effective(&app.db, crate::db::DEFAULT_TENANT).await.is_ok_and(|(_, builtin)| !builtin);
    Ok((
        status,
        Json(
            json!({"ok": ok, "linkedNodes": linked, "degraded": degraded, "warnings": warnings, "memory": memory, "cpu": cpu, "database": crate::checkpoint::database(), "statusWaiting": status_waiting,
            "revocation": crate::revocation::summary(&app), "tls": tls, "relay": crate::relay::status(),
            "version": fleetlayer_protocol::build::VERSION, "commit": fleetlayer_protocol::build::commit(),
            "plane": crate::plane::own_id(), "planeWaiting": crate::plane::waiting_for_owner(), "planeRoot": plane_root,
            "planePolicy": plane_policy}),
        ),
    ))
}

/// `GET /v1/audit/verify` (admin token): check the audit log (its Merkle tree, checkpoints and published checkpoint) in
/// the server, so a scheduled check doesn't open the database itself. Answers only the result and counts, never rows
/// or their content: 200 `{result: "OK", keyed, rows, problems: 0, published}`, 409 with `result: "FAILED"` and how
/// many problems. `audit verify` in the container says which rows.
pub async fn get_audit_verify(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    match scope_of(&app, &headers).await {
        Some(Scope::Admin) => {}
        Some(_) => return Err((StatusCode::FORBIDDEN, "an admin token is needed".into())),
        None => return Err((StatusCode::UNAUTHORIZED, "an admin token is needed".into())),
    }
    let (report, ok) = crate::audit::verify(&app.audit, &app.db, app.audit.anchors()).await.map_err(internal)?;
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log")
        .fetch_one(&app.db)
        .await
        .map_err(|e| internal(e.into()))?;
    // The size of the checkpoint published in the anchor folder, when there is one.
    let published = app.audit.anchors().and_then(|d| {
        let text = std::fs::read_to_string(d.join(crate::audit::CHECKPOINT_FILE)).ok()?;
        fleetlayer_tlog::Checkpoint::open(&text, &app.audit.verifier()).ok().map(|(cp, _)| cp.size)
    });
    let problems = report.iter().filter(|l| crate::audit::is_problem(l)).count();
    let status = if ok { StatusCode::OK } else { StatusCode::CONFLICT };
    Ok((
        status,
        Json(json!({"result": if ok { "OK" } else { "FAILED" }, "keyed": app.audit.keyed(), "rows": rows,
            "problems": problems, "published": published})),
    ))
}

#[derive(Debug, serde::Deserialize)]
pub struct PostMessage {
    /// `<tab>@<node>`.
    to: String,
    text: String,
    /// Shown to the recipient as who it's from; default: the service's name.
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    subkind: Option<String>,
}

/// `POST /v1/messages`: a service sends a message to a session, as `service:<token name>`. Needs a `send` token; the
/// access policy decides (the `message` verb), it's audited and rate-limited like any message.
pub async fn post_message(State(app): State<Arc<App>>, headers: HeaderMap, Json(m): Json<PostMessage>) -> ApiResult {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or((StatusCode::UNAUTHORIZED, "a send token is needed".to_string()))?;
    let (tenant, scope, name) = db::token_info(&app.db, token)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::UNAUTHORIZED, "a send token is needed".to_string()))?;
    if scope != "send" {
        return Err((StatusCode::FORBIDDEN, "only a send token sends messages".into()));
    }
    let delivered =
        crate::route::send_as_service(&app, &tenant, &name, &m.to, m.text, m.label, m.subkind).await.map_err(|e| {
            let status = match e.code {
                fleetlayer_protocol::rpc::code::REFUSED => StatusCode::FORBIDDEN,
                fleetlayer_protocol::rpc::code::NO_SUCH => StatusCode::NOT_FOUND,
                fleetlayer_protocol::rpc::code::NOT_HERE | fleetlayer_protocol::rpc::code::BUSY => {
                    StatusCode::SERVICE_UNAVAILABLE
                }
                _ => StatusCode::BAD_REQUEST,
            };
            (status, serde_json::to_string(&e).unwrap_or(e.message))
        })?;
    Ok(Json(serde_json::to_value(delivered).unwrap_or_default()))
}

/// An RPC refusal as an HTTP answer: the status, and the error as JSON.
pub(crate) fn rpc_status(e: fleetlayer_protocol::rpc::RpcError) -> (StatusCode, String) {
    use fleetlayer_protocol::rpc::code;
    let status = match e.code {
        code::REFUSED => StatusCode::FORBIDDEN,
        code::NO_SUCH => StatusCode::NOT_FOUND,
        code::BUSY | code::PROMPT_GONE => StatusCode::CONFLICT,
        code::RATE_LIMITED => StatusCode::TOO_MANY_REQUESTS,
        code::NOT_HERE => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::BAD_REQUEST,
    };
    (status, serde_json::to_string(&e).unwrap_or(e.message))
}

#[derive(Debug, serde::Deserialize)]
pub struct PostSessionAct {
    /// `<tab>@<node>`.
    to: String,
    #[serde(flatten)]
    action: fleetlayer_protocol::link::SessionAction,
    #[serde(default)]
    why: Option<String>,
}

/// `POST /v1/sessions/act` `{to, action: "close" | "answer" | "command" | "interrupt" | "restart", …, why?}` (a restart
/// takes `reason?`, `now?`, `idleWithin?` and is checked as `close`): a service closes a
/// session, answers its blocked prompt (`prompt`, `answers`), interrupts it (checked as `start`, like an agent's) or
/// types an allowlisted slash command into it (`command`), as
/// `service:<token name>`. Needs a `send` token; the access policy decides (`close`, `answer`, `command`, asked by
/// default), and what's typed is audited. Answers the node's `SessionActed`. Never `say`: see `POST /v1/sessions/say`.
pub async fn post_session_act(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(a): Json<PostSessionAct>,
) -> ApiResult {
    let token = bearer(&headers).ok_or((StatusCode::UNAUTHORIZED, "a send token is needed".to_string()))?;
    let (tenant, scope, name) = db::token_info(&app.db, token)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::UNAUTHORIZED, "a send token is needed".to_string()))?;
    if scope != "send" {
        return Err((StatusCode::FORBIDDEN, "only a send token acts on sessions as a service".into()));
    }
    let done = crate::route::act_as_service(&app, &tenant, &name, &a.to, a.action, a.why.as_deref())
        .await
        .map_err(rpc_status)?;
    Ok(Json(serde_json::to_value(done).unwrap_or_default()))
}

#[derive(Debug, serde::Deserialize)]
pub struct PostSay {
    /// `<tab>@<node>`.
    to: String,
    /// May be empty when pictures come with it.
    #[serde(default)]
    text: String,
    /// Pictures sent with it: `[{mediaType, data}]`, `data` base64. At most 4, each a PNG or a JPEG of at
    /// most 5 MB, 8 MB together.
    #[serde(default)]
    images: Vec<fleetlayer_protocol::link::SayImage>,
    /// Files of any kind sent with it: `[{name, data}]`, `data` base64. At most 4, each at most 5 MB, 8 MB together
    /// with the pictures; only from where pictures may come, and only to a session that takes files.
    #[serde(default)]
    files: Vec<fleetlayer_protocol::link::SayFile>,
    /// Which app the person wrote it in. Accepted and ignored: where it came from is known from the credential.
    #[serde(default)]
    #[allow(dead_code, reason = "accepted and ignored: where a message came from is known from the credential")]
    from: Option<String>,
    /// From the pages service (its speak token): the page whose chat it was written in, `page:<space>/<folder>`. A
    /// person the page was shared with for asking may then say it to the session the page names (`shares::chat_opens`).
    #[serde(default)]
    page: Option<String>,
    /// From a device: the device's own ID for this message. A repeat with the same ID is never typed twice.
    #[serde(default, rename = "messageId")]
    message_id: Option<String>,
    /// From a device: say it only if the session's `statusChangedAt` is still this (it hasn't taken a turn since the
    /// person wrote the message).
    #[serde(default, rename = "ifStatusChangedAt")]
    if_status_changed_at: Option<String>,
    /// The words, pictures and files sealed to the session's node (sc-10486, `docs/envelopes.md`): then `text`,
    /// `images` and `files` are empty, and this plane never reads them.
    #[serde(default)]
    sealed: Option<String>,
}

/// From a device: the session moved on since the message was written (409, with where it is now).
async fn moved_on(app: &App, to: &str, expected: &str) -> Result<(), (StatusCode, String)> {
    let Some((name, node)) = crate::route::split_target(to) else { return Ok(()) };
    let ms = |t: &str| t.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond());
    let want = ms(expected).ok_or((StatusCode::BAD_REQUEST, "ifStatusChangedAt is a time (RFC 3339)".to_string()))?;
    let sessions = db::node_sessions(&app.db, DEFAULT_TENANT, node).await.map_err(internal)?;
    let found = sessions.iter().find(|s| {
        s["sessionId"].as_str() == Some(name)
            || (s["meta"]["tab"].as_str() == Some(name) && s["meta"]["running"].as_bool().unwrap_or(true))
    });
    let now = found.and_then(|s| s["meta"]["statusChangedAt"].as_str());
    if now.and_then(ms) == Some(want) {
        return Ok(());
    }
    let body = json!({"error": "moved_on", "message": format!("{to} has moved on since this was written"),
        "statusChangedAt": now});
    Err((StatusCode::CONFLICT, body.to_string()))
}

/// `POST /v1/sessions/say` `{to, text, from?}`: a signed-in person says something in a session, typed in and
/// submitted as their own input while it's idle at an empty prompt. Only a delegate token naming the person in
/// `Fleetlayer-Person` (a service people sign in to, acting for them), checked as that person's `attach` on the
/// session and audited as them with the exact text: no service or agent says anything on its own.
pub async fn post_say(State(app): State<Arc<App>>, headers: HeaderMap, body: axum::body::Body) -> ApiResult {
    // Who's asking is settled before a byte of the body is read: a person's device, the dashboard's delegate token
    // acting for them (sc-9814), or the pages service's speak token for a page's chat (sc-10554) may send pictures
    // and files with it (up to `SAY_BODY_WITH_PICTURES`), anything else the usual 2 MB, and nobody without a token gets
    // the body read at all.
    let device = crate::devices::of(&app, &headers).await?.is_some();
    let mut pictured = device;
    if !device {
        let scope = match bearer(&headers) {
            Some(token) => db::token_info(&app.db, token).await.map_err(internal)?.map(|(_, scope, _)| scope),
            None => None,
        };
        let Some(scope) = scope else {
            return Err((StatusCode::UNAUTHORIZED, "a delegate token is needed".to_string()));
        };
        pictured = scope == "delegate" || scope == "speak";
    }
    let limit = if pictured { SAY_BODY_WITH_PICTURES } else { 2 << 20 };
    // A few big bodies at a time, each given half a minute to arrive.
    let Ok(_slot) = SAY_BODIES.try_acquire() else {
        return Err((StatusCode::TOO_MANY_REQUESTS, "too many messages are arriving at once: try again".into()));
    };
    let bytes = match tokio::time::timeout(Duration::from_secs(30), axum::body::to_bytes(body, limit)).await {
        Err(_) => return Err((StatusCode::REQUEST_TIMEOUT, "the message took too long to arrive".into())),
        Ok(Err(_)) => return Err((StatusCode::PAYLOAD_TOO_LARGE, "the message is too big".into())),
        Ok(Ok(bytes)) => bytes,
    };
    drop(_slot);
    let s: PostSay = serde_json::from_slice(&bytes).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    drop(bytes);
    // Pictures and files only from the person's own device or a service acting for them (the dashboard, a page's
    // chat, which `speak_for_page` holds to the page they're on).
    if !pictured && !(s.images.is_empty() && s.files.is_empty()) {
        return Err((
            StatusCode::FORBIDDEN,
            "pictures and files are sent from a person's own device, the dashboard or a page's chat".into(),
        ));
    }
    say_posted(app, headers, s).await
}

/// The most bytes of a say from a device or the dashboard: its pictures (8 MB, as base64) and its words.
const SAY_BODY_WITH_PICTURES: usize = 14 << 20;
/// How many say bodies are read at once.
static SAY_BODIES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);

pub(crate) async fn say_posted(app: Arc<App>, headers: HeaderMap, s: PostSay) -> ApiResult {
    // From their own device, the person is whoever the device belongs to; from a service people sign in to (a page's
    // chat), the person its token names.
    let (tenant, who, person) = acting_person(&app, &headers, "says something in a session", &s.to).await?;
    speak_for_page(&app, &headers, &tenant, &who, s.page.as_deref()).await?;
    let id = s.message_id.clone();
    if let Some(id) = id.as_deref() {
        use crate::sends::Begin;
        if !crate::sends::valid_id(id) {
            return Err((StatusCode::BAD_REQUEST, "messageId is 8 to 64 letters, digits, - or _".into()));
        }
        let mut begun = crate::sends::begin(&app.db, &tenant, &person, id, &s.to).await.map_err(internal)?;
        // Its outcome unknown (an answer that never came back): its node may know (sc-10593).
        let still = match begun {
            Begin::Unknown => crate::say_outcomes::settle(&app, &tenant, &person, id, &s.to).await.err(),
            _ => None,
        };
        if begun == Begin::Unknown && still.is_none() {
            begun = crate::sends::begin(&app.db, &tenant, &person, id, &s.to).await.map_err(internal)?;
        }
        match begun {
            Begin::Send => {}
            Begin::Sent(mut done) => {
                done["repeat"] = json!(true);
                return Ok(Json(done));
            }
            Begin::Unknown => return Err((StatusCode::CONFLICT, crate::say_outcomes::unknown_body(still))),
            Begin::Other => {
                return Err((StatusCode::BAD_REQUEST, "this messageId was used for another session".into()));
            }
            Begin::Gone(state) => {
                let message = if state == "withdrawn" {
                    "you withdrew this message: it isn't sent again".to_string()
                } else if state == "in_box" {
                    format!("this message is in {}'s input line, not queued: send or clear it there", s.to)
                } else {
                    format!(
                        "this message waited in {}'s input line too long, or was sent or cleared there: send it \
                         again if it still applies",
                        s.to
                    )
                };
                let body = json!({"error": "left_gone", "message": message});
                return Err((StatusCode::CONFLICT, body.to_string()));
            }
        }
    }
    if let Some(expected) = s.if_status_changed_at.as_deref()
        && let Err(e) = moved_on(&app, &s.to, expected).await
    {
        if let Some(id) = id.as_deref() {
            crate::sends::unclaim(&app.db, &tenant, &person, id).await.map_err(internal)?;
        }
        return Err(e);
    }
    // In a task of its own: a caller that hangs up mid-say (a phone changing networks, an app sent to the background)
    // drops this request, but the say carries on at the node, so its outcome is still recorded (the audit's "carried
    // out" or "failed", and the message ID's state) and a repeat of the same ID gets it.
    let via = say_via(&app, &headers).await;
    // Only the pages service's speak token speaks for a page's chat.
    let page = match crate::shares::speak_token(&app, &headers).await? {
        Some(_) => s.page.clone().filter(|p| crate::shares::is_page(p)),
        None => None,
    };
    let (app2, to, text, images, files, sealed) =
        (app.clone(), s.to.clone(), s.text.clone(), s.images, s.files, s.sealed);
    let task = tokio::spawn(async move {
        // The node keeps a message's ID with what a say left in the box: one person's IDs never meet another's.
        let node_id = id.as_ref().map(|id| format!("{person}/{id}"));
        let done = crate::route::say_as_person_sealed(
            &app2,
            &tenant,
            &who,
            &to,
            &text,
            node_id.as_deref(),
            images,
            files,
            via.as_deref(),
            page.as_deref(),
            sealed,
        )
        .await;
        if let Some(id) = id
            && let Err(e) = crate::sends::finish(&app2.db, &tenant, &person, &id, &done).await
        {
            tracing::error!("recording how message {id} went: {e}");
        }
        done
    });
    let done = task.await.map_err(|e| internal(e.into()))?;
    Ok(Json(serde_json::to_value(done.map_err(say_status)?).unwrap_or_default()))
}

/// A say's failure as an HTTP answer: a refusal that typed nothing, or one that says how far it got (`data.typed`), as
/// [`rpc_status`] maps it; anything else (the node didn't answer in time, its link dropped) may have typed it, so it's
/// 504 with the node's words, never a 4xx that reads as refused (sc-10531). A repeat of its ID gets 409
/// `outcome_unknown`.
fn say_status(e: fleetlayer_protocol::rpc::RpcError) -> (StatusCode, String) {
    let says_how_far = e.data.as_ref().is_some_and(|d| d.get("typed").is_some());
    if crate::sends::nothing_typed(&e) || says_how_far {
        return rpc_status(e);
    }
    (StatusCode::GATEWAY_TIMEOUT, serde_json::to_string(&e).unwrap_or(e.message))
}

#[derive(Debug, serde::Deserialize)]
pub struct PostInterrupt {
    /// `<tab>@<node>`.
    to: String,
    /// The page whose chat it's pressed from (`page:<space>/<folder>`): how the pages service's speak token presses
    /// Stop for the person ([`speak_for_page`]).
    #[serde(default)]
    page: Option<String>,
}

/// The pages service's speak token acts for a person in a session only from a page's chat: `page` names a page the
/// person may read. Anything else it asks for a session (send-now, a say or a Stop with no page) is refused, so a
/// pages service that's been taken over can't drive people's sessions on its own. A device or a delegate token passes.
pub(crate) async fn speak_for_page(
    app: &App,
    headers: &HeaderMap,
    tenant: &str,
    who: &str,
    page: Option<&str>,
) -> Result<(), (StatusCode, String)> {
    if crate::devices::of(app, headers).await?.is_some() || crate::shares::speak_token(app, headers).await?.is_none() {
        return Ok(());
    }
    let refused = || {
        (
            StatusCode::FORBIDDEN,
            "the pages service acts for a person in a session only from a page's chat: name the page they're on".into(),
        )
    };
    let page = page.filter(|p| crate::shares::is_page(p)).ok_or_else(refused)?;
    if matches!(crate::authz::dry(app, tenant, who, "read", page).await, crate::authz::Dry::Denied) {
        return Err(refused());
    }
    Ok(())
}

/// Where a say was written, for the line naming its speaker: the Fleetlayer app (a device), a page's chat (the pages
/// service's speak token; its line names the page), or the name of the service's token (the dashboard).
async fn say_via(app: &App, headers: &HeaderMap) -> Option<String> {
    if crate::devices::of(app, headers).await.ok().flatten().is_some() {
        return Some("the Fleetlayer app".into());
    }
    let token = bearer(headers)?;
    let (_, scope, name) = db::token_info(&app.db, token).await.ok().flatten()?;
    Some(if scope == "speak" { "a page's chat".into() } else { name })
}

/// The person a `POST /v1/sessions/say`, `interrupt` or `send-now` acts for: the device's owner, or the person a delegate
/// token names in `Fleetlayer-Person`. `(tenant, person:<handle>)`.
pub(crate) async fn acting_person(
    app: &App,
    headers: &HeaderMap,
    what: &str,
    to: &str,
) -> Result<(String, String, String), (StatusCode, String)> {
    acting_person_by(app, headers, what, to, Speak::Allowed).await
}

/// Whether the pages service's `speak` token may act for a person on a route (a page's chat says things and
/// interrupts, but never answers a prompt).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Speak {
    Allowed,
    /// Refused, with these words.
    Refused(&'static str),
}

/// [`acting_person`], saying whether the `speak` token may act on this route: a route that must never take it passes
/// [`Speak::Refused`], so the refusal is decided here rather than remembered by each route.
pub(crate) async fn acting_person_by(
    app: &App,
    headers: &HeaderMap,
    what: &str,
    to: &str,
    speak: Speak,
) -> Result<(String, String, String), (StatusCode, String)> {
    if let Some(device) = crate::devices::of(app, headers).await? {
        tracing::info!(person = %device.handle, device = %device.id, %to, "a person {what}");
        return Ok((DEFAULT_TENANT.to_string(), device.who(), device.person.clone()));
    }
    let token = bearer(headers).ok_or((StatusCode::UNAUTHORIZED, "a delegate token is needed".to_string()))?;
    let (tenant, scope, name) = db::token_info(&app.db, token)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::UNAUTHORIZED, "a delegate token is needed".to_string()))?;
    if let (Speak::Refused(why), "speak") = (speak, scope.as_str()) {
        return Err((StatusCode::FORBIDDEN, why.into()));
    }
    if !matches!(scope.as_str(), "delegate" | "speak") || tenant != DEFAULT_TENANT {
        return Err((
            StatusCode::FORBIDDEN,
            "only a person does this here: a delegate token acting for them is needed".into(),
        ));
    }
    let Some(person) = headers.get(PERSON_HEADER).and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty()) else {
        return Err((StatusCode::FORBIDDEN, "a delegate token acts for a person: send Fleetlayer-Person".into()));
    };
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let t = fleet.tenant(DEFAULT_TENANT).ok_or((StatusCode::NOT_FOUND, "no tenant".to_string()))?;
    let Some(handle) = t.handles.get(person).cloned() else {
        return Err((StatusCode::FORBIDDEN, format!("{person} isn't a member of the tenant")));
    };
    tracing::info!(person = %handle, token = %name, %to, "a person {what}");
    Ok((tenant, format!("person:{handle}"), person.to_string()))
}

/// `POST /v1/sessions/interrupt` `{to}`: a signed-in person stops a session's turn, as pressing Esc in it would (the
/// Stop button beside Send). From their own device, or a delegate token naming them in `Fleetlayer-Person`; checked as
/// that person's `attach` on the session, rate-limited and audited as them. Answers the node's `SessionActed` with
/// `done` `stopped` (it's idle now: say what's waiting) or `interrupted` (Esc went in, and it still reads as working
/// a few seconds later, usually on a message queued in it). Refused with 409 while it's idle, waits on a prompt or
/// shows a menu (Esc would answer it), or someone is typing in it.
pub async fn post_interrupt(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(i): Json<PostInterrupt>,
) -> ApiResult {
    let (tenant, who, _) = acting_person(&app, &headers, "interrupts a session", &i.to).await?;
    speak_for_page(&app, &headers, &tenant, &who, i.page.as_deref()).await?;
    let done = crate::route::interrupt_as_person(&app, &tenant, &who, &i.to).await.map_err(rpc_status)?;
    Ok(Json(serde_json::to_value(done).unwrap_or_default()))
}

/// `POST /v1/sessions/send-now` `{to}`: a signed-in person has a working session read the messages it queued now
/// (the Send now button), as Claude Code's send-now key does: what it's running carries on in the background. The same
/// sign-in, check (`attach`), rate limit and audit as an interrupt. Answers `SessionActed` with `done` `sent_now` (its
/// queue emptied) or `pressed` (the key went in; the queue hadn't emptied a few seconds later). 409 while it isn't
/// working, has nothing queued, shows a prompt or menu, or someone is typing in it; 403 for a harness without such a
/// key.
pub async fn post_send_now(State(app): State<Arc<App>>, headers: HeaderMap, Json(i): Json<PostInterrupt>) -> ApiResult {
    let (tenant, who, _) = acting_person(&app, &headers, "sends queued messages now", &i.to).await?;
    speak_for_page(&app, &headers, &tenant, &who, None).await?;
    let done = crate::route::send_now_as_person(&app, &tenant, &who, &i.to).await.map_err(rpc_status)?;
    Ok(Json(serde_json::to_value(done).unwrap_or_default()))
}

/// `POST /v1/sessions/clear-input` `{to}`: a signed-in person empties a session's input line (the Clear beside "There's
/// unsent text in its input line"): text Fleetlayer didn't type there blocks every message to it, and the person chose
/// to throw it away. The same sign-in, check (`attach`), rate limit and audit as an interrupt. Answers `SessionActed`
/// with `done` `cleared` or `nothing` (it was empty). 409 while a prompt or menu shows, or the line didn't read empty
/// after; 403 for a harness Fleetlayer can't clear.
pub async fn post_clear_input(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(i): Json<PostInterrupt>,
) -> ApiResult {
    let (tenant, who, _) = acting_person(&app, &headers, "clears a session's input line", &i.to).await?;
    speak_for_page(&app, &headers, &tenant, &who, i.page.as_deref()).await?;
    let done = crate::route::clear_input_as_person(&app, &tenant, &who, &i.to).await.map_err(rpc_status)?;
    Ok(Json(serde_json::to_value(done).unwrap_or_default()))
}

#[derive(Debug, serde::Deserialize)]
pub struct PostWithdraw {
    /// `<tab>@<node>`.
    to: String,
    #[serde(rename = "messageId")]
    message_id: String,
}

/// `POST /v1/sessions/withdraw` `{to, messageId}`: the person gives up a message of theirs that a say typed into the
/// session's input box and didn't submit (`left`, or its outcome unknown): the node takes its text back out, and the
/// ID is never sent again. From the person's own device. `{done}`: `withdrawn`, `gone` (not in the box any more) or
/// `nothing` (nothing of it was typed). 409 `delivered` when it went in, `in_flight` while a try is on its way.
///
/// A message that was queued (its say answered `queued`) is taken back out of Claude Code's queue, to be edited:
/// `{done: "unqueued", text, others?}`, where `others` are the person's other queued messages that couldn't be put
/// back in after it. The node refuses with nothing changed (409, `data.reason`) when it can't do that safely: `read`
/// (Claude Code took it in), `not_only_yours`, `has_pictures`, `unchecked`, `too_many`, `typing`, `prompt`,
/// `queue_changed`; `queue_in_box` when the messages came out into the input line and stayed there. A refusal after the
/// queue came out carries `data.inBox` (every message of theirs that came out: in the input box, not queued, recorded
/// as `in_box` and never sent again). 409 `unknown` when the node no longer knows the message (it restarted).
pub async fn post_withdraw(State(app): State<Arc<App>>, headers: HeaderMap, Json(w): Json<PostWithdraw>) -> ApiResult {
    let device = crate::devices::of(&app, &headers)
        .await?
        .ok_or((StatusCode::UNAUTHORIZED, "a device token is needed".to_string()))?;
    if !crate::sends::valid_id(&w.message_id) {
        return Err((StatusCode::BAD_REQUEST, "messageId is 8 to 64 letters, digits, - or _".into()));
    }
    let tenant = DEFAULT_TENANT;
    let known = crate::sends::state(&app.db, tenant, &device.person, &w.message_id).await.map_err(internal)?;
    let conflict = |error: &str, message: &str| {
        Err((StatusCode::CONFLICT, json!({"error": error, "message": message}).to_string()))
    };
    match known.as_ref().map(|(target, state)| (target.as_str(), state.as_str())) {
        Some((target, _)) if target != w.to => {
            return Err((StatusCode::BAD_REQUEST, "this messageId was for another session".into()));
        }
        Some((_, "sent"))
            if !crate::sends::was_queued(&app.db, tenant, &device.person, &w.message_id).await.map_err(internal)? =>
        {
            return conflict("delivered", "it was delivered already");
        }
        Some((_, "sending" | "sending_left")) => {
            return conflict("in_flight", "a try of it is on its way: wait for its answer");
        }
        Some((_, "withdrawn")) => return Ok(Json(json!({"done": "withdrawn"}))),
        _ => {}
    }
    tracing::info!(person = %device.handle, device = %device.id, to = %w.to, "a person withdraws a message");
    // Nothing of it was typed (never remembered, or freed by a refusal): only remembered as given up. In a task of
    // its own, so a phone that hangs up still has it recorded.
    let (app2, who, person) = (app.clone(), device.who(), device.person.clone());
    let task = tokio::spawn(async move {
        if known.as_ref().is_some_and(|(_, state)| state == "sent") {
            let node_id = format!("{person}/{}", w.message_id);
            let internal = |e: anyhow::Error| fleetlayer_protocol::rpc::RpcError::internal(e.to_string());
            return match crate::route::withdraw_as_person(&app2, tenant, &who, &w.to, &node_id).await {
                Ok(acted) if acted.done == "unqueued" => {
                    crate::sends::mark_from_sent(&app2.db, tenant, &person, &w.message_id, "withdrawn")
                        .await
                        .map_err(internal)?;
                    crate::sends::mark_handed(&app2.db, tenant, &person, &json!(acted)).await.map_err(internal)?;
                    Ok(json!({
                        "done": "unqueued", "text": acted.text, "others": acted.others, "left": acted.left,
                        "unknown": acted.unknown,
                    }))
                }
                // The node doesn't know it (it restarted since): it may still be queued.
                Ok(_) => Ok(json!({"done": "unknown"})),
                // Refused, perhaps after the queue came out: what's in the input box, left there or may have been
                // queued again is recorded as such on its ID, so none is sent twice.
                Err(e) => {
                    if let Some(d) = e.data.as_ref() {
                        crate::sends::mark_handed(&app2.db, tenant, &person, d).await.map_err(internal)?;
                    }
                    Err(e)
                }
            };
        }
        let (done, with) = match known {
            None => ("nothing".to_string(), vec![]),
            Some(_) => {
                let node_id = format!("{person}/{}", w.message_id);
                let acted = crate::route::withdraw_as_person(&app2, tenant, &who, &w.to, &node_id).await?;
                (acted.done, acted.with)
            }
        };
        let internal = |e: anyhow::Error| fleetlayer_protocol::rpc::RpcError::internal(e.to_string());
        let marked =
            crate::sends::mark(&app2.db, tenant, &person, &w.message_id, &w.to, "withdrawn").await.map_err(internal)?;
        // The others that waited in the box with it (an edit left them there) went the same way.
        let state = if done == "gone" { "gone" } else { "withdrawn" };
        for other in with.iter().filter(|id| crate::sends::valid_id(id)) {
            crate::sends::mark(&app2.db, tenant, &person, other, &w.to, state).await.map_err(internal)?;
        }
        // A retry that went in meanwhile: it was delivered after all.
        if !marked {
            return Ok(json!({"done": "delivered"}));
        }
        if with.is_empty() {
            return Ok(json!({"done": done}));
        }
        Ok::<_, fleetlayer_protocol::rpc::RpcError>(json!({"done": done, "with": with}))
    });
    let answer = task.await.map_err(|e| internal(e.into()))?.map_err(rpc_status)?;
    if answer["done"] == "delivered" {
        return conflict("delivered", "it was delivered already");
    }
    if answer["done"] == "unknown" {
        return conflict(
            "unknown",
            "the node doesn't know this message any more (it restarted): it may still be queued",
        );
    }
    Ok(Json(answer))
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostResume {
    node: String,
    session_id: String,
}

/// `POST /v1/sessions/resume` `{node, sessionId}`: a signed-in person resumes a session by its ID, as a page's chat
/// does for a session that stopped. Only a delegate token naming the person in `Fleetlayer-Person`; checked as that
/// person's `start` (and `read`) on `<sessionId>@<node>`, rate-limited like acting on a session, and audited as them.
pub async fn post_resume(State(app): State<Arc<App>>, headers: HeaderMap, Json(r): Json<PostResume>) -> ApiResult {
    if let Some(device) = crate::devices::of(&app, &headers).await? {
        let who = device.who();
        crate::authz::act_rate(&app, &who, &format!("{}@{}", r.session_id, r.node)).map_err(rpc_status)?;
        tracing::info!(person = %device.handle, device = %device.id, node = %r.node, session = %r.session_id, "a person resumes a session");
        let started = crate::route::resume_as_person(&app, DEFAULT_TENANT, &who, &r.node, &r.session_id)
            .await
            .map_err(rpc_status)?;
        return Ok(Json(serde_json::to_value(started).unwrap_or_default()));
    }
    let token = bearer(&headers).ok_or((StatusCode::UNAUTHORIZED, "a delegate token is needed".to_string()))?;
    let (tenant, scope, name) = db::token_info(&app.db, token)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::UNAUTHORIZED, "a delegate token is needed".to_string()))?;
    if !matches!(scope.as_str(), "delegate" | "speak") || tenant != DEFAULT_TENANT {
        return Err((
            StatusCode::FORBIDDEN,
            "only a person resumes a session this way: a delegate token acting for them is needed".into(),
        ));
    }
    let Some(person) = headers.get(PERSON_HEADER).and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty()) else {
        return Err((StatusCode::FORBIDDEN, "a delegate token acts for a person: send Fleetlayer-Person".into()));
    };
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let t = fleet.tenant(DEFAULT_TENANT).ok_or((StatusCode::NOT_FOUND, "no tenant".to_string()))?;
    let Some(handle) = t.handles.get(person).cloned() else {
        return Err((StatusCode::FORBIDDEN, format!("{person} isn't a member of the tenant")));
    };
    let who = format!("person:{handle}");
    crate::authz::act_rate(&app, &who, &format!("{}@{}", r.session_id, r.node)).map_err(rpc_status)?;
    tracing::info!(person = %handle, token = %name, node = %r.node, session = %r.session_id, "a person resumes a session");
    let started =
        crate::route::resume_as_person(&app, &tenant, &who, &r.node, &r.session_id).await.map_err(rpc_status)?;
    Ok(Json(serde_json::to_value(started).unwrap_or_default()))
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get("authorization")?.to_str().ok()?.strip_prefix("Bearer ")
}

pub mod model;
pub mod rename;
pub mod restart;
#[cfg(test)]
#[path = "api_view_tests.rs"]
mod view_tests;

#[path = "api_revoke.rs"]
mod revoke;
pub use revoke::post_approval_revoke;

#[cfg(test)]
mod tests {
    use super::*;

    /// A say the node didn't answer in time may have been typed: 504, not a 400 that reads as refused (sc-10531).
    #[test]
    fn a_say_whose_outcome_is_unknown_is_a_timeout_not_a_refusal() {
        use fleetlayer_protocol::rpc::{RpcError, code};
        let late = RpcError::new(code::INTERNAL_ERROR, "link/session_act_serve didn't answer within 35s");
        let (status, body) = say_status(late);
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
        assert!(body.contains("didn't answer within 35s"), "{body}");
        assert_eq!(say_status(RpcError::new(code::REFUSED, "no")).0, StatusCode::FORBIDDEN, "nothing typed");
        let left = RpcError { data: Some(json!({"typed": "left"})), ..RpcError::new(code::INTERNAL_ERROR, "left") };
        assert_eq!(say_status(left).0, StatusCode::BAD_REQUEST, "it says how far it got");
    }

    #[test]
    fn the_plane_says_where_to_sign_in_only_when_its_settings_do() {
        assert_eq!(
            plane(Some("https://signin.example.com"), None, &[]),
            json!({"signin": "https://signin.example.com", "hosts": ["signin.example.com"]})
        );
        assert_eq!(plane(None, None, &[]), json!({"hosts": []}));
        assert_eq!(
            plane(None, Some("https://fleet.example:8443/"), &["10.0.0.5".into()]),
            json!({"dashboard": "https://fleet.example:8443/", "hosts": ["10.0.0.5", "fleet.example"]})
        );
    }

    pub(super) async fn app() -> Arc<App> {
        Arc::new(App {
            db: db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: crate::revocation::AdminToken::fixed(Some(db::hash("admin-token"))),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    fn query(strict: bool) -> Query<HashMap<String, String>> {
        Query(if strict { [("strict".to_string(), String::new())].into() } else { HashMap::new() })
    }

    #[tokio::test]
    async fn healthz_reports_a_busy_database_as_degraded_not_down() {
        let app = app().await;
        // The test database has one connection: holding it is every connection held up behind a long write.
        let held = app.db.acquire().await.unwrap();
        let (status, Json(v)) = healthz(State(app.clone()), query(false)).await.unwrap();
        assert_eq!(status, StatusCode::OK, "a proxy keeps the server in rotation");
        assert_eq!(v["ok"], false);
        assert!(v["degraded"][0].as_str().unwrap().starts_with("the database is busy"), "{v}");
        let (status, _) = healthz(State(app.clone()), query(true)).await.unwrap();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "?strict still tells the uptime check");
        assert_eq!(livez().await, "ok\n", "liveness doesn't wait on the database");
        // Busy for over a minute: an outage, and every check fails.
        *app.audit.db_busy_since.lock().unwrap() = Some(std::time::Instant::now() - HEALTH_DB_STUCK);
        assert_eq!(healthz(State(app.clone()), query(false)).await.unwrap_err(), StatusCode::SERVICE_UNAVAILABLE);
        drop(held);
        let (_, Json(v)) = healthz(State(app.clone()), query(false)).await.unwrap();
        assert_eq!(v["ok"], true);
        assert!(app.audit.db_busy_since.lock().unwrap().is_none(), "a free database ends the spell");
    }

    #[tokio::test]
    async fn healthz_says_whether_the_plane_has_rules_of_its_own() {
        let app = app().await;
        let (_, Json(v)) = healthz(State(app.clone()), query(false)).await.unwrap();
        assert_eq!(v["planePolicy"], false, "on the built-in rules: {v}");
        sqlx::query("INSERT INTO policy_files (tenant, text, applied_at) VALUES (?, 'version: 2', 0)")
            .bind(crate::db::DEFAULT_TENANT)
            .execute(&app.db)
            .await
            .unwrap();
        let (_, Json(v)) = healthz(State(app.clone()), query(false)).await.unwrap();
        assert_eq!(v["planePolicy"], true, "{v}");
    }

    #[tokio::test]
    async fn a_failed_audit_write_shows_in_healthz() {
        let app = app().await;
        let (status, Json(v)) = healthz(State(app.clone()), query(true)).await.unwrap();
        assert_eq!((status, v["ok"].clone()), (StatusCode::OK, json!(true)));

        // The table gone: every write fails, as when the database stays locked.
        sqlx::query("DROP TABLE audit_log").execute(&app.db).await.unwrap();
        let e = crate::audit::Entry {
            decision: "allowed".into(),
            subject: "a@laptop".into(),
            verb: "message".into(),
            target: "b@laptop".into(),
            reason: "test".into(),
        };
        assert!(app.audit.write(&app.db, "default", &e, 1).await.is_err());

        let (status, Json(v)) = healthz(State(app.clone()), query(false)).await.unwrap();
        assert_eq!(status, StatusCode::OK, "probes keep passing: a restart wouldn't fix it");
        assert_eq!(v["ok"], false);
        assert!(v["degraded"][0].as_str().unwrap().starts_with("the audit log can't be written"), "{v}");
        let (status, _) = healthz(State(app), query(true)).await.unwrap();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "?strict fails, for the uptime check");
    }

    #[tokio::test]
    async fn readings_and_tools_need_a_read_token_and_filter_by_kind() {
        let app = app().await;
        sqlx::query(
            "INSERT INTO readings (tenant, kind, key, node, at, data) VALUES
             ('default', 'node.status', 'laptop', 'laptop', 1, '{\"healthy\":true}'),
             ('default', 'claude.usage', 'a1', 'hub', 2, '{\"sevenDay\":40}'),
             ('other', 'node.status', 'x', 'x', 3, '{}')",
        )
        .execute(&app.db)
        .await
        .unwrap();
        app.links.tools.lock().await.insert(
            ("default".into(), "laptop".into()),
            vec![fleetlayer_protocol::link::ToolInfo { name: "browser".into(), ..Default::default() }],
        );
        let none = HeaderMap::new();
        let q = |k: Option<&str>| Query(ReadingsQuery { kind: k.map(str::to_string) });
        assert_eq!(
            get_readings(State(app.clone()), none.clone(), q(None)).await.unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(get_tools(State(app.clone()), none).await.unwrap_err().0, StatusCode::UNAUTHORIZED);

        let read = db::add_token(&app.db, DEFAULT_TENANT, "dashboard", "read").await.unwrap();
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {read}").parse().unwrap());
        let Json(all) = get_readings(State(app.clone()), h.clone(), q(None)).await.unwrap();
        assert_eq!(all["readings"].as_array().unwrap().len(), 2, "every kind, this tenant only: {all}");
        let Json(some) = get_readings(State(app.clone()), h.clone(), q(Some("node.status"))).await.unwrap();
        assert_eq!(some["readings"][0]["data"]["healthy"], true);
        assert_eq!(some["readings"].as_array().unwrap().len(), 1);
        let Json(tools) = get_tools(State(app.clone()), h).await.unwrap();
        assert_eq!(tools["tools"][0]["name"], "browser");
        assert_eq!(
            (tools["tools"][0]["node"].clone(), tools["tools"][0]["online"].clone()),
            (json!("laptop"), json!(false))
        );
    }

    /// A handoff's note is the old session's own words: over the API only the admin token reads it; a read or
    /// delegate token gets the handoff without it.
    #[tokio::test]
    async fn a_handoff_note_is_only_for_the_admin_token() {
        let app = app().await;
        sqlx::query(
            "INSERT INTO handoffs (tenant, id, from_address, to_address, note, by_address, created_at)
             VALUES ('default', 'h00000000000000aa', 'billing@laptop', 'billing@home', 'the key is in vault x', 'billing@laptop', ?)",
        )
        .bind(db::now_ms())
        .execute(&app.db)
        .await
        .unwrap();
        let id = || axum::extract::Path("h00000000000000aa".to_string());
        let read = db::add_token(&app.db, DEFAULT_TENANT, "dashboard", "read").await.unwrap();
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {read}").parse().unwrap());
        let Json(v) = get_handoff(State(app.clone()), h, id()).await.unwrap();
        assert_eq!((v["from"].as_str(), v.get("note")), (Some("billing@laptop"), None), "{v}");
        let mut h = HeaderMap::new();
        h.insert("authorization", "Bearer admin-token".parse().unwrap());
        let Json(v) = get_handoff(State(app.clone()), h, id()).await.unwrap();
        assert_eq!(v["note"], "the key is in vault x");
    }

    #[tokio::test]
    async fn audit_verify_needs_the_admin_token() {
        let app = app().await;
        let mut h = HeaderMap::new();
        assert_eq!(get_audit_verify(State(app.clone()), h.clone()).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        h.insert("authorization", "Bearer admin-token".parse().unwrap());
        let (status, Json(v)) = get_audit_verify(State(app.clone()), h.clone()).await.unwrap();
        assert_eq!(v, json!({"result": "OK", "keyed": false, "rows": 0, "problems": 0, "published": null}));
        assert_eq!(status, StatusCode::OK);

        // A row changed: FAILED with a count (its content and its signature), and nothing about the row.
        let e = crate::audit::Entry {
            decision: "allowed".into(),
            subject: "secret-subject@laptop".into(),
            verb: "message".into(),
            target: "b@laptop".into(),
            reason: "test".into(),
        };
        app.audit.write(&app.db, "default", &e, 1).await.unwrap();
        let triggers: Vec<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'audit_log'")
                .fetch_all(&app.db)
                .await
                .unwrap();
        for t in triggers {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TRIGGER {t}"))).execute(&app.db).await.unwrap();
        }
        sqlx::query("UPDATE audit_log SET reason = 'edited'").execute(&app.db).await.unwrap();
        let (status, Json(v)) = get_audit_verify(State(app.clone()), h).await.unwrap();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            (v["result"].clone(), v["rows"].clone(), v["problems"].clone()),
            (json!("FAILED"), json!(1), json!(2))
        );
        assert!(!v.to_string().contains("secret-subject"), "{v}");

        // A read token isn't enough.
        let read = db::add_token(&app.db, DEFAULT_TENANT, "reader", "read").await.unwrap();
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {read}").parse().unwrap());
        assert_eq!(get_audit_verify(State(app), h).await.unwrap_err().0, StatusCode::FORBIDDEN);
    }

    pub(super) fn bearer(token: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {token}").parse().unwrap());
        h
    }

    pub(super) async fn pending(app: &App, id: &str, verb: &str, target: &str) {
        sqlx::query(
            "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at)
             VALUES ('default', ?, 'ops@admin', ?, ?, 'pending', 3600000, 0)",
        )
        .bind(id)
        .bind(verb)
        .bind(target)
        .execute(&app.db)
        .await
        .unwrap();
    }

    pub(super) fn body(approve: bool) -> Json<ApprovalBody> {
        Json(ApprovalBody { approve, hold: None })
    }

    #[tokio::test]
    async fn a_person_sees_readings_only_from_nodes_the_policy_lets_them_read() {
        let app = app().await;
        let db = &app.db;
        let i = crate::people::NewInvite { handle: "sam", role: "member", teams: &[], person: None };
        let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
        let sam = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: "sam" })
            .await
            .unwrap()
            .person;
        // Sam's laptop is Sam's; the billing node is nobody's, so people may read it only if a rule says so.
        for (name, owner) in [("laptop", Some(sam.clone())), ("billing", None)] {
            sqlx::query(
                "INSERT INTO nodes (tenant, name, token_hash, created_at, owner) VALUES ('default', ?, ?, 0, ?)",
            )
            .bind(name)
            .bind(format!("h-{name}"))
            .bind(owner)
            .execute(db)
            .await
            .unwrap();
        }
        crate::authz::store(db, DEFAULT_TENANT, "version: 2\ndefault: allow\n").await.unwrap();
        sqlx::query(
            "INSERT INTO readings (tenant, kind, key, node, at, data) VALUES
             ('default', 'capacity.host', 'laptop', 'laptop', 1, '{\"state\":\"ok\"}'),
             ('default', 'spend.month', 'cloud/acme', 'billing', 2, '{\"spent\":120}')",
        )
        .execute(db)
        .await
        .unwrap();
        let q = || Query(ReadingsQuery { kind: None });
        let token = db::add_token(db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let kinds = |v: &Value| -> Vec<String> {
            v["readings"].as_array().unwrap().iter().map(|r| r["kind"].as_str().unwrap().to_string()).collect()
        };
        // The token on its own (the dashboard's shared view, shown to everyone signed in): everything but money.
        let Json(all) = get_readings(State(app.clone()), bearer(&token), q()).await.unwrap();
        assert_eq!(kinds(&all), ["capacity.host"]);
        let admin = db::add_token(db, DEFAULT_TENANT, "ops", "admin").await.unwrap();
        let Json(all) = get_readings(State(app.clone()), bearer(&admin), q()).await.unwrap();
        assert_eq!(kinds(&all), ["capacity.host", "spend.month"]);
        // As Sam: only what Sam may read.
        let mut h = bearer(&token);
        h.insert(PERSON_HEADER, sam.parse().unwrap());
        let Json(mine) = get_readings(State(app.clone()), h, q()).await.unwrap();
        assert_eq!(kinds(&mine), ["capacity.host"]);
        // Someone who isn't a member: nothing.
        let mut h = bearer(&token);
        h.insert(PERSON_HEADER, "p_stranger".parse().unwrap());
        let Json(none) = get_readings(State(app.clone()), h, q()).await.unwrap();
        assert!(kinds(&none).is_empty());
        // A rule that shares the billing node with Sam shows it.
        crate::authz::store(
            db,
            DEFAULT_TENANT,
            "version: 2\ndefault: allow\nallow:\n  - who: person:sam\n    can: [read]\n    to: [\"-@billing\"]\n",
        )
        .await
        .unwrap();
        let mut h = bearer(&token);
        h.insert(PERSON_HEADER, sam.parse().unwrap());
        let Json(shared) = get_readings(State(app.clone()), h, q()).await.unwrap();
        assert_eq!(kinds(&shared), ["capacity.host", "spend.month"]);
    }

    #[tokio::test]
    async fn only_the_tenant_s_admins_read_the_access_map() {
        let app = app().await;
        let db = &app.db;
        let mut ids = vec![];
        for (handle, role) in [("sam", "admin"), ("lee", "member")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
            let r = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle });
            ids.push(r.await.unwrap().person);
        }
        crate::authz::store(db, DEFAULT_TENANT, "version: 2\ndefault: deny\n").await.unwrap();
        let delegate = db::add_token(db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let as_ = |person: &str| {
            let mut h = bearer(&delegate);
            h.insert(PERSON_HEADER, person.parse().unwrap());
            h
        };
        let refused = |r: ApiResult| r.unwrap_err().0;
        // A member, a delegate token naming nobody, and every token that isn't an admin's: refused.
        assert_eq!(refused(get_access(State(app.clone()), as_(&ids[1])).await), StatusCode::FORBIDDEN);
        assert_eq!(refused(get_access(State(app.clone()), bearer(&delegate)).await), StatusCode::FORBIDDEN);
        for scope in ["read", "send", "speak"] {
            let t = db::add_token(db, DEFAULT_TENANT, scope, scope).await.unwrap();
            assert_eq!(refused(get_access(State(app.clone()), bearer(&t)).await), StatusCode::FORBIDDEN, "{scope}");
        }
        assert_eq!(refused(get_access(State(app.clone()), bearer("nobody's")).await), StatusCode::UNAUTHORIZED);
        // A node's own token isn't an API token at all.
        db::enrol(db, DEFAULT_TENANT, "laptop").await.unwrap();
        let node = crate::node_tokens::rotate_now(db, DEFAULT_TENANT, "laptop").await.unwrap();
        assert_eq!(refused(get_access(State(app.clone()), bearer(&node)).await), StatusCode::UNAUTHORIZED);
        // The tenant's admin, through the dashboard, and the admin token.
        assert!(get_access(State(app.clone()), as_(&ids[0])).await.is_ok());
        assert!(get_access(State(app.clone()), bearer("admin-token")).await.is_ok());
    }

    #[tokio::test]
    async fn a_speak_token_only_speaks_resumes_and_reads_the_fleet() {
        let app = app().await;
        let db = &app.db;
        let i = crate::people::NewInvite { handle: "sam", role: "admin", teams: &[], person: None };
        let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
        let r = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: "sam" });
        let sam = r.await.unwrap().person;
        let token = db::add_token(db, DEFAULT_TENANT, "pages-chat", "speak").await.unwrap();
        let mut h = bearer(&token);
        h.insert(PERSON_HEADER, sam.parse().unwrap());
        assert!(get_fleet(State(app.clone()), h.clone(), Query(Default::default())).await.is_ok());
        assert_eq!(
            get_approvals(State(app.clone()), h.clone(), Query(Default::default())).await.unwrap_err().0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(get_people(State(app.clone()), h.clone()).await.unwrap_err().0, StatusCode::FORBIDDEN);
        let q = Query(EventsQuery { after: None, ..Default::default() });
        assert_eq!(get_events(State(app.clone()), h.clone(), q).await.unwrap_err().0, StatusCode::FORBIDDEN);
        pending(&app, "ap_tool", "use_tool", "tool:browser@laptop").await;
        let path = axum::extract::Path("ap_tool".to_string());
        let e = post_approval(State(app.clone()), h.clone(), path, body(true)).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "a speak token never decides approvals, even naming an admin");
        // In a session it acts for a person only from a page's chat: never a say without a page, a Stop without one,
        // or send-now (sc-9038 review).
        let say = |page: Option<&str>| PostSay {
            images: vec![],
            files: vec![],
            to: "review@laptop".into(),
            text: "hi".into(),
            from: Some("a page".into()),
            page: page.map(str::to_string),
            message_id: None,
            if_status_changed_at: None,
            sealed: None,
        };
        let e = say_posted(app.clone(), h.clone(), say(None)).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("only from a page's chat"), "{}", e.1);
        let stop =
            |page: Option<&str>| Json(PostInterrupt { to: "review@laptop".into(), page: page.map(str::to_string) });
        let e = post_interrupt(State(app.clone()), h.clone(), stop(None)).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("only from a page's chat"), "{}", e.1);
        let e = post_send_now(State(app.clone()), h.clone(), stop(Some("page:sam/qa"))).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("only from a page's chat"), "send-now never: {}", e.1);
        // From a page sam may read, the policy decides (the session isn't there).
        crate::authz::store(db, DEFAULT_TENANT, "version: 2\ndefault: allow\nowners:\n  \"page:sam/*\": person:sam\n")
            .await
            .unwrap();
        let e = say_posted(app.clone(), h.clone(), say(Some("page:sam/qa"))).await.unwrap_err();
        assert!(!e.1.contains("page's chat") && !e.1.contains("token"), "the policy decides, not the token: {}", e.1);
        let e = post_interrupt(State(app.clone()), h.clone(), stop(Some("page:sam/qa"))).await.unwrap_err();
        assert!(!e.1.contains("page's chat"), "{}", e.1);
        let e = post_interrupt(State(app.clone()), h.clone(), stop(Some("page:lee/qa"))).await.unwrap_err();
        assert!(e.1.contains("only from a page's chat"), "a page they can't read: {}", e.1);
        let resume = Json(PostResume { node: "laptop".into(), session_id: "s-1".into() });
        let e = post_resume(State(app.clone()), h.clone(), resume).await.unwrap_err();
        assert!(!e.1.contains("token"), "{}", e.1);
    }

    #[tokio::test]
    async fn a_delegate_token_acts_as_the_person_it_names_and_windows_still_need_their_passkey() {
        let app = app().await;
        let db = &app.db;
        let mut ids = vec![];
        for (handle, role) in [("sam", "admin"), ("lee", "member")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
            let r = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle });
            ids.push(r.await.unwrap().person);
        }
        let (sam, lee) = (ids[0].clone(), ids[1].clone());
        let token = db::add_token(db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let h = bearer(&token);
        let with = |person: &str| {
            let mut h = h.clone();
            h.insert(PERSON_HEADER, person.parse().unwrap());
            h
        };
        // It reads like a read token, and says what it is.
        assert!(get_fleet(State(app.clone()), h.clone(), Query(Default::default())).await.is_ok());
        assert!(get_approvals(State(app.clone()), h.clone(), Query(Default::default())).await.is_ok());
        let Json(t) = get_token(State(app.clone()), h.clone()).await.unwrap();
        assert_eq!(
            (t["scope"].clone(), t["name"].clone(), t["tenant"].clone()),
            (json!("delegate"), json!("dashboard"), json!("default"))
        );
        // Deciding needs a named person, who is one of the tenant's admins; it's recorded as theirs.
        pending(&app, "ap_tool", "use_tool", "tool:browser@laptop").await;
        let path = |id: &str| axum::extract::Path(id.to_string());
        let e = post_approval(State(app.clone()), h.clone(), path("ap_tool"), body(true)).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("Fleetlayer-Person"), "{}", e.1);
        let e = post_approval(State(app.clone()), with(&lee), path("ap_tool"), body(true)).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("isn't one of the tenant's admins"), "{}", e.1);
        let _ = post_approval(State(app.clone()), with(&sam), path("ap_tool"), body(true)).await.unwrap();
        let by: String =
            sqlx::query_scalar("SELECT decided_by FROM approvals WHERE id = 'ap_tool'").fetch_one(db).await.unwrap();
        assert_eq!(by, "person:sam (via dashboard)");
        // A window: only after that person's own passkey step-up.
        pending(&app, "ap_win", "activate", "window:admin").await;
        let e = post_approval(State(app.clone()), with(&sam), path("ap_win"), body(true)).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("passkey"), "{}", e.1);
        crate::stepup::record(db, DEFAULT_TENANT, "ap_win", &sam, "signin", 3_600_000).await.unwrap();
        let _ = post_approval(State(app.clone()), with(&sam), path("ap_win"), body(true)).await.unwrap();
        // Closing a window is theirs too.
        let e = delete_window(State(app.clone()), with(&lee), path("admin")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN);
        let refused: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE decision = 'denied'").fetch_one(db).await.unwrap();
        assert!(refused >= 3, "refusals are audited");
    }

    /// A strong request (a call a tool always asks about) is approved only by the person's own passkey on it or a
    /// signed device decision: never a plain dashboard click, an approve token or the admin token.
    #[tokio::test]
    async fn a_strong_request_needs_a_passkey_or_a_signed_decision() {
        let app = app().await;
        let db = &app.db;
        let i = crate::people::NewInvite { handle: "sam", role: "admin", teams: &[], person: None };
        let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
        let sam = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: "sam" })
            .await
            .unwrap()
            .person;
        let token = db::add_token(db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let mut dash = bearer(&token);
        dash.insert(PERSON_HEADER, sam.parse().unwrap());
        let path = |id: &str| axum::extract::Path(id.to_string());
        pending(&app, "ap_reveal", "call", "tool:1password/reveal/ab@secrets#h1").await;
        crate::approvals::mark_strong(db, DEFAULT_TENANT, "ap_reveal").await.unwrap();
        let listed = crate::approvals::list(db, DEFAULT_TENANT, false).await.unwrap();
        assert_eq!(listed[0]["strong"], true, "the dashboard knows to ask for a passkey");
        // Nor from the operator's command line.
        let why = crate::approvals::operator_refusal(db, DEFAULT_TENANT, "ap_reveal").await.unwrap();
        assert!(why.is_some_and(|w| w.contains("not from here")));
        pending(&app, "ap_enrol", "enroll", "approver:sam/apk_x").await;
        assert!(crate::approvals::operator_refusal(db, DEFAULT_TENANT, "ap_enrol").await.unwrap().is_some());
        pending(&app, "ap_plain", "use_tool", "tool:browser@laptop").await;
        assert!(crate::approvals::operator_refusal(db, DEFAULT_TENANT, "ap_plain").await.unwrap().is_none());
        let e =
            post_approval(State(app.clone()), bearer("admin-token"), path("ap_reveal"), body(true)).await.unwrap_err();
        assert!(e.1.contains("never by a token"), "{}", e.1);
        let e = post_approval(State(app.clone()), dash.clone(), path("ap_reveal"), body(true)).await.unwrap_err();
        assert!(e.1.contains("passkey"), "a plain click: {}", e.1);
        // Refusing one is fine from anywhere.
        pending(&app, "ap_other", "call", "tool:1password/reveal/cd@secrets#h2").await;
        crate::approvals::mark_strong(db, DEFAULT_TENANT, "ap_other").await.unwrap();
        let _ = post_approval(State(app.clone()), dash.clone(), path("ap_other"), body(false)).await.unwrap();
        // With their passkey on that very request, it goes through.
        crate::stepup::record(db, DEFAULT_TENANT, "ap_reveal", &sam, "signin", 3_600_000).await.unwrap();
        let _ = post_approval(State(app.clone()), dash, path("ap_reveal"), body(true)).await.unwrap();
    }

    /// A sensitive tool's strong request (sc-9039) is its owner's to approve, with their passkey, even when they aren't
    /// one of the tenant's admins; another member isn't, and an admin who approves it is audited as an admin, not as
    /// the owner. The owner sees it in their own list, as theirs to decide.
    #[tokio::test]
    async fn a_sensitive_tools_owner_approves_its_requests_and_an_admin_is_audited_as_one() {
        let app = app().await;
        let db = &app.db;
        let mut ids = vec![];
        for (handle, role) in [("sam", "admin"), ("dana", "member"), ("lee", "member")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
            let r = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle });
            ids.push(r.await.unwrap().person);
        }
        let (sam, dana, lee) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
        let token = db::add_token(db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let as_person = |p: &str| {
            let mut h = bearer(&token);
            h.insert(PERSON_HEADER, p.parse().unwrap());
            h
        };
        let path = |id: &str| axum::extract::Path(id.to_string());
        for id in ["ap_one", "ap_two"] {
            pending(&app, id, "use_tool", "tool:browser@dmac").await;
            sqlx::query("UPDATE approvals SET strong = 1, owner = 'person:dana', hold_ms = 0 WHERE id = ?")
                .bind(id)
                .execute(db)
                .await
                .unwrap();
        }
        let owns = |h: &'static str| move |o: &str| o == format!("person:{h}");
        assert_eq!(crate::stepup::refusal(db, DEFAULT_TENANT, "ap_one", "member", owns("dana")).await.unwrap(), None);
        assert!(crate::stepup::refusal(db, DEFAULT_TENANT, "ap_one", "member", owns("lee")).await.unwrap().is_some());

        let listed = |h: HeaderMap| {
            let app = app.clone();
            async move { get_approvals(State(app), h, Query(Default::default())).await.unwrap().0["approvals"].clone() }
        };
        let mine = listed(as_person(&dana)).await;
        assert_eq!(mine.as_array().unwrap().len(), 2, "{mine}");
        assert_eq!(mine[0]["mayDecide"], true);
        assert_eq!(listed(as_person(&lee)).await.as_array().unwrap().len(), 0, "not lee's");

        let e = post_approval(State(app.clone()), as_person(&lee), path("ap_one"), body(true)).await.unwrap_err();
        assert!(e.1.contains("nor the tool's owner"), "{}", e.1);
        crate::stepup::record(db, DEFAULT_TENANT, "ap_one", &dana, "signin", 0).await.unwrap();
        let _ = post_approval(State(app.clone()), as_person(&dana), path("ap_one"), body(true)).await.unwrap();

        crate::stepup::record(db, DEFAULT_TENANT, "ap_two", &sam, "signin", 0).await.unwrap();
        let _ = post_approval(State(app.clone()), as_person(&sam), path("ap_two"), body(true)).await.unwrap();
        let reason = |id: &'static str| async move {
            sqlx::query_scalar::<_, String>(
                "SELECT reason FROM audit_log WHERE verb = 'approve' AND target = ? AND decision = 'approved'",
            )
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap()
        };
        assert!(!reason("ap_one").await.contains("admins"), "the owner approved it");
        let r = reason("ap_two").await;
        assert!(
            r.contains("decided as one of the tenant's admins, not by the sensitive tool's owner (person:dana)"),
            "{r}"
        );
    }

    /// Approver keys (`approvers.rs`): enrolled only by their own person's passkey; then a request is read with the read
    /// key and approved only with the sign key's signature over that very request as it stands.
    #[tokio::test]
    async fn approver_keys_decide_exactly_the_request_they_signed() {
        use base64::Engine;
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
        let app = app().await;
        let db = &app.db;
        let mut ids = vec![];
        for (handle, role) in [("sam", "admin"), ("lee", "admin")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
            let r = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle });
            ids.push(r.await.unwrap().person);
        }
        let (sam, lee) = (ids[0].clone(), ids[1].clone());
        let rng = SystemRandom::new();
        let pair = || {
            let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng).unwrap()
        };
        let (sign, read) = (pair(), pair());
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let e = crate::approvers::enroll(
            &app,
            DEFAULT_TENANT,
            "-@laptop",
            "laptop",
            "sam",
            "MacBook Touch ID",
            &b64(sign.public_key().as_ref()),
            &b64(read.public_key().as_ref()),
            None,
        )
        .await
        .unwrap();
        let key = e.id.clone();
        let token = db::add_token(db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let with = |person: &str| {
            let mut h = bearer(&token);
            h.insert(PERSON_HEADER, person.parse().unwrap());
            h
        };
        let path = |id: &str| axum::extract::Path(id.to_string());
        // No token approves an enrolment, sam's own and the admin token included: only sam's passkey on the sign-in
        // page, with the fingerprints confirmed (`signin::post_enrol_confirm`).
        crate::stepup::record(db, DEFAULT_TENANT, &e.request, &sam, "signin", 0).await.unwrap();
        // Another admin isn't even asked: the enrolment goes to sam (sc-10502).
        let err = post_approval(State(app.clone()), with(&lee), path(&e.request), body(true)).await.unwrap_err();
        assert!(err.1.contains("it's person:sam's to decide"), "{}", err.1);
        for h in [with(&sam), bearer("admin-token")] {
            let err = post_approval(State(app.clone()), h, path(&e.request), body(true)).await.unwrap_err();
            assert!(err.1.contains("only its own person approves it"), "{}", err.1);
        }
        // Pending, it decides nothing.
        pending(&app, "ap_tool", "call", "tool:1password/reveal/ab@secrets#h1").await;
        let signed = |k: &EcdsaKeyPair, msg: &[u8], at: Option<i64>| {
            let mut h = HeaderMap::new();
            h.insert(crate::approvers::KEY_HEADER, key.parse().unwrap());
            h.insert(crate::approvers::SIGNATURE_HEADER, b64(k.sign(&rng, msg).unwrap().as_ref()).parse().unwrap());
            if let Some(at) = at {
                h.insert(crate::approvers::TIME_HEADER, at.to_string().parse().unwrap());
            }
            h
        };
        let now = crate::db::now_ms();
        let read_h = |id: &str| signed(&read, &crate::approvers::read_bytes(&key, id, now), Some(now));
        assert!(get_approval(State(app.clone()), read_h("ap_tool"), path("ap_tool")).await.is_err(), "not active yet");
        // Activation is bound to the key's own enrolment request. Sam's first key is active once matched, and approves
        // at once.
        use crate::approvers::{Step, confirm};
        assert_eq!(confirm(db, DEFAULT_TENANT, &key, "ap_other", &sam, true, None).await.unwrap(), Step::Gone);
        assert!(matches!(
            confirm(db, DEFAULT_TENANT, &key, &e.request, &sam, true, None).await.unwrap(),
            Step::Active { usable_at } if usable_at <= crate::db::now_ms()
        ));
        // Reads: the read key, for that request, at about now.
        let Json(v) = get_approval(State(app.clone()), read_h("ap_tool"), path("ap_tool")).await.unwrap();
        assert_eq!(v["request"]["to"], "tool:1password/reveal/ab@secrets#h1");
        assert_eq!(v["fleet"]["id"], DEFAULT_TENANT, "the fleet a device checks against its pairing");
        assert!(get_approval(State(app.clone()), read_h("ap_other"), path("ap_tool")).await.is_err(), "another ID");
        let stale = signed(&read, &crate::approvers::read_bytes(&key, "ap_tool", now - 600_000), Some(now - 600_000));
        assert!(get_approval(State(app.clone()), stale, path("ap_tool")).await.is_err(), "an old read");
        assert!(get_approvals(State(app.clone()), read_h("*"), Query(Default::default())).await.is_ok(), "the list");
        // Approving: the sign key over exactly this request. The read key, or bytes for anything else, don't count.
        let r = crate::approvers::request(db, DEFAULT_TENANT, "ap_tool").await.unwrap().unwrap();
        let mut other = r.clone();
        other.hold_ms = 0;
        let issuer = signin_issuer();
        let v2 = |req: &crate::approvers::Request, approve: bool| {
            crate::approvers::decision_bytes_v2(DEFAULT_TENANT, issuer.as_deref(), req, approve).unwrap()
        };
        for (k, req) in [(&read, &r), (&sign, &other)] {
            let h = signed(k, &v2(req, true), None);
            let err = post_approval(State(app.clone()), h, path("ap_tool"), body(true)).await.unwrap_err();
            assert_eq!(err.0, StatusCode::FORBIDDEN, "{}", err.1);
        }
        // Bound to the fleet (sc-8761): signed for another tenant, or another install's sign-in service, it decides
        // nothing here; for this one it does.
        for (tenant, iss) in [("other", issuer.as_deref()), (DEFAULT_TENANT, Some("https://elsewhere.example"))] {
            let elsewhere = crate::approvers::decision_bytes_v2(tenant, iss, &r, true).unwrap();
            let err = post_approval(State(app.clone()), signed(&sign, &elsewhere, None), path("ap_tool"), body(true))
                .await
                .unwrap_err();
            assert_eq!(err.0, StatusCode::FORBIDDEN, "{tenant}: {}", err.1);
        }
        let h = signed(&sign, &v2(&r, true), None);
        let with_for = Json(ApprovalBody { approve: true, hold: Some("1h".into()) });
        assert!(post_approval(State(app.clone()), h.clone(), path("ap_tool"), with_for).await.is_err(), "no `for`");
        let _ = post_approval(State(app.clone()), h.clone(), path("ap_tool"), body(true)).await.unwrap();
        let by: String =
            sqlx::query_scalar("SELECT decided_by FROM approvals WHERE id = 'ap_tool'").fetch_one(db).await.unwrap();
        assert!(by.starts_with("person:sam (approver key"), "{by}");
        assert!(post_approval(State(app.clone()), h, path("ap_tool"), body(true)).await.is_err(), "once");
        // A pending key lapses after 15 minutes: it can't be activated, and stops counting against the limit.
        let late = crate::approvers::enroll(
            &app,
            DEFAULT_TENANT,
            "person:sam",
            "device phone",
            "sam",
            "old phone",
            &b64(pair().public_key().as_ref()),
            &b64(pair().public_key().as_ref()),
            None,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE approver_keys SET created_at = ? WHERE id = ?")
            .bind(crate::db::now_ms() - crate::approvers::PENDING_MS - 1)
            .bind(&late.id)
            .execute(db)
            .await
            .unwrap();
        assert_eq!(confirm(db, DEFAULT_TENANT, &late.id, &late.request, &sam, true, None).await.unwrap(), Step::Gone);
        // A second key, while sam has an active one: the passkey and These match aren't enough on their own; sam's
        // existing device signs yes too, and only then does it count.
        let (sign2, read2) = (pair(), pair());
        let second = crate::approvers::enroll(
            &app,
            DEFAULT_TENANT,
            "person:sam",
            "device phone",
            "sam",
            "new phone",
            &b64(sign2.public_key().as_ref()),
            &b64(read2.public_key().as_ref()),
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            confirm(db, DEFAULT_TENANT, &second.id, &second.request, &sam, true, None).await.unwrap(),
            Step::Waiting("vouch")
        );
        // What a device lists: an enrolment whose key lapsed is closed and left out; one still waiting is shown.
        let listed = |v: &Value| -> Vec<String> {
            v["approvals"].as_array().unwrap().iter().filter_map(|a| a["id"].as_str().map(str::to_string)).collect()
        };
        let Json(l) = get_approvals(State(app.clone()), read_h("*"), Query(Default::default())).await.unwrap();
        assert!(!listed(&l).contains(&late.request) && listed(&l).contains(&second.request), "{l}");
        let status = |id: String| {
            sqlx::query_scalar::<_, String>("SELECT status FROM approvals WHERE id = ?").bind(id).fetch_one(db)
        };
        assert_eq!(status(late.request.clone()).await.unwrap(), "pending", "a read changes nothing");
        // The control plane's minute closes it, and leaves the waiting one alone.
        sqlx::query("UPDATE approvals SET created_at = ? WHERE id = ?")
            .bind(crate::db::now_ms() - crate::approvers::PENDING_MS - 6 * 60_000)
            .bind(&late.request)
            .execute(db)
            .await
            .unwrap();
        assert_eq!(crate::approvers::problems(db).await.len(), 1, "an old open enrolment shows on /healthz");
        crate::approvers::close_over(&app).await.unwrap();
        assert_ne!(status(late.request.clone()).await.unwrap(), "pending", "the lapsed key's request is closed");
        assert_eq!(status(second.request.clone()).await.unwrap(), "pending");
        assert!(crate::approvers::problems(db).await.is_empty());
        let enrol_req = crate::approvers::request(db, DEFAULT_TENANT, &second.request).await.unwrap().unwrap();
        let h = signed(&sign, &v2(&enrol_req, true), None);
        let Json(v) = post_approval(State(app.clone()), h, path(&second.request), body(true)).await.unwrap();
        assert_eq!(v["enrolled"], second.id.as_str());
        let k2 = crate::approvers::get(db, DEFAULT_TENANT, &second.id).await.unwrap().unwrap();
        assert_eq!(k2.status, "active");
        let announced: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE kind = 'access.approver'")
            .fetch_one(db)
            .await
            .unwrap();
        assert!(announced >= 1, "a new active key is announced");
        // A device removes only its own person's keys.
        let (_, lee_phone) = crate::devices::add(db, DEFAULT_TENANT, &lee, "Lee's phone", None, "test").await.unwrap();
        let (_, sam_phone) = crate::devices::add(db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
        let del = |t: &str, k: &str| delete_approver_key(State(app.clone()), bearer(t), path(k));
        assert_eq!(del(&lee_phone, &late.id).await.unwrap_err().0, StatusCode::NOT_FOUND);
        assert!(del(&sam_phone, &late.id).await.is_ok());
        // A key removed while it waits (the device's Cancel, or "They don't match" there): its request closes with it.
        let dropped = crate::approvers::enroll(
            &app,
            DEFAULT_TENANT,
            "person:sam",
            "device phone",
            "sam",
            "another phone",
            &b64(pair().public_key().as_ref()),
            &b64(pair().public_key().as_ref()),
            None,
        )
        .await
        .unwrap();
        assert_eq!(status(dropped.request.clone()).await.unwrap(), "pending");
        assert!(del(&sam_phone, &dropped.id).await.is_ok());
        assert_ne!(status(dropped.request.clone()).await.unwrap(), "pending", "closed when its key was removed");
        // Refusing takes the read key; a removed key decides nothing.
        pending(&app, "ap_two", "call", "tool:1password/reveal/cd@secrets#h2").await;
        let r2 = crate::approvers::request(db, DEFAULT_TENANT, "ap_two").await.unwrap().unwrap();
        crate::approvers::remove(db, DEFAULT_TENANT, &key).await.unwrap();
        let h = signed(&read, &v2(&r2, false), None);
        assert!(post_approval(State(app.clone()), h, path("ap_two"), body(false)).await.is_err(), "removed");
        let decided: Vec<String> =
            sqlx::query_scalar("SELECT kind FROM events WHERE kind = 'access.decided'").fetch_all(db).await.unwrap();
        assert!(!decided.is_empty(), "answers are announced");
    }

    /// Guests are seen and declined only by the tenant's admins, with no passkey (narrowing), recorded as them.
    #[tokio::test]
    async fn guests_are_seen_and_declined_by_admins_only() {
        let app = app().await;
        let db = &app.db;
        let mut ids = vec![];
        for (handle, role) in [("sam", "admin"), ("lee", "member")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
            let r = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle });
            ids.push(r.await.unwrap().person);
        }
        sqlx::query(
            "INSERT INTO peers (tenant, name, plane_id, role, state, history, card, transcript, created_by, created_at,
                                updated_at, trust, door)
             VALUES ('default', 'guest-amber', 'fp_a', 'inviter', 'active', '[]', '{}', '', 'guest', 0, 0, 'guest', 'cigen')",
        )
        .execute(db)
        .await
        .unwrap();
        let token = db::add_token(db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let as_ = |person: &str| {
            let mut h = bearer(&token);
            h.insert(PERSON_HEADER, person.parse().unwrap());
            h
        };
        let decline = |m: &str| Json(DeclineBody { message: Some(m.into()) });
        let path = |a: &str| axum::extract::Path(a.to_string());
        let e = get_guests(State(app.clone()), as_(&ids[1])).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{}", e.1);
        let Json(v) = get_guests(State(app.clone()), as_(&ids[0])).await.unwrap();
        assert_eq!(v["guests"][0]["name"], "guest-amber");
        let e = post_guest_decline(State(app.clone()), as_(&ids[1]), path("guest-amber"), decline("no")).await;
        assert_eq!(e.unwrap_err().0, StatusCode::FORBIDDEN);
        let long = "x".repeat(501);
        let e = post_guest_decline(State(app.clone()), as_(&ids[0]), path("guest-amber"), decline(&long)).await;
        assert_eq!(e.unwrap_err().0, StatusCode::BAD_REQUEST);
        let _ = post_guest_decline(State(app.clone()), as_(&ids[0]), path("guest-amber"), decline("Not now"))
            .await
            .unwrap();
        let (state, reason): (String, String) =
            sqlx::query_as("SELECT state, decline_reason FROM peers").fetch_one(db).await.unwrap();
        assert_eq!((state.as_str(), reason.as_str()), ("declining", "declined by person:sam (via dashboard)"));
        let e = post_guest_decline(State(app.clone()), as_(&ids[0]), path("guest-amber"), decline("")).await;
        assert_eq!(e.unwrap_err().0, StatusCode::NOT_FOUND, "once");
    }

    #[tokio::test]
    async fn people_are_managed_by_the_tenant_s_admins_through_the_dashboard_and_recorded_as_them() {
        let app = app().await;
        let db = &app.db;
        let mut ids = vec![];
        for (handle, role) in [("sam", "admin"), ("lee", "member")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
            let r = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle });
            ids.push(r.await.unwrap().person);
        }
        let token = db::add_token(db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        // The dashboard's viewer signed in in session A.
        let (sid_a, sid_b) = ("a".repeat(32), "b".repeat(32));
        let as_ = |person: &str| {
            let mut h = bearer(&token);
            h.insert(PERSON_HEADER, person.parse().unwrap());
            h.insert(SID_HEADER, sid_a.parse().unwrap());
            h
        };
        let used = |person: String, sid: String, held: bool| async move {
            let r = crate::people::PasskeyReport { person: &person, sid: &sid, held, passkey: None };
            crate::people::passkey_used(db, &r).await.unwrap()
        };
        let change = |handle: &str| Json(crate::people::Change { handle: Some(handle.into()), ..Default::default() });
        let path = |a: &str| axum::extract::Path(a.to_string());
        // An admin reads them; changing them needs a passkey they used in the last ten minutes.
        let Json(v) = get_people(State(app.clone()), as_(&ids[0])).await.unwrap();
        assert_eq!(v["members"].as_array().unwrap().len(), 2, "{v}");
        let e = post_people(State(app.clone()), as_(&ids[0]), path("invite"), change("kim")).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("passkey"), "{}", e.1);
        // A fresh passkey in another sign-in session (another browser) doesn't count in this one (sc-9087).
        used(ids[0].clone(), sid_b.clone(), false).await;
        let e = post_people(State(app.clone()), as_(&ids[0]), path("invite"), change("kim")).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains(crate::people::PASSKEY_NOT_IN_SESSION), "{}", e.1);
        // A held passkey (an invite added it, the operator hasn't approved it) never counts, and says so.
        used(ids[0].clone(), sid_a.clone(), true).await;
        let e = post_people(State(app.clone()), as_(&ids[0]), path("invite"), change("kim")).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains(crate::people::PASSKEY_HELD), "{}", e.1);
        assert!(e.1.contains("fleetlayer-signin passkeys approve"), "{}", e.1);
        // Fresh in session A, but the request names no session (or a malformed one): never counts.
        used(ids[0].clone(), sid_a.clone(), false).await;
        let mut no_sid = as_(&ids[0]);
        no_sid.remove(SID_HEADER);
        let e = post_people(State(app.clone()), no_sid, path("invite"), change("kim")).await.unwrap_err();
        assert!(e.1.contains(crate::people::PASSKEY_NOT_IN_SESSION), "{}", e.1);
        let mut bad_sid = as_(&ids[0]);
        bad_sid.insert(SID_HEADER, "not-a-sid".parse().unwrap());
        let e = post_people(State(app.clone()), bad_sid, path("invite"), change("kim")).await.unwrap_err();
        assert!(e.1.contains(crate::people::PASSKEY_NOT_IN_SESSION), "{}", e.1);
        let Json(v) = post_people(State(app.clone()), as_(&ids[0]), path("invite"), change("kim")).await.unwrap();
        assert!(v["code"].as_str().is_some_and(|c| !c.is_empty()), "{v}");
        let by: String =
            sqlx::query_scalar("SELECT created_by FROM invites WHERE handle = 'kim'").fetch_one(db).await.unwrap();
        assert_eq!(by, "person:sam (via dashboard)");
        assert!(get_policy(State(app.clone()), as_(&ids[0])).await.is_ok());
        // The last admin can't be made a member; the change and the role it had are in the audit log.
        let demote = Json(crate::people::Change {
            handle: Some("sam".into()),
            role: Some("member".into()),
            ..Default::default()
        });
        let e = post_people(State(app.clone()), as_(&ids[0]), path("member_role"), demote).await.unwrap_err();
        assert!(e.1.contains("last admin"), "{}", e.1);
        let promote = Json(crate::people::Change {
            handle: Some("lee".into()),
            role: Some("admin".into()),
            ..Default::default()
        });
        let _ = post_people(State(app.clone()), as_(&ids[0]), path("member_role"), promote).await.unwrap();
        let reason: String = sqlx::query_scalar(
            "SELECT reason FROM audit_outbox WHERE verb = 'member.role' AND target = 'person:lee' ORDER BY rowid DESC LIMIT 1",
        )
        .fetch_one(db)
        .await
        .unwrap_or_default();
        assert_eq!(reason, "member -> admin");
        let back = Json(crate::people::Change {
            handle: Some("lee".into()),
            role: Some("member".into()),
            ..Default::default()
        });
        let _ = post_people(State(app.clone()), as_(&ids[0]), path("member_role"), back).await.unwrap();
        // Someone the policy lets use the dashboard as an admin (admin on service:dashboard) sees people but, not being
        // one of the tenant's admins, changes nothing, however fresh their passkey.
        crate::authz::store(
            db,
            DEFAULT_TENANT,
            "version: 2\ndefault: allow\nallow:\n  - { who: person:lee, can: admin, to: service:dashboard }\n",
        )
        .await
        .unwrap();
        used(ids[1].clone(), sid_a.clone(), false).await;
        assert!(get_people(State(app.clone()), as_(&ids[1])).await.is_ok());
        let e = post_people(
            State(app.clone()),
            as_(&ids[1]),
            path("member_role"),
            Json(crate::people::Change {
                handle: Some("lee".into()),
                role: Some("admin".into()),
                ..Default::default()
            }),
        )
        .await
        .unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("only the tenant's admins"), "{}", e.1);
        crate::authz::store(db, DEFAULT_TENANT, "version: 2\ndefault: deny\n").await.unwrap();
        // A member doesn't, nor a delegate token without a person, nor a read token.
        let e = post_people(State(app.clone()), as_(&ids[1]), path("invite"), change("x")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{}", e.1);
        assert_eq!(get_people(State(app.clone()), bearer(&token)).await.unwrap_err().0, StatusCode::FORBIDDEN);
        let read = db::add_token(db, DEFAULT_TENANT, "reader", "read").await.unwrap();
        assert_eq!(get_people(State(app.clone()), bearer(&read)).await.unwrap_err().0, StatusCode::FORBIDDEN);
        // The admin token does, and an unknown action is a 404.
        assert!(get_people(State(app.clone()), bearer("admin-token")).await.is_ok());
        let e = post_people(State(app.clone()), as_(&ids[0]), path("nope"), change("x")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_tenant_s_admins_add_and_remove_links_and_read_tokens_list_them() {
        let app = app().await;
        let db = &app.db;
        let mut ids = vec![];
        for (handle, role) in [("sam", "admin"), ("lee", "member")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
            let r = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle });
            ids.push(r.await.unwrap().person);
        }
        let token = db::add_token(db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let as_ = |person: &str| {
            let mut h = bearer(&token);
            h.insert(PERSON_HEADER, person.parse().unwrap());
            h
        };
        let link = |name: &str, url: &str| {
            Json(NewLink { name: name.into(), url: url.into(), description: Some("The team wiki".into()) })
        };
        let _ = post_link(State(app.clone()), as_(&ids[0]), link("wiki", "https://wiki.example.com")).await.unwrap();
        let e = post_link(State(app.clone()), as_(&ids[1]), link("ci", "https://ci.example.com")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "a member doesn't add links");
        let e = post_link(State(app.clone()), as_(&ids[0]), link("bad", "javascript:alert(1)")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::BAD_REQUEST);
        let e = post_link(State(app.clone()), as_(&ids[0]), link("Not A Name", "https://x.example")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::BAD_REQUEST);
        let read = db::add_token(db, DEFAULT_TENANT, "reader", "read").await.unwrap();
        let Json(v) = get_links(State(app.clone()), bearer(&read)).await.unwrap();
        assert_eq!(v["links"][0]["name"], "wiki");
        assert_eq!(v["links"][0]["addedBy"], "person:sam (via dashboard)");
        assert_eq!(v["links"].as_array().unwrap().len(), 1);
        let Json(v) = delete_link(State(app.clone()), as_(&ids[0]), axum::extract::Path("wiki".into())).await.unwrap();
        assert_eq!(v["removed"], true);
        let Json(v) = get_links(State(app.clone()), bearer(&read)).await.unwrap();
        assert_eq!(v["links"], json!([]));
    }

    #[tokio::test]
    async fn an_approve_token_decides_as_its_owner_and_opens_windows_only_after_a_passkey() {
        let app = app().await;
        let db = &app.db;
        let i = crate::people::NewInvite { handle: "sam", role: "admin", teams: &[], person: None };
        let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
        let sam = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: "Sam" })
            .await
            .unwrap()
            .person;
        let deck = db::add_scoped_token(db, DEFAULT_TENANT, "deck", "approve", Some(&sam), None).await.unwrap();
        let h = bearer(&deck);
        // It reads approvals and windows, and nothing else.
        assert!(get_approvals(State(app.clone()), h.clone(), Query(Default::default())).await.is_ok());
        assert!(get_windows(State(app.clone()), h.clone()).await.is_ok());
        assert_eq!(
            get_fleet(State(app.clone()), h.clone(), Query(Default::default())).await.unwrap_err().0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get_events(State(app.clone()), h.clone(), Query(EventsQuery::default())).await.unwrap_err().0,
            StatusCode::FORBIDDEN
        );
        // An ordinary request: approved as its owner, and audited.
        pending(&app, "ap_tool", "use_tool", "tool:browser@laptop").await;
        let _ = post_approval(State(app.clone()), h.clone(), axum::extract::Path("ap_tool".into()), body(true))
            .await
            .unwrap();
        let by: String =
            sqlx::query_scalar("SELECT decided_by FROM approvals WHERE id = 'ap_tool'").fetch_one(db).await.unwrap();
        assert_eq!(by, "person:sam (token deck)");
        let audited: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE verb = 'approve' AND target = 'ap_tool' AND subject = 'person:sam (token deck)'",
        )
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(audited, 1);
        // A window: refused without a passkey step-up, refusing needs none, and with one it's approved, once.
        pending(&app, "ap_win", "activate", "window:admin").await;
        let e = post_approval(State(app.clone()), h.clone(), axum::extract::Path("ap_win".into()), body(true))
            .await
            .unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN);
        assert!(e.1.contains("passkey"), "{}", e.1);
        crate::stepup::record(db, DEFAULT_TENANT, "ap_win", "p_kim", "signin", 3_600_000).await.unwrap();
        assert!(
            post_approval(State(app.clone()), h.clone(), axum::extract::Path("ap_win".into()), body(true))
                .await
                .is_err(),
            "someone else's passkey doesn't count"
        );
        crate::stepup::record(db, DEFAULT_TENANT, "ap_win", &sam, "signin", 3_600_000).await.unwrap();
        // A longer `for` is capped at the request's own hold, which the step-up page showed, so it's covered.
        let long = Json(ApprovalBody { approve: true, hold: Some("2h".into()) });
        let _ = post_approval(State(app.clone()), h.clone(), axum::extract::Path("ap_win".into()), long).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT hold_ms FROM approvals WHERE id = 'ap_win'")
                .fetch_one(db)
                .await
                .unwrap(),
            3_600_000
        );
        // The admin token needs no step-up; it's the operator's.
        pending(&app, "ap_win2", "activate", "window:admin").await;
        let _ =
            post_approval(State(app.clone()), bearer("admin-token"), axum::extract::Path("ap_win2".into()), body(true))
                .await
                .unwrap();
        // Refusing a window needs no passkey.
        pending(&app, "ap_win3", "activate", "window:admin").await;
        let _ = post_approval(State(app.clone()), h.clone(), axum::extract::Path("ap_win3".into()), body(false))
            .await
            .unwrap();
        // An owner who's no longer an admin can't decide anything with it.
        let i = crate::people::NewInvite { handle: "kim", role: "admin", teams: &[], person: None };
        let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
        crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: "Kim" }).await.unwrap();
        crate::people::member_role(db, DEFAULT_TENANT, "sam", "member", "admin").await.unwrap();
        pending(&app, "ap_tool2", "use_tool", "tool:browser@laptop").await;
        let e = post_approval(State(app.clone()), h.clone(), axum::extract::Path("ap_tool2".into()), body(true))
            .await
            .unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN);
        assert!(e.1.contains("isn't one of the tenant's admins"), "{}", e.1);
        // Refused attempts are in the audit log.
        // (repeats of one refusal within a minute are one entry, with a count)
        let refused: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT target FROM audit_log WHERE verb = 'approve' AND decision = 'denied' ORDER BY target",
        )
        .fetch_all(db)
        .await
        .unwrap();
        assert_eq!(refused, ["ap_tool2", "ap_win"], "without a passkey, and by an owner who isn't an admin");
        // A read token decides nothing.
        let read = db::add_token(db, DEFAULT_TENANT, "reader", "read").await.unwrap();
        assert_eq!(
            post_approval(State(app.clone()), bearer(&read), axum::extract::Path("ap_tool2".into()), body(true))
                .await
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn an_approve_token_grants_no_longer_than_asked_and_a_new_person_with_an_old_handle_inherits_nothing() {
        let app = app().await;
        let db = &app.db;
        let join = |handle: &'static str| async move {
            let i = crate::people::NewInvite { handle, role: "admin", teams: &[], person: None };
            let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
            crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle })
                .await
                .unwrap()
                .person
        };
        let sam = join("sam").await;
        join("kim").await;
        let deck = db::add_scoped_token(db, DEFAULT_TENANT, "deck", "approve", Some(&sam), None).await.unwrap();
        let h = bearer(&deck);
        // A `for: once` ask stays once, and a short one stays short, whatever `for` the deck sends.
        sqlx::query(
            "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at)
             VALUES ('default', 'ap_once', 'x@laptop', 'use_tool', 'tool:db@server', 'pending', 0, 0),
                    ('default', 'ap_10m', 'x@laptop', 'start', '-@server', 'pending', 600000, 0)",
        )
        .execute(db)
        .await
        .unwrap();
        for id in ["ap_once", "ap_10m"] {
            let b = Json(ApprovalBody { approve: true, hold: Some("3650d".into()) });
            let _ = post_approval(State(app.clone()), h.clone(), axum::extract::Path(id.into()), b).await.unwrap();
        }
        let holds: Vec<i64> =
            sqlx::query_scalar("SELECT hold_ms FROM approvals WHERE id IN ('ap_once', 'ap_10m') ORDER BY id")
                .fetch_all(db)
                .await
                .unwrap();
        assert_eq!(holds, [600_000, crate::policy::ONCE]);
        // A token is its owner's by person ID: one whose owner has gone is refused even though an admin with the same
        // handle is there (handles stay reserved after someone leaves, and IDs make sure).
        crate::people::member_remove(db, DEFAULT_TENANT, "sam", "admin").await.unwrap();
        let gone = db::add_scoped_token(db, DEFAULT_TENANT, "old", "approve", Some(&sam), None).await.unwrap();
        let by_handle =
            db::add_scoped_token(db, DEFAULT_TENANT, "handle", "approve", Some("person:kim"), None).await.unwrap();
        pending(&app, "ap_tool", "use_tool", "tool:browser@laptop").await;
        let e =
            post_approval(State(app.clone()), bearer(&by_handle), axum::extract::Path("ap_tool".into()), body(true))
                .await
                .unwrap_err();
        assert!(e.1.contains("isn't a member"), "an owner is a person ID, never a handle: {}", e.1);
        let h = bearer(&gone);
        let e = post_approval(State(app.clone()), h.clone(), axum::extract::Path("ap_tool".into()), body(true))
            .await
            .unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN);
        assert!(e.1.contains("isn't a member"), "{}", e.1);
    }

    fn event(channel: &str, subject: &str, n: u32) -> fleetlayer_protocol::ext::Event {
        fleetlayer_protocol::ext::Event {
            channel: channel.into(),
            kind: format!("{channel}.thing"),
            subject: Some(subject.into()),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: format!("event {n}"),
            body: json!({"n": n}),
        }
    }

    fn after(after: &str, channel: Option<&str>, wait: Option<u64>) -> Query<EventsQuery> {
        Query(EventsQuery {
            after: Some(after.into()),
            channel: channel.map(str::to_string),
            subject: None,
            limit: None,
            wait,
        })
    }

    #[tokio::test]
    async fn a_service_reads_events_with_a_cursor_and_waits_for_the_next() {
        let app = app().await;
        let read = db::add_token(&app.db, DEFAULT_TENANT, "deck", "read").await.unwrap();
        let h = bearer(&read);
        let send = db::add_token(&app.db, DEFAULT_TENANT, "sender", "send").await.unwrap();
        let e = get_events(State(app.clone()), bearer(&send), after("0", None, None)).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "a send token doesn't read events");
        for n in 1..=3 {
            crate::route::publish(&app, DEFAULT_TENANT, event(if n == 2 { "ci" } else { "alerts" }, "x", n), "test")
                .await
                .unwrap();
        }
        // From the start: oldest first, with bodies, and the cursor.
        let v = get_events(State(app.clone()), h.clone(), after("0", None, None)).await.unwrap().0;
        let ns: Vec<_> = v["events"].as_array().unwrap().iter().map(|e| e["body"]["n"].clone()).collect();
        assert_eq!(ns, vec![json!(1), json!(2), json!(3)]);
        let next = v["next"].as_i64().unwrap();
        // One channel; a cursor past what matched.
        let v = get_events(State(app.clone()), h.clone(), after("0", Some("ci, other"), None)).await.unwrap().0;
        assert_eq!(v["events"].as_array().unwrap().len(), 1);
        let v = get_events(State(app.clone()), h.clone(), after(&next.to_string(), Some("ci"), None)).await.unwrap().0;
        assert_eq!((v["events"].as_array().unwrap().len(), v["next"].as_i64()), (0, Some(next)));
        // latest: nothing, and the newest ID.
        let v = get_events(State(app.clone()), h.clone(), after("latest", None, None)).await.unwrap().0;
        assert_eq!((v["events"].as_array().unwrap().len(), v["next"].as_i64()), (0, Some(next)));
        assert_eq!(
            get_events(State(app.clone()), h.clone(), after("x", None, None)).await.unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        // A long-poll answers as soon as a matching event arrives, skipping one that doesn't match.
        let waiting = {
            let (app, h) = (app.clone(), h.clone());
            tokio::spawn(async move { get_events(State(app), h, after(&next.to_string(), Some("ci"), Some(30))).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        crate::route::publish(&app, DEFAULT_TENANT, event("alerts", "x", 4), "test").await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished(), "an event on another channel doesn't answer it");
        crate::route::publish(&app, DEFAULT_TENANT, event("ci", "x", 5), "test").await.unwrap();
        let v = tokio::time::timeout(Duration::from_secs(5), waiting).await.unwrap().unwrap().unwrap().0;
        assert_eq!(v["events"][0]["body"]["n"], json!(5));
        // A wait that times out answers empty, with the cursor moved past what didn't match.
        let started = std::time::Instant::now();
        let v = get_events(State(app.clone()), h, after(&v["next"].to_string(), Some("nothing"), Some(1))).await;
        assert!(started.elapsed() >= Duration::from_millis(900));
        assert_eq!(v.unwrap().0["events"].as_array().unwrap().len(), 0);
    }
}
