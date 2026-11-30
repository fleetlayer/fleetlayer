//! Shares: one thing opened to one named person by someone who may share it, like sharing a document. For now only
//! pages (`page:<space>/<folder>`), and only `read`.
//!
//! - **Decided as `share`** on the page, for whoever shares it: a person (from their device, or a service acting for
//!   them with `Fleetlayer-Person`), or an agent (`fleetlayer pages share`), under the policy like any other verb.
//!   Fleetlayer's default `ask:` rules put an agent's share to its person; people are never asked.
//! - **A share fills only the gap no rule decides**: a person's `read` of that page that the policy refuses because
//!   nothing allows it (`Decided::unmatched`). A `deny`, an `only` list or a membership refusal still refuses.
//! - **It lasts while its sharer may still share the page**, checked at every decision, and until it ends or expires.
//! - **Kept by person ID**, never by handle, so a handle someone gets later never inherits a share. Each share and each
//!   end is in the audit log.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::{new_id, now_ms};
use crate::directory::Tenant;
use crate::policy::{Compiled, Scope};

/// The only verb a share gives.
pub const VERB: &str = "read";

/// The longest a share may be given for: a year.
pub const MAX_MS: i64 = 366 * 24 * 3600 * 1000;

/// One share, as kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub id: String,
    pub person: String,
    pub target: String,
    /// A person's ID, or an agent (`<tab>@<node>`).
    pub by: String,
    pub at: i64,
    pub until: Option<i64>,
}

/// What a target a share may open looks like: `page:<space>/<folder>`, each a lower-case name.
pub fn shareable(target: &str) -> bool {
    let Some(rest) = target.strip_prefix("page:") else { return false };
    let Some((space, folder)) = rest.split_once('/') else { return false };
    crate::pages::valid_name(space) && crate::pages::valid_name(folder)
}

/// The name a sharer goes by in decisions: `person:<handle>` for a person still in the tenant, an agent as it is.
/// None for a person who's left: their shares stop.
fn sharer_name(tenant: &Tenant, by: &str) -> Option<String> {
    if crate::directory::is_agent_side(by) {
        return Some(by.to_string());
    }
    tenant.handles.get(by).map(|h| format!("person:{h}"))
}

fn row(r: &sqlx::sqlite::SqliteRow) -> Share {
    Share {
        id: r.get("id"),
        person: r.get("person"),
        target: r.get("target"),
        by: r.get("by"),
        at: r.get("created_at"),
        until: r.get("until"),
    }
}

/// A share that hasn't ended or expired (binds the time now).
macro_rules! live {
    () => {
        "ended_at IS NULL AND (until IS NULL OR until > ?)"
    };
}

/// The live shares of `target` in `tenant`.
pub async fn of_target(app: &App, tenant: &str, target: &str) -> anyhow::Result<Vec<Share>> {
    let rows = sqlx::query(concat!(
        "SELECT * FROM shares WHERE tenant = ? AND target = ? AND ",
        live!(),
        " ORDER BY created_at"
    ))
    .bind(tenant)
    .bind(target)
    .bind(now_ms())
    .fetch_all(&app.db)
    .await?;
    Ok(rows.iter().map(row).collect())
}

/// The live shares to a person (their ID).
pub async fn to_person(app: &App, tenant: &str, person: &str) -> anyhow::Result<Vec<Share>> {
    let rows = sqlx::query(concat!(
        "SELECT * FROM shares WHERE tenant = ? AND person = ? AND ",
        live!(),
        " ORDER BY created_at DESC"
    ))
    .bind(tenant)
    .bind(person)
    .bind(now_ms())
    .fetch_all(&app.db)
    .await?;
    Ok(rows.iter().map(row).collect())
}

/// Every live share in a tenant (`ended`: the ended ones too), newest first (`fleetlayer-control shares list`).
pub async fn all(db: &crate::db::Db, tenant: &str, ended: bool) -> anyhow::Result<Vec<(Share, Option<i64>)>> {
    let rows = if ended {
        sqlx::query("SELECT * FROM shares WHERE tenant = ? ORDER BY created_at DESC").bind(tenant).fetch_all(db).await?
    } else {
        sqlx::query(concat!("SELECT * FROM shares WHERE tenant = ? AND ", live!(), " ORDER BY created_at DESC"))
            .bind(tenant)
            .bind(now_ms())
            .fetch_all(db)
            .await?
    };
    Ok(rows.iter().map(|r| (row(r), r.get::<Option<i64>, _>("ended_at"))).collect())
}

async fn by_id(app: &App, tenant: &str, id: &str) -> anyhow::Result<Option<Share>> {
    let r = sqlx::query(concat!("SELECT * FROM shares WHERE tenant = ? AND id = ? AND ", live!(), ""))
        .bind(tenant)
        .bind(id)
        .bind(now_ms())
        .fetch_optional(&app.db)
        .await?;
    Ok(r.as_ref().map(row))
}

/// Whether a share opens `who`'s `verb` of `target`, which `p` refused only because no rule allows it: the reason to
/// record when it does. Only a person's `read` of a page; the sharer must still be allowed to `share` it.
pub async fn opens(
    app: &App,
    p: &Compiled,
    scope: Scope<'_>,
    (who, verb, target): (&str, &str, &str),
) -> anyhow::Result<Option<String>> {
    if verb != VERB || !shareable(target) {
        return Ok(None);
    }
    let Some(handle) = who.strip_prefix("person:") else { return Ok(None) };
    let Some(person) = scope.tenant.people.get(handle) else { return Ok(None) };
    let rows = sqlx::query(concat!(
        "SELECT * FROM shares WHERE tenant = ? AND person = ? AND target = ? AND verb = ? AND ",
        live!(),
        ""
    ))
    .bind(&scope.tenant.id)
    .bind(&person.id)
    .bind(target)
    .bind(VERB)
    .bind(now_ms())
    .fetch_all(&app.db)
    .await?;
    for s in rows.iter().map(row) {
        let Some(sharer) = sharer_name(scope.tenant, &s.by) else { continue };
        if p.decide_in(Some(scope), &sharer, "share", target, false)?.allowed {
            return Ok(Some(format!("shared with them by {sharer} (share {})", s.id)));
        }
    }
    Ok(None)
}

/// What sharing came to.
pub enum Shared {
    Done(Share),
    /// Waiting for the sharer's person to approve it: the request's ID and the reason.
    Pending(String, String),
}

/// `by` (a person's ID, or an agent) opens `target` to the person with `handle`, until `until` (ms) or for good.
/// Decided and audited as `by`'s `share`; a live share of the same page to the same person is extended instead.
pub async fn create(
    app: &App,
    tenant: &str,
    by: &str,
    handle: &str,
    target: &str,
    until: Option<i64>,
    why: Option<&str>,
) -> Result<Shared, RpcError> {
    if !shareable(target) {
        return Err(RpcError::invalid_params(format!(
            "{target} can't be shared: only a page, page:<space>/<folder>, can be opened to a person"
        )));
    }
    let now = now_ms();
    if let Some(u) = until {
        if u <= now {
            return Err(RpcError::invalid_params("that time has already passed"));
        }
        if u - now > MAX_MS {
            return Err(RpcError::invalid_params("a share lasts a year at most"));
        }
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let t = fleet.tenant(tenant).ok_or_else(|| RpcError::no_such("no such tenant", vec![]))?;
    let handle = handle.trim().trim_start_matches("person:").trim_start_matches('@');
    let Some(person) = t.people.get(handle).filter(|p| p.role != crate::people::AUTOMATION) else {
        return Err(RpcError::refused(format!("nobody here is called {handle}")));
    };
    let sharer = sharer_name(t, by).ok_or_else(|| RpcError::refused("only a member of the tenant shares"))?;
    if person.id == by {
        return Err(RpcError::refused("that's you: a page is yours to read already"));
    }
    let what = format!("open {target} to person:{handle}");
    let why = match why.map(str::trim).filter(|w| !w.is_empty()) {
        Some(w) => format!("{what}: {w}"),
        None => what.clone(),
    };
    let out = crate::authz::check_names(app, tenant, &sharer, "share", &[target.to_string()], None, Some(&why)).await?;
    if let Some(id) = out.pending {
        let reason = out.refusal.map(|e| e.message).unwrap_or_default();
        return Ok(Shared::Pending(id, reason));
    }
    if let Some(e) = out.refusal {
        return Err(e);
    }
    let existing = sqlx::query(concat!(
        "SELECT id FROM shares WHERE tenant = ? AND person = ? AND target = ? AND verb = ? AND ",
        live!(),
        ""
    ))
    .bind(&t.id)
    .bind(&person.id)
    .bind(target)
    .bind(VERB)
    .bind(now)
    .fetch_optional(&app.db)
    .await
    .map_err(RpcError::internal)?;
    let id = match existing {
        Some(r) => {
            let id: String = r.get(0);
            sqlx::query("UPDATE shares SET until = ?, by = ?, why = ? WHERE id = ?")
                .bind(until)
                .bind(by)
                .bind(&why)
                .bind(&id)
                .execute(&app.db)
                .await
                .map_err(RpcError::internal)?;
            id
        }
        None => {
            let id = format!("sh_{}", new_id());
            sqlx::query(
                "INSERT INTO shares (id, tenant, person, verb, target, by, why, created_at, until)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&t.id)
            .bind(&person.id)
            .bind(VERB)
            .bind(target)
            .bind(by)
            .bind(&why)
            .bind(now)
            .bind(until)
            .execute(&app.db)
            .await
            .map_err(RpcError::internal)?;
            id
        }
    };
    let s = by_id(app, &t.id, &id).await.map_err(RpcError::internal)?.ok_or_else(|| RpcError::internal("lost"))?;
    let shared = crate::audit::Entry {
        decision: "allowed".into(),
        subject: sharer.clone(),
        verb: "share".into(),
        target: target.into(),
        reason: format!("share {id}: opened to person:{handle}{}", until_text(until)),
    };
    app.audit.record(&app.db, &t.id, shared).await.map_err(RpcError::internal)?;
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "share.created".into(),
        subject: Some(format!("{sharer} -> person:{handle}")),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: format!("{sharer} opened {target} to person:{handle}"),
        body: json!({"id": id, "to": target, "with": format!("person:{handle}"), "by": sharer, "until": until}),
    };
    let _ = crate::route::publish(app, &t.id, e, "fleetlayer shares").await;
    Ok(Shared::Done(s))
}

fn until_text(until: Option<i64>) -> String {
    match until.and_then(|u| jiff::Timestamp::from_millisecond(u).ok()) {
        Some(t) => format!(" until {t}"),
        None => String::new(),
    }
}

/// Who may end a share: its sharer, the person it opened the page to, anyone who may share the page now, or an admin
/// (`actor` None: the admin CLI).
pub async fn end(app: &App, tenant: &str, actor: Option<&str>, id: &str) -> Result<Share, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let t = fleet.tenant(tenant).ok_or_else(|| RpcError::no_such("no such tenant", vec![]))?;
    let Some(s) = by_id(app, &t.id, id).await.map_err(RpcError::internal)? else {
        return Err(RpcError::no_such(&format!("no share {id}, or it has ended"), vec![]));
    };
    let who = match actor {
        None => "admin".to_string(),
        Some(a) => {
            let name =
                sharer_name(t, a).ok_or_else(|| RpcError::refused("only a member of the tenant ends a share"))?;
            let own = a == s.by || a == s.person;
            if !own {
                let out =
                    crate::authz::check_names(app, &t.id, &name, "share", std::slice::from_ref(&s.target), None, None)
                        .await?;
                if let Some(e) = out.refusal {
                    return Err(e);
                }
            }
            name
        }
    };
    sqlx::query("UPDATE shares SET ended_at = ?, ended_by = ? WHERE id = ? AND ended_at IS NULL")
        .bind(now_ms())
        .bind(&who)
        .bind(id)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
    let handle = t.handles.get(&s.person).map_or_else(|| s.person.clone(), |h| format!("person:{h}"));
    let entry = crate::audit::Entry {
        decision: "allowed".into(),
        subject: who,
        verb: "share".into(),
        target: s.target.clone(),
        reason: format!("share {id} ended: {} no longer opened to {handle}", s.target),
    };
    app.audit.record(&app.db, &t.id, entry).await.map_err(RpcError::internal)?;
    Ok(s)
}

/// An admin ends a share from the command line (`fleetlayer-control shares remove`), recorded through the audit outbox.
pub async fn remove(db: &crate::db::Db, tenant: &str, id: &str, actor: &str) -> anyhow::Result<bool> {
    let r =
        sqlx::query("UPDATE shares SET ended_at = ?, ended_by = ? WHERE tenant = ? AND id = ? AND ended_at IS NULL")
            .bind(now_ms())
            .bind(actor)
            .bind(tenant)
            .bind(id)
            .execute(db)
            .await?;
    if r.rows_affected() == 0 {
        return Ok(false);
    }
    let target: String = sqlx::query_scalar("SELECT target FROM shares WHERE id = ?").bind(id).fetch_one(db).await?;
    crate::people::log(db, tenant, actor, "share", &target, &format!("share {id} ended by an admin")).await?;
    Ok(true)
}

/// A share for people and agents to read: who it's with by handle and name, who shared it, when, until when.
pub async fn json_of(app: &App, tenant: &Tenant, s: &Share) -> Value {
    let names = crate::people::people(&app.db).await.unwrap_or_default();
    let name = |id: &str| names.iter().find(|p| p.id == id).map(|p| p.display_name.clone()).unwrap_or_default();
    let ts = |ms: i64| jiff::Timestamp::from_millisecond(ms).ok().map(|t| t.to_string());
    json!({
        "id": s.id,
        "to": s.target,
        "with": {"id": s.person, "handle": tenant.handles.get(&s.person), "name": name(&s.person)},
        "by": sharer_name(tenant, &s.by).unwrap_or_else(|| s.by.clone()),
        "at": ts(s.at),
        "until": s.until.and_then(ts),
    })
}

async fn list_json(app: &App, tenant: &Tenant, shares: &[Share]) -> Vec<Value> {
    let mut out = vec![];
    for s in shares {
        out.push(json_of(app, tenant, s).await);
    }
    out
}

/// Whether `who` may share `target` now, only looking (no approval filed, nothing recorded).
async fn may_share(app: &App, tenant: &str, who: &str, target: &str) -> bool {
    !matches!(crate::authz::dry(app, tenant, who, "share", target).await, crate::authz::Dry::Denied)
}

// ------------------------------------------------------------ from a session (`fleetlayer pages share`)

/// `link/pages_share` from `node`: the calling session (`<caller>@<node>`) shares, stops sharing or lists.
pub async fn from_session(
    app: &App,
    tenant: &str,
    node: &str,
    req: fleetlayer_protocol::link::PagesShare,
) -> Result<Value, RpcError> {
    let caller = req.caller.trim();
    if caller.is_empty() || caller.contains('@') {
        return Err(RpcError::invalid_params("caller: the session's tab name, or - for a shell"));
    }
    let who = format!("{caller}@{node}");
    if !shareable(&req.to) {
        return Err(RpcError::invalid_params(format!("{}: say the page as <space>/<folder>", req.to)));
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let t = fleet.tenant(tenant).ok_or_else(|| RpcError::no_such("no such tenant", vec![]))?;
    let with = || req.with.as_deref().ok_or_else(|| RpcError::invalid_params("say whom: --with <handle>"));
    match req.action.as_str() {
        "add" => {
            let until = parse_until(req.until.as_deref())?;
            match create(app, tenant, &who, with()?, &req.to, until, req.justification.as_deref()).await? {
                Shared::Done(s) => Ok(json!({"share": json_of(app, t, &s).await})),
                Shared::Pending(id, reason) => Ok(json!({"pending": id, "reason": reason})),
            }
        }
        "remove" => {
            let handle = with()?.trim().trim_start_matches("person:").trim_start_matches('@').to_string();
            let person =
                t.people.get(&handle).ok_or_else(|| RpcError::refused(format!("nobody here is called {handle}")))?;
            let live = of_target(app, tenant, &req.to).await.map_err(RpcError::internal)?;
            let s = live
                .into_iter()
                .find(|s| s.person == person.id)
                .ok_or_else(|| RpcError::no_such(&format!("{} isn't shared with person:{handle}", req.to), vec![]))?;
            end(app, tenant, Some(&who), &s.id).await?;
            Ok(json!({"ended": true}))
        }
        "list" => {
            if !may_share(app, tenant, &who, &req.to).await {
                return Err(RpcError::refused(format!("{who} may not share {}, so it can't list its shares", req.to)));
            }
            let live = of_target(app, tenant, &req.to).await.map_err(RpcError::internal)?;
            Ok(json!({"shares": list_json(app, t, &live).await}))
        }
        other => Err(RpcError::invalid_params(format!("action {other}: add, remove or list"))),
    }
}

// ------------------------------------------------------------ the HTTP API, as a person

type ApiResult = Result<Json<Value>, (StatusCode, String)>;

fn status(e: RpcError) -> (StatusCode, String) {
    crate::api::rpc_status(e)
}

fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

async fn tenant_of(app: &App, tenant: &str) -> Result<Arc<crate::directory::Fleet>, (StatusCode, String)> {
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    if fleet.tenant(tenant).is_none() {
        return Err((StatusCode::NOT_FOUND, "no tenant".into()));
    }
    Ok(fleet)
}

#[derive(Debug, serde::Deserialize)]
pub struct SharesQuery {
    /// `page:<space>/<folder>`: that page's shares.
    to: Option<String>,
    /// `me`: the shares to the person asking.
    with: Option<String>,
}

/// `GET /v1/shares?to=page:<space>/<folder>` (that page's shares, all of them for someone who may share it, else only
/// their own) or `?with=me` (the pages shared with the person asking). As a person: their device, or a delegate or
/// speak token naming them in `Fleetlayer-Person`.
pub async fn get(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<SharesQuery>) -> ApiResult {
    let target = q.to.as_deref().unwrap_or_default();
    let (tenant, who, person) = crate::api::acting_person(&app, &headers, "reads shares", target).await?;
    let fleet = tenant_of(&app, &tenant).await?;
    let t = fleet.tenant(&tenant).expect("checked");
    if q.with.as_deref() == Some("me") {
        let mine = to_person(&app, &tenant, &person).await.map_err(internal)?;
        return Ok(Json(json!({"shares": list_json(&app, t, &mine).await})));
    }
    if !shareable(target) {
        return Err((StatusCode::BAD_REQUEST, "ask with ?to=page:<space>/<folder> or ?with=me".into()));
    }
    let all = of_target(&app, &tenant, target).await.map_err(internal)?;
    let may = may_share(&app, &tenant, &who, target).await;
    let shown: Vec<Share> = all.into_iter().filter(|s| may || s.person == person).collect();
    Ok(Json(json!({"shares": list_json(&app, t, &shown).await, "may_share": may})))
}

#[derive(Debug, serde::Deserialize)]
pub struct PostShare {
    to: String,
    /// The person's handle.
    with: String,
    /// RFC 3339; none: until it's ended.
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    why: Option<String>,
}

fn parse_until(u: Option<&str>) -> Result<Option<i64>, RpcError> {
    match u.map(str::trim).filter(|u| !u.is_empty()) {
        None => Ok(None),
        Some(u) => u
            .parse::<jiff::Timestamp>()
            .map(|t| Some(t.as_millisecond()))
            .map_err(|e| RpcError::invalid_params(format!("until {u:?}: {e}"))),
    }
}

/// `POST /v1/shares {to, with, until?, why?}`: the person opens a page to another, decided as their `share`. Answers
/// `{share}`, or `{pending, reason}` while it waits for an approval.
pub async fn post(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<PostShare>) -> ApiResult {
    let (tenant, _who, person) = crate::api::acting_person(&app, &headers, "shares a page", &b.to).await?;
    let until = parse_until(b.until.as_deref()).map_err(status)?;
    match create(&app, &tenant, &person, &b.with, &b.to, until, b.why.as_deref()).await.map_err(status)? {
        Shared::Done(s) => {
            let fleet = tenant_of(&app, &tenant).await?;
            Ok(Json(json!({"share": json_of(&app, fleet.tenant(&tenant).expect("checked"), &s).await})))
        }
        Shared::Pending(id, reason) => Ok(Json(json!({"pending": id, "reason": reason}))),
    }
}

/// `POST /v1/shares/<id>/end`: the sharer, the person it's shared with, or someone who may share the page ends it.
pub async fn post_end(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let (tenant, _who, person) = crate::api::acting_person(&app, &headers, "ends a share", &id).await?;
    end(&app, &tenant, Some(&person), &id).await.map_err(status)?;
    Ok(Json(json!({"ended": true})))
}

#[derive(Debug, serde::Deserialize)]
pub struct PeopleQuery {
    to: String,
}

/// `GET /v1/shares/people?to=page:<space>/<folder>`: whom the person may open that page to (the tenant's people who
/// sign in, but them), for the Share pane's suggestions. Empty unless they may share it.
pub async fn get_people(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<PeopleQuery>) -> ApiResult {
    let (tenant, who, person) = crate::api::acting_person(&app, &headers, "lists people to share with", &q.to).await?;
    if !shareable(&q.to) || !may_share(&app, &tenant, &who, &q.to).await {
        return Ok(Json(json!({"people": []})));
    }
    let fleet = tenant_of(&app, &tenant).await?;
    let t = fleet.tenant(&tenant).expect("checked");
    let names = crate::people::people(&app.db).await.map_err(internal)?;
    let people: Vec<Value> = t
        .people
        .iter()
        .filter(|(_, p)| p.id != person && p.role != crate::people::AUTOMATION)
        .filter(|(_, p)| names.iter().any(|n| n.id == p.id && n.sign_in))
        .map(|(h, p)| {
            let name = names.iter().find(|n| n.id == p.id).map(|n| n.display_name.clone()).unwrap_or_default();
            json!({"handle": h, "name": name})
        })
        .collect();
    Ok(Json(json!({"people": people})))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::people::{self, NewInvite, Redeemer};

    async fn app() -> App {
        App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: None,
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        }
    }

    async fn join(app: &App, handle: &str, role: &str) -> String {
        let i = NewInvite { handle, role, teams: &[], person: None };
        let code = people::invite(&app.db, "default", i, "admin").await.unwrap();
        people::invite_redeem(&app.db, &code, Redeemer::New { display_name: handle }).await.unwrap().person
    }

    const PAGE: &str = "page:nathan/2026-12-01-qa";

    const POLICY: &str = "version: 2\ndefault: deny\nask: []\nowners:\n  \"page:nathan/*\": person:nathan\n";

    async fn reads(app: &App, who: &str, target: &str) -> bool {
        crate::authz::check(app, "default", who, "read", target).await.is_ok()
    }

    /// Nathan and David; Nathan owns the space `nathan`.
    async fn example() -> (App, String, String) {
        let app = app().await;
        let nathan = join(&app, "nathan", "admin").await;
        let david = join(&app, "david", "member").await;
        crate::authz::store(&app.db, "default", POLICY).await.unwrap();
        (app, nathan, david)
    }

    fn done(s: Shared) -> Share {
        match s {
            Shared::Done(s) => s,
            Shared::Pending(id, r) => panic!("waiting on {id}: {r}"),
        }
    }

    /// A share opens one page to one person, for reading, and nothing else: not the space, not another page, not
    /// writing. Each share is in the audit log.
    #[tokio::test]
    async fn a_share_opens_one_page_to_one_person_for_reading() {
        let (app, nathan, _) = example().await;
        assert!(!reads(&app, "person:david", PAGE).await);
        let s = done(create(&app, "default", &nathan, "david", PAGE, None, Some("the QA results")).await.unwrap());
        assert!(reads(&app, "person:david", PAGE).await);
        assert!(!reads(&app, "person:david", "page:nathan/*").await, "the space list stays closed");
        assert!(!reads(&app, "person:david", "page:nathan/2026-12-02-other").await);
        assert!(crate::authz::check(&app, "default", "person:david", "write", PAGE).await.is_err());
        // Sharing again extends the same share.
        let again = done(create(&app, "default", &nathan, "@david", PAGE, None, None).await.unwrap());
        assert_eq!(again.id, s.id);
        let log: Vec<String> = sqlx::query_scalar("SELECT reason FROM audit_log WHERE verb = 'share' ORDER BY seq")
            .fetch_all(&app.db)
            .await
            .unwrap();
        assert!(log.iter().any(|r| r.contains(&format!("share {}: opened to person:david", s.id))), "{log:?}");
        // Ended: closed again.
        end(&app, "default", Some(&nathan), &s.id).await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await);
    }

    /// A share fills only the gap no rule decides: a deny rule still refuses.
    #[tokio::test]
    async fn a_deny_rule_beats_a_share() {
        let (app, nathan, _) = example().await;
        done(create(&app, "default", &nathan, "david", PAGE, None, None).await.unwrap());
        let denied = format!("{POLICY}deny:\n  - {{ who: person:david, can: read, to: \"page:nathan/*\" }}\n");
        crate::authz::store(&app.db, "default", &denied).await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await);
    }

    /// A share lasts only while its sharer may still share the page, and until it expires.
    #[tokio::test]
    async fn a_share_ends_with_its_sharers_right_and_its_expiry() {
        let (app, nathan, _) = example().await;
        let s = done(create(&app, "default", &nathan, "david", PAGE, None, None).await.unwrap());
        crate::authz::store(&app.db, "default", "version: 2\ndefault: deny\nask: []\n").await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await, "Nathan no longer owns the space");
        crate::authz::store(&app.db, "default", POLICY).await.unwrap();
        assert!(reads(&app, "person:david", PAGE).await);
        sqlx::query("UPDATE shares SET until = ? WHERE id = ?")
            .bind(now_ms() - 1)
            .bind(&s.id)
            .execute(&app.db)
            .await
            .unwrap();
        assert!(!reads(&app, "person:david", PAGE).await, "expired");
    }

    /// Only pages, only people of the tenant, never yourself; someone who may not share the page can't.
    #[tokio::test]
    async fn what_can_and_cant_be_shared() {
        let (app, nathan, david) = example().await;
        assert!(create(&app, "default", &nathan, "david", "service:hub", None, None).await.is_err());
        assert!(create(&app, "default", &nathan, "nobody", PAGE, None, None).await.is_err());
        assert!(create(&app, "default", &nathan, "nathan", PAGE, None, None).await.is_err());
        assert!(create(&app, "default", &david, "nathan", PAGE, None, None).await.is_err(), "David doesn't own it");
        let past = now_ms() - 1000;
        assert!(create(&app, "default", &nathan, "david", PAGE, Some(past), None).await.is_err());
    }

    /// An agent shares under its policy: Fleetlayer's default `ask:` rules put it to its person first, and a policy
    /// that asks nothing lets it share at once. Its share lasts while it may still share the page.
    #[tokio::test]
    async fn an_agent_shares_under_its_rules() {
        let (app, _, _) = example().await;
        crate::db::enrol(&app.db, "default", "laptop").await.unwrap();
        people::agent_admit(&app.db, "default", "qa@laptop", "admin").await.unwrap();
        let rule = "allow:\n  - { who: qa@laptop, can: [write, share], to: \"page:nathan/*\" }\n";
        let asking = format!("version: 2\ndefault: deny\nowners:\n  \"page:nathan/*\": person:nathan\n{rule}");
        crate::authz::store(&app.db, "default", &asking).await.unwrap();
        match create(&app, "default", "qa@laptop", "david", PAGE, None, Some("for David's review")).await.unwrap() {
            Shared::Pending(_, _) => {}
            Shared::Done(_) => panic!("the default asks the person first"),
        }
        crate::authz::store(&app.db, "default", &format!("{POLICY}{rule}")).await.unwrap();
        let s = done(create(&app, "default", "qa@laptop", "david", PAGE, None, None).await.unwrap());
        assert_eq!(s.by, "qa@laptop");
        assert!(reads(&app, "person:david", PAGE).await);
        let v = from_session(
            &app,
            "default",
            "laptop",
            fleetlayer_protocol::link::PagesShare {
                to: PAGE.into(),
                action: "list".into(),
                with: None,
                until: None,
                caller: "qa".into(),
                justification: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(v["shares"][0]["with"]["handle"], "david");
        crate::authz::store(&app.db, "default", POLICY).await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await, "the agent may no longer share it");
    }
}
