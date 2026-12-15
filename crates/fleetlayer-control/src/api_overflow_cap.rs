//! `/v1/usage/overflow-cap` (sc-12809): the overflow account's daily cap, for the dashboard's Usage page. Only the
//! tenant's admins see it (it shows what the account spent, which other people's views leave out) and change it. Raising it, or turning it off, through a signed-in
//! browser needs the person's passkey from the last ten minutes, so a browser left open can't raise spending; lowering
//! it doesn't. Agents change it with `fleetlayer usage cap` instead (`overflow_cap::set_by_agent`).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde_json::json;

use crate::App;
use crate::api::{ApiResult, Scope, Speak, acting_person_by, internal, scope_of};
use crate::db::DEFAULT_TENANT;
use crate::overflow_cap;

/// The routes, merged into the control plane's API.
pub fn routes() -> axum::Router<Arc<App>> {
    use axum::routing::get;
    axum::Router::new().route("/v1/usage/overflow-cap", get(show).post(set))
}

const REFUSED: Speak = Speak::Refused("a page's chat doesn't change the overflow account's cap");

/// Who's asking: as the change is recorded, their person ID (for their passkey; none for the admin token), and
/// whether they're one of the tenant's admins.
struct Caller {
    by: String,
    id: Option<String>,
    admin: bool,
}

async fn caller(app: &App, headers: &HeaderMap, what: &str) -> Result<Caller, (StatusCode, String)> {
    if matches!(scope_of(app, headers).await, Some(Scope::Admin)) {
        return Ok(Caller { by: "admin token".into(), id: None, admin: true });
    }
    let (_, who, id) = acting_person_by(app, headers, what, "usage/overflow-cap", REFUSED).await?;
    let handle = who.strip_prefix("person:").unwrap_or(&who).to_string();
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let admin = fleet.tenant(DEFAULT_TENANT).and_then(|t| t.people.get(&handle)).is_some_and(|p| p.role == "admin");
    Ok(Caller { by: who, id: Some(id), admin })
}

/// `GET /v1/usage/overflow-cap`: `{cap, from, setBy, setAt, accounts, admin}` (`overflow_cap::shown`), for admins.
pub async fn show(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let c = caller(&app, &headers, "reads the overflow account's cap").await?;
    if !c.admin {
        return Err((StatusCode::FORBIDDEN, "only the organisation's admins see the overflow account's cap".into()));
    }
    let mut v = overflow_cap::shown(&app, DEFAULT_TENANT).await.map_err(internal)?;
    v["admin"] = json!(c.admin);
    Ok(Json(v))
}

#[derive(serde::Deserialize)]
pub struct Set {
    /// The cap per 24 hours, in the account's currency; null turns it off. Required, so leaving it out never does.
    amount: Option<f64>,
}

/// `POST /v1/usage/overflow-cap` `{amount}` (null for no cap): the tenant's admins only.
pub async fn set(State(app): State<Arc<App>>, headers: HeaderMap, Json(raw): Json<serde_json::Value>) -> ApiResult {
    let c = caller(&app, &headers, "changes the overflow account's cap").await?;
    if !c.admin {
        return Err((StatusCode::FORBIDDEN, "only the organisation's admins change the overflow account's cap".into()));
    }
    if raw.get("amount").is_none() {
        return Err((StatusCode::BAD_REQUEST, "amount: an amount per 24 hours, or null for no cap".into()));
    }
    let b: Set = serde_json::from_value(raw).map_err(|e| (StatusCode::BAD_REQUEST, format!("{e}")))?;
    if let Some(a) = b.amount {
        overflow_cap::valid_amount(a).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    }
    let before = overflow_cap::limit(&app, DEFAULT_TENANT).await.map_err(internal)?;
    let raise = match (before, b.amount) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(was), Some(a)) => a > was,
    };
    // More of the person's money: their passkey from the last ten minutes, as changing people needs. The admin token
    // has none.
    if raise && let Some(id) = &c.id {
        use crate::people::PasskeyUse;
        let sid = crate::api::acting_sid(&app, &headers).await?;
        let why = match crate::people::passkey_fresh(&app.db, id, sid.as_deref()).await.map_err(internal)? {
            PasskeyUse::Fresh => None,
            PasskeyUse::Held => Some(format!("raising the cap needs your passkey: {}", crate::people::PASSKEY_HELD)),
            PasskeyUse::Stale => {
                Some("raising the cap needs your passkey from the last ten minutes: sign in again".into())
            }
            PasskeyUse::NotInSession => Some(format!(
                "raising the cap needs your passkey from the last ten minutes: {}",
                crate::people::PASSKEY_NOT_IN_SESSION
            )),
        };
        if let Some(why) = why {
            crate::api::audit_refusal(&app, &c.by, "usage/overflow-cap", why.clone()).await;
            return Err((StatusCode::FORBIDDEN, why));
        }
    }
    overflow_cap::set_limit(&app, DEFAULT_TENANT, b.amount, &c.by).await.map_err(internal)?;
    let mut v = overflow_cap::shown(&app, DEFAULT_TENANT).await.map_err(internal)?;
    v["admin"] = json!(c.admin);
    Ok(Json(v))
}
