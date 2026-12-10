//! Each person's notification settings (sc-8618): per kind of notice on the `people` channel (`shared` for
//! `person.shared`, `mentioned` for `person.mentioned`), the routes they want it by (`slack`, `email`). The control plane
//! keeps them and puts the person's routes for the kind in each event (`routes`); every notifier delivers only when
//! its own route is listed.
//!
//! - **Theirs alone.** `GET` and `PUT /v1/me/notifications` answer only a person: their device's token, or a delegate
//!   token naming them in Fleetlayer-Person (the dashboard). Never an agent, a node or an admin token.
//! - **One route by default.** A person who never chose gets `routes: ["default"]`: the Slack plugin tells them, and
//!   the mail plugin emails only when Slack didn't (no Slack user for them, or a failure), so nobody hears of
//!   everything twice. Once they choose, they get exactly what they chose, an empty list meaning nothing.
//! - **Pages by email, off until they turn it on.** `pages` (sc-12226) isn't a notice: it's whether agents may email
//!   them a page (`fleetlayer pages email`). Its one route is `email`, and someone who never chose gets none, so an
//!   agent can't email anyone who hasn't said yes, themselves.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Map, Value, json};

use crate::App;
use crate::db::{DEFAULT_TENANT, Db, now_ms};

/// The kinds a person chooses routes for, and the event each one is.
pub const KINDS: &[(&str, &str)] =
    &[("shared", "person.shared"), ("mentioned", "person.mentioned"), ("pages", "page.email")];
/// The kind that says whether agents may email the person a page: `email` or nothing, nothing by default.
pub const PAGES: &str = "pages";
/// The routes there are.
pub const ROUTES: &[&str] = &["slack", "email"];
/// The routes of someone who never chose: one route, Slack where it reaches them, else email.
pub const DEFAULT: &str = "default";

type ApiResult = Result<Json<Value>, (StatusCode, String)>;

fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// The kind (`shared`, `mentioned`) of a `people` event's kind.
pub fn kind_of(event_kind: &str) -> Option<&'static str> {
    KINDS.iter().find(|(_, e)| *e == event_kind).map(|(k, _)| *k)
}

/// What a person chose for each kind, as kept: `kind → routes`; a kind they never chose is missing.
async fn chosen(db: &Db, tenant: &str, person: &str) -> anyhow::Result<Map<String, Value>> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT kind, routes FROM notification_routes WHERE tenant = ? AND person = ?")
            .bind(tenant)
            .bind(person)
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().filter_map(|(k, r)| Some((k, serde_json::from_str(&r).ok()?))).collect())
}

/// The routes a `people` event of `event_kind` for `person` (their ID) carries: what they chose, else `["default"]`.
/// A failure to read them falls back to the default, so a notice is never lost for want of a setting.
pub async fn routes_for(db: &Db, tenant: &str, person: &str, event_kind: &str) -> Vec<String> {
    let Some(kind) = kind_of(event_kind) else { return vec![DEFAULT.into()] };
    match chosen(db, tenant, person).await {
        Ok(c) => match c.get(kind).and_then(Value::as_array) {
            Some(r) => r.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            None => vec![DEFAULT.into()],
        },
        Err(e) => {
            tracing::warn!("reading {person}'s notification settings: {e:#}");
            vec![DEFAULT.into()]
        }
    }
}

/// Whether `person` (their ID) turned on pages by email. Not knowing is no.
pub async fn page_emails(db: &Db, tenant: &str, person: &str) -> bool {
    match chosen(db, tenant, person).await {
        Ok(c) => c.get(PAGES).and_then(Value::as_array).is_some_and(|r| r.iter().any(|v| v == "email")),
        Err(e) => {
            tracing::warn!("reading {person}'s notification settings: {e:#}");
            false
        }
    }
}

/// The person the request is from (their ID): their device's token, or a delegate token naming them.
pub(crate) async fn person(app: &App, headers: &HeaderMap) -> Result<String, (StatusCode, String)> {
    acting_for(
        app,
        headers,
        "notification settings are read and changed as their person: a device's token, or a delegate token naming them \
         in Fleetlayer-Person",
    )
    .await
}

/// The person a request acts for (their ID): their device's token, or a delegate token naming them in
/// Fleetlayer-Person. Anything else is refused with `refusal`.
pub(crate) async fn acting_for(app: &App, headers: &HeaderMap, refusal: &str) -> Result<String, (StatusCode, String)> {
    if let Some(d) = crate::devices::of(app, headers).await? {
        return Ok(d.person);
    }
    let refused = || (StatusCode::UNAUTHORIZED, refusal.to_string());
    if crate::api::scope_of(app, headers).await != Some(crate::api::Scope::Delegate) {
        return Err(refused());
    }
    let id = headers.get(crate::api::PERSON_HEADER).and_then(|v| v.to_str().ok()).filter(|p| !p.is_empty());
    let id = id.ok_or_else(refused)?;
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    match fleet.tenant(DEFAULT_TENANT).is_some_and(|t| t.handles.contains_key(id)) {
        true => Ok(id.to_string()),
        false => Err((StatusCode::FORBIDDEN, format!("{id} isn't a member of the tenant"))),
    }
}

/// The answer of both routes: per kind, the routes and whether they chose them.
async fn answer(app: &App, person: &str) -> ApiResult {
    let c = chosen(&app.db, DEFAULT_TENANT, person).await.map_err(internal)?;
    let mut kinds = Map::new();
    for (k, _) in KINDS {
        kinds.insert(
            (*k).into(),
            match c.get(*k) {
                Some(r) => json!({"chosen": true, "routes": r}),
                None if *k == PAGES => json!({"chosen": false, "routes": []}),
                None => json!({"chosen": false, "routes": [DEFAULT]}),
            },
        );
    }
    Ok(Json(json!({"kinds": kinds, "routes": ROUTES})))
}

/// `GET /v1/me/notifications`: `{kinds: {shared: {chosen, routes}, mentioned: {…}, pages: {…}}, routes: ["slack",
/// "email"]}`. A kind never chosen has `chosen: false` and `routes: ["default"]`; `pages` then has no routes (off).
pub async fn get(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let p = person(&app, &headers).await?;
    answer(&app, &p).await
}

/// One kind's new routes: None goes back to the default.
type Change = (&'static str, Option<Vec<&'static str>>);

fn kind_names() -> String {
    KINDS.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ")
}

/// Check a `PUT` body: `{kinds: {<kind>: [routes] | null}}`; null goes back to the default. Answers each kind's routes
/// (None: back to the default), deduplicated and in the order of [`ROUTES`].
fn checked(body: &Value) -> Result<Vec<Change>, String> {
    let kinds = body["kinds"].as_object().ok_or("send {kinds: {shared: [routes], mentioned: [routes]}}")?;
    let mut out = vec![];
    for (k, v) in kinds {
        let Some(kind) = KINDS.iter().map(|(k, _)| *k).find(|x| x == k) else {
            return Err(format!("{k:?} isn't a kind of notice: {}", kind_names()));
        };
        if v.is_null() {
            out.push((kind, None));
            continue;
        }
        let list = v.as_array().ok_or_else(|| format!("{kind}: a list of routes ({}), or null", ROUTES.join(", ")))?;
        for r in list {
            let name = r.as_str().unwrap_or_default();
            if !ROUTES.contains(&name) {
                return Err(format!("{kind}: {r} isn't a route: {}", ROUTES.join(", ")));
            }
            if kind == PAGES && name != "email" {
                return Err(format!("{kind}: pages go by email only"));
            }
        }
        let routes = ROUTES.iter().copied().filter(|r| list.iter().any(|x| x == r)).collect();
        out.push((kind, Some(routes)));
    }
    Ok(out)
}

/// `PUT /v1/me/notifications` `{kinds: {shared: ["email"], mentioned: null}}`: sets the kinds named (a list of routes,
/// `[]` for none, or null for the default) and keeps the rest. Answers as `GET` does.
pub async fn put(State(app): State<Arc<App>>, headers: HeaderMap, Json(body): Json<Value>) -> ApiResult {
    let p = person(&app, &headers).await?;
    let changes = checked(&body).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let mut tx = app.db.begin().await.map_err(internal)?;
    for (kind, routes) in changes {
        match routes {
            None => {
                sqlx::query("DELETE FROM notification_routes WHERE tenant = ? AND person = ? AND kind = ?")
                    .bind(DEFAULT_TENANT)
                    .bind(&p)
                    .bind(kind)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
            }
            Some(r) => {
                sqlx::query(
                    "INSERT INTO notification_routes (tenant, person, kind, routes, updated_at) VALUES (?, ?, ?, ?, ?)
                     ON CONFLICT (tenant, person, kind) DO UPDATE SET routes = excluded.routes,
                     updated_at = excluded.updated_at",
                )
                .bind(DEFAULT_TENANT)
                .bind(&p)
                .bind(kind)
                .bind(json!(r).to_string())
                .bind(now_ms())
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            }
        }
    }
    tx.commit().await.map_err(internal)?;
    tracing::info!(person = %p, "a person changed their notification settings");
    answer(&app, &p).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) async fn app() -> Arc<App> {
        Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    pub(crate) async fn join(app: &App, handle: &'static str) -> String {
        let i = crate::people::NewInvite { handle, role: "member", teams: &[], person: None };
        let code = crate::people::invite(&app.db, DEFAULT_TENANT, i, "admin").await.unwrap();
        crate::people::invite_redeem(&app.db, &code, crate::people::Redeemer::New { display_name: handle })
            .await
            .unwrap()
            .person
    }

    pub(crate) fn bearer(t: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {t}").parse().unwrap());
        h
    }

    /// Only the person reads and changes theirs: their device, or the dashboard's delegate token naming them. Never an
    /// agent's token, the admin's, a speak token, or a delegate token naming nobody.
    #[tokio::test]
    async fn settings_are_the_persons_own() {
        let app = app().await;
        let sam = join(&app, "sam").await;
        let alex = join(&app, "alex").await;
        let (_, device) =
            crate::devices::add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
        let delegate = crate::db::add_token(&app.db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let speak = crate::db::add_token(&app.db, DEFAULT_TENANT, "pages", "speak").await.unwrap();
        let admin = crate::db::add_token(&app.db, DEFAULT_TENANT, "ops", "admin").await.unwrap();
        let read = crate::db::add_token(&app.db, DEFAULT_TENANT, "agent", "read").await.unwrap();
        let mut as_alex = bearer(&delegate);
        as_alex.insert(crate::api::PERSON_HEADER, alex.parse().unwrap());

        // Never chose: the default, one route.
        let Json(v) = get(State(app.clone()), bearer(&device)).await.unwrap();
        assert_eq!(v["kinds"]["shared"], json!({"chosen": false, "routes": ["default"]}));
        assert_eq!(v["routes"], json!(["slack", "email"]));
        assert_eq!(routes_for(&app.db, DEFAULT_TENANT, &sam, "person.shared").await, ["default"]);

        let body = json!({"kinds": {"shared": ["email", "slack", "email"], "mentioned": []}});
        let Json(v) = put(State(app.clone()), bearer(&device), Json(body)).await.unwrap();
        assert_eq!(v["kinds"]["shared"], json!({"chosen": true, "routes": ["slack", "email"]}));
        assert_eq!(v["kinds"]["mentioned"], json!({"chosen": true, "routes": []}));
        assert_eq!(routes_for(&app.db, DEFAULT_TENANT, &sam, "person.shared").await, ["slack", "email"]);
        assert!(routes_for(&app.db, DEFAULT_TENANT, &sam, "person.mentioned").await.is_empty());

        // The dashboard, as Alex: Alex's own, never Sam's.
        let Json(v) = get(State(app.clone()), as_alex.clone()).await.unwrap();
        assert_eq!(v["kinds"]["shared"]["chosen"], false);
        let Json(v) =
            put(State(app.clone()), as_alex.clone(), Json(json!({"kinds": {"mentioned": ["email"]}}))).await.unwrap();
        assert_eq!(v["kinds"]["mentioned"]["routes"], json!(["email"]));
        assert_eq!(routes_for(&app.db, DEFAULT_TENANT, &alex, "person.mentioned").await, ["email"]);
        assert!(routes_for(&app.db, DEFAULT_TENANT, &sam, "person.mentioned").await.is_empty());

        // Back to the default with null; the other kind is kept.
        let _ = put(State(app.clone()), bearer(&device), Json(json!({"kinds": {"shared": null}}))).await.unwrap();
        assert_eq!(routes_for(&app.db, DEFAULT_TENANT, &sam, "person.shared").await, ["default"]);
        assert!(routes_for(&app.db, DEFAULT_TENANT, &sam, "person.mentioned").await.is_empty());

        for (h, why) in [
            (bearer(&delegate), "a delegate token naming nobody"),
            (bearer(&speak), "a speak token"),
            (bearer(&admin), "an admin token"),
            (bearer(&read), "an agent's read token"),
            (bearer("nope"), "a made-up token"),
            (HeaderMap::new(), "no token"),
        ] {
            assert_eq!(get(State(app.clone()), h.clone()).await.unwrap_err().0, StatusCode::UNAUTHORIZED, "{why}");
            let e = put(State(app.clone()), h, Json(json!({"kinds": {"shared": []}}))).await.unwrap_err();
            assert_eq!(e.0, StatusCode::UNAUTHORIZED, "{why}");
        }
        let mut stranger = bearer(&delegate);
        stranger.insert(crate::api::PERSON_HEADER, "p_nobody".parse().unwrap());
        assert_eq!(get(State(app.clone()), stranger).await.unwrap_err().0, StatusCode::FORBIDDEN);
    }

    /// Pages by email are off until the person turns them on, by email only, and only they can.
    #[tokio::test]
    async fn pages_by_email_are_off_until_the_person_says_yes() {
        let app = app().await;
        let sam = join(&app, "sam").await;
        let (_, device) =
            crate::devices::add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
        let Json(v) = get(State(app.clone()), bearer(&device)).await.unwrap();
        assert_eq!(v["kinds"]["pages"], json!({"chosen": false, "routes": []}));
        assert!(!page_emails(&app.db, DEFAULT_TENANT, &sam).await);
        let e = put(State(app.clone()), bearer(&device), Json(json!({"kinds": {"pages": ["slack"]}}))).await;
        assert!(e.unwrap_err().1.contains("by email only"));
        let _ = put(State(app.clone()), bearer(&device), Json(json!({"kinds": {"pages": ["email"]}}))).await.unwrap();
        assert!(page_emails(&app.db, DEFAULT_TENANT, &sam).await);
        let _ = put(State(app.clone()), bearer(&device), Json(json!({"kinds": {"pages": null}}))).await.unwrap();
        assert!(!page_emails(&app.db, DEFAULT_TENANT, &sam).await, "back to the default: off");
    }

    #[tokio::test]
    async fn settings_are_checked() {
        let app = app().await;
        let sam = join(&app, "sam").await;
        let (_, device) =
            crate::devices::add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
        for bad in [
            json!({}),
            json!({"kinds": []}),
            json!({"kinds": {"security": ["email"]}}),
            json!({"kinds": {"shared": ["sms"]}}),
            json!({"kinds": {"shared": ["default"]}}),
            json!({"kinds": {"shared": "email"}}),
            json!({"kinds": {"shared": [1]}}),
        ] {
            let e = put(State(app.clone()), bearer(&device), Json(bad.clone())).await.unwrap_err();
            assert_eq!(e.0, StatusCode::BAD_REQUEST, "{bad}");
        }
        assert_eq!(routes_for(&app.db, DEFAULT_TENANT, &sam, "person.shared").await, ["default"], "nothing kept");
    }
}
