//! `/v1/outside-agents` (sc-12803): a person's outside agents, for the dashboard and the phone app. A person sees and
//! manages the agents that act for them; the tenant's admins see and manage everyone's. Adding one or giving it a new
//! key answers with the key once: it's never stored or shown again. None of these widen anything: an outside agent
//! reaches nothing until a rule names it, and the rules stay the policy's.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};

use crate::App;
use crate::api::{ApiResult, Scope, Speak, acting_person_by, internal, scope_of};
use crate::db::DEFAULT_TENANT;
use crate::outside_agents::{self, OutsideAgent};

/// Who's asking: as changes are recorded, the person they are (`person:<handle>`, none for the admin token), and
/// whether they may manage every person's outside agents.
struct Caller {
    by: String,
    person: Option<String>,
    admin: bool,
}

const REFUSED: Speak = Speak::Refused("a page's chat doesn't manage outside agents");

async fn caller(app: &App, headers: &HeaderMap, what: &str) -> Result<Caller, (StatusCode, String)> {
    if matches!(scope_of(app, headers).await, Some(Scope::Admin)) {
        return Ok(Caller { by: "admin token".into(), person: None, admin: true });
    }
    let (_, who, _) = acting_person_by(app, headers, what, "outside-agents", REFUSED).await?;
    let handle = who.strip_prefix("person:").unwrap_or(&who).to_string();
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let admin = fleet.tenant(DEFAULT_TENANT).and_then(|t| t.people.get(&handle)).is_some_and(|p| p.role == "admin");
    Ok(Caller { by: who.clone(), person: Some(who), admin })
}

impl Caller {
    fn may_manage(&self, agent: &OutsideAgent) -> bool {
        self.admin || self.person.as_deref() == Some(agent.owner.as_str())
    }
}

/// The agent at `address` if the caller may manage it. Another person's agent answers as one that isn't there.
async fn mine(app: &App, c: &Caller, address: &str) -> Result<OutsideAgent, (StatusCode, String)> {
    match outside_agents::in_tenant(&app.db, DEFAULT_TENANT, address).await.map_err(internal)? {
        Some(a) if c.may_manage(&a) => Ok(a),
        _ => Err((StatusCode::NOT_FOUND, format!("you have no outside agent {address}"))),
    }
}

/// The allow rules that let `address` message someone: `{to, why?, until?}`, `to` empty for every session.
async fn may_message(app: &App, address: &str) -> Vec<Value> {
    let Ok(p) = app.authz.policy(&app.db, DEFAULT_TENANT).await else { return vec![] };
    p.file
        .allow
        .iter()
        .filter(|r| r.who.items().iter().any(|w| w.eq_ignore_ascii_case(address)))
        .filter(|r| r.can.items().iter().any(|c| c == "message" || c == "*"))
        .map(|r| json!({"to": r.to.as_ref().map(|t| t.items()).unwrap_or_default(), "why": r.why, "until": r.until}))
        .collect()
}

async fn shown(app: &App, a: &OutsideAgent) -> Value {
    let answers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outside_inbox WHERE agent_id = ?")
        .bind(&a.id)
        .fetch_one(&app.db)
        .await
        .unwrap_or(0);
    json!({
        "address": a.address(),
        "title": a.title,
        "owner": a.owner,
        "createdAt": a.created_at,
        "rotatedAt": a.rotated_at,
        "mayMessage": may_message(app, &a.address()).await,
        "answers": answers,
    })
}

/// `GET /v1/outside-agents`: `{agents, admin}`, the caller's own agents, or every person's for an admin.
pub async fn list(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let c = caller(&app, &headers, "lists outside agents").await?;
    let mut agents = vec![];
    for a in outside_agents::list(&app.db, DEFAULT_TENANT).await.map_err(internal)? {
        if c.may_manage(&a) {
            agents.push(shown(&app, &a).await);
        }
    }
    Ok(Json(json!({"agents": agents, "admin": c.admin})))
}

#[derive(serde::Deserialize)]
pub struct Add {
    /// `kiwi@muse`.
    address: String,
    #[serde(default)]
    title: Option<String>,
    /// `person:<handle>`, the person it acts for: an admin may name anyone, everybody else only themselves.
    #[serde(default)]
    owner: Option<String>,
}

/// `POST /v1/outside-agents` `{address, title?, owner?}`: `{agent, key}`. The key is shown here once.
pub async fn add(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<Add>) -> ApiResult {
    let c = caller(&app, &headers, "adds an outside agent").await?;
    let owner = match (b.owner, &c.person) {
        (Some(o), _) if c.admin => o,
        (Some(o), Some(me)) if &o == me => o,
        (Some(_), _) => return Err((StatusCode::FORBIDDEN, "you can add outside agents only for yourself".into())),
        (None, Some(me)) => me.clone(),
        (None, None) => return Err((StatusCode::BAD_REQUEST, "say whose agent it is: owner".into())),
    };
    let (agent, key) = outside_agents::add(&app.db, DEFAULT_TENANT, &b.address, &owner, b.title.as_deref(), &c.by)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({"agent": shown(&app, &agent).await, "key": key})))
}

/// `POST /v1/outside-agents/{address}/key`: `{key}`, a new key shown once. The old key stops working at once.
pub async fn rotate(State(app): State<Arc<App>>, headers: HeaderMap, Path(address): Path<String>) -> ApiResult {
    let c = caller(&app, &headers, "gives an outside agent a new key").await?;
    let a = mine(&app, &c, &address).await?;
    let key = outside_agents::rotate(&app.db, DEFAULT_TENANT, &a.address(), &c.by).await.map_err(internal)?;
    Ok(Json(json!({"key": key})))
}

/// `DELETE /v1/outside-agents/{address}`: removes it. Its key stops working, and its inbox goes with it.
pub async fn remove(State(app): State<Arc<App>>, headers: HeaderMap, Path(address): Path<String>) -> ApiResult {
    let c = caller(&app, &headers, "removes an outside agent").await?;
    let a = mine(&app, &c, &address).await?;
    outside_agents::remove(&app.db, DEFAULT_TENANT, &a.address(), &c.by).await.map_err(internal)?;
    Ok(Json(json!({"removed": a.address()})))
}

#[derive(serde::Deserialize, Default)]
pub struct After {
    #[serde(default)]
    after: i64,
}

/// `GET /v1/outside-agents/{address}/inbox?after=`: `{answers}`, as the agent reads them, oldest first.
pub async fn inbox(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(address): Path<String>,
    Query(q): Query<After>,
) -> ApiResult {
    let c = caller(&app, &headers, "reads an outside agent's inbox").await?;
    let a = mine(&app, &c, &address).await?;
    let answers = crate::outside_inbox::read(&app.db, &a.id, q.after).await.map_err(internal)?;
    Ok(Json(json!({"answers": answers})))
}

/// `DELETE /v1/outside-agents/{address}/inbox`: empties it, with `secure_delete` on. Audited.
pub async fn clear(State(app): State<Arc<App>>, headers: HeaderMap, Path(address): Path<String>) -> ApiResult {
    let c = caller(&app, &headers, "clears an outside agent's inbox").await?;
    let a = mine(&app, &c, &address).await?;
    let cleared = crate::outside_inbox::clear(&app.db, DEFAULT_TENANT, &a, &c.by).await.map_err(internal)?;
    Ok(Json(json!({"cleared": cleared})))
}

#[cfg(test)]
#[path = "api_outside_tests.rs"]
mod tests;
