//! The web app: routes, sign-in, the page shell, and the two actions (deciding a request, closing a window). The app's
//! own routes live under `/_/`; every page also answers `?fragment=1` with just its `<main>`, which the page's script
//! fetches every few seconds for the live view.

use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::Value;

use crate::auth::{self, Access, Auth, Viewer};
use crate::control::Failed;
use crate::model::{Cache, Source};
use crate::views::{self, Ctx, esc};
use crate::waiting::{Counts, with_counts};

pub(crate) mod act;
mod approve;
mod outside;
mod sections;
mod signin;
mod timing;
pub(crate) use signin::safe_next;
use signin::*;
mod public;
pub use public::Public;
use public::{VISITOR_COOKIE, public_layer};
pub(crate) mod lease_end;
pub(crate) mod node_restart;
pub(crate) mod turns;
use act::{
    form_answer, form_typing, session_answer, session_command, session_interrupt, session_model, session_restart,
    session_say, session_send_now,
};

pub struct App {
    pub source: Source,
    pub auth: Auth,
    pub base_url: Option<String>,
    pub trusted_proxies: Vec<IpAddr>,
    pub cache: Cache,
    /// The sign-in service's address, for its passkey step-up page (`/stepup`).
    pub issuer: Option<String>,
    /// What the dashboard's own token is (`GET /v1/token`).
    token: std::sync::RwLock<Option<TokenInfo>>,
    /// Whether the health check's reads fail: a problem only past a plane's restart (sc-11863).
    outage: std::sync::Mutex<fleetlayer_plugin::outage::Outage>,
    /// An invite code just made, per session (by its CSRF token), shown once on the People page.
    flashes: tokio::sync::Mutex<std::collections::HashMap<String, (String, std::time::Instant)>>,
    /// The usage trend per viewer (a person, or "" for the dashboard's own token), for a minute: it changes every five.
    trends: tokio::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, Value)>>,
    /// The newest events per viewer, for Overview and Events, kept [`EVENTS_FRESH`].
    events: tokio::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, Value)>>,
    /// Invites each person made in the last hour (`admin::INVITES_PER_HOUR`).
    invites_made: tokio::sync::Mutex<std::collections::HashMap<String, Vec<std::time::Instant>>>,
    /// The public demo (`demo --public`): a banner on every page, a visitor cookie for notices, a per-address limit.
    pub public: Option<Public>,
    /// `view_only` in the config: no route that changes anything is served, and no form for one is shown.
    pub view_only: bool,
    /// `browser_keys` in the config: browsers sign in with their own keys (`crate::browser_keys`).
    pub browser: Option<crate::browser_keys::Browser>,
    /// The node this dashboard runs under, when it does: transcripts are read through it (`crate::through_node`).
    pub node: Option<fleetlayer_plugin::Peer>,
    /// What each viewer answered on the Questions page in the last day (sc-10503).
    pub answered: crate::questions::Recent,
    /// Each viewer's watcher for the live stream (`crate::live`).
    pub live: crate::live::Hub,
}

/// The dashboard's control plane token: its scope, and the tenant it shows (people signed in to another are turned
/// away).
#[derive(Debug, Clone, Default)]
pub struct TokenInfo {
    pub scope: String,
    pub tenant: String,
    pub slug: String,
}

/// What a viewer may do through the dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Powers {
    /// Decide requests and close windows.
    pub act: bool,
    /// Approve a request that opens a role window, after their passkey at the sign-in service.
    pub windows: bool,
}

type St = State<Arc<App>>;

/// How long a usage trend is reused.
const TREND_FRESH: std::time::Duration = std::time::Duration::from_secs(60);
/// How long the events Overview and Events show are kept before the control plane is asked again.
const EVENTS_FRESH: std::time::Duration = std::time::Duration::from_secs(10);

impl App {
    pub fn new(source: Source, auth: Auth, base_url: Option<String>, trusted_proxies: Vec<IpAddr>) -> App {
        App {
            source,
            auth,
            base_url,
            trusted_proxies,
            cache: Cache::default(),
            issuer: None,
            token: std::sync::RwLock::new(None),
            outage: Default::default(),
            invites_made: Default::default(),
            flashes: Default::default(),
            trends: Default::default(),
            events: Default::default(),
            public: None,
            view_only: false,
            browser: None,
            node: None,
            answered: Default::default(),
            live: Default::default(),
        }
    }

    /// The tenant the dashboard's token shows (its ID).
    pub async fn token_tenant(&self) -> Option<String> {
        if self.token.read().unwrap_or_else(|e| e.into_inner()).is_none() {
            self.refresh_scope().await;
        }
        self.token.read().unwrap_or_else(|e| e.into_inner()).as_ref().map(|t| t.tenant.clone())
    }

    /// Ask the control plane what the dashboard's token is (at start, then every minute).
    pub async fn refresh_scope(&self) {
        if let Source::Control(c) = &self.source {
            match c.token().await {
                Ok(t) => *self.token.write().unwrap_or_else(|e| e.into_inner()) = Some(t),
                Err(e) => tracing::warn!("asking the control plane what the dashboard's token is: {e}"),
            }
        }
    }

    fn token_scope(&self) -> Option<String> {
        self.token.read().unwrap_or_else(|e| e.into_inner()).as_ref().map(|t| t.scope.clone())
    }

    /// Whether a person signed in to `tenant` (an ID or a slug, from their ID token) belongs here: the dashboard shows
    /// one tenant, its token's. When that can't be told yet, they don't (fail closed). The demo has no tenant.
    pub async fn tenant_ok(&self, tenant: &str) -> bool {
        if matches!(self.source, Source::Demo(_)) {
            return true;
        }
        if self.token.read().unwrap_or_else(|e| e.into_inner()).is_none() {
            self.refresh_scope().await;
        }
        let t = self.token.read().unwrap_or_else(|e| e.into_inner());
        t.as_ref().is_some_and(|t| !tenant.is_empty() && (tenant == t.tenant || tenant == t.slug))
    }

    /// A signed-in person acts as themselves, through a delegate token, so the control plane checks and records them;
    /// the login key's holder acts through an admin token. Nobody approves a role window without their own passkey,
    /// so only a person, through a delegate token, does (the admin token would skip the step-up).
    pub async fn powers(&self, v: &Viewer) -> Powers {
        if self.view_only {
            return Powers { act: false, windows: false };
        }
        if matches!(self.source, Source::Demo(_)) {
            return Powers { act: true, windows: false };
        }
        if self.token_scope().is_none() {
            self.refresh_scope().await;
        }
        let scope = self.token_scope();
        match &v.person {
            Some(_) => {
                let act = scope.as_deref() == Some("delegate") && self.auth.may_act(v).await == Access::Yes;
                Powers { act, windows: act && self.issuer.is_some() && self.base_url.is_some() }
            }
            None => Powers { act: scope.as_deref() == Some("admin"), windows: false },
        }
    }

    /// Keeps `code` to show once, one slot per `kind` (an invite, a key) so no page takes another's.
    async fn set_flash(&self, kind: &str, session: &str, code: &str) {
        let mut f = self.flashes.lock().await;
        f.retain(|_, (_, at)| at.elapsed() < std::time::Duration::from_secs(600));
        f.insert(format!("{kind}\n{session}"), (code.to_string(), std::time::Instant::now()));
    }

    /// What was kept for this session of `kind`, once.
    async fn take_flash(&self, kind: &str, session: &str) -> Option<String> {
        self.flashes.lock().await.remove(&format!("{kind}\n{session}")).map(|(c, _)| c)
    }

    /// The services this viewer may use: `sign_in` or `use` on `service:<name>` in the access policy (each answer
    /// remembered for a minute). The login key's holder sees them all; when the check can't be made, a service isn't
    /// shown.
    pub async fn services_for(&self, v: &Viewer, all: Vec<crate::model::Service>) -> Vec<crate::model::Service> {
        let mut out = vec![];
        for s in all {
            let target = format!("service:{}", s.name);
            if self.auth.may_on(v, "sign_in", &target).await == Access::Yes
                || self.auth.may_on(v, "use", &target).await == Access::Yes
            {
                out.push(s);
            }
        }
        out
    }

    /// Whether this viewer may make another invite now, counting it when they may.
    async fn invite_allowed(&self, v: &Viewer) -> bool {
        let who = v.person.as_ref().map(|p| p.sub.clone()).unwrap_or_else(|| "login key".into());
        let mut made = self.invites_made.lock().await;
        let mine = made.entry(who).or_default();
        mine.retain(|t| t.elapsed() < std::time::Duration::from_secs(3600));
        if mine.len() >= crate::admin::INVITES_PER_HOUR {
            return false;
        }
        mine.push(std::time::Instant::now());
        true
    }

    /// Who the control plane should act as: the signed-in person, when the token is a delegate token.
    pub(crate) fn acting_as<'a>(&self, v: &'a Viewer) -> Option<&'a str> {
        (self.token_scope().as_deref() == Some("delegate")).then_some(())?;
        v.person.as_ref().map(|p| p.sub.as_str())
    }

    /// The viewer's sign-in session (the `sid` of the ID token verified when they signed in, kept server-side with
    /// their dashboard session), sent beside Fleetlayer-Person so a passkey counts only in that session. Never
    /// anything the browser sends.
    pub(crate) fn acting_sid<'a>(&self, v: &'a Viewer) -> Option<&'a str> {
        self.acting_as(v)?;
        v.person.as_ref().and_then(|p| p.sid.as_deref())
    }

    /// The readings this viewer may see, for the pages that show readings wholesale (Capacity, Usage, Readings), with a
    /// line saying what was left out. With a delegate token the control plane answers as the person, from the nodes
    /// the policy lets them read. With any other token a person's view can't be filtered, so it leaves out every kind
    /// that may carry money (`spend.*`). The login key's holder (and the demo) sees everything.
    pub async fn readings_for(
        &self,
        v: &Viewer,
        snap: Arc<crate::model::Snapshot>,
    ) -> (Arc<crate::model::Snapshot>, Option<String>) {
        let Source::Control(_) = &self.source else { return (snap, None) };
        if v.person.is_none() {
            return (snap, None);
        }
        let mut mine = (*snap).clone();
        let note = match self.acting_as(v) {
            // Read as them already (the snapshot's readings are the person's own, sc-8662). No count of what they
            // can't see: that would say how many machines there are that they may not read.
            Some(_) => None,
            None => {
                let before = mine.readings.len();
                mine.readings.retain(|r| !r.kind.starts_with("spend."));
                (mine.readings.len() < before).then(|| {
                    "Spend is hidden: the dashboard needs a delegate token to show it only to people allowed to see it."
                        .to_string()
                })
            }
        };
        (Arc::new(mine), note)
    }

    /// The usage trend for the Usage page, as the viewer may see it (asked as the person when the dashboard acts for
    /// them), into the snapshot. A failure is said on the page; the rest of it still shows.
    pub async fn with_trend(&self, v: &Viewer, snap: Arc<crate::model::Snapshot>) -> Arc<crate::model::Snapshot> {
        let Source::Control(c) = &self.source else { return snap };
        let person = self.acting_as(v);
        let key = person.unwrap_or_default().to_string();
        let cached = {
            let mut cache = self.trends.lock().await;
            cache.retain(|_, (at, _)| at.elapsed() < TREND_FRESH);
            cache.get(&key).map(|(_, t)| t.clone())
        };
        let mut mine = (*snap).clone();
        match cached {
            Some(t) => mine.usage_trend = Some(t),
            None => match c.get_for("/v1/usage/trend?since=7d", person).await {
                Ok(mut t) => {
                    if let Some(cap) = crate::overflow_cap::fetch(c, person).await {
                        t[crate::overflow_cap::KEY] = cap;
                    }
                    self.trends.lock().await.insert(key, (std::time::Instant::now(), t.clone()));
                    mine.usage_trend = Some(t);
                }
                Err(e) => {
                    mine.errors.insert("usage trend", e.to_string());
                }
            },
        }
        Arc::new(mine)
    }

    /// Forget the usage trends read, after a change to what they show.
    pub async fn forget_trends(&self) {
        self.trends.lock().await.clear();
    }

    /// Needs you's Done list, newest first, as the viewer's own (asked as the person when the dashboard acts for them),
    /// into the snapshot. A control plane without the history (404) leaves it out; another failure is said on the page.
    pub async fn with_done(&self, v: &Viewer, snap: Arc<crate::model::Snapshot>) -> Arc<crate::model::Snapshot> {
        let Source::Control(c) = &self.source else { return snap };
        let mut mine = (*snap).clone();
        match c.get_for("/v1/todo/done?limit=100", self.acting_as(v)).await {
            Ok(d) => mine.done = Some(crate::todo::done::parse(&d)),
            Err(crate::control::Failed::Missing(_)) => {}
            Err(e) => {
                mine.errors.insert("done", e.to_string());
            }
        }
        Arc::new(mine)
    }

    /// Needs you's `limits` items, as the viewer's own (sc-13059), into the snapshot: only while a session is stopped at
    /// its usage limit, so no other moment pays for the read. A control plane without them leaves the list empty.
    pub async fn with_limits(&self, v: &Viewer, snap: Arc<crate::model::Snapshot>) -> Arc<crate::model::Snapshot> {
        let Source::Control(c) = &self.source else { return snap };
        if crate::out_of_usage::limited(&snap).is_empty() {
            return snap;
        }
        let mut mine = (*snap).clone();
        match c.get_for("/v1/todo", self.acting_as(v)).await {
            Ok(t) => {
                mine.limits = t["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|i| i["kind"] == "limits" && i["snooze"].is_null())
                    .cloned()
                    .collect();
            }
            Err(crate::control::Failed::Missing(_)) => {}
            Err(e) => {
                mine.errors.insert("limits", e.to_string());
            }
        }
        Arc::new(mine)
    }

    /// The newest events, for Overview and Events only, as the viewer may see them, into the snapshot: the control
    /// plane's events read is its heaviest for a person, so other pages never ask for it. A failure is said on the page.
    pub async fn with_events(&self, v: &Viewer, snap: Arc<crate::model::Snapshot>) -> Arc<crate::model::Snapshot> {
        let Source::Control(c) = &self.source else { return snap };
        let person = self.acting_as(v);
        let key = person.unwrap_or_default().to_string();
        let cached = {
            let mut cache = self.events.lock().await;
            cache.retain(|_, (at, _)| at.elapsed() < EVENTS_FRESH);
            cache.get(&key).map(|(_, e)| e.clone())
        };
        let got = match cached {
            Some(e) => Ok(e),
            None => c.get_for("/v1/events", person).await,
        };
        let mut mine = (*snap).clone();
        match got {
            Ok(v) => {
                self.events.lock().await.entry(key).or_insert_with(|| (std::time::Instant::now(), v.clone()));
                mine.events = serde_json::from_value(v["events"].clone()).unwrap_or_default();
            }
            Err(e) => {
                mine.errors.insert("events", e.to_string());
            }
        }
        Arc::new(mine)
    }

    /// The snapshot with the control plane's webhook endpoints, for the Architecture page: read each time (a
    /// handful of rows), never kept. With `access`, the access map too (`GET /v1/access`, for the Access layout only:
    /// it decides every role against everything, so it isn't asked for the other layouts). A viewer the control plane
    /// won't show it to gets the layout's own note instead of an error.
    pub async fn with_endpoints(
        &self,
        v: &Viewer,
        snap: Arc<crate::model::Snapshot>,
        access: bool,
    ) -> Arc<crate::model::Snapshot> {
        let Source::Control(c) = &self.source else { return snap };
        let mut mine = (*snap).clone();
        match c.get_for("/v1/endpoints", self.acting_as(v)).await {
            Ok(v) => {
                mine.endpoints = serde_json::from_value(v["endpoints"].clone()).unwrap_or_default();
                mine.unheard = serde_json::from_value(v["unheard"].clone()).unwrap_or_default();
            }
            Err(e) => {
                mine.errors.insert("endpoints", e.to_string());
            }
        }
        if access {
            mine.access =
                c.get_for("/v1/access", self.acting_as(v)).await.ok().and_then(|v| serde_json::from_value(v).ok());
        }
        Arc::new(mine)
    }

    /// The Share pane's data for session `x`, when this viewer may share it: asked of the control plane as the person
    /// (`GET /v1/shares?target=` says `may_share`; `GET /v1/shares/people?to=` whom it may go to). None for a session
    /// shared with them, for the login key's holder, without a delegate token, or when the control plane refuses or
    /// can't answer: no Share button then.
    pub async fn sharing(&self, v: &Viewer, x: &crate::model::Session) -> Option<crate::share::Sharing> {
        if x.shared_by.is_some() {
            return None;
        }
        let target = crate::share::target(&x.node, &x.session_id);
        match &self.source {
            Source::Demo(d) => {
                let (shares, people) = d.shares(&target);
                crate::share::Sharing::from_answers(&shares, Some(&people))
            }
            Source::Control(c) => {
                let person = self.acting_as(v)?;
                let t = enc(&target);
                let shares = match c.get_for(&format!("/v1/shares?target={t}"), Some(person)).await {
                    Ok(s) => s,
                    Err(Failed::Refused(_) | Failed::Unauthorized(_) | Failed::Missing(_)) => return None,
                    Err(e) => {
                        tracing::warn!(who = %v.label(), "reading a session's shares: {e}");
                        return None;
                    }
                };
                let people = c.get_for(&format!("/v1/shares/people?to={t}"), Some(person)).await.ok();
                crate::share::Sharing::from_answers(&shares, people.as_ref())
            }
        }
    }

    /// The sign-in service's passkey page for approval `id`, coming back to the confirm page here with this viewer's
    /// [`approve::approve_key`] for it, so the passkey alone approves (one touch, Nathan 9 Dec 2026).
    fn stepup_url(&self, v: &Viewer, id: &str) -> Option<String> {
        let (issuer, base, person) = (self.issuer.as_deref()?, self.base_url.as_deref()?, v.person.as_ref()?);
        let e = |s: &str| form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
        let back = format!("{base}/_/approvals/{}/confirm?k={}", e(id), approve::approve_key(&v.csrf, id));
        Some(format!("{issuer}/stepup?tenant={}&approval={}&return={}", e(&person.tenant), e(id), e(&back)))
    }

    /// The sign-in service's form for putting a secret on one of the viewer's machines (sc-10117), for a person.
    fn put_secret_url(&self, v: &Viewer) -> Option<String> {
        let (issuer, person) = (self.issuer.as_deref()?, v.person.as_ref()?);
        let e = |s: &str| form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
        Some(format!("{issuer}/account/secrets?tenant={}", e(&person.tenant)))
    }

    /// Cookies are Secure unless the site is plain HTTP on loopback.
    pub(crate) fn secure_cookies(&self) -> bool {
        !self.base_url.as_deref().is_some_and(|b| b.starts_with("http://"))
    }

    /// What `v` may see: the fleet, events, readings, requests, role windows, approver keys and tools as the control
    /// plane answered them for them, and the machines nobody owns only for the dashboard's admins (the login key's
    /// holder, or a person with `admin` on the service).
    pub async fn snapshot(&self, v: &Viewer) -> std::sync::Arc<crate::model::Snapshot> {
        self.snapshot_found(v).await.0
    }

    /// [`App::snapshot`], and how the cache found it (for a page's `Server-Timing`).
    pub async fn snapshot_found(&self, v: &Viewer) -> (std::sync::Arc<crate::model::Snapshot>, crate::model::Found) {
        let (snap, found) = self.cache.get_found(&self.source, person_id(v)).await;
        (self.as_seen_by(v, snap).await, found)
    }

    pub(super) async fn as_seen_by(
        &self,
        v: &Viewer,
        snap: std::sync::Arc<crate::model::Snapshot>,
    ) -> std::sync::Arc<crate::model::Snapshot> {
        if v.person.is_some() && !matches!(self.source, Source::Demo(_)) && self.auth.may_act(v).await != Access::Yes {
            return std::sync::Arc::new(snap.for_non_admin());
        }
        snap
    }

    /// Why the dashboard can't do its job, if it can't: the fleet can't be read with its token, for longer than the
    /// control plane takes to restart (each check reads again, so a restart is over by the next one).
    pub async fn problem(&self) -> Option<String> {
        let now = self.problem_now().await;
        let mut outage = self.outage.lock().unwrap_or_else(|e| e.into_inner());
        match now {
            Some((e, true)) => outage.refused(e),
            Some((e, false)) => outage.failed(e),
            None => outage.ok(),
        }
        outage.problem(fleetlayer_plugin::outage::PROBLEM_AFTER).map(|(e, _)| e.to_string())
    }

    #[cfg(test)]
    pub fn failing_since_for_test(&self, e: &str, ago: std::time::Duration) {
        self.outage.lock().unwrap_or_else(|e| e.into_inner()).failed_since_for_test(e, ago);
    }

    /// Why the fleet can't be read with the dashboard's token right now, and whether the control plane refused it
    /// (rather than being away).
    async fn problem_now(&self) -> Option<(String, bool)> {
        // A view token reads only as a person, so there's no fleet to read without one: it's healthy while the control
        // plane answers and takes the token.
        self.token_tenant().await;
        if let Source::Control(c) = &self.source
            && self.token.read().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|t| t.scope == "view")
        {
            return match c.token().await {
                Ok(t) => {
                    *self.token.write().unwrap_or_else(|e| e.into_inner()) = Some(t);
                    None
                }
                Err(e) => Some((
                    format!("the control plane doesn't take the dashboard's token: {e}"),
                    matches!(e, crate::control::Failed::Unauthorized(_)),
                )),
            };
        }
        let s = self.cache.get(&self.source, None).await;
        let refused = s.fleet_refused;
        s.errors
            .get("fleet")
            .map(|e| (format!("the dashboard can't read the fleet from the control plane: {e}"), refused))
    }
}

pub fn router(app: Arc<App>) -> Router {
    let reads = Router::new()
        .route("/healthz", get(healthz))
        .route("/version", get(version))
        .route("/_/login", get(login_page).post(login))
        .route("/_/login/start", get(login_start))
        .route("/_/browser", get(crate::browser_keys::page))
        .route("/_/browser/code", post(crate::browser_keys::code_for))
        .route("/_/browser/challenge", post(crate::browser_keys::challenge))
        .route("/_/browser/verify", post(crate::browser_keys::verify))
        .route("/_/auth/callback", get(auth_callback))
        .route("/_/signed-out", get(signed_out))
        .route("/_/auth/backchannel-logout", post(backchannel_logout))
        .route("/_/logout", post(logout))
        .route("/_/assets/{name}", get(asset))
        .route("/", get(page_overview))
        .route("/machines", get(page_machines))
        .route("/capacity", get(page_capacity))
        .route("/leases", get(page_leases))
        .route("/usage", get(page_usage))
        .route("/services", get(page_services))
        .route("/sessions", get(page_sessions))
        .route("/needs-you", get(page_todo))
        .route("/questions", get(to_todo))
        .route("/todo", get(to_todo))
        .route("/_/live", get(crate::live::stream))
        .route("/managers", get(page_managers))
        .route("/sessions/{node}/{session}", get(page_session))
        .route("/_/panel/session", get(crate::panel::open_session))
        .route("/_/panel/invite", get(crate::panel::invite))
        .route("/_/sessions/{node}/{session}/chat", get(session_chat))
        .route("/_/sessions/{node}/{session}/image", get(session_image))
        // A POST, but it only reads.
        .route("/_/search", post(search))
        .route("/events", get(page_events))
        .route("/approvals", get(to_todo))
        .route("/access", get(page_access))
        .route("/sync", get(page_sync))
        .route("/architecture", get(page_architecture))
        .route("/architecture.svg", get(architecture_svg))
        // The page was called Graph until v0.4.28: old links land on its replacement.
        .route("/graph", get(|| async { axum::response::Redirect::permanent("/architecture") }))
        .route("/readings", get(page_readings))
        .route("/people", get(page_people))
        .route("/teams", get(page_teams))
        .route("/rules", get(page_rules))
        .route("/guests", get(page_guests))
        .route(outside::HERE, get(page_outside));
    // Everything that changes something, and the pages that exist only to do that. A view-only dashboard doesn't
    // serve them at all: they answer 404 (or 405 where a page of the same path is read).
    let writes = Router::new()
        .route("/_/approvals/{id}", post(decide))
        .route("/_/approvals/{id}/revoke", post(revoke))
        .route("/_/approvals/{id}/confirm", get(approve::confirm))
        .route("/_/windows/{role}/close", post(close_window))
        .route("/_/approver_keys/{id}/remove", post(approver_key_remove))
        .route("/_/notifications", post(notifications_save))
        .route("/_/links", post(link_add))
        .route("/_/links/{name}/remove", post(link_remove))
        .route("/_/sessions/{node}/{session}/say", post(session_say))
        .route("/_/todo/done/{id}/note", post(act::done_note))
        .route("/_/todo/limits/{harness}/tick", post(act::limits_tick))
        .route("/_/panel/invited", post(crate::panel::invite_send))
        .route("/_/sessions/{node}/{session}/interrupt", post(session_interrupt))
        .route("/_/sessions/{node}/{session}/send-now", post(session_send_now))
        .route("/_/sessions/{node}/{session}/restart", post(session_restart))
        .route("/_/sessions/{node}/{session}/model", post(session_model))
        .route("/_/sessions/{node}/{session}/rename", post(act::session_rename))
        .route("/_/sessions/{node}/{session}/command", post(session_command))
        .route("/_/sessions/settings", post(act::sessions_settings))
        .route("/_/nodes/{node}/restart", post(node_restart::node_restart))
        .route("/_/nodes/{node}/restart/stop", post(node_restart::node_restart_stop))
        .route("/_/machines/{machine}/turns", post(turns::set))
        .route("/_/leases/{node}/{id}/end", post(lease_end::lease_end))
        .route("/_/sessions/{node}/{session}/answer", post(session_answer))
        .route("/_/questions/{node}/{session}/{form}", post(form_answer))
        .route("/_/questions/{node}/{session}/{form}/typing", post(form_typing))
        .route("/_/sessions/{node}/{session}/share", post(session_share))
        .route("/_/sessions/{node}/{session}/shares/{id}/end", post(session_share_end))
        .route("/sessions/new", get(page_new_session))
        .route("/_/sessions/start", post(start_session))
        .route("/_/people/{action}", post(people_change))
        .route("/_/usage/cap", post(crate::overflow_cap::change))
        .route("/_/guests/{name}/decline", post(guest_decline))
        .route("/_/guests/{name}/promote", post(guest_promote))
        .route("/_/outside-agents/add", post(outside::add))
        .route("/_/outside-agents/{address}/key", post(outside::key))
        .route("/_/outside-agents/{address}/remove", post(outside::remove))
        .route("/_/outside-agents/{address}/clear", post(outside::clear));
    let routes = if app.view_only { reads } else { reads.merge(writes) };
    routes
        .fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(app.clone(), crate::view_only::layer))
        .layer(axum::middleware::map_response(security_headers))
        .layer(axum::middleware::from_fn(crate::panel::layer))
        // Prose quotes curled on every page and fragment the dashboard sends (sc-13341): its pages are all its own.
        .layer(axum::middleware::from_fn(fleetlayer_web::typeset_pages))
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors))
        .layer(axum::middleware::from_fn_with_state(app.clone(), public_layer))
        .with_state(app)
}

pub async fn serve(app: Arc<App>, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    axum::serve(listener, router(app).into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

/// Scripts and styles from the dashboard itself, plus the inline styles of Fleetlayer's shared pages (the first
/// paint's background, the sign-in hop), allowed by their hashes. Never framed, except the few pages of Fleetlayer for
/// Chrome's panel, which [`crate::panel::layer`] lets that extension alone frame.
pub(crate) static CSP: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "default-src 'none'; script-src 'self'; style-src 'self' {}; style-src-attr 'unsafe-inline'; img-src 'self' blob: data:; font-src 'self'; \
        connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        *fleetlayer_web::STYLE_SRC
    )
});

async fn security_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    let set = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        h.insert(header::HeaderName::from_static(k), HeaderValue::from_static(v));
    };
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_str(&CSP).expect("a header value"));
    set(h, "x-frame-options", "DENY");
    set(h, "referrer-policy", "no-referrer");
    set(h, "x-content-type-options", "nosniff");
    h.insert(ASSETS_HEADER, HeaderValue::from_str(&ASSETS_VERSION).expect("a header value"));
    if !h.contains_key(header::CACHE_CONTROL) {
        set(h, "cache-control", "no-store");
    }
    // Every answer says no-transform too: a proxy in front (Cloudflare's analytics beacon, on the public demo) must
    // not change the dashboard's pages, which the policy above would refuse anyway, with an error in the console.
    if let Some(v) = h.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()).filter(|v| !v.contains("no-transform"))
    {
        let v = format!("{v}, no-transform");
        h.insert(header::CACHE_CONTROL, HeaderValue::from_str(&v).expect("a header value"));
    }
    res
}

const ASSETS: &[(&str, &str, &str)] = &[
    // Fleetlayer's shared look first (the hub's and sign-in's too), then the dashboard's own.
    (
        "dashboard.css",
        "text/css; charset=utf-8",
        concat!(
            include_str!("../../../web/fonts.css"),
            include_str!("../../../web/fleetlayer.css"),
            include_str!("../../../web/select.css"),
            include_str!("../../../web/segmented.css"),
            include_str!("../web/dashboard.css"),
            include_str!("../web/architecture.css")
        ),
    ),
    ("dashboard.js", "text/javascript; charset=utf-8", include_str!("../web/dashboard.js")),
    ("browser-key.js", "text/javascript; charset=utf-8", include_str!("../web/browser-key.js")),
    ("icon.svg", "image/svg+xml", include_str!("../web/icon.svg")),
    ("mark.svg", "image/svg+xml", include_str!("../web/mark.svg")),
    // The count on the tab's icon, shared with Quietdeck (crates/fleetlayer-tab-badge).
    ("tab-badge.js", "text/javascript; charset=utf-8", fleetlayer_tab_badge::JS),
];

/// Which build of the page's stylesheet and script this dashboard serves: a hash of their contents. Pages name their
/// assets with it (so a browser never mixes builds), and every answer says it (`x-fleetlayer-assets`), so a page left
/// open across a deploy knows it is out of date: its live updates would bring the new build's markup into the old
/// build's styles and script (Nathan, 10 Dec 2026: Needs you's filter bar fell apart in a window opened before the
/// filter box shipped). The page's script reloads it at the first quiet moment.
pub(crate) static ASSETS_VERSION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    for (name, _, body) in ASSETS {
        h.update(name.as_bytes());
        h.update(body.as_bytes());
    }
    h.finalize().iter().take(6).map(|b| format!("{b:02x}")).collect()
});

pub(crate) const ASSETS_HEADER: &str = "x-fleetlayer-assets";

async fn asset(UrlPath(name): UrlPath<String>) -> Response {
    match ASSETS.iter().find(|(n, _, _)| *n == name) {
        Some((_, kind, body)) => {
            ([(header::CONTENT_TYPE, *kind), (header::CACHE_CONTROL, "no-cache")], *body).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// 200 while the fleet can be read with the dashboard's token, 503 with why when it can't.
/// `GET /version`: the build, `{version, commit}`, without signing in (as `/healthz`), for a deployer that checks which
/// build answers.
async fn version() -> Response {
    axum::Json(serde_json::json!({
        "version": fleetlayer_protocol::build::VERSION,
        "commit": fleetlayer_protocol::build::commit(),
    }))
    .into_response()
}

async fn healthz(State(app): St) -> Response {
    match app.problem().await {
        None => (StatusCode::OK, "ok").into_response(),
        Some(p) => (StatusCode::SERVICE_UNAVAILABLE, p).into_response(),
    }
}

// ------------------------------------------------------------------ the shell

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Overview,
    Machines,
    Capacity,
    Leases,
    Usage,
    Services,
    Sessions,
    Todo,
    Managers,
    Events,
    Access,
    Sync,
    Architecture,
    Readings,
    People,
    Teams,
    Rules,
    Guests,
    Outside,
}

const NAV: &[(Page, &str, &str)] = &[
    (Page::Overview, "/", "Overview"),
    (Page::Sessions, "/sessions", "Sessions"),
    (Page::Todo, "/needs-you", "Needs you"),
    (Page::Managers, "/managers", "Managers"),
    (Page::Events, "/events", "Events"),
    (Page::Access, "/access", "Access"),
    (Page::Machines, "/machines", "Machines"),
    (Page::Capacity, "/capacity", "Capacity"),
    (Page::Leases, "/leases", "Leases"),
    (Page::Usage, "/usage", "Usage"),
    (Page::Services, "/services", "Services"),
    (Page::Sync, "/sync", "Sync"),
    (Page::Architecture, "/architecture", "Architecture"),
    (Page::Readings, "/readings", "Readings"),
    (Page::People, "/people", "People"),
    (Page::Teams, "/teams", "Teams"),
    (Page::Rules, "/rules", "Rules"),
    (Page::Guests, "/guests", "Guests"),
    (Page::Outside, outside::HERE, "Outside agents"),
];

#[derive(Deserialize, Default)]
struct PageQuery {
    #[serde(default)]
    fragment: Option<String>,
    /// Needs you's selected entry (`todo::Entry::key`).
    #[serde(default)]
    item: Option<String>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    msg: Option<String>,
    /// A notice saying something didn't happen (a node's Restart sessions refused), tagged as `msg` is.
    #[serde(default)]
    err: Option<String>,
    /// A notice saying something partly happened (some sessions moved to another model, some not), tagged as `msg` is.
    #[serde(default)]
    warn: Option<String>,
    /// The notice's tag (`notice_tag`).
    #[serde(default)]
    t: Option<String>,
    /// The Leases page's tab: one kind of lease; on Needs you, one kind of item (`questions`, `tasks`, `approvals`).
    #[serde(default)]
    kind: Option<String>,
    /// Needs you's second filter: `all`, `away` (from the desk) or `desk`.
    #[serde(default, rename = "where")]
    place: Option<String>,
    /// Needs you's filter box: the words it narrows the list by.
    #[serde(default)]
    q: Option<String>,
    /// Needs you's list: `done` for what's been answered and done.
    #[serde(default)]
    view: Option<String>,
    /// The Usage page's spend, for one tag only (`agents`, `ci`, `production`...).
    #[serde(default)]
    tag: Option<String>,
    /// The Sessions page, for one session manager only (`none`: the sessions no manager holds).
    #[serde(default)]
    manager: Option<String>,
    /// The Sessions page's grouping: `status` groups by state when sessions have projects (by project otherwise).
    #[serde(default)]
    by: Option<String>,
    /// The Sessions page's tab: `models` for the sessions on each model.
    #[serde(default)]
    tab: Option<String>,
    /// The Sessions page with its Change settings panel open, and the sessions on `model` ticked in it.
    #[serde(default)]
    settings: Option<String>,
    #[serde(default)]
    model: Option<String>,
    /// The Architecture page's layout (`cloud`, `columns`...) and theme (`auto`, `light`, `dark`).
    #[serde(default)]
    layout: Option<String>,
    #[serde(default)]
    theme: Option<String>,
    /// `/architecture.svg` as a download (the Export SVG button) rather than shown.
    #[serde(default)]
    download: Option<String>,
    /// The Guests page with this guest's notes unfolded.
    #[serde(default)]
    notes: Option<String>,
    /// Outside agents with this agent's answers open.
    #[serde(default)]
    inbox: Option<String>,
}

pub(crate) fn shell(page: Page, viewer: &Viewer, app: &App, refresh: &str, main: &str) -> String {
    let title = NAV.iter().find(|(p, _, _)| *p == page).map(|(_, _, t)| *t).unwrap_or("Overview");
    // A page that's only useful once something is in use waits for it (sc-11020): Usage for a second account. It's
    // always there while it's the page open, so a link to it keeps its place.
    let usage = page == Page::Usage || app.cache.kept_now(person_id(viewer)).is_none_or(|s| crate::usage::in_use(&s));
    let here = sections::of(page);
    let mut nav = String::from("<ul>");
    for sec in sections::SECTIONS {
        let first = &sec.tabs[0];
        if first.page == Page::Usage && !usage {
            continue;
        }
        let _ = write!(
            nav,
            r#"<li><a href="{}"{}>{}<span>{}</span>{}</a></li>"#,
            first.href,
            if sec.label == here.label { r#" aria-current="page""# } else { "" },
            crate::icons::icon(sec.icon),
            sec.label,
            if first.page == Page::Todo { QUESTIONS_COUNT } else { "" }
        );
    }
    nav.push_str("</ul>");
    let who = if app.auth.is_open() && viewer.browser_key.is_none() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/_/logout" class="who"><span class="who-name">{}</span><input type="hidden" name="csrf" value="{}"><button class="btn btn-sm btn-ghost" type="submit">Sign out</button></form>"#,
            esc(&viewer.label()),
            esc(&viewer.csrf)
        )
    };
    let brand =
        r#"<a class="brand" href="/"><img src="/_/assets/mark.svg" alt="" width="26" height="26">Fleetlayer</a>"#;
    let select = &*fleetlayer_web::SELECT_SCRIPT;
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
{head}
<meta name="robots" content="noindex">
<title>{title} · Fleetlayer</title>
<link rel="icon" href="/_/assets/icon.svg" type="image/svg+xml">
<link rel="stylesheet" href="/_/assets/dashboard.css">
<link rel="preload" href="/_/fonts/jetbrains-mono.woff2" as="font" type="font/woff2" crossorigin>
<script src="/_/assets/dashboard.js" defer></script>
{select}
</head>
<body class="app{framed}" data-assets="{assets}" data-waiting="0">
<header class="mobilebar">{brand}<button class="btn btn-sm btn-ghost menu-btn" type="button" aria-controls="side" aria-expanded="false">{menu}<span>Menu</span></button></header>
<aside class="side" id="side">
<div class="side-top">{brand}</div>
<nav class="side-nav" aria-label="Dashboard">{nav}</nav>
<div class="side-foot"><span class="live" data-state="on" aria-live="polite"><span class="live-dot"></span><span class="live-label">Live</span></span>{who}</div>
</aside>
<div class="scrim" hidden></div>
<main id="main" class="wrap" data-refresh="{}"{covered}>{banner}{main}</main>
</body>
</html>"#,
        esc(refresh),
        menu = crate::icons::icon("menu-2"),
        assets = *ASSETS_VERSION,
        head = fleetlayer_web::HEAD,
        framed = if crate::panel::framed() { " framed" } else { "" },
        banner = if app.public.is_some() { DEMO_BANNER } else { "" },
        // What the live stream covers in full: these pages poll only slowly while it's up.
        // A frozen demo holds no stream: nothing changes, and a browser waiting for a quiet network would wait forever.
        covered = match (views::frozen(), matches!(page, Page::Todo)) {
            (true, _) => "",
            (false, true) => r#" data-stream="/_/live" data-stream-covers"#,
            (false, false) => r#" data-stream="/_/live""#,
        },
    )
}

/// The Questions item's count in the sidebar, filled in by [`with_counts`] where the page knows it and kept up by
/// the live view (each fragment's `x-fleetlayer-questions` header).
pub(crate) const QUESTIONS_COUNT: &str = r#"<span class="nav-count" data-questions hidden></span>"#;

/// Who "Answered recently" belongs to: the person, or for the login key this dashboard session.
pub(crate) fn answered_by(v: &Viewer) -> &str {
    person_id(v).unwrap_or(&v.csrf)
}

/// The viewer's handle, which a form's `to` names.
pub(crate) fn handle(v: &Viewer) -> Option<&str> {
    v.person.as_ref().and_then(|p| p.handle.as_deref())
}

/// What the viewer answered here lately; the demo adds a made-up answer of its own.
async fn answered_of(app: &App, v: &Viewer, now: i64) -> Vec<crate::questions::Answered> {
    let mut a = app.answered.of(answered_by(v), now).await;
    if let Source::Demo(d) = &app.source {
        a.extend(d.answered(now));
    }
    a
}

/// Above every page of the public demo.
const DEMO_BANNER: &str = r#"<div class="demo-banner" role="note"><p><strong>This is a demo:</strong> a made-up fleet, live and moving. Click anything: what you do changes only your own view, and nobody else sees it.</p><a class="btn btn-sm" href="https://fleetlayer.ai/">About Fleetlayer</a></div>"#;

/// A form sent with an old or missing CSRF token: nothing changed, and a way back, never a dead end (sc-12723).
pub(crate) fn expired() -> Response {
    simple(
        StatusCode::FORBIDDEN,
        "Try again",
        r#"<p>That form had expired, so nothing was changed. Open the page again and it has a fresh one.</p><a class="btn btn-block" href="/">Back to the dashboard</a>"#,
    )
}

pub(crate) fn simple(status: StatusCode, title: &str, body: &str) -> Response {
    // The sign-in page and the few full-page messages share the hub's login layout.
    let heading = if title == "Fleetlayer" { String::new() } else { format!("<h2>{}</h2>", esc(title)) };
    (
        status,
        Html(format!(
            r#"<!doctype html><html lang="en"><head>{head}<meta name="robots" content="noindex"><title>{t} · Fleetlayer</title><link rel="icon" href="/_/assets/icon.svg" type="image/svg+xml"><link rel="stylesheet" href="/_/assets/dashboard.css"></head><body class="login-body"><main class="login"><div class="login-brand"><img src="/_/assets/mark.svg" alt="" width="32" height="32"><h1>Fleetlayer</h1></div><div class="login-card">{heading}{body}</div></main></body></html>"#,
            t = esc(title),
            head = fleetlayer_web::HEAD,
        )),
    )
        .into_response()
}

/// A full-page message with a button that loads `here` again: only a path on this site, never another origin.
fn try_again_body(words: &str, here: &str) -> String {
    let to = if here.starts_with('/') && !here.starts_with("//") && !here.starts_with("/\\") { here } else { "/" };
    format!(r#"<p>{}</p><a class="btn btn-primary btn-block" href="{}">Try again</a>"#, esc(words), esc(to))
}

/// The viewer, if they may look; else the response that says why (or sends them to sign in).
/// The person ID a viewer reads the fleet and events as (None: the login key's holder, with the token's own rights).
pub(crate) fn person_id(v: &Viewer) -> Option<&str> {
    v.person.as_ref().map(|p| p.sub.as_str())
}

#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
pub(crate) async fn viewer(app: &App, headers: &HeaderMap, here: &str) -> Result<Viewer, Response> {
    let json =
        headers.get(header::ACCEPT).and_then(|a| a.to_str().ok()).is_some_and(|a| a.contains("application/json"));
    // A page's script (an answer, a message, the live view's reads) gets JSON it can act on: a redirect to sign in
    // would be followed to the sign-in service, another origin, and fail as if the network were down.
    let refuse = |status: StatusCode, title: &str, words: &str| {
        if json {
            no_store((status, axum::Json(serde_json::json!({"ok": false, "words": words}))).into_response())
        } else {
            simple(status, title, &format!("<p>{}</p>", esc(words)))
        }
    };
    let signed_out = |to: &str| {
        let next: String = form_urlencoded::byte_serialize(here.as_bytes()).collect();
        if json {
            let body = serde_json::json!({"ok": false, "signedOut": true, "words": "You're signed out."});
            return no_store((StatusCode::UNAUTHORIZED, axum::Json(body)).into_response());
        }
        Redirect::to(&format!("{to}?next={next}")).into_response()
    };
    let Some(v) = app.auth.viewer(headers).await else {
        return Err(signed_out("/_/login"));
    };
    if let Some(p) = &v.person
        && !app.tenant_ok(&p.tenant).await
    {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "Not this dashboard",
            "You're signed in to another place than the one this dashboard shows. Sign out and sign in to this one.",
        ));
    }
    let access = match &v.browser_key {
        Some(kid) => app.auth.browser_may_view(kid, crate::browser_keys::status(app, kid)).await,
        None => app.auth.may_view(&v).await,
    };
    if access == Access::No && v.browser_key.is_some() {
        return Err(signed_out("/_/browser"));
    }
    match access {
        Access::Yes => Ok(v),
        Access::No => Err(refuse(
            StatusCode::FORBIDDEN,
            "No access",
            "The access policy doesn't let you into the dashboard. Ask whoever runs this fleet.",
        )),
        Access::CantTell(_) => {
            let words = "The dashboard can't check your access right now (the control plane isn't answering), so it shows nothing.";
            if json {
                return Err(refuse(StatusCode::SERVICE_UNAVAILABLE, "Try again soon", words));
            }
            Err(simple(StatusCode::SERVICE_UNAVAILABLE, "Try again soon", &try_again_body(words, here)))
        }
    }
}

async fn page_overview(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Overview).await
}

async fn page_services(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Services).await
}

async fn page_machines(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Machines).await
}

async fn page_capacity(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Capacity).await
}

async fn page_leases(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Leases).await
}

async fn page_usage(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Usage).await
}

async fn page_sessions(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Sessions).await
}

async fn page_todo(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Todo).await
}

/// Questions and Approvals became To do and then Needs you (sc-11407; Nathan, 9 Dec 2026): their old addresses lead there.
async fn to_todo() -> Response {
    axum::response::Redirect::permanent("/needs-you").into_response()
}

async fn page_managers(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Managers).await
}

async fn page_events(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Events).await
}

async fn page_access(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Access).await
}

async fn page_sync(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Sync).await
}

async fn page_architecture(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Architecture).await
}

/// One Architecture layout as an SVG file of its own (its styles and fonts inside), to download or to turn into a PNG.
async fn architecture_svg(State(app): St, headers: HeaderMap, Query(q): Query<PageQuery>) -> Response {
    let v = match viewer(&app, &headers, "/architecture").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let which = crate::arch::layout(q.layout.as_deref());
    let snap = app.with_endpoints(&v, app.snapshot(&v).await, which == "access").await;
    let f = crate::arch::Fleet::from(&snap);
    let theme = crate::arch::Theme::parse(q.theme.as_deref());
    let body = crate::arch::standalone(&f, which, theme, "Fleet architecture");
    let name =
        format!("fleet-architecture-{which}-{}.svg", if theme == crate::arch::Theme::Dark { "dark" } else { "light" });
    (
        [
            (axum::http::header::CONTENT_TYPE, "image/svg+xml; charset=utf-8".to_string()),
            (
                axum::http::header::CONTENT_DISPOSITION,
                if q.download.is_some() { format!("attachment; filename=\"{name}\"") } else { "inline".into() },
            ),
            (axum::http::header::CACHE_CONTROL, "no-store".to_string()),
        ],
        body,
    )
        .into_response()
}

async fn page_people(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::People).await
}

async fn page_teams(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Teams).await
}

async fn page_rules(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Rules).await
}

async fn page_guests(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Guests).await
}

async fn page_outside(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Outside).await
}

async fn page_readings(s: St, h: HeaderMap, q: Query<PageQuery>) -> Response {
    page(s, h, q, Page::Readings).await
}

async fn page(State(app): St, headers: HeaderMap, Query(q): Query<PageQuery>, which: Page) -> Response {
    let mut timing = timing::Timing::start();
    let path = NAV.iter().find(|(p, _, _)| *p == which).map(|(_, h, _)| *h).unwrap_or("/");
    let mut here = path.to_string();
    let mut refresh = format!("{path}?fragment=1");
    // Needs you's open item and filter, kept by its live view: a refresh never moves the person's place (Nathan, 9
    // Dec). The script asks with the address's own, which a click changes without a request.
    if which == Page::Todo {
        let kept: Vec<String> =
            [("item", &q.item), ("kind", &q.kind), ("where", &q.place), ("q", &q.q), ("view", &q.view)]
                .into_iter()
                .filter_map(|(k, v)| v.as_deref().map(|v| format!("{k}={}", enc(v))))
                .collect();
        if !kept.is_empty() {
            refresh = format!("{path}?fragment=1&{}", kept.join("&"));
        }
    }
    // The Sessions page's filters, kept by the address it comes back to and by its live view.
    let mut filters = vec![];
    if let Some(m) = q.manager.as_deref().filter(|_| which == Page::Sessions) {
        filters.push(format!("manager={}", form_urlencoded::byte_serialize(m.as_bytes()).collect::<String>()));
    }
    if let Some(n) = &q.node {
        filters.push(format!("node={}", form_urlencoded::byte_serialize(n.as_bytes()).collect::<String>()));
    }
    if let Some(b) = q.by.as_deref().filter(|_| which == Page::Sessions) {
        filters.push(format!("by={}", form_urlencoded::byte_serialize(b.as_bytes()).collect::<String>()));
    }
    // The Models tab, and the Change settings panel with what it ticked, so a reload and the live view keep them.
    let models_tab = which == Page::Sessions && q.tab.as_deref() == Some("models");
    let settings_open = which == Page::Sessions && !models_tab && q.settings.is_some();
    if models_tab {
        filters.push("tab=models".to_string());
    }
    if settings_open {
        filters.push("settings=1".to_string());
        if let Some(m) = q.model.as_deref() {
            filters.push(format!("model={}", form_urlencoded::byte_serialize(m.as_bytes()).collect::<String>()));
        }
    }
    if !filters.is_empty() {
        here = format!("{path}?{}", filters.join("&"));
        refresh = format!("{path}?fragment=1&{}", filters.join("&"));
    }
    // The Leases page's tab, so its live view stays on the kind being looked at.
    if let Some(k) = q.kind.as_deref().filter(|_| which == Page::Leases) {
        let k: String = form_urlencoded::byte_serialize(k.as_bytes()).collect();
        here = format!("{path}?kind={k}");
        refresh = format!("{path}?fragment=1&kind={k}");
    }
    if let Some(t) = q.tag.as_deref().filter(|_| which == Page::Usage) {
        let t: String = form_urlencoded::byte_serialize(t.as_bytes()).collect();
        here = format!("{path}?tag={t}");
        refresh = format!("{path}?fragment=1&tag={t}");
    }
    // The Architecture page's layout and theme, so its live view keeps the layout being looked at (it fell back to
    // the default one on the next refresh).
    if which == Page::Architecture {
        let mut parts = vec![];
        if q.layout.is_some() {
            parts.push(format!("layout={}", crate::arch::layout(q.layout.as_deref())));
        }
        if q.theme.is_some() {
            parts.push(format!("theme={}", crate::arch::Theme::parse(q.theme.as_deref()).as_str()));
        }
        if !parts.is_empty() {
            here = format!("{path}?{}", parts.join("&"));
            refresh = format!("{path}?fragment=1&{}", parts.join("&"));
        }
    }
    let v = match viewer(&app, &headers, &here).await {
        Ok(v) => v,
        Err(r) => {
            // The live view's fetch gets a status it can act on (signed out: 401, to sign in again), not a page.
            if q.fragment.is_some() {
                let status = if r.status().is_redirection() { StatusCode::UNAUTHORIZED } else { r.status() };
                return (status, "").into_response();
            }
            return r;
        }
    };
    let powers = app.powers(&v).await;
    timing.signed_in = timing.since_last();
    let (snap, found) = app.snapshot_found(&v).await;
    (timing.snapshot, timing.found) = (timing.since_last(), Some(found));
    let (snap, hidden) = if matches!(which, Page::Capacity | Page::Leases | Page::Usage | Page::Readings) || models_tab
    {
        app.readings_for(&v, snap).await
    } else {
        (snap, None)
    };
    // The fleet couldn't be read (the control plane restarting, say): a live refresh keeps what's on screen rather
    // than swapping in empty lists, such as "Nothing waiting" under a sidebar that still counts questions (Nathan,
    // 8 Dec 2026). The live view shows "Reconnecting…" and tries again.
    let fleet_down = snap.errors.contains_key("fleet");
    if fleet_down && q.fragment.is_some() && app.public.is_none() {
        return (StatusCode::SERVICE_UNAVAILABLE, "").into_response();
    }
    // Overview and Sessions say when usage is back while sessions are stopped at their limit (sc-12808).
    let wait_line = matches!(which, Page::Overview | Page::Sessions) && !crate::out_of_usage::limited(&snap).is_empty();
    let snap = if which == Page::Usage || wait_line { app.with_trend(&v, snap).await } else { snap };
    let snap = if which == Page::Todo { app.with_done(&v, snap).await } else { snap };
    // Every page's Needs you count includes them, so every page reads them, while a session is at its limit.
    let snap = app.with_limits(&v, snap).await;
    let snap = if matches!(which, Page::Overview | Page::Events) { app.with_events(&v, snap).await } else { snap };
    let snap = if which == Page::Architecture {
        let access = crate::arch::layout(q.layout.as_deref()) == "access";
        app.with_endpoints(&v, snap, access).await
    } else {
        snap
    };
    // What each lease claims, as the leases plugin answers this person (sc-10266).
    let claims = if which == Page::Leases { lease_end::claims(&app, &v, &snap).await } else { None };
    // Before the context below, which can't be held over an await.
    let answered = answered_of(&app, &v, views::now_ms()).await;
    timing.reads = timing.since_last();
    let stepup = |id: &str| if powers.windows { app.stepup_url(&v, id) } else { None };
    let c = Ctx { can_act: powers.act, csrf: &v.csrf, now: views::now_ms(), stepup: &stepup, here: path };
    let waiting = crate::questions::waiting(&snap, handle(&v), &answered, c.now);
    let counts = Counts::of(waiting.len(), &snap, powers.act);
    let mut main = match which {
        Page::Overview => views::overview(&snap, &c),
        Page::Machines => views::machines_with(&snap, &c, app.put_secret_url(&v).as_deref()),
        Page::Capacity => crate::capacity::page(&snap, &c),
        Page::Leases => crate::leases::page(&snap, &c, q.kind.as_deref(), claims.as_ref()),
        Page::Usage => crate::usage::page(&snap, &c, q.tag.as_deref()),
        Page::Services => {
            let mine = app.services_for(&v, snap.services()).await;
            crate::services::page(&snap, &mine, &crate::services::Ctx { can_manage: powers.act, csrf: &v.csrf })
        }
        Page::Sessions if models_tab => {
            let accounts = crate::usage::accounts(&snap, "claude.usage", c.now);
            crate::settings::models_page(&snap, &accounts, &c, can_say(&app, &v).is_ok())
        }
        Page::Sessions => views::sessions(
            &snap,
            &c,
            views::SessionsFilter {
                node: q.node.as_deref(),
                manager: q.manager.as_deref(),
                by: q.by.as_deref(),
                settings: settings_open,
                model: q.model.as_deref(),
                can_change: can_say(&app, &v).is_ok(),
            },
        ),
        Page::Todo => {
            let pending = snap.pending_approvals();
            let filter = crate::todo::Filter {
                kind: q.kind.as_deref().and_then(crate::todo::Kind::of),
                place: q.place.as_deref().and_then(crate::todo::Where::of).unwrap_or(crate::todo::Where::All),
                q: q.q.as_deref().unwrap_or(""),
                done: q.view.as_deref() == Some("done"),
                fleet: Some((snap.sessions.iter().filter(|x| views::session_busy(x)).count(), snap.sessions.len())),
                limited: crate::out_of_usage::limited(&snap).values().sum(),
            };
            crate::todo::page(
                &crate::todo::entries(&waiting, &pending, &snap.sessions, &snap.limits),
                &crate::todo::unread(&snap, c.now),
                snap.done.as_deref(),
                q.item.as_deref(),
                filter,
                can_say(&app, &v),
                &c,
            )
        }
        Page::Managers => crate::managers::page(&snap, &c),
        Page::Events => views::events(&snap, &c),
        Page::Access => views::access(&snap, &c) + &views::approver_devices(&snap, &c),
        Page::Sync => crate::sync::page(&snap, &c),
        Page::Architecture => crate::arch::page(
            &snap,
            crate::arch::layout(q.layout.as_deref()),
            crate::arch::Theme::parse(q.theme.as_deref()),
        ),
        Page::Readings => views::readings(&snap, &c),
        Page::People | Page::Teams | Page::Rules | Page::Guests => {
            // An invite just made: its code, kept for this session, shown once and never put in an address.
            let fresh = which == Page::People && q.fragment.is_none();
            let invite = if fresh { app.take_flash("invite", &v.csrf).await } else { None };
            admin_page(&app, &v, which, invite.as_deref(), path, q.notes.as_deref()).await
        }
        Page::Outside => outside::page(&app, &v, q.inbox.as_deref(), q.fragment.is_none()).await,
    };
    // The note about hidden machines belongs to the pages that list machines, not to Usage.
    let hidden = hidden.filter(|h| which != Page::Usage || !h.contains("machine"));
    if let Some(h) = hidden {
        main.insert_str(0, &format!(r#"<p class="hint cap-hidden" role="note">{}</p>"#, esc(&h)));
    }
    if fleet_down && which == Page::Todo {
        // Not "Nothing waiting": the questions couldn't be read.
        main = format!(
            r#"<div class="notice is-warn" role="status">{}<p class="notice-text">Can't reach the control plane right now, so your questions can't be shown. This page tries again by itself.</p></div>"#,
            crate::icons::icon("alert-triangle")
        );
    }
    if let Some(m) = q.msg.as_deref().filter(|m| q.fragment.is_none() && notice_ok(&headers, m, q.t.as_deref())) {
        main.insert_str(
            0,
            &format!(
                r#"<div class="notice is-ok" role="status">{}<p class="notice-text">{}</p></div>"#,
                crate::icons::icon("check"),
                esc(m)
            ),
        );
    }
    if let Some(m) = q.warn.as_deref().filter(|m| q.fragment.is_none() && notice_ok(&headers, m, q.t.as_deref())) {
        let icon = crate::icons::icon("alert-triangle");
        let warn =
            format!(r#"<div class="notice is-warn" role="status">{icon}<p class="notice-text">{}</p></div>"#, esc(m));
        main.insert_str(0, &warn);
    }
    if let Some(m) = q.err.as_deref().filter(|m| q.fragment.is_none() && notice_ok(&headers, m, q.t.as_deref())) {
        let icon = crate::icons::icon("alert-triangle");
        let bad =
            format!(r#"<div class="notice is-bad" role="alert">{icon}<p class="notice-text">{}</p></div>"#, esc(m));
        main.insert_str(0, &bad);
    }
    // The section's heading and tabs, over the notices and the page (sc-11572).
    let key = if which == Page::Sessions && q.tab.as_deref() == Some("models") { "models" } else { "" };
    main = sections::wrap(which, key, main);
    if q.fragment.is_some() {
        // The live view replaces the whole of <main>, so the public demo's banner comes with it.
        if app.public.is_some() {
            main.insert_str(0, DEMO_BANNER);
        }
        let mut r = Html(main).into_response();
        counts.headers(&mut r);
        timing.finish(&mut r, path);
        return r;
    }
    let mut r = Html(with_counts(shell(which, &v, &app, &refresh, &main), counts)).into_response();
    timing.finish(&mut r, path);
    r
}

#[derive(Deserialize)]
struct SearchForm {
    csrf: String,
    q: String,
}

/// `POST /_/search`: every session's transcripts searched as the signed-in person (`POST /v1/search` with their
/// Fleetlayer-Person), shown on the Sessions page. A form, so the text is never in an address (or an access log), and
/// it's never logged here. Anyone signed in may search: what they see is only what they may read.
async fn search(State(app): St, headers: HeaderMap, Form(f): Form<SearchForm>) -> Response {
    let v = match viewer(&app, &headers, "/sessions").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !auth_eq(&v.csrf, &f.csrf) {
        return expired();
    }
    let q = f.q.trim().to_string();
    let through_node = match (&app.source, &app.node, &v.person) {
        (Source::Control(_), Some(peer), Some(p)) if q.chars().count() >= 3 => {
            Some(crate::through_node::search(peer, &q, &p.sub).await)
        }
        _ => None,
    };
    let answer = if q.chars().count() < 3 {
        Err("Search for at least 3 characters.".to_string())
    } else if let Some(crate::through_node::Got::Answer(v)) = through_node {
        Ok(v)
    } else if let Some(crate::through_node::Got::Failed(e)) = through_node {
        Err(e)
    } else {
        match (&app.source, app.acting_as(&v)) {
            (Source::Demo(d), _) => Ok(d.search(&q)),
            (Source::Control(c), Some(person)) => {
                let body = serde_json::json!({"q": q, "limit": 50});
                c.post_for("/v1/search", &body, Some(person)).await.map_err(|e| failed_words(&e))
            }
            (Source::Control(_), None) if v.person.is_none() => Err(
                "Search runs as a person, so it shows only what they may read: sign in with your account rather than the login key."
                    .to_string(),
            ),
            (Source::Control(_), None) => Err(
                "Search needs the dashboard's token to act as you: give it a delegate token (fleetlayer admin token add dashboard --scope delegate)."
                    .to_string(),
            ),
        }
    };
    let main = views::search_results(&q, answer.as_ref().map_err(String::as_str), &v.csrf);
    Html(shell(Page::Sessions, &v, &app, "", &main)).into_response()
}

#[derive(Deserialize, Default)]
struct NewSessionQuery {
    /// The machine chosen.
    node: Option<String>,
}

/// The person a session is started as, or the words saying why there's none: the signed-in person, through the
/// delegate token, never the login key or the dashboard's own rights. The control plane decides whether they may.
fn starter<'a>(app: &App, v: &'a Viewer) -> Result<Option<&'a str>, String> {
    match (&app.source, app.acting_as(v)) {
        (Source::Demo(_), _) => Ok(None),
        (Source::Control(_), Some(p)) => Ok(Some(p)),
        (Source::Control(_), None) if v.person.is_none() => {
            Err("A session is started by a person: sign in with your account rather than the login key.".into())
        }
        (Source::Control(_), None) => Err(
            "Starting a session needs the dashboard's token to act as you: give it a delegate token (fleetlayer admin token add dashboard --scope delegate)."
                .into(),
        ),
    }
}

/// What the person may start (`GET /v1/sessions/start` as them), or why it can't be shown.
async fn start_options(app: &App, v: &Viewer) -> Result<Value, String> {
    match (&app.source, starter(app, v)?) {
        (Source::Demo(d), _) => Ok(d.start_options()),
        (Source::Control(c), person) => {
            let mut options = c.get_for("/v1/sessions/start", person).await.map_err(|e| failed_words(&e))?;
            crate::new_session::with_fleet_folders(&mut options, &app.snapshot(v).await.sessions); // sc-10079
            Ok(options)
        }
    }
}

/// `GET /sessions/new`: the New session page (new_session.rs), with what the person may start from the control plane.
async fn page_new_session(State(app): St, headers: HeaderMap, Query(q): Query<NewSessionQuery>) -> Response {
    let v = match viewer(&app, &headers, "/sessions/new").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let options = start_options(&app, &v).await;
    let main =
        crate::new_session::page(options.as_ref().map_err(String::as_str), q.node.as_deref(), &v.csrf, None, None);
    Html(shell(Page::Sessions, &v, &app, "", &main)).into_response()
}

/// `POST /_/sessions/start`: starts a session as the signed-in person (`POST /v1/sessions/start` with their
/// Fleetlayer-Person), through the control plane's checks for a person's start (sc-9591, as the phone's). A form that's
/// theirs (its CSRF field); on success back to Sessions with what started, on a refusal the form again with what they
/// typed and the control plane's words. The first message is never logged here.
async fn start_session(State(app): St, headers: HeaderMap, Form(f): Form<crate::new_session::StartForm>) -> Response {
    let v = match viewer(&app, &headers, "/sessions/new").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !auth_eq(&v.csrf, &f.csrf) {
        return expired();
    }
    let done = match (crate::new_session::body(&f), starter(&app, &v)) {
        (Err(e), _) | (_, Err(e)) => Err(e),
        (Ok(body), Ok(person)) => match &app.source {
            Source::Demo(d) => d.start(&body),
            Source::Control(c) => c.post_for("/v1/sessions/start", &body, person).await,
        }
        .map_err(|e| failed_words(&e)),
    };
    match done {
        Ok(answer) => {
            app.cache.forget().await;
            tracing::info!(who = %v.label(), node = ?answer["node"].as_str(), tab = ?answer["tab"].as_str(), "started a session from the dashboard");
            // Its page once the fleet lists it; without an ID (a manager that doesn't say), Sessions with what started.
            match (answer["node"].as_str(), answer["sessionId"].as_str().filter(|s| !s.is_empty())) {
                (Some(node), Some(id)) => {
                    let tier = crate::new_session::tier_words(&answer)
                        .map(|w| format!("&{}", flash_qs(&headers, "tier", &w)))
                        .unwrap_or_default();
                    Redirect::to(&format!(
                        "/sessions/{}/{}?started={}{tier}",
                        enc(node),
                        enc(id),
                        enc(answer["tab"].as_str().unwrap_or_default())
                    ))
                    .into_response()
                }
                _ => {
                    let words = crate::new_session::done_words(&answer);
                    Redirect::to(&format!("/sessions?{}", flash_qs(&headers, "msg", &words))).into_response()
                }
            }
        }
        Err(e) => {
            let options = start_options(&app, &v).await;
            let main =
                crate::new_session::page(options.as_ref().map_err(String::as_str), None, &v.csrf, Some(&f), Some(&e));
            (StatusCode::UNPROCESSABLE_ENTITY, Html(shell(Page::Sessions, &v, &app, "", &main))).into_response()
        }
    }
}

#[derive(Deserialize, Default)]
struct SessionQuery {
    /// The page of the conversation before this offset (an earlier page's `offset`).
    before: Option<u64>,
    /// The Share pane open.
    share: Option<String>,
    /// What a share or Stop sharing did.
    msg: Option<String>,
    /// The notice's tag (`notice_tag`).
    t: Option<String>,
    /// Why a share or Stop sharing didn't go through.
    err: Option<String>,
    /// Just started from New session: until the fleet lists it, a page that waits for it.
    started: Option<String>,
    /// The waiting page's refresh.
    fragment: Option<String>,
    /// Why the start's usage tier wasn't set (with `t`, as a notice).
    tier: Option<String>,
    /// What a send from the message box did, or why it didn't go (with `t`), when the page went without script.
    said: Option<String>,
    unsaid: Option<String>,
    /// The conversation in the page itself, read before it's sent: the page without script (its `<noscript>` link).
    /// Otherwise the page goes at once and its script reads the conversation (`/chat?tail=1`, sc-12016).
    full: Option<String>,
}

fn enc(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// `GET /sessions/<node>/<session ID>`: one session's page, with its handoffs and a page of its conversation. Only a
/// session in the viewer's own view of the fleet has one (a 404 otherwise, so it says nothing of sessions they can't
/// see). The conversation is read as the person signed in, through the control plane's timeline with Fleetlayer-Person,
/// the same `read` check as `fleetlayer transcript` and the phone app; never with the dashboard's own rights, so the
/// login key's holder sees none. Nothing of it is kept here, and the page isn't cached.
async fn page_session(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    Query(q): Query<SessionQuery>,
) -> Response {
    let here = format!("/sessions/{}/{}", enc(&node), enc(&id));
    let v = match viewer(&app, &headers, &here).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let snap = app.snapshot(&v).await;
    // A start's tier problem, carried from New session to the session's page (only the dashboard's own notice).
    let tier = q.tier.as_deref().filter(|m| notice_ok(&headers, m, q.t.as_deref()));
    let tier_qs =
        tier.map(|m| format!("&tier={}&t={}", enc(m), enc(q.t.as_deref().unwrap_or_default()))).unwrap_or_default();
    let Some(x) = snap.sessions.iter().find(|s| s.node == node && s.session_id == id) else {
        if q.started.is_some() {
            // Started just now from New session (the dashboard's own redirect): wait for its node to list it.
            let main = crate::new_session::starting(&node, q.started.as_deref().unwrap_or_default(), tier);
            if q.fragment.is_some() {
                return Html(main).into_response();
            }
            let refresh =
                format!("{here}?started={}&fragment=1{tier_qs}", enc(q.started.as_deref().unwrap_or_default()));
            return Html(shell(Page::Sessions, &v, &app, &refresh, &main)).into_response();
        }
        return simple(StatusCode::NOT_FOUND, "Not here", r#"<p><a href="/sessions">Back to the sessions</a></p>"#);
    };
    // Listed now: the waiting page's refresh reloads into the session's own page.
    if q.started.is_some() && q.fragment.is_some() {
        let to = if tier_qs.is_empty() { here.clone() } else { format!("{here}?{}", &tier_qs[1..]) };
        return Redirect::to(&to).into_response();
    }
    // The conversation comes from the agent's own computer, through the control plane: a second or more for a session
    // on a laptop (sc-12016). The page doesn't wait for it: its script reads it (`/chat?tail=1`). An earlier page
    // (`before`) and the page without script (`full`) still read it first.
    let transcript = if q.before.is_none() && q.full.is_none() {
        None
    } else {
        Some(read_timeline(&app, &v, &node, &id, &x.name(), q.before.map(Read::Before)).await)
    };
    let handoffs = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(d), _) => d.handoffs(),
        (Source::Control(c), Some(person)) => c
            .get_for("/v1/handoffs?limit=1000", Some(person))
            .await
            .ok()
            .and_then(|v| v["handoffs"].as_array().cloned())
            .unwrap_or_default(),
        (Source::Control(_), None) => vec![],
    };
    let handoffs: Vec<Value> = handoffs
        .into_iter()
        .filter(|h| h["fromSessionId"].as_str() == Some(id.as_str()) || h["toSessionId"].as_str() == Some(id.as_str()))
        // The other end by its tab's name where this person can see it, never its raw ID (Nathan, 10 Dec 2026).
        .map(|mut h| {
            for (sid, name) in [("fromSessionId", "fromName"), ("toSessionId", "toName")] {
                if let Some(o) = h[sid].as_str().and_then(|i| snap.sessions.iter().find(|s| s.session_id == i)) {
                    h[name] = Value::String(o.name());
                }
            }
            h
        })
        .collect();
    let powers = app.powers(&v).await;
    let now = views::now_ms();
    // Before the context below, which can't be held over an await.
    let sharing = match app.sharing(&v, x).await {
        Some(mut s) => {
            let ok = |m: &String| notice_ok(&headers, m, q.t.as_deref());
            s.note = match (q.msg.as_ref().filter(|m| ok(m)), q.err.as_ref().filter(|m| ok(m))) {
                (_, Some(e)) => Some((false, e.clone())),
                (Some(m), None) => Some((true, m.clone())),
                _ => None,
            };
            s.open = q.share.is_some() || q.err.is_some();
            crate::share::pane(&node, &id, &s, &v.csrf, now)
        }
        None => String::new(),
    };
    let answered = answered_of(&app, &v, now).await;
    let stepup = |_: &str| None;
    let c = Ctx { can_act: powers.act, csrf: &v.csrf, now, stepup: &stepup, here: &here };
    let details_open = q.share.is_some() || q.err.is_some() || q.msg.is_some();
    let base = format!("/_/sessions/{}/{}", enc(&node), enc(&id));
    let can = can_say(&app, &v);
    let ok = |m: &String| notice_ok(&headers, m, q.t.as_deref());
    let note = match (q.said.as_ref().filter(|m| ok(m)), q.unsaid.as_ref().filter(|m| ok(m))) {
        (_, Some(e)) => Some(Err(e.as_str())),
        (Some(m), None) => Some(Ok(m.as_str())),
        _ => None,
    };
    let forms = crate::questions::forms_for(x, handle(&v), &answered);
    let counts = Counts::of(crate::questions::waiting(&snap, handle(&v), &answered, now).len(), &snap, powers.act);
    // Its questions and its prompt end the conversation, in its flow; only the queue and the message box stay at the
    // bottom of the window (Nathan, 8 Dec 2026: "no stuck question - make it just normal part of the scrolling chat").
    let waiting = format!(
        "{}{}",
        crate::questions::session_forms(x, &forms, &v.csrf, can, now),
        crate::prompt::card(x, &base, &v.csrf, can)
    );
    let foot = format!(
        "{}{}",
        views::session_queue(x, &base, &v.csrf, can.is_ok()),
        views::composer(x, &base, &v.csrf, person_id(&v).unwrap_or("you"), can, note)
    );
    // In Fleetlayer for Chrome's panel, only the chat: sharing, the model and restarts stay in the dashboard's own tab
    // (`crate::panel`).
    let sharing = if crate::panel::framed() {
        String::new()
    } else {
        sharing
            + &act::model_form(x, &base, &v.csrf, can.is_ok())
            + &act::rename_form(x, &base, &v.csrf, can.is_ok())
            + &act::restart_form(x, &base, &v.csrf, can.is_ok())
    };
    let mut main = views::session_page(
        x,
        &c,
        transcript.as_ref().map(|t| t.as_ref().map_err(String::as_str)),
        &handoffs,
        q.before,
        views::SessionParts { sharing: &sharing, details_open, waiting: &waiting, foot: &foot },
    );
    if let Some(t) = tier {
        // Under the page's head: what the person asked for that didn't happen.
        let at = main.find("</header>").map_or(0, |i| i + "</header>".len());
        main.insert_str(at, &crate::new_session::tier_notice(t));
    }
    let mut r = Html(with_counts(shell(Page::Sessions, &v, &app, "", &main), counts)).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// Which part of a conversation to read.
#[derive(Clone, Copy)]
enum Read {
    /// The page before this offset.
    Before(u64),
    /// Everything from this record on (a live update).
    After(u64),
}

/// A part of a session's conversation, read as the person signed in (the newest page when `read` is None), or why it
/// can't be shown.
async fn read_timeline(
    app: &App,
    v: &Viewer,
    node: &str,
    id: &str,
    tab: &str,
    read: Option<Read>,
) -> Result<Value, String> {
    if let (Source::Control(_), Some(peer), Some(p)) = (&app.source, &app.node, &v.person) {
        let (before, after) = match read {
            Some(Read::Before(b)) => (Some(b), None),
            Some(Read::After(a)) => (None, Some(a)),
            None => (None, None),
        };
        match crate::through_node::timeline(peer, &format!("{id}@{node}"), before, after, &p.sub).await {
            crate::through_node::Got::Answer(v) => return Ok(v),
            crate::through_node::Got::Failed(e) => return Err(e),
            crate::through_node::Got::NotSetUp => {}
        }
    }
    match (&app.source, app.acting_as(v)) {
        (Source::Demo(d), _) => Ok(match read {
            Some(Read::Before(b)) => d.timeline(tab, Some(b), None),
            Some(Read::After(a)) => d.timeline(tab, None, Some(a)),
            None => d.timeline(tab, None, None),
        }),
        (Source::Control(c), Some(person)) => {
            let mut path = format!("/v1/sessions/timeline?to={}", enc(&format!("{id}@{node}")));
            match read {
                Some(Read::Before(b)) => {
                    let _ = write!(path, "&before={b}");
                }
                Some(Read::After(a)) => {
                    let _ = write!(path, "&after={a}");
                }
                None => {}
            }
            c.get_for(&path, Some(person)).await.map_err(|e| failed_words(&e))
        }
        (Source::Control(_), None) if v.person.is_none() => Err("A conversation is shown only to a person, as the access policy lets them read it: sign in with your passkey rather than the login key.".into()),
        (Source::Control(_), None) => Err("Showing a conversation needs the dashboard's token to act as you: give it a delegate token (fleetlayer admin token add dashboard --scope delegate).".into()),
    }
}

#[derive(Deserialize)]
struct ChatQuery {
    /// Everything from this record on: the record the last row shown starts at.
    after: Option<u64>,
    /// The page before this offset (older messages).
    before: Option<u64>,
    /// The transcript the page shows: another means the conversation was replaced (cleared), and the page reloads.
    epoch: Option<String>,
    /// The newest page, for a session page sent without it (sc-12016): its rows, epoch and offset.
    tail: Option<u8>,
}

/// `GET /_/sessions/<node>/<session ID>/chat`: the session page's live updates (sc-9814), as JSON for its script.
/// `after`: the rows from that record on, rendered as the page renders them, with the session's status; `before`:
/// an earlier page's rows. Read as the person, like the page; only for a session in their view of the fleet.
async fn session_chat(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    Query(q): Query<ChatQuery>,
) -> Response {
    let here = format!("/sessions/{}/{}", enc(&node), enc(&id));
    let v = match viewer(&app, &headers, &here).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let snap = app.snapshot(&v).await;
    let Some(x) = snap.sessions.iter().find(|s| s.node == node && s.session_id == id) else {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({"message": "That session isn't in your view of the fleet."})),
        )
            .into_response();
    };
    let read = match (q.tail, q.before, q.after) {
        (Some(_), _, _) => None,
        (None, Some(b), _) => Some(Read::Before(b)),
        (None, None, a) => Some(Read::After(a.unwrap_or(0))),
    };
    let t = match read_timeline(&app, &v, &node, &id, &x.name(), read).await {
        Ok(t) => t,
        Err(why) => {
            // A refusal (the access policy, the dashboard's setup) is said as one; anything else is a computer that
            // didn't answer, which the page says quietly.
            let refused = why.contains("refused") || why.contains("access policy") || why.contains("delegate token");
            return (StatusCode::BAD_GATEWAY, axum::Json(serde_json::json!({"message": why, "refused": refused})))
                .into_response();
        }
    };
    let epoch = t["epoch"].as_str().unwrap_or_default();
    if q.tail.is_none() && q.epoch.as_deref().is_some_and(|e| e != epoch) {
        return no_store(axum::Json(serde_json::json!({"reset": true})).into_response());
    }
    let items = crate::chat::with_move(t["items"].as_array().cloned().unwrap_or_default(), x.moved.as_ref());
    let busy = views::session_busy(x);
    let w = crate::chat::Where { node: &node, id: &id };
    let html = crate::chat::rows_html(&crate::chat::rows(&items, !busy), &w);
    let base = format!("/_/sessions/{}/{}", enc(&node), enc(&id));
    let can = can_say(&app, &v);
    let now = views::now_ms();
    let answered = answered_of(&app, &v, now).await;
    let forms = crate::questions::forms_for(x, handle(&v), &answered);
    no_store(
        axum::Json(serde_json::json!({
            "epoch": epoch,
            "html": html,
            "offset": t["offset"],
            "status": views::session_status(x, views::now_ms()),
            "queue": views::session_queue(x, &base, &v.csrf, can.is_ok()),
            "prompt": crate::prompt::card(x, &base, &v.csrf, can),
            "promptId": crate::prompt::of(x).and_then(|p| p["id"].as_str()).unwrap_or_default(),
            "forms": crate::questions::session_forms(x, &forms, &v.csrf, can, now),
            "formsKey": crate::questions::forms_key(x, &forms),
            "busy": busy,
            "working": x.status() == "working",
            "elapsed": views::working_secs(x, now),
            "tool": crate::chat::running(&items),
        }))
        .into_response(),
    )
}

/// Whether the viewer may use a session's message box, or why not: a person signed in, and a dashboard token that may
/// act for them. Whether they may say something in that session is the control plane's to decide (`attach`).
pub(crate) fn can_say(app: &App, v: &Viewer) -> Result<(), &'static str> {
    if app.view_only {
        return Err(crate::view_only::SAYS);
    }
    match (&app.source, app.acting_as(v)) {
        (Source::Demo(_), _) | (Source::Control(_), Some(_)) => Ok(()),
        (Source::Control(_), None) if v.person.is_none() => {
            Err("Writing to a session needs a person: sign in with your passkey rather than the login key.")
        }
        (Source::Control(_), None) => Err(
            "Writing to a session needs the dashboard's token to act as you: give it a delegate token (fleetlayer admin token add dashboard --scope delegate).",
        ),
    }
}

fn no_store(mut r: Response) -> Response {
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

#[derive(Deserialize)]
struct ImageQuery {
    /// The record the image line is in.
    at: u64,
    /// The path the line names.
    path: String,
}

/// The most of one picture the dashboard passes on, as the control plane's own limit.
const IMAGE_MAX: u64 = 20 << 20;

/// `GET /_/sessions/<node>/<session ID>/image`: a picture an agent showed in its conversation (an `![…](path)`
/// line), read as the person through the control plane's image route, which checks the line is in the transcript and
/// reads only that file. Only PNG, JPEG, GIF and WebP pass, with their own type and nosniff, so nothing is served as a
/// page.
async fn session_image(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    Query(q): Query<ImageQuery>,
) -> Response {
    let here = format!("/sessions/{}/{}", enc(&node), enc(&id));
    let v = match viewer(&app, &headers, &here).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let snap = app.snapshot(&v).await;
    if !snap.sessions.iter().any(|s| s.node == node && s.session_id == id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (kind, bytes): (String, Vec<u8>) = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(d), _) => {
            let (k, b) = d.image();
            (k.to_string(), b.to_vec())
        }
        (Source::Control(c), Some(person)) => {
            let mut out = Vec::new();
            let mut kind;
            let mut offset = 0u64;
            loop {
                let path = format!(
                    "/v1/sessions/image?to={}&at={}&path={}&offset={offset}",
                    enc(&format!("{id}@{node}")),
                    q.at,
                    enc(&q.path)
                );
                let piece = match c.get_for(&path, Some(person)).await {
                    Ok(p) => p,
                    Err(Failed::Missing(_)) => return StatusCode::NOT_FOUND.into_response(),
                    Err(Failed::Refused(_) | Failed::Unauthorized(_)) => return StatusCode::FORBIDDEN.into_response(),
                    Err(Failed::Down(_)) => return StatusCode::BAD_GATEWAY.into_response(),
                };
                use base64::Engine as _;
                let Some(data) =
                    piece["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
                else {
                    return StatusCode::BAD_GATEWAY.into_response();
                };
                out.extend_from_slice(&data);
                kind = piece["type"].as_str().unwrap_or_default().to_string();
                let size = piece["size"].as_u64().unwrap_or(0);
                let next = piece["next"].as_u64().unwrap_or(size);
                if size > IMAGE_MAX || out.len() as u64 > IMAGE_MAX {
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                }
                if data.is_empty() || next <= offset || next >= size {
                    break;
                }
                offset = next;
            }
            (kind, out)
        }
        (Source::Control(_), None) => return StatusCode::FORBIDDEN.into_response(),
    };
    let kind = match kind.as_str() {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" => kind,
        _ => return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response(),
    };
    let mut r = bytes.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&kind).unwrap_or(HeaderValue::from_static("image/png")));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=300"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    r
}

// ------------------------------------------------------------------ sharing a session (sc-9063)

/// Back to a session's page, its Share pane open, saying what happened (`msg`) or why not (`err`).
fn back_to_session(headers: &HeaderMap, node: &str, id: &str, done: Result<String, String>) -> Response {
    let (k, m) = match &done {
        Ok(m) => ("msg", m),
        Err(e) => ("err", e),
    };
    Redirect::to(&format!("/sessions/{}/{}?share=1&{}#share", enc(node), enc(id), flash_qs(headers, k, m)))
        .into_response()
}

/// The person a share is made as: the signed-in person, through the delegate token, from a form that's theirs, for a
/// session in their view of the fleet. Chat shares are made only by a person, so never the login key or the
/// dashboard's own rights. The control plane decides whether they may share it.
#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
async fn sharer(
    app: &App,
    headers: &HeaderMap,
    csrf: &str,
    node: &str,
    id: &str,
) -> Result<(Viewer, Option<String>), Response> {
    let here = format!("/sessions/{}/{}", enc(node), enc(id));
    let v = viewer(app, headers, &here).await?;
    if !auth_eq(&v.csrf, csrf) {
        return Err(expired());
    }
    let snap = app.snapshot(&v).await;
    if !snap.sessions.iter().any(|s| s.node == node && s.session_id == id) {
        return Err(simple(
            StatusCode::NOT_FOUND,
            "Not here",
            r#"<p><a href="/sessions">Back to the sessions</a></p>"#,
        ));
    }
    let person = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => None,
        (Source::Control(_), Some(p)) => Some(p.to_string()),
        (Source::Control(_), None) if v.person.is_none() => {
            return Err(back_to_session(
                headers,
                node,
                id,
                Err("A session is shared by a person: sign in with your passkey rather than the login key.".into()),
            ));
        }
        (Source::Control(_), None) => {
            return Err(back_to_session(headers,
                node,
                id,
                Err("Sharing needs the dashboard's token to act as you: give it a delegate token (fleetlayer admin token add dashboard --scope delegate).".into()),
            ));
        }
    };
    Ok((v, person))
}

/// `POST /_/sessions/<node>/<session ID>/share`: share the session with a person or a team, to read or to chat, as
/// the signed-in person (`POST /v1/shares` with their Fleetlayer-Person). The control plane decides, records it as
/// theirs and tells the grantee; its refusal is shown as it words it.
async fn session_share(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id)): UrlPath<(String, String)>,
    Form(f): Form<crate::share::ShareForm>,
) -> Response {
    let (v, person) = match sharer(&app, &headers, &f.csrf, &node, &id).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    // Chat lets them approve prompts as this person: their passkey again first, unless they used it in the last few
    // minutes, as for a change to people. They come back to the session's page and share again. (The control plane
    // checks it too, and refuses a chat share without it.)
    if f.verb == "chat" && !v.fresh(crate::admin::FRESH_SECS) && app.auth.oidc.is_some() {
        let next = format!(
            "/sessions/{}/{}?share=1&msg={}",
            enc(&node),
            enc(&id),
            enc("Signed in again with your passkey. Now choose Chat and share it.")
        );
        return Redirect::to(&format!("/_/login/start?fresh=1&next={}", enc(&next))).into_response();
    }
    let body = match crate::share::body(&node, &id, &f, views::now_ms()) {
        Ok(b) => b,
        Err(e) => return back_to_session(&headers, &node, &id, Err(e)),
    };
    let done = match &app.source {
        Source::Demo(d) => d.share(&body),
        Source::Control(c) => c.post_in_session("/v1/shares", &body, person.as_deref(), app.acting_sid(&v)).await,
    };
    app.cache.forget().await;
    match done {
        Ok(answer) => {
            tracing::info!(who = %v.label(), session = %format!("{id}@{node}"), to = %f.to, verb = %body["verb"], "shared a session from the dashboard");
            back_to_session(&headers, &node, &id, Ok(crate::share::done_words(&answer)))
        }
        Err(e) => back_to_session(&headers, &node, &id, Err(failed_words(&e))),
    }
}

/// `POST /_/sessions/<node>/<session ID>/shares/<share ID>/end`: Stop sharing, as the signed-in person
/// (`POST /v1/shares/<id>/end`).
async fn session_share_end(
    State(app): St,
    headers: HeaderMap,
    UrlPath((node, id, share)): UrlPath<(String, String, String)>,
    Form(f): Form<CsrfForm>,
) -> Response {
    let (v, person) = match sharer(&app, &headers, &f.csrf, &node, &id).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let done = match &app.source {
        Source::Demo(_) => Ok(Value::Null),
        Source::Control(c) => {
            let path = format!("/v1/shares/{}/end", crate::share::path_segment(&share));
            c.post_for(&path, &serde_json::json!({}), person.as_deref()).await
        }
    };
    app.cache.forget().await;
    match done {
        Ok(_) => {
            tracing::info!(who = %v.label(), share = %share, "stopped sharing a session from the dashboard");
            back_to_session(
                &headers,
                &node,
                &id,
                Ok("Stopped sharing: they can't see it through that share any more.".into()),
            )
        }
        Err(e) => back_to_session(&headers, &node, &id, Err(failed_words(&e))),
    }
}

async fn not_found(State(app): St, headers: HeaderMap) -> Response {
    if app.auth.viewer(&headers).await.is_none() {
        return Redirect::to("/_/login").into_response();
    }
    simple(StatusCode::NOT_FOUND, "Not here", r#"<p><a href="/">Back to the overview</a></p>"#)
}

// ------------------------------------------------------------------ links on the Services page

#[derive(Deserialize)]
struct LinkForm {
    csrf: String,
    name: String,
    url: String,
    #[serde(default)]
    description: Option<String>,
}

/// `POST /_/links`: add a link to a service Fleetlayer doesn't run, as this person (one of the tenant's admins).
async fn link_add(State(app): St, headers: HeaderMap, Form(f): Form<LinkForm>) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = serde_json::json!({"name": f.name.trim(), "url": f.url.trim(),
        "description": f.description.as_deref().map(str::trim).filter(|d| !d.is_empty())});
    let done = match &app.source {
        Source::Demo(_) => Ok(Value::Null),
        Source::Control(c) => c.post_for("/v1/links", &body, app.acting_as(&v)).await,
    };
    app.cache.forget().await;
    match done {
        Ok(_) => {
            tracing::info!(who = %v.label(), name = %f.name, "added a link from the dashboard");
            back(&headers, Some("/services"), &format!("Added {}.", f.name.trim()))
        }
        Err(e) => back_bad(&headers, Some("/services"), &failed_words(&e)),
    }
}

/// `POST /_/approver_keys/<id>/remove`: remove a device's approver key for good (one added by mistake, or not by them).
async fn approver_key_remove(
    State(app): St,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    Form(f): Form<CsrfForm>,
) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let path = format!("/v1/approver_keys/{}", form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>());
    let done = match &app.source {
        Source::Demo(_) => Ok(Value::Null),
        Source::Control(c) => c.delete_for(&path, app.acting_as(&v)).await,
    };
    app.cache.forget().await;
    match done {
        Ok(_) => back(&headers, Some("/access"), "Removed that device: it approves nothing from now on."),
        Err(e) => back_bad(&headers, Some("/access"), &failed_words(&e)),
    }
}

/// The Notifications form on the Access page: a box per kind and route, a marker for a kind still on the default, and
/// the "Back to the default" button's kind.
#[derive(Debug, Default, serde::Deserialize)]
pub struct NotifyForm {
    csrf: String,
    #[serde(default)]
    shared_slack: Option<String>,
    #[serde(default)]
    shared_email: Option<String>,
    #[serde(default)]
    shared_default: Option<String>,
    #[serde(default)]
    mentioned_slack: Option<String>,
    #[serde(default)]
    mentioned_email: Option<String>,
    #[serde(default)]
    mentioned_default: Option<String>,
    #[serde(default)]
    pages_email: Option<String>,
    #[serde(default)]
    reset: Option<String>,
}

/// The `PUT /v1/me/notifications` body a Notifications form makes: per kind, the routes ticked; a kind still on the
/// default with nothing ticked stays on it (null), and so does the kind whose "Back to the default" was pressed.
pub fn notify_body(f: &NotifyForm) -> Value {
    let kind = |k: &str, slack: &Option<String>, email: &Option<String>, default: &Option<String>| {
        if f.reset.as_deref() == Some(k) || (default.is_some() && slack.is_none() && email.is_none()) {
            return Value::Null;
        }
        let mut r = vec![];
        if slack.is_some() {
            r.push("slack");
        }
        if email.is_some() {
            r.push("email");
        }
        serde_json::json!(r)
    };
    serde_json::json!({"kinds": {
        "shared": kind("shared", &f.shared_slack, &f.shared_email, &f.shared_default),
        "mentioned": kind("mentioned", &f.mentioned_slack, &f.mentioned_email, &f.mentioned_default),
        // Pages by email: on when ticked, else back to the default, which is off.
        "pages": if f.pages_email.is_some() { serde_json::json!(["email"]) } else { Value::Null },
    }})
}

/// `POST /_/notifications`: the signed-in person's own notification settings, saved as them. Anyone signed in may:
/// it changes nothing but how they're told. The login key's holder has no settings to save.
async fn notifications_save(State(app): St, headers: HeaderMap, Form(f): Form<NotifyForm>) -> Response {
    let v = match viewer(&app, &headers, "/access").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !auth_eq(&v.csrf, &f.csrf) {
        return expired();
    }
    let body = notify_body(&f);
    let done = match (&app.source, app.acting_as(&v)) {
        (Source::Demo(_), _) => Ok(Value::Null),
        (Source::Control(c), Some(person)) => c.put_for("/v1/me/notifications", &body, Some(person)).await,
        (Source::Control(_), None) => {
            return back(
                &headers,
                Some("/access"),
                "Notification settings are a person's own: sign in with your passkey, and give the dashboard a delegate token.",
            );
        }
    };
    app.cache.forget().await;
    match done {
        Ok(_) => {
            tracing::info!(who = %v.label(), "saved their notification settings from the dashboard");
            back(&headers, Some("/access"), "Saved your notification settings.")
        }
        Err(e) => back_bad(&headers, Some("/access"), &failed_words(&e)),
    }
}

/// `POST /_/links/<name>/remove`.
async fn link_remove(
    State(app): St,
    headers: HeaderMap,
    UrlPath(name): UrlPath<String>,
    Form(f): Form<CsrfForm>,
) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let path = format!("/v1/links/{}", form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>());
    let done = match &app.source {
        Source::Demo(_) => Ok(Value::Null),
        Source::Control(c) => c.delete_for(&path, app.acting_as(&v)).await,
    };
    app.cache.forget().await;
    match done {
        Ok(_) => back(&headers, Some("/services"), &format!("Removed {name}.")),
        Err(e) => back_bad(&headers, Some("/services"), &failed_words(&e)),
    }
}

// ------------------------------------------------------------------ people, teams and rules

/// The demo's made-up people, teams and policy.
fn demo_people() -> Value {
    serde_json::json!({"name": "the demo fleet", "members": [
        {"person": "p_alex", "display_name": "Alex Moreau", "handle": "alex", "role": "admin", "teams": ["everyone", "platform"]},
        {"person": "p_jun", "display_name": "Jun Takeda", "handle": "jun", "role": "member", "teams": ["everyone", "design"]},
        {"person": "p_rosa", "display_name": "Rosa Lindqvist", "handle": "rosa", "role": "member", "teams": ["everyone", "platform"]}],
     "invites": [{"handle": "sam", "role": "member", "created_by": "person:alex (via dashboard)", "expires_at": crate::views::now_ms() + 6 * 86_400_000}],
     "teams": [{"name": "everyone", "members": []},
               {"name": "design", "parent": null, "members": [["jun", "member", null]]},
               {"name": "platform", "parent": null, "members": [["alex", "maintainer", null], ["rosa", "member", null]]}]})
}

fn demo_policy() -> Value {
    let signed_at = crate::views::now_ms() / 1000 - 3 * 86_400;
    serde_json::json!({"text": "version: 2\ndefault: deny\n", "builtin": false,
        "signed": {"version": 4, "hash": "5f0c", "at": signed_at, "by": {"kid": "k7m2q9xw4hdn3rtp", "alg": "ES256"}},
        "policy": {"default": "deny",
        "deny": [{"who": "*@reviewer", "can": ["message"], "to": ["*@workers"], "why": "it reads strangers' text"}],
        "allow": [{"who": ["*@workers"], "can": ["message", "use_tool"], "to": ["*@workers", "tool:browser@laptop"]},
                  {"who": ["team:platform"], "can": ["admin"], "to": ["service:dashboard"]}],
        "roles": {"ops-admin": {"who": "*@ops", "activation": "window", "why": "changes the servers"}}}})
}

/// Who the people pages act as, for the control plane: the signed-in person (through the delegate token), or the
/// login key's holder (through the admin token).
async fn admin_page(
    app: &App,
    v: &Viewer,
    which: Page,
    invite: Option<&str>,
    here: &str,
    open_notes: Option<&str>,
) -> String {
    let title = NAV.iter().find(|(p, _, _)| *p == which).map(|(_, _, t)| *t).unwrap_or("People");
    let path = match which {
        Page::Rules => "/v1/policy",
        Page::Guests => "/v1/guests",
        _ => "/v1/people",
    };
    let got = match &app.source {
        Source::Demo(_) => Ok(match which {
            Page::Rules => demo_policy(),
            Page::Guests => crate::demo::guests(),
            _ => demo_people(),
        }),
        Source::Control(c) => c.get_for(path, app.acting_as(v)).await,
    };
    let data = match got {
        Ok(d) => d,
        Err(Failed::Refused(why) | Failed::Unauthorized(why)) => return crate::admin::refused(title, &why),
        Err(e) => return crate::admin::refused(title, &format!("The control plane didn't answer: {e}.")),
    };
    let f = crate::admin::Forms { csrf: &v.csrf, here };
    match which {
        Page::Teams => crate::admin::teams(&data, &f),
        Page::Rules => crate::admin::rules(&data),
        Page::Guests => crate::admin::guests(&data, &f, crate::views::now_ms(), open_notes),
        _ => {
            let link = invite.map(|code| match &app.issuer {
                Some(i) => {
                    format!("{i}/invite?code={}", form_urlencoded::byte_serialize(code.as_bytes()).collect::<String>())
                }
                None => code.to_string(),
            });
            crate::admin::people(&data, &f, v.person.as_ref().map(|p| p.sub.as_str()), link.as_deref())
        }
    }
}

#[derive(Deserialize)]
struct PeopleForm {
    csrf: String,
    #[serde(default)]
    back: Option<String>,
    #[serde(default)]
    handle: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    team: Option<String>,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    add: Option<String>,
}

/// `POST /_/people/<action>`: one change to the fleet's people or teams, made by the control plane as this person.
async fn people_change(
    State(app): St,
    headers: HeaderMap,
    UrlPath(action): UrlPath<String>,
    Form(f): Form<PeopleForm>,
) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let to = f.back.as_deref();
    let add = f.add.as_deref().map(|a| a != "false");
    // Every change grants or takes away rights: their passkey again first, unless they used it in the last few
    // minutes. They come back to the page and press again. (The control plane checks it too.)
    if !v.fresh(crate::admin::FRESH_SECS) && app.auth.oidc.is_some() {
        let next = format!(
            "{}?msg={}",
            to.and_then(|t| NAV.iter().find(|(_, h, _)| *h == t).map(|(_, h, _)| *h)).unwrap_or("/people"),
            form_urlencoded::byte_serialize("Signed in again with your passkey. Now make the change.".as_bytes())
                .collect::<String>()
        );
        let enc: String = form_urlencoded::byte_serialize(next.as_bytes()).collect();
        return Redirect::to(&format!("/_/login/start?fresh=1&next={enc}")).into_response();
    }
    if action == "invite" && matches!(app.source, Source::Demo(_)) {
        return back(&headers, to, "Demo: an invite code would be made, shown once here for you to send.");
    }
    if action == "invite" && !app.invite_allowed(&v).await {
        return back_bad(&headers, to, "That's 20 invites in the last hour, the limit. Try again later.");
    }
    // Said before the form's fields go into the change.
    let words = people_done(&action, &f);
    let change = serde_json::json!({"handle": f.handle, "role": f.role, "team": f.team,
        "parent": f.parent.filter(|p| !p.is_empty()), "add": add});
    let done = match &app.source {
        Source::Demo(_) => Ok(serde_json::json!({"code": "demo-invite"})),
        Source::Control(c) => {
            let path = format!("/v1/people/{}", form_urlencoded::byte_serialize(action.as_bytes()).collect::<String>());
            c.post_in_session(&path, &change, app.acting_as(&v), app.acting_sid(&v)).await
        }
    };
    match done {
        Ok(r) if action == "invite" => {
            tracing::info!(who = %v.label(), handle = ?f.handle, "made an invite from the dashboard");
            app.set_flash("invite", &v.csrf, r["code"].as_str().unwrap_or_default()).await;
            Redirect::to("/people").into_response()
        }
        Ok(_) => {
            tracing::info!(who = %v.label(), action, handle = ?f.handle, team = ?f.team, "changed people from the dashboard");
            back(&headers, to, &words)
        }
        Err(e) => back_bad(&headers, to, &failed_words(&e)),
    }
}

#[derive(Deserialize)]
struct DeclineForm {
    csrf: String,
    #[serde(default)]
    message: Option<String>,
}

/// `POST /_/guests/<name>/decline`: decline a guest, by the control plane as this person. Narrowing, so no fresh
/// passkey; the control plane lets only the tenant's admins.
async fn guest_decline(
    State(app): St,
    headers: HeaderMap,
    UrlPath(name): UrlPath<String>,
    Form(f): Form<DeclineForm>,
) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let message = f.message.as_deref().map(str::trim).filter(|m| !m.is_empty());
    let done = match &app.source {
        Source::Demo(_) => Ok(serde_json::json!({"declined": name})),
        Source::Control(c) => {
            let path =
                format!("/v1/guests/{}/decline", form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>());
            c.post_for(&path, &serde_json::json!({"message": message}), app.acting_as(&v)).await
        }
    };
    match done {
        Ok(_) => {
            tracing::info!(who = %v.label(), guest = %name, "declined a guest from the dashboard");
            back(
                &headers,
                Some("/guests"),
                &format!("{name} is declined: it's told, and its interview ends within a few seconds."),
            )
        }
        Err(e) => back_bad(&headers, Some("/guests"), &failed_words(&e)),
    }
}

/// `POST /_/guests/<name>/promote`: ask for the guest's promotion from the person's approver device (sc-9359). The
/// plane signer builds what the device shows and checks the approval itself; when it won't take one, its command is
/// shown.
async fn guest_promote(
    State(app): St,
    headers: HeaderMap,
    UrlPath(name): UrlPath<String>,
    Form(f): Form<CsrfForm>,
) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let done = match &app.source {
        Source::Demo(_) => Ok(serde_json::json!({"filed": "ap_demo"})),
        Source::Control(c) => {
            let path =
                format!("/v1/guests/{}/promote", form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>());
            c.post_for(&path, &serde_json::json!({}), app.acting_as(&v)).await
        }
    };
    let done = match done {
        Ok(r) if r.get("filed").is_some() || r.get("waiting").is_some() => Ok({
            tracing::info!(who = %v.label(), guest = %name, "asked to promote a guest from the dashboard");
            format!(
                "Approve {name}'s promotion on your approver device. It shows the control plane's own words about the \
                 guest: check its read-back code with the guest's operator first."
            )
        }),
        Ok(r) => Err(format!(
            "The control plane won't take it from a device: {}. On the machine that signs for it, as the signer's Unix \
                user, run: {}",
            r["refused"].as_str().unwrap_or("no reason given"),
            r["command"].as_str().unwrap_or("fleetlayer-plane-signer promote")
        )),
        Err(e) => Err(failed_words(&e)),
    };
    back_done(&headers, Some("/guests"), done)
}

// ------------------------------------------------------------------ actions

#[derive(Deserialize)]
struct DecideForm {
    csrf: String,
    decision: String,
    /// The page the form was on, to go back to (the browser sends no Referer: `no-referrer`).
    #[serde(default)]
    back: Option<String>,
}

#[derive(Deserialize)]
struct CsrfForm {
    csrf: String,
    #[serde(default)]
    back: Option<String>,
}

/// Where to go back to after an action that went through: the page the form was on, when that's a page here, else
/// Needs you, with `msg` as a green notice.
pub(crate) fn back(headers: &HeaderMap, from: Option<&str>, msg: &str) -> Response {
    back_with(headers, from, "msg", msg)
}

/// The same, for an action that didn't go through: `msg` as a red notice, never a green tick (sc-12723).
pub(crate) fn back_bad(headers: &HeaderMap, from: Option<&str>, msg: &str) -> Response {
    back_with(headers, from, "err", msg)
}

/// `back` or `back_bad`, as `done` says.
fn back_done(headers: &HeaderMap, from: Option<&str>, done: Result<impl AsRef<str>, impl AsRef<str>>) -> Response {
    match done {
        Ok(m) => back(headers, from, m.as_ref()),
        Err(m) => back_bad(headers, from, m.as_ref()),
    }
}

fn back_with(headers: &HeaderMap, from: Option<&str>, key: &str, msg: &str) -> Response {
    // Needs you comes back on the item it names (`?item=`: the next one, after deciding one), any other page bare.
    let (path, item) = match from.and_then(|f| f.split_once('?')) {
        Some((p, q)) => (Some(p), form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "item").map(|(_, v)| v)),
        None => (from, None),
    };
    let named = path.and_then(|f| NAV.iter().find(|(_, h, _)| *h == f).map(|(_, h, _)| *h));
    let item =
        item.filter(|_| named == Some("/needs-you")).map(|i| format!("item={}&", views::enc(&i))).unwrap_or_default();
    let path = named.unwrap_or("/needs-you");
    Redirect::to(&format!("{path}?{item}{}", flash_qs(headers, key, msg))).into_response()
}

// ------------------------------------------------------------------ notices after an action

/// The notices a page may show without a tag: the ones sent through the sign-in service's passkey page, which comes
/// back with a new session.
const PLAIN_NOTICES: &[&str] = &[
    "Signed in again with your passkey. Now choose Chat and share it.",
    "Signed in again with your passkey. Now make the change.",
];

/// What a notice is bound to: the visitor's session cookie, or the public demo's visitor cookie.
fn notice_binding(headers: &HeaderMap) -> Option<String> {
    auth::session_id(headers).or_else(|| cookie(headers, VISITOR_COOKIE))
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.is_empty())
}

/// A notice's tag: a keyed hash of the notice and the visitor it's for, under a key made at start. A link someone
/// else made (`?msg=Your account is locked, call…`) shows nothing, nor does one carried to another browser, so the
/// page never shows text a stranger chose.
fn notice_tag(binding: &str, msg: &str) -> String {
    use sha2::{Digest, Sha256};
    static KEY: std::sync::LazyLock<String> = std::sync::LazyLock::new(auth::new_id);
    let inner = Sha256::new()
        .chain_update(KEY.as_bytes())
        .chain_update([0])
        .chain_update(binding)
        .chain_update([0])
        .chain_update(msg)
        .finalize();
    let outer = Sha256::new().chain_update(KEY.as_bytes()).chain_update(inner).finalize();
    hex::encode(&outer[..12])
}

/// `<k>=<notice>&t=<tag>`, for a redirect back to a page here.
fn flash_qs(headers: &HeaderMap, k: &str, msg: &str) -> String {
    let t = notice_binding(headers).map(|b| notice_tag(&b, msg)).unwrap_or_default();
    format!("{k}={}&t={t}", enc(msg))
}

/// Whether a page shows notice `msg` that came with tag `t`.
fn notice_ok(headers: &HeaderMap, msg: &str, t: Option<&str>) -> bool {
    if PLAIN_NOTICES.contains(&msg) {
        return true;
    }
    let (Some(b), Some(t)) = (notice_binding(headers), t) else { return false };
    auth_eq(&notice_tag(&b, msg), t)
}

/// The viewer, when they may act and the form is theirs.
#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
pub(crate) async fn actor(app: &App, headers: &HeaderMap, csrf: &str) -> Result<Viewer, Response> {
    let v = viewer(app, headers, "/needs-you").await?;
    if !auth_eq(&v.csrf, csrf) {
        return Err(expired());
    }
    if v.person.is_some() {
        match app.auth.may_act(&v).await {
            Access::Yes => {}
            Access::No => {
                return Err(simple(
                    StatusCode::FORBIDDEN,
                    "Not yours to decide",
                    "<p>Deciding requests and closing windows needs <code>admin</code> on the dashboard in the access policy.</p>",
                ));
            }
            Access::CantTell(_) => {
                return Err(simple(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Try again soon",
                    "<p>Your access can't be checked right now.</p>",
                ));
            }
        }
    }
    if !app.powers(&v).await.act {
        return Err(simple(
            StatusCode::FORBIDDEN,
            "Not from here",
            "<p>The dashboard's control plane token can't act for you. Signed-in people act through a delegate token \
            (<code>fleetlayer admin token add dashboard --scope delegate</code>); the login key through an admin token.</p>",
        ));
    }
    Ok(v)
}

pub(crate) fn auth_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What a change on People did, in words: never a bare "Done." (sc-12723).
fn people_done(action: &str, f: &PeopleForm) -> String {
    let who = f.handle.as_deref().filter(|h| !h.is_empty());
    let team = f.team.as_deref().filter(|t| !t.is_empty());
    let added = f.add.as_deref() != Some("false");
    match (action, who, team) {
        ("invite_revoke", ..) => "Invite withdrawn: its link no longer works.".into(),
        ("member_remove", Some(h), _) => format!("Removed {h}."),
        ("team_add", _, Some(t)) => format!("Made the team {t}."),
        ("team_remove", _, Some(t)) => format!("Removed the team {t}."),
        ("team_member", Some(h), Some(t)) if added => format!("Added {h} to {t}."),
        ("team_member", Some(h), Some(t)) => format!("Took {h} off {t}."),
        _ => "Saved the change.".into(),
    }
}

pub(crate) fn failed_words(e: &Failed) -> String {
    match e {
        Failed::Refused(m) | Failed::Unauthorized(m) => format!("The control plane refused: {m}."),
        Failed::Missing(m) => format!("Nothing to do: {m}."),
        Failed::Down(m) => format!("That didn't go through: {m}."),
    }
}

async fn decide(
    State(app): St,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    Form(f): Form<DecideForm>,
) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let approve = match f.decision.as_str() {
        "approve" => true,
        "deny" => false,
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    decided(&headers, f.back.as_deref(), decide_now(&app, &v, &id, approve).await)
}

/// Decide request `id` as `v`, and the words saying how it went (`Err` when it didn't).
async fn decide_now(app: &App, v: &Viewer, id: &str, approve: bool) -> Result<String, String> {
    // Opening a role window needs the approver's own passkey for that request: only a signed-in person, through a
    // delegate token, approves one here (the control plane checks the step-up); never the admin token. So an approval
    // goes ahead only when a fresh read shows the request, and that it doesn't open a window or this person may.
    if approve {
        let fresh = match &app.source {
            Source::Control(c) => c
                .get("/v1/approvals")
                .await
                .ok()
                .and_then(|v| serde_json::from_value::<Vec<crate::model::Approval>>(v["approvals"].clone()).ok()),
            Source::Demo(d) => Some(d.snapshot().approvals),
        };
        let Some(list) = fresh else {
            return Err(
                "The request can't be read from the control plane right now, so nothing was approved. Try again."
                    .into(),
            );
        };
        let Some(a) = list.iter().find(|a| a.id == id && a.status == "pending") else {
            return Err("That request isn't waiting any more.".into());
        };
        if a.verb == "activate" && !app.powers(v).await.windows {
            return Err(
                "Opening a role window is approved with your passkey: sign in to the dashboard as yourself, or \
                        approve it from your deck."
                    .into(),
            );
        }
    }
    let msg = match &app.source {
        Source::Demo(_) => Ok(format!("Demo: the request would be {}.", if approve { "approved" } else { "denied" })),
        Source::Control(c) => match c.decide(id, approve, app.acting_as(v)).await {
            Ok(_) => {
                tracing::info!(who = %v.label(), id, approve, "decided a request from the dashboard");
                app.cache.decided(id, approve);
                Ok(format!("{} the request.", if approve { "Approved" } else { "Denied" }))
            }
            Err(e) => Err(failed_words(&e)),
        },
    };
    app.cache.forget().await;
    msg
}

/// A decision's outcome: as JSON (`{ok, words}`) to Needs you's script, which decides in the background (Nathan, 9
/// Dec: the page moves on at once and only a refusal brings it back), else back to the page with it said.
fn decided(headers: &HeaderMap, to: Option<&str>, done: Result<String, String>) -> Response {
    let json =
        headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("application/json"));
    if json {
        let (status, ok, words) = match done {
            Ok(w) => (StatusCode::OK, true, w),
            Err(w) => (StatusCode::UNPROCESSABLE_ENTITY, false, w),
        };
        return no_store((status, axum::Json(serde_json::json!({"ok": ok, "words": words}))).into_response());
    }
    back_done(headers, to, done)
}

/// Revoke on the Access page: take back an approval before it runs out (sc-10504). The control plane checks the person
/// decides such requests.
async fn revoke(State(app): St, headers: HeaderMap, UrlPath(id): UrlPath<String>, Form(f): Form<CsrfForm>) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let done = match &app.source {
        Source::Demo(_) => Ok("Demo: the approval would be revoked.".to_string()),
        Source::Control(c) => match c.revoke(&id, app.acting_as(&v)).await {
            Ok(r) => {
                tracing::info!(who = %v.label(), id, "revoked an approval from the dashboard");
                Ok(r["line"].as_str().map(str::to_string).unwrap_or_else(|| "Revoked it.".into()))
            }
            Err(e) => Err(failed_words(&e)),
        },
    };
    app.cache.forget().await;
    back_done(&headers, f.back.as_deref(), done)
}

async fn close_window(
    State(app): St,
    headers: HeaderMap,
    UrlPath(role): UrlPath<String>,
    Form(f): Form<CsrfForm>,
) -> Response {
    let v = match actor(&app, &headers, &f.csrf).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let done = match &app.source {
        Source::Demo(_) => Ok(format!("Demo: the {role} window would close.")),
        Source::Control(c) => match c.close_window(&role, app.acting_as(&v)).await {
            Ok(r) if r["closed"].as_bool() == Some(false) => Ok(format!("The {role} window was already closed.")),
            Ok(_) => {
                tracing::info!(who = %v.label(), role, "closed a window from the dashboard");
                Ok(format!("Closed the {role} window."))
            }
            Err(e) => Err(failed_words(&e)),
        },
    };
    app.cache.forget().await;
    back_done(&headers, f.back.as_deref(), done)
}

#[cfg(test)]
mod tests {
    use super::*;
    mod approve;
    mod models;
    mod questions;
    mod sealed_notes;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[test]
    fn try_again_reloads_the_page_on_this_site_only() {
        let body = try_again_body("words", "/sessions?x=1&y=2");
        assert!(body.contains(r#"href="/sessions?x=1&amp;y=2">Try again</a>"#), "{body}");
        for elsewhere in ["https://evil.example/", "//evil.example/", "/\\evil.example/", ""] {
            assert!(try_again_body("words", elsewhere).contains(r#"href="/">Try again"#), "{elsewhere}");
        }
    }

    fn demo() -> Arc<App> {
        Arc::new(App::new(
            Source::Demo(crate::demo::Demo::new()),
            Auth::open(),
            Some("http://127.0.0.1:7690".into()),
            vec![],
        ))
    }

    fn keyed() -> Arc<App> {
        let key = auth::LoginKey::new("k".repeat(40)).unwrap();
        let auth = Auth::new(Some(key), None, None, "dashboard".into(), false).unwrap();
        Arc::new(App::new(Source::Demo(crate::demo::Demo::new()), auth, Some("https://d.example".into()), vec![]))
    }

    async fn get(app: &Arc<App>, path: &str, cookie: Option<&str>) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::get(path);
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        let r = router(app.clone()).oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let (status, headers) = (r.status(), r.headers().clone());
        let b = axum::body::to_bytes(r.into_body(), 1 << 22).await.unwrap();
        (status, headers, String::from_utf8_lossy(&b).into())
    }

    fn public() -> Arc<App> {
        let mut app = App::new(Source::Demo(crate::demo::Demo::new()), Auth::open(), None, vec![]);
        app.public = Some(Public::default());
        Arc::new(app)
    }

    async fn post_public(app: &Arc<App>, path: &str, body: &str, cookie: Option<&str>) -> Response {
        let mut req = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        router(app.clone()).oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap()
    }

    /// The public demo: a banner on every page and in the live view, and a visitor cookie for a browser without one.
    #[tokio::test]
    async fn the_public_demo_says_it_is_a_demo_and_gives_each_browser_its_own_cookie() {
        let app = public();
        let (status, h, b) = get(&app, "/machines", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(b.contains("This is a demo") && b.contains("workers"), "{b}");
        let c = h[header::SET_COOKIE].to_str().unwrap();
        assert!(c.starts_with("demo_visitor=") && c.contains("Secure") && c.contains("HttpOnly"), "{c}");
        let (_, h, b) = get(&app, "/machines?fragment=1", Some("demo_visitor=abc")).await;
        assert!(b.starts_with(DEMO_BANNER), "{b}");
        assert!(!h.contains_key(header::SET_COOKIE));
        // The local demo has neither.
        let (_, h, b) = get(&demo(), "/machines", None).await;
        assert!(!b.contains("This is a demo") && !h.contains_key(header::SET_COOKIE));
    }

    /// A notice shows only in the browser whose action caused it: a link with text someone else chose shows nothing,
    /// in the public demo and in a real dashboard alike.
    #[tokio::test]
    async fn a_notice_shows_only_to_the_visitor_whose_action_caused_it() {
        let app = public();
        let r = post_public(
            &app,
            "/_/windows/Call%20this%20number/close",
            "csrf=demo&back=/access",
            Some("demo_visitor=mine"),
        )
        .await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.starts_with("/access?msg=Demo") && to.contains("&t="), "{to}");
        let (_, _, b) = get(&app, &to, Some("demo_visitor=mine")).await;
        assert!(b.contains("Call this number window would close"), "{b}");
        // The same link in another browser, without a cookie, or with no tag or a made-up one: nothing.
        for (path, cookie) in [
            (to.as_str(), Some("demo_visitor=theirs")),
            (to.as_str(), None),
            ("/access?msg=Your+account+is+locked", Some("demo_visitor=mine")),
            ("/access?msg=Your+account+is+locked&t=0123456789abcdef01234567", Some("demo_visitor=mine")),
        ] {
            let (_, _, b) = get(&app, path, cookie).await;
            assert!(!b.contains("would close") && !b.contains("locked"), "{path} {cookie:?}");
        }
    }

    /// Every action in the public demo is answered (a demo notice or the page again), changes nothing another visitor
    /// sees, and no invite counter or code is shared between visitors.
    #[tokio::test]
    async fn every_action_in_the_public_demo_answers_and_shares_nothing() {
        let app = public();
        let before = get(&app, "/people", Some("demo_visitor=a")).await.2;
        for _ in 0..30 {
            let r =
                post_public(&app, "/_/people/invite", "csrf=demo&handle=x&back=/people", Some("demo_visitor=a")).await;
            let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
            assert!(to.starts_with("/people?msg=Demo"), "{to}");
        }
        assert_eq!(
            get(&app, "/people", Some("demo_visitor=b")).await.2.replace("demo_visitor=b", ""),
            before.replace("demo_visitor=a", "")
        );
        for (path, body) in [
            ("/_/approvals/ap_7d21", "csrf=demo&decision=approve"),
            ("/_/approvals/ap_6c10/revoke", "csrf=demo"),
            ("/_/windows/deploy/close", "csrf=demo"),
            ("/_/notifications", "csrf=demo"),
            ("/_/links", "csrf=demo&name=x&url=https://example.com"),
            ("/_/links/x/remove", "csrf=demo"),
            ("/_/search", "csrf=demo&q=tests"),
            ("/_/guests/guest-harbor/decline", "csrf=demo"),
            ("/_/guests/guest-harbor/promote", "csrf=demo&handle=h"),
            ("/_/approver_keys/k1/remove", "csrf=demo"),
            ("/_/sessions/workers/d1f0/share", "csrf=demo&to=jun&verb=read"),
            ("/_/sessions/workers/d1f0/shares/sh_demo1/end", "csrf=demo"),
        ] {
            let r = post_public(&app, path, body, Some("demo_visitor=a")).await;
            assert!(
                r.status().is_success()
                    || r.status().is_redirection()
                    || r.status() == StatusCode::UNPROCESSABLE_ENTITY,
                "{path}: {}",
                r.status()
            );
        }
    }

    /// A view-only dashboard serves no route that changes anything, shows no form for one, and says so on every page
    /// and in the live view.
    #[tokio::test]
    async fn a_view_only_dashboard_changes_nothing() {
        let mut app = App::new(
            Source::Demo(crate::demo::Demo::new()),
            Auth::open(),
            Some("http://127.0.0.1:7690".into()),
            vec![],
        );
        app.view_only = true;
        let app = Arc::new(app);
        for (path, body) in [
            ("/_/approvals/ap_7d21", "csrf=demo&decision=approve"),
            ("/_/approvals/ap_6c10/revoke", "csrf=demo"),
            ("/_/windows/deploy/close", "csrf=demo"),
            ("/_/notifications", "csrf=demo"),
            ("/_/links", "csrf=demo&name=x&url=https://example.com"),
            ("/_/links/x/remove", "csrf=demo"),
            ("/_/guests/guest-harbor/decline", "csrf=demo"),
            ("/_/guests/guest-harbor/promote", "csrf=demo&handle=h"),
            ("/_/approver_keys/k1/remove", "csrf=demo"),
            ("/_/people/invite", "csrf=demo"),
            ("/_/sessions/workers/d1f0/say", "csrf=demo&text=hi"),
            ("/_/sessions/workers/d1f0/interrupt", "csrf=demo"),
            ("/_/sessions/workers/d1f0/send-now", "csrf=demo"),
            ("/_/sessions/workers/d1f0/restart", "csrf=demo"),
            ("/_/sessions/workers/d1f0/model", "csrf=demo&model=opus"),
            ("/_/sessions/workers/d1f0/rename", "csrf=demo&tab=deploy"),
            ("/_/sessions/workers/d1f0/command", "csrf=demo&command=%2Fcompact"),
            ("/_/sessions/settings", "csrf=demo&model=fable&s=workers%2Fd1f0"),
            ("/_/sessions/workers/d1f0/answer", "csrf=demo"),
            ("/_/sessions/workers/d1f0/share", "csrf=demo&to=jun&verb=read"),
            ("/_/sessions/workers/d1f0/shares/sh_demo1/end", "csrf=demo"),
            ("/_/sessions/start", "csrf=demo&node=workers"),
        ] {
            let r = post_public(&app, path, body, None).await;
            assert!(
                matches!(r.status(), StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED),
                "{path}: {}",
                r.status()
            );
        }
        assert_eq!(get(&app, "/sessions/new", None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(get(&app, "/_/approvals/ap_7d21/confirm", None).await.0, StatusCode::NOT_FOUND);
        let pages = [
            "/",
            "/needs-you",
            "/services",
            "/sessions",
            "/sessions?settings=1",
            "/sessions?tab=models",
            "/people",
            "/guests",
            "/access",
            "/usage",
            "/sessions/workers/d1f0",
        ];
        for page in pages {
            let (status, _, html) = get(&app, page, None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            assert!(html.contains(crate::view_only::BANNER), "{page}: the banner");
            for (at, _) in html.match_indices("<form") {
                let tag = &html[at..at + html[at..].find('>').unwrap()];
                assert!(
                    !tag.contains(r#"method="post""#) || tag.contains(r#"action="/_/search""#),
                    "{page}: a form that changes something: {tag}"
                );
            }
            assert!(!html.contains(r#"href="/sessions/new"#), "{page}: a link to New session");
        }
        let (_, _, fragment) = get(&app, "/needs-you?fragment=1", None).await;
        assert!(fragment.starts_with(crate::view_only::BANNER), "the live view keeps the banner");
        // The same pages without view_only have the forms this took away.
        let (_, _, full) = get(&demo(), "/needs-you?item=approval%2Fap_7d21", None).await;
        assert!(full.contains(r#"action="/_/approvals/ap_7d21""#) && !full.contains(crate::view_only::BANNER));
    }

    /// One address gets a polite 429 past the limit; another address, and the health check, still get through.
    #[tokio::test]
    async fn the_public_demo_limits_each_address() {
        let app = public();
        let req = |ip: &str, path: &str| {
            Request::get(path)
                .header("cf-connecting-ip", ip)
                .header(header::COOKIE, "demo_visitor=a")
                .body(Body::empty())
                .unwrap()
        };
        for _ in 0..public::PUBLIC_PER_MINUTE {
            let r = router(app.clone()).oneshot(req("203.0.113.9", "/_/assets/icon.svg")).await.unwrap();
            assert_eq!(r.status(), StatusCode::OK);
        }
        let r = router(app.clone()).oneshot(req("203.0.113.9", "/")).await.unwrap();
        assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(r.headers()[header::RETRY_AFTER], "60");
        let r = router(app.clone()).oneshot(req("203.0.113.9", "/healthz")).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let r = router(app.clone()).oneshot(req("198.51.100.4", "/")).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }

    /// Nothing a browser lands on paints unstyled or white in dark mode (sc-9172): the app's shell, the sign-in page,
    /// a 404, the sign-in hop, and axum's own plain-text rejections, which become styled pages for a browser.
    /// A page names the build of the stylesheet and script it loaded, and every answer (a page, a live update, an
    /// asset) names the build the dashboard serves now, so a page left open across a deploy knows to reload.
    #[tokio::test]
    async fn pages_and_live_updates_name_the_assets_build() {
        let v = ASSETS_VERSION.as_str();
        assert_eq!(v.len(), 12, "{v}");
        let (_, h, page) = get(&demo(), "/needs-you", None).await;
        assert!(page.contains(&format!(r#"data-assets="{v}""#)), "{page}");
        assert_eq!(h[ASSETS_HEADER], v);
        let (_, h, _) = get(&demo(), "/needs-you?fragment=1", None).await;
        assert_eq!(h[ASSETS_HEADER], v, "a live update says it too");
        let (_, h, _) = get(&demo(), "/_/assets/dashboard.css", None).await;
        assert_eq!(h[ASSETS_HEADER], v);
    }

    #[tokio::test]
    async fn every_page_a_browser_lands_on_is_styled() {
        let css = Some("/_/assets/dashboard.css");
        for (app, path) in [(demo(), "/"), (demo(), "/sessions"), (demo(), "/nope"), (keyed(), "/_/login")] {
            let (_, h, b) = get(&app, path, None).await;
            fleetlayer_web::check_page(&b, css).unwrap_or_else(|e| panic!("{path}: {e}\n{b}"));
            let csp = h[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
            assert!(csp.contains(fleetlayer_web::STYLE_SRC.as_str()), "{csp}");
        }
        // In Fleetlayer's faces, from the dashboard itself, never the system's.
        let (_, _, sheet) = get(&demo(), "/_/assets/dashboard.css", None).await;
        assert!(sheet.starts_with(fleetlayer_web::FONT_FACES) && fleetlayer_web::system_font_in(&sheet).is_none());
        let (status, h, _) = get(&demo(), "/_/fonts/space-grotesk.woff2", None).await;
        assert_eq!((status, h[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "font/woff2"));
        // The hop back from the sign-in service: inline styles, allowed by their hashes.
        let (_, h, b) = get(&keyed(), "/_/approvals/a1/confirm", None).await;
        assert!(b.contains("One moment…"), "{b}");
        fleetlayer_web::check_page(&b, None).unwrap();
        assert!(h[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains(fleetlayer_web::STYLE_SRC.as_str()));
        // A GET of a form's address: axum's empty 405, as a page for a browser, as it was for a script.
        let nav = |path: &str| {
            Request::get(path)
                .header("sec-fetch-mode", "navigate")
                .header("accept", "text/html")
                .body(Body::empty())
                .unwrap()
        };
        let r = router(demo()).oneshot(nav("/_/links")).await.unwrap();
        assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
        let b = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
        fleetlayer_web::check_page(&b, None).unwrap();
        let (status, _, b) = get(&demo(), "/_/links", None).await;
        assert_eq!((status, b.as_str()), (StatusCode::METHOD_NOT_ALLOWED, ""));
    }

    /// The message box (sc-9814, stage 2) says things as the person signed in, through the control plane's say and
    /// interrupt, and puts its refusal in its own words; the script gets JSON, a form without script comes back to
    /// the page with a notice. A forged form (another CSRF) and a session outside their view say nothing.
    #[tokio::test]
    async fn the_message_box_speaks_as_the_person() {
        let (app, sam, csrf, seen) = signed_in_person("delegate").await;
        let page = get_page(&app, "/sessions/laptop/s1", &sam).await;
        assert!(
            page.contains(r#"action="/_/sessions/laptop/s1/say""#)
                && page.contains(r#"formaction="/_/sessions/laptop/s1/interrupt""#),
            "{page}"
        );
        // Without script: back to the page, with what happened.
        let r = post_form(&app, "/_/sessions/laptop/s1/say", &sam, format!("csrf={csrf}&text=ship+it%0D%0Anow")).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.starts_with("/sessions/laptop/s1?said=Queued"), "{to}");
        assert!(
            seen.lock().unwrap().contains(&("say s1@laptop ship it\nnow".into(), Some("p_sam".into()))),
            "as Sam, CRLF made LF"
        );
        let page = get_page(&app, &to, &sam).await;
        assert!(page.contains("Queued: it reads it when this turn ends."), "{page}");
        // With script: JSON, a refusal in the control plane's words.
        let req = Request::post("/_/sessions/laptop/s1/say")
            .header(header::COOKIE, &sam)
            .header(header::ACCEPT, "application/json")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("csrf={csrf}&text=busy")))
            .unwrap();
        let r = router(app.clone()).oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap()).unwrap();
        assert_eq!(v["ok"], false);
        assert!(v["words"].as_str().unwrap().contains("waiting on a prompt"), "{v}");
        // Stop.
        let r = post_form(&app, "/_/sessions/laptop/s1/interrupt", &sam, format!("csrf={csrf}")).await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("said=Stopped"));
        assert!(seen.lock().unwrap().contains(&("interrupt s1@laptop".into(), Some("p_sam".into()))));
        // Restart (sc-10353), in Details: as Sam, mid-turn only when ticked, and a skip says why.
        assert!(page.contains(r#"action="/_/sessions/laptop/s1/restart""#), "{page}");
        assert!(
            page.contains("Restart it to pick up: Claude Code 2.1.338 is installed, and it runs 2.1.337."),
            "{page}"
        );
        let r = post_form(&app, "/_/sessions/laptop/s1/restart", &sam, format!("csrf={csrf}&now=1")).await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("said=Restarted"));
        let r = post_form(&app, "/_/sessions/laptop/s1/restart", &sam, format!("csrf={csrf}")).await;
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(get_page(&app, &to, &sam).await.contains("Not restarted: a prompt is waiting for an answer."), "{to}");
        assert!(seen.lock().unwrap().contains(&("restart s1@laptop now=true".into(), Some("p_sam".into()))));
        assert!(seen.lock().unwrap().contains(&("restart s1@laptop now=false".into(), Some("p_sam".into()))));
        // Empty words, a forged form, a session outside the view: nothing reaches the control plane.
        let before = seen.lock().unwrap().len();
        let r = post_form(&app, "/_/sessions/laptop/s1/say", &sam, format!("csrf={csrf}&text=+")).await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("unsaid=Write"));
        let r = post_form(&app, "/_/sessions/laptop/s1/say", &sam, "csrf=forged&text=hi".into()).await;
        assert_ne!(r.status(), StatusCode::SEE_OTHER);
        let r = post_form(&app, "/_/sessions/billing/s2/say", &sam, format!("csrf={csrf}&text=hi")).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert_eq!(seen.lock().unwrap().len(), before, "{:?}", seen.lock().unwrap());
    }

    /// A node's Restart sessions (sc-10469): on its row in Machines, sent as the person, a refusal said as one.
    #[tokio::test]
    async fn a_nodes_restart_sessions_goes_as_the_person() {
        let (app, sam, csrf, seen) = signed_in_person("delegate").await;
        let page = get_page(&app, "/machines", &sam).await;
        assert!(page.contains(r#"action="/_/nodes/laptop/restart""#), "{page}");
        assert!(page.contains("Restart the 1 that need it") && page.contains("Restart all 1"), "{page}");
        let r = post_form(&app, "/_/nodes/laptop/restart", &sam, format!("csrf={csrf}")).await;
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(get_page(&app, &to, &sam).await.contains("Restarting 1 session on laptop, one at a time"), "{to}");
        let r = post_form(&app, "/_/nodes/laptop/restart", &sam, format!("csrf={csrf}&needed=1")).await;
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        let page = get_page(&app, &to, &sam).await;
        assert!(page.contains(r#"notice is-bad"#) && page.contains("being restarted already"), "{page}");
        let said = seen.lock().unwrap().clone();
        assert!(said.contains(&("restart node laptop needed=false".into(), Some("p_sam".into()))), "{said:?}");
        assert!(said.contains(&("restart node laptop needed=true".into(), Some("p_sam".into()))), "{said:?}");
        // Stop (sc-10491): sent as the person, its answer said.
        let r = post_form(&app, "/_/nodes/laptop/restart/stop", &sam, format!("csrf={csrf}")).await;
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(
            get_page(&app, &to, &sam).await.contains("Stopping on laptop after the session it’s restarting now."),
            "{to}"
        );
        let said = seen.lock().unwrap().clone();
        assert!(said.contains(&("stop restart node=laptop".into(), Some("p_sam".into()))), "{said:?}");
        // A forged form, a node outside the view: nothing reaches the control plane.
        let before = seen.lock().unwrap().len();
        let r = post_form(&app, "/_/nodes/laptop/restart", &sam, "csrf=forged".into()).await;
        assert_ne!(r.status(), StatusCode::SEE_OTHER);
        let r = post_form(&app, "/_/nodes/billing/restart", &sam, format!("csrf={csrf}")).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        let r = post_form(&app, "/_/nodes/laptop/restart/stop", &sam, "csrf=forged".into()).await;
        assert_ne!(r.status(), StatusCode::SEE_OTHER);
        let r = post_form(&app, "/_/nodes/billing/restart/stop", &sam, format!("csrf={csrf}")).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert_eq!(seen.lock().unwrap().len(), before);
    }

    /// Pictures go with a message as the person (sc-9814, stage 4): the page's script sends JSON, the dashboard
    /// checks each picture's type from its bytes and the session's limits, and nothing it refuses reaches the control
    /// plane.
    #[tokio::test]
    async fn pictures_go_with_a_message_as_the_person() {
        use base64::Engine as _;
        let (app, sam, csrf, seen) = signed_in_person("delegate").await;
        let page = get_page(&app, "/sessions/laptop/s1", &sam).await;
        assert!(page.contains(r#"data-pics-max="4""#) && page.contains("composer-attach"), "{page}");
        assert!(
            page.contains(r#"data-files-max="4""#) && page.contains(r#"aria-label="Add pictures or files""#),
            "{page}"
        );
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let say = |body: Value| {
            let req = Request::post("/_/sessions/laptop/s1/say")
                .header(header::COOKIE, &sam)
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            router(app.clone()).oneshot(req)
        };
        let png = b64(b"\x89PNG\r\n\x1a\nmade-up");
        let r =
            say(serde_json::json!({"csrf": csrf, "text": "", "images": [{"mediaType": "image/jpeg", "data": png}]}))
                .await
                .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(
            seen.lock().unwrap().contains(&("say s1@laptop  +image/png".into(), Some("p_sam".into()))),
            "{:?}",
            seen.lock().unwrap()
        );
        // A file of any kind goes with them, by the name the browser gave it (the control plane makes it safe).
        let r = say(
            serde_json::json!({"csrf": csrf, "text": "read", "files": [{"name": "plan.md", "data": b64(b"# Plan")}]}),
        )
        .await
        .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(
            seen.lock().unwrap().contains(&("say s1@laptop read +file:plan.md".into(), Some("p_sam".into()))),
            "{:?}",
            seen.lock().unwrap()
        );
        // A big one fits under the route's own limit (the dashboard's usual 2 MB would refuse it).
        let mut big = b"\xff\xd8\xff".to_vec();
        big.resize(3 << 20, 0);
        let r = say(serde_json::json!({"csrf": csrf, "text": "big", "images": [{"mediaType": "image/jpeg", "data": b64(&big)}]})).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let before = seen.lock().unwrap().len();
        for bad in [
            serde_json::json!({"csrf": csrf, "text": "x", "images": [{"mediaType": "image/png", "data": b64(b"<svg onload=x>")}]}),
            serde_json::json!({"csrf": csrf, "text": "x", "images": (0..5).map(|_| serde_json::json!({"data": png})).collect::<Vec<_>>()}),
            serde_json::json!({"csrf": "forged", "text": "x", "images": [{"data": png}]}),
            serde_json::json!({"csrf": csrf, "text": "x", "files": (0..5).map(|n| serde_json::json!({"name": format!("{n}"), "data": png})).collect::<Vec<_>>()}),
        ] {
            let r = say(bad).await.unwrap();
            assert_ne!(r.status(), StatusCode::OK);
        }
        assert_eq!(seen.lock().unwrap().len(), before, "{:?}", seen.lock().unwrap());
    }

    /// A blocked session's prompt is answered on its page as the person (sc-9814, stage 3): the pick through the
    /// control plane's answer, a refusal's words said after it, the card in the chat's updates, and nothing sent for
    /// a prompt the session no longer shows, a forged form or a session outside the view.
    #[tokio::test]
    async fn a_prompt_is_answered_on_the_page_as_the_person() {
        let (app, sam, csrf, seen) = signed_in_person("delegate").await;
        let page = get_page(&app, "/sessions/laptop/s1", &sam).await;
        assert!(page.contains(r#"action="/_/sessions/laptop/s1/answer""#) && page.contains("make deploy"), "{page}");
        let r = post_form(&app, "/_/sessions/laptop/s1/answer", &sam, format!("csrf={csrf}&prompt=p1&pick=1&words2="))
            .await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("said=Answered"), "{:?}", r.headers());
        assert!(
            seen.lock().unwrap().contains(&(r#"answer s1@laptop p1 [{"pick":1}]"#.into(), Some("p_sam".into()))),
            "{:?}",
            seen.lock().unwrap()
        );
        let r = post_form(
            &app,
            "/_/sessions/laptop/s1/answer",
            &sam,
            format!("csrf={csrf}&prompt=p1&pick=2&words2=dry+run+first"),
        )
        .await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("said=Answered"));
        let seen_now = seen.lock().unwrap().clone();
        assert!(
            seen_now.contains(&(r#"answer s1@laptop p1 [{"pick":2}]"#.into(), Some("p_sam".into()))),
            "{seen_now:?}"
        );
        assert!(
            seen_now.contains(&("say s1@laptop dry run first".into(), Some("p_sam".into()))),
            "the words after, as Sam: {seen_now:?}"
        );
        // The chat's updates carry the card.
        let (_, _, body) = get(&app, "/_/sessions/laptop/s1/chat?after=600&epoch=e", Some(&sam)).await;
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["promptId"], "p1");
        assert!(v["prompt"].as_str().unwrap().contains(r#"name="pick" value="1""#), "{v}");
        // Nothing goes for an old prompt, a pick not on the menu, a forged form or a session outside the view.
        let before = seen.lock().unwrap().len();
        let r = post_form(&app, "/_/sessions/laptop/s1/answer", &sam, format!("csrf={csrf}&prompt=p0&pick=1")).await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("unsaid="));
        let r = post_form(&app, "/_/sessions/laptop/s1/answer", &sam, format!("csrf={csrf}&prompt=p1&pick=9")).await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("unsaid="));
        let r = post_form(&app, "/_/sessions/laptop/s1/answer", &sam, "csrf=forged&prompt=p1&pick=1".into()).await;
        assert_ne!(r.status(), StatusCode::SEE_OTHER);
        let r = post_form(&app, "/_/sessions/billing/s2/answer", &sam, format!("csrf={csrf}&prompt=p1&pick=1")).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert_eq!(seen.lock().unwrap().len(), before, "{:?}", seen.lock().unwrap());
    }

    /// A question an agent asked without stopping is answered on Needs you as the person (sc-10503, sc-11407): only the
    /// forms for them, the version they saw, the answer through form-answer, then gone from the list; someone quicker
    /// is named; a forged form, an old version or another's question sends nothing.
    #[tokio::test]
    async fn a_question_is_answered_on_the_questions_page_as_the_person() {
        let (app, sam, csrf, seen) = signed_in_person("delegate").await;
        let page = get_page(&app, "/needs-you", &sam).await;
        assert!(
            page.contains("Ship it now?") && !page.contains("Kim&#x27;s alone") && !page.contains("Kim's alone"),
            "{page}"
        );
        let form = "/needs-you?item=laptop%2Fs1%2Fq_1%2F2";
        assert!(page.contains(form) && page.contains("prompt"), "the form and the prompt, each a row: {page}");
        let open = get_page(&app, form, &sam).await;
        assert!(open.contains(r#"action="/_/questions/laptop/s1/q_1""#), "the form, opened: {open}");
        // The counts: those two, and the requests Sam may decide where the dashboard lets Sam act, by Needs you and on
        // the tab.
        let (_, h, _) = get(&app, "/needs-you?fragment=1", Some(&sam)).await;
        assert_eq!(h["x-fleetlayer-questions"], "2");
        let waiting: usize = h["x-fleetlayer-waiting"].to_str().unwrap().parse().unwrap();
        assert!(waiting >= 2, "{h:?}");
        assert!(page.contains(&format!(r#"data-questions aria-label="{waiting} waiting">{waiting}<"#)), "{page}");
        assert!(page.contains(&format!(r#"data-waiting="{waiting}""#)), "{page}");
        assert!(page.contains(&format!("<title>({waiting}) Needs you · Fleetlayer</title>")), "{page}");
        let before = seen.lock().unwrap().len();
        for bad in [
            format!("csrf={csrf}&version=1&q0=0"),
            "csrf=forged&version=2&q0=0".into(),
            format!("csrf={csrf}&version=2"),
            format!("csrf={csrf}&version=1&t0=mine"),
        ] {
            let r = post_form(&app, "/_/questions/laptop/s1/q_1", &sam, bad).await;
            assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("err="), "{:?}", r.headers());
        }
        let r = post_form(&app, "/_/questions/laptop/s1/q_kim", &sam, format!("csrf={csrf}&version=1&t0=mine")).await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("someone+else"), "{:?}", r.headers());
        assert_eq!(seen.lock().unwrap().len(), before, "{:?}", seen.lock().unwrap());
        let r =
            post_form(&app, "/_/questions/laptop/s1/q_1", &sam, format!("csrf={csrf}&version=2&q0=1&t0=late")).await;
        assert!(
            r.headers()[header::LOCATION].to_str().unwrap().contains("Answered+by+kim+from+Kim"),
            "{:?}",
            r.headers()
        );
        let r = post_form(&app, "/_/questions/laptop/s1/q_1", &sam, format!("csrf={csrf}&version=2&q0=1")).await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("msg=Sent"), "{:?}", r.headers());
        assert!(
            seen.lock().unwrap().contains(&(r#"form s1@laptop q_1 v2 [{"chosen":[1]}]"#.into(), Some("p_sam".into()))),
            "{:?}",
            seen.lock().unwrap()
        );
        let page = get_page(&app, "/needs-you", &sam).await;
        assert!(!page.contains(form) && !page.contains(r#"action="/_/questions/laptop/s1/q_1""#), "{page}");
        let (_, _, body) = get(&app, "/_/sessions/laptop/s1/chat?after=600&epoch=e", Some(&sam)).await;
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["formsKey"], "", "gone from the session's page too");
    }

    /// An answer goes on the snapshot the page showed, however stale, while it still shows that question at that
    /// version: the page stops refreshing while the person answers, and a fresh read can take seconds (sc-10605). A
    /// version or a prompt the kept one doesn't show reads the fleet again.
    #[tokio::test]
    async fn an_answer_goes_on_the_snapshot_the_page_showed() {
        let (app, sam, _, _) = signed_in_person("delegate").await;
        get_page(&app, "/needs-you", &sam).await;
        app.cache.age(std::time::Duration::from_secs(30)).await;
        let headers = {
            let mut h = HeaderMap::new();
            h.insert(header::COOKIE, sam.parse().unwrap());
            h
        };
        let v = app.auth.viewer(&headers).await.expect("signed in");
        let kept = app.cache.kept(person_id(&v)).await.expect("kept");
        let shows = |version: u32| {
            move |s: &crate::model::Snapshot| {
                s.sessions.iter().any(|x| x.session_id == "s1" && x.forms().iter().any(|f| f.version == version))
            }
        };
        let got = app.snapshot_for_action(&v, shows(2)).await;
        assert!(Arc::ptr_eq(&got, &kept), "the kept snapshot, not a read of the control plane");
        let got = app.snapshot_for_action(&v, shows(3)).await;
        assert!(!Arc::ptr_eq(&got, &kept), "read again for a version it doesn't show");
    }

    /// A session's page reads its conversation and handoffs as the person signed in, shows a refusal as the control
    /// plane words it, and has no page for a session outside their view (sc-8029).
    #[tokio::test]
    async fn a_session_page_reads_the_conversation_as_the_person() {
        let (app, sam, _, seen) = signed_in_person("delegate").await;
        // Sent before its conversation (sc-12016): the page reads nothing of it, and its script reads the newest page
        // as Sam.
        let page = get_page(&app, "/sessions/laptop/s1", &sam).await;
        assert!(page.contains(r#"data-load="tail""#) && !page.contains("Shipped the api."), "{page}");
        let read = seen.lock().unwrap().iter().any(|(what, _)| what.starts_with("timeline"));
        assert!(!read, "the page waits on no conversation");
        let (status, _, body) = get(&app, "/_/sessions/laptop/s1/chat?tail=1", Some(&sam)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("Shipped the api.") && body.contains(r#""offset":300"#), "{body}");
        assert!(seen.lock().unwrap().contains(&("timeline s1@laptop".into(), Some("p_sam".into()))), "read as Sam");
        let req = Request::get("/sessions/laptop/s1?full=1").header(header::COOKIE, &sam).body(Body::empty()).unwrap();
        let r = router(app.clone()).oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store, no-transform", "a conversation is never cached");
        let page = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
        assert!(page.contains("Shipped the api."), "{page}");
        assert!(page.contains("&lt;script&gt;") && !page.contains("<script>alert"), "a message is text: {page}");
        assert!(page.contains("Handed over from") && page.contains("a session you can’t see"), "{page}");
        assert!(page.contains(r#"href="/sessions/laptop/s1?before=300""#), "an earlier page: {page}");
        assert!(seen.lock().unwrap().contains(&("timeline s1@laptop".into(), Some("p_sam".into()))), "read as Sam");
        // The chat's updates read as Sam too, and say nothing of a session outside Sam's view.
        let (status, _, body) = get(&app, "/_/sessions/laptop/s1/chat?after=600&epoch=e", Some(&sam)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("Shipped the api."), "{body}");
        let (status, _, _) = get(&app, "/_/sessions/billing/s2/chat?after=0", Some(&sam)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = get(&app, "/_/sessions/billing/s2/image?at=1&path=%2Fa.png", Some(&sam)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // The refusal, as the control plane words it, with its rule.
        let page = get_page(&app, "/sessions/laptop/s1?before=300", &sam).await;
        assert!(page.contains("deny[0] (old history)"), "{page}");
        // In the chat's reads, a refusal is marked as one, for the page to say as an error (sc-12016).
        let (_, _, body) = get(&app, "/_/sessions/laptop/s1/chat?before=300", Some(&sam)).await;
        assert!(body.contains(r#""refused":true"#) && body.contains("deny[0] (old history)"), "{body}");
        // Not in Sam's view of the fleet: no page, and nothing asked of the control plane.
        let before = seen.lock().unwrap().len();
        let (status, _, _) = get(&app, "/sessions/billing/s2", Some(&sam)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(seen.lock().unwrap().len(), before);
        // The Sessions list links to it.
        let page = get_page(&app, "/sessions", &sam).await;
        assert!(page.contains(r#"href="/sessions/laptop/s1""#), "{page}");
    }

    /// The Share pane (sc-9063): only for a session the person may share (the control plane's may_share, asked as
    /// them); the form posts the share as the signed-in person, a refusal is shown as the control plane words it,
    /// Stop sharing ends a share as them, and a form without its token does nothing.
    #[tokio::test]
    async fn a_person_shares_their_session_from_its_page() {
        let (app, sam, csrf, seen) = signed_in_person("delegate").await;
        let page = get_page(&app, "/sessions/laptop/s1", &sam).await;
        assert!(seen.lock().unwrap().contains(&("shares session:s1@laptop".into(), Some("p_sam".into()))), "as Sam");
        assert!(page.contains(r#"<details class="share-pane" id="share">"#), "{page}");
        assert!(page.contains("Kim Ito") && page.contains("their agents too") && page.contains("until you stop it"));
        assert!(page.contains(r#"action="/_/sessions/laptop/s1/share""#) && page.contains(r#"value="team:qa""#));
        assert!(page.contains(r#"action="/_/sessions/laptop/s1/shares/sh_1/end""#), "{page}");

        let r = post_form(
            &app,
            "/_/sessions/laptop/s1/share",
            &sam,
            format!("csrf={csrf}&to=kim&verb=read&agents=1&for=week&why=pairing"),
        )
        .await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.starts_with("/sessions/laptop/s1?share=1&msg=Shared+with+kim+to+read."), "{to}");
        let posted = seen.lock().unwrap().iter().find(|(w, _)| w.starts_with("share {")).cloned().unwrap();
        assert_eq!(posted.1.as_deref(), Some("p_sam"), "as the signed-in person");
        let body: serde_json::Value = serde_json::from_str(posted.0.strip_prefix("share ").unwrap()).unwrap();
        assert_eq!(
            (&body["target"], &body["to"], &body["verb"], &body["agents"], &body["why"]),
            (
                &serde_json::json!("session:s1@laptop"),
                &serde_json::json!("kim"),
                &serde_json::json!("read"),
                &serde_json::json!(true),
                &serde_json::json!("pairing")
            )
        );
        let until: jiff::Timestamp = body["until"].as_str().unwrap().parse().unwrap();
        let left = until.as_millisecond() - views::now_ms();
        assert!((7 * 86_400_000 - 60_000..=7 * 86_400_000).contains(&left), "a week from when it was made: {until}");
        let page = get_page(&app, to.trim_end_matches("#share"), &sam).await;
        assert!(page.contains("Shared with kim to read.") && page.contains(" open>"), "{page}");

        // A refusal is shown as the control plane words it, the pane open.
        let r =
            post_form(&app, "/_/sessions/laptop/s1/share", &sam, format!("csrf={csrf}&to=nobody&verb=read&for=hour"))
                .await;
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.contains("&err="), "{to}");
        let page = get_page(&app, to.trim_end_matches("#share"), &sam).await;
        assert!(
            page.contains("The control plane refused: nobody here is called nobody.")
                && page.contains(r#"role="alert""#),
            "{page}"
        );

        // Stop sharing, as Sam.
        let r = post_form(&app, "/_/sessions/laptop/s1/shares/sh_1/end", &sam, format!("csrf={csrf}")).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        assert!(r.headers()[header::LOCATION].to_str().unwrap().contains("msg=Stopped+sharing"));
        assert!(seen.lock().unwrap().contains(&("end sh_1".into(), Some("p_sam".into()))));

        // Without the form's token: nothing reaches the control plane.
        let before = seen.lock().unwrap().len();
        for (path, form) in [
            ("/_/sessions/laptop/s1/share", "csrf=wrong&to=kim&verb=read&for=day"),
            ("/_/sessions/laptop/s1/shares/sh_1/end", "csrf=wrong"),
        ] {
            let r = post_form(&app, path, &sam, form.into()).await;
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "{path}");
        }
        // Nor for a session outside their view.
        let r = post_form(&app, "/_/sessions/billing/s2/share", &sam, format!("csrf={csrf}&to=kim&verb=read&for=day"))
            .await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert_eq!(seen.lock().unwrap().len(), before);
    }

    /// A chat share goes by the sign-in service for the passkey first, as a change to people does, and nothing reaches
    /// the control plane until then; with a fresh passkey it's made as the person. A read share never asks.
    #[tokio::test]
    async fn a_chat_share_asks_for_the_passkey_first() {
        let (app, sam, csrf, seen) = signed_in_person("delegate").await;
        let r = post_form(&app, "/_/sessions/laptop/s1/share", &sam, format!("csrf={csrf}&to=kim&verb=chat&for=hour"))
            .await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.starts_with("/_/login/start?fresh=1&next=%2Fsessions%2Flaptop%2Fs1%3Fshare%3D1%26msg%3D"), "{to}");
        assert!(!seen.lock().unwrap().iter().any(|(w, _)| w.starts_with("share {")), "nothing shared yet");
        let person =
            fleetlayer_oidc::Person { sub: "p_sam".into(), tenant: "home".into(), handle: None, name: None, sid: None };
        let sid = app.auth.start_at(Some(person), Some(jiff::Timestamp::now().as_second())).await;
        let fresh = format!("{}={sid}", auth::COOKIE);
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, fresh.parse().unwrap());
        let fresh_csrf = app.auth.viewer(&h).await.unwrap().csrf;
        let r = post_form(
            &app,
            "/_/sessions/laptop/s1/share",
            &fresh,
            format!("csrf={fresh_csrf}&to=kim&verb=chat&for=hour"),
        )
        .await;
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.contains("msg=Shared+with+kim+to+chat."), "{to}");
        let posted = seen.lock().unwrap().iter().find(|(w, _)| w.starts_with("share {")).cloned().unwrap();
        assert!(posted.0.contains(r#""verb":"chat""#) && posted.1.as_deref() == Some("p_sam"), "{posted:?}");
    }

    /// The dashboard sends the viewer's sign-in session (`Fleetlayer-Sid`) only from the ID token it verified when they
    /// signed in, with chat shares and changes to people: never a sid the browser sends, as a header, a cookie or a
    /// form field (sc-9087). A sign-in whose ID token named no session sends none.
    #[tokio::test]
    async fn the_sign_in_session_comes_from_the_verified_id_token_only() {
        let (app, _, _, seen) = signed_in_person("delegate").await;
        let real = "0123456789abcdef0123456789abcdef";
        let evil = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
        let signed_in = |sid: Option<&str>| {
            let person = fleetlayer_oidc::Person {
                sub: "p_sam".into(),
                tenant: "home".into(),
                handle: Some("sam".into()),
                name: None,
                sid: sid.map(str::to_string),
            };
            let app = app.clone();
            async move {
                let id = app.auth.start_at(Some(person), Some(jiff::Timestamp::now().as_second())).await;
                let cookie = format!("{}={id}", auth::COOKIE);
                let mut h = HeaderMap::new();
                h.insert(header::COOKIE, cookie.parse().unwrap());
                let csrf = app.auth.viewer(&h).await.unwrap().csrf;
                (cookie, csrf)
            }
        };
        let sent = |what: &str| {
            let s = seen.lock().unwrap();
            s.iter().rev().find(|(w, _)| w.starts_with(what)).map(|(w, _)| w[what.len()..].to_string())
        };
        let (cookie, csrf) = signed_in(Some(real)).await;
        let req = Request::post("/_/sessions/laptop/s1/share")
            .header(header::COOKIE, format!("{cookie}; fleetlayer_sid={evil}; sid={evil}"))
            .header("fleetlayer-sid", evil)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::REFERER, "https://d.example/access")
            .body(Body::from(format!("csrf={csrf}&to=kim&verb=chat&for=hour&sid={evil}&fleetlayer_sid={evil}")))
            .unwrap();
        let r = router(app.clone()).oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        assert_eq!(sent("share-sid ").as_deref(), Some(real), "the verified ID token's sid, never the browser's");
        let path = format!("/_/people/invite?sid={evil}");
        post_form(&app, &path, &cookie, format!("csrf={csrf}&handle=lee&sid={evil}")).await;
        assert_eq!(sent("people-sid ").as_deref(), Some(real));
        // No sid in the ID token: none sent, whatever the browser says.
        let (cookie, csrf) = signed_in(None).await;
        let req = Request::post("/_/sessions/laptop/s1/share")
            .header(header::COOKIE, cookie)
            .header("fleetlayer-sid", evil)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::REFERER, "https://d.example/access")
            .body(Body::from(format!("csrf={csrf}&to=kim&verb=chat&for=hour&sid={evil}")))
            .unwrap();
        router(app.clone()).oneshot(req).await.unwrap();
        assert_eq!(sent("share-sid ").as_deref(), Some("none"));
    }

    /// Someone who may not share a session (the control plane says may_share false) sees no Share button.
    #[tokio::test]
    async fn a_session_they_may_not_share_has_no_share_button() {
        let (app, _, _, _) = signed_in_person("delegate").await;
        let kim = fleetlayer_oidc::Person {
            sub: "p_kim".into(),
            tenant: "home".into(),
            handle: Some("kim".into()),
            name: None,
            sid: None,
        };
        let kim = format!("{}={}", auth::COOKIE, app.auth.start(Some(kim)).await);
        let page = get_page(&app, "/sessions/billing/s2", &kim).await;
        assert!(
            page.contains(r#"<h1><span class="named" title="invoices-tab@billing"><span class="nm">invoices-tab</span> <span class="on">on <span class="mach">billing</span></span></span></h1>"#) && !page.contains("share-pane") && !page.contains("/share\""),
            "{page}"
        );
        // Nor the login key's holder, who isn't a person.
        let (app, cookie, _, _) = keyed_control("delegate", None).await;
        let page = get_page(&app, "/sessions/laptop/s1", &cookie).await;
        assert!(!page.contains("share-pane"), "{page}");
    }

    /// The demo's session page lists its share with sam and offers the pane; a share there goes nowhere.
    #[tokio::test]
    async fn the_demo_session_page_shows_its_shares() {
        let app = demo();
        let (_, _, body) = get(&app, "/sessions/workers/d1f0", None).await;
        assert!(body.contains("Sam Okafor") && body.contains("Stop sharing"), "{body}");
        let (_, _, body) = get(&app, "/sessions/workers/d1f0?share=1", None).await;
        assert!(body.contains(r#"<details class="share-pane" id="share" open>"#), "{body}");
        let (_, _, body) = get(&app, "/sessions/dana-mac/6d2b", None).await;
        assert!(!body.contains("share-pane"), "shared with the viewer: not theirs to share");
        let r =
            post_form(&app, "/_/sessions/workers/d1f0/share", "", "csrf=demo&to=team:design&verb=read&for=day".into())
                .await;
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.contains("msg=Shared+with+team+design+to+read."), "{to}");
    }

    /// The login key's holder isn't a person the policy can judge: a session's page shows no conversation and asks
    /// for a passkey sign-in, and reads nothing with the dashboard's own token.
    #[tokio::test]
    async fn the_login_key_reads_no_conversation() {
        let (app, cookie, _, seen) = keyed_control("delegate", None).await;
        let page = get_page(&app, "/sessions/laptop/s1", &cookie).await;
        assert!(page.contains("sign in with your passkey"), "{page}");
        assert!(!seen.lock().unwrap().iter().any(|(what, _)| what.starts_with("timeline")), "nothing read");
    }

    /// Deciding a request on Needs you comes back on the item the form names (the next one), any other page bare, and
    /// never somewhere off the dashboard.
    #[test]
    fn deciding_comes_back_on_the_next_item() {
        let to = |from: &str| {
            let r = back(&HeaderMap::new(), Some(from), "Denied.");
            r.headers()[header::LOCATION].to_str().unwrap().to_string()
        };
        assert!(to("/needs-you?item=laptop/s1/q_2/1").starts_with("/needs-you?item=laptop%2Fs1%2Fq_2%2F1&"));
        assert!(to("/needs-you").starts_with("/needs-you?msg="), "{}", to("/needs-you"));
        assert!(to("/access?item=x").starts_with("/access?msg="), "only Needs you keeps an item");
        assert!(to("https://elsewhere.example/?item=x").starts_with("/needs-you?msg="), "never off the dashboard");
    }

    /// An action that didn't go through comes back as a red notice, never a green tick under the form (sc-12723: a
    /// refusal read "The control plane refused: …" beside a check mark).
    #[test]
    fn a_refusal_comes_back_as_an_error() {
        let at = |done: Result<&str, &str>| {
            let r = back_done(&HeaderMap::new(), Some("/access"), done);
            r.headers()[header::LOCATION].to_str().unwrap().to_string()
        };
        assert!(at(Ok("Revoked it.")).starts_with("/access?msg=Revoked"), "{}", at(Ok("Revoked it.")));
        let bad = at(Err("The control plane refused: no."));
        assert!(bad.starts_with("/access?err=The+control+plane+refused"), "{bad}");
        assert!(!bad.contains("msg="), "{bad}");
    }

    /// A change on People says what it changed, never a bare "Done." (sc-12723).
    #[test]
    fn a_people_change_says_what_it_did() {
        let form = |handle: &str, team: &str, add: Option<&str>| PeopleForm {
            csrf: String::new(),
            back: None,
            handle: Some(handle.into()),
            role: None,
            team: Some(team.into()),
            parent: None,
            add: add.map(str::to_string),
        };
        assert_eq!(people_done("team_member", &form("kim", "design", None)), "Added kim to design.");
        assert_eq!(people_done("team_member", &form("kim", "design", Some("false"))), "Took kim off design.");
        assert_eq!(people_done("member_remove", &form("kim", "", None)), "Removed kim.");
        assert_eq!(people_done("team_add", &form("", "design", None)), "Made the team design.");
        assert_eq!(people_done("team_remove", &form("", "design", None)), "Removed the team design.");
        assert!(people_done("invite_revoke", &form("", "", None)).starts_with("Invite withdrawn"));
        assert_ne!(people_done("unknown", &form("", "", None)), "Done.");
    }

    /// An expired form's page says nothing changed and leads back, never a dead end (sc-12723).
    #[tokio::test]
    async fn an_expired_form_leads_back() {
        let r = expired();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let body = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
        assert!(body.contains("nothing was changed") && body.contains(r#"href="/""#), "{body}");
    }

    /// Needs you's live view asks for the item that's open, so a refresh (focus, a tab switch, a live update) never
    /// moves the person's place (Nathan, 9 Dec: "absolutely never ever let that happen").
    #[tokio::test]
    async fn needs_you_refreshes_the_item_that_is_open() {
        let app = demo();
        let (status, _, body) = get(&app, "/needs-you?item=approval%2Fap_7d21", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(r#"data-refresh="/needs-you?fragment=1&amp;item=approval%2Fap_7d21""#), "{body}");
        let (_, _, fragment) = get(&app, "/needs-you?fragment=1&item=approval%2Fap_7d21", None).await;
        assert!(
            fragment.contains(
                r#"href="/needs-you?item=approval%2Fap_7d21" data-kind="approvals" data-needs="" aria-current="true""#
            ) && fragment.contains(r#"<div class="todo-item" data-item="approval/ap_7d21"><"#),
            "the same item is open after a refresh: {fragment}"
        );
        let (_, _, body) = get(&app, "/needs-you", None).await;
        assert!(body.contains(r#"data-refresh="/needs-you?fragment=1""#), "{body}");
    }

    #[tokio::test]
    async fn the_architecture_page_refreshes_the_layout_it_shows() {
        let app = demo();
        let (status, _, body) = get(&app, "/architecture?layout=access&theme=dark", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(r#"data-refresh="/architecture?fragment=1&amp;layout=access&amp;theme=dark""#), "{body}");
        let (_, _, body) = get(&app, "/architecture", None).await;
        assert!(body.contains(r#"data-refresh="/architecture?fragment=1""#), "{body}");
    }

    #[tokio::test]
    async fn the_demo_shows_a_session_page() {
        let app = demo();
        let (status, h, body) = get(&app, "/sessions/workers/d1f0", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(h[header::CACHE_CONTROL], "no-store, no-transform");
        assert!(body.contains("api-refactor@workers") && body.contains("Handed over from"), "{body}");
        // Its heading names it as the copy deck does: the name, then its computer in grey (sc-11543).
        assert!(body.contains(r#"<h1><span class="named" title="api-refactor@workers"><span class="nm">api-refactor</span> <span class="on">on <span class="mach">workers</span></span></span></h1>"#), "{body}");
        // Sent before its conversation (sc-12016): an outline where the messages go, which the script fills.
        assert!(body.contains(r#"data-load="tail""#) && body.contains("chat-loading"), "{body}");
        assert!(!body.contains("cargo test -p billing"), "{body}");
        assert!(body.contains(r#"href="/sessions/workers/d1f0?full=1""#), "without script, the full page: {body}");
        let (status, _, body) = get(&app, "/sessions/workers/d1f0?full=1", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("cargo test -p billing") && !body.contains(r#"data-load="tail""#), "{body}");
        let (status, _, body) = get(&app, "/sessions/workers/d1f0?before=4120", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Pick up api-refactor") && body.contains("Newest messages"), "{body}");
        let (status, _, _) = get(&app, "/sessions/workers/nope", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// The chat's live updates (sc-9814): the rows from a record on, rendered as the page renders them, with the
    /// status; an earlier page; a reload when the conversation was replaced; and an agent's picture, served as a
    /// picture and nothing else.
    #[tokio::test]
    async fn the_demo_chat_updates_and_shows_an_agents_picture() {
        let app = demo();
        let (_, _, page) = get(&app, "/sessions/workers/d1f0?full=1", None).await;
        assert!(
            page.contains(r#"data-chat="/_/sessions/workers/d1f0/chat""#) && page.contains(r#"data-epoch="demo""#),
            "{page}"
        );
        let (_, _, sent_first) = get(&app, "/sessions/workers/d1f0", None).await;
        fleetlayer_web::check_page(&sent_first, Some("/_/assets/dashboard.css")).unwrap();

        // The newest page, for a page sent before it: its rows, epoch and offset, as the full page has them.
        let (status, _, body) = get(&app, "/_/sessions/workers/d1f0/chat?tail=1", None).await;
        assert_eq!(status, StatusCode::OK);
        let v: Value = serde_json::from_str(&body).unwrap();
        assert!(v["epoch"] == "demo" && v["offset"].as_u64().is_some_and(|o| o > 0), "{v}");
        assert!(v["html"].as_str().unwrap().contains(r#"data-at="8020""#) && page.contains(r#"data-offset=""#), "{v}");
        let full_offset = page.split(r#"data-offset=""#).nth(1).and_then(|r| r.split('"').next()).unwrap();
        assert_eq!(v["offset"].to_string(), full_offset, "the tail starts where the full page's does");
        assert!(
            page.contains(
                r#"src="/_/sessions/workers/d1f0/image?at=8020&amp;path=%2Ftmp%2Fapi-refactor%2Ftotals.png""#
            ),
            "{page}"
        );
        fleetlayer_web::check_page(&page, Some("/_/assets/dashboard.css")).unwrap();

        let (status, h, body) = get(&app, "/_/sessions/workers/d1f0/chat?after=7400&epoch=demo", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(h[header::CACHE_CONTROL], "no-store, no-transform");
        let v: Value = serde_json::from_str(&body).unwrap();
        let html = v["html"].as_str().unwrap();
        assert!(
            html.contains(r#"data-at="7400""#)
                && html.contains(r#"data-at="8020""#)
                && !html.contains(r#"data-at="7150""#),
            "{html}"
        );
        assert!(v["status"].as_str().is_some_and(|s| !s.is_empty()) && v["busy"].is_boolean(), "{v}");
        assert!(
            page.contains(r#"id="chat-working""#) && v["working"].is_boolean(),
            "the working line, always there: {v}"
        );

        let (_, _, body) = get(&app, "/_/sessions/workers/d1f0/chat?after=0&epoch=another", None).await;
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["reset"], true);
        let (_, _, body) = get(&app, "/_/sessions/workers/d1f0/chat?before=4120&epoch=demo", None).await;
        let v: Value = serde_json::from_str(&body).unwrap();
        assert!(v["html"].as_str().unwrap().contains("Pick up api-refactor") && v["offset"] == 0, "{v}");
        let (status, _, _) = get(&app, "/_/sessions/workers/nope/chat", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, h, body) =
            get(&app, "/_/sessions/workers/d1f0/image?at=8020&path=%2Ftmp%2Fapi-refactor%2Ftotals.png", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "image/png");
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert!(body.as_bytes().starts_with(b"\x89PNG") || body.starts_with('\u{fffd}'), "a PNG");
        let (status, _, _) = get(&app, "/_/sessions/workers/nope/image?at=1&path=%2Fa.png", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_demo_serves_every_page_and_its_fragments() {
        let app = demo();
        for (_, path, title) in NAV {
            let (status, h, body) = get(&app, path, None).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            // The demo has questions and approvals waiting: their number comes first.
            assert!(body.contains(&format!(") {title} · Fleetlayer</title>")), "{path}");
            assert!(!body.contains(r#"data-waiting="0""#), "{path}: the tab's count");
            assert!(h["content-security-policy"].to_str().unwrap().contains("script-src 'self'"));
            let (status, _, frag) = get(&app, &format!("{path}?fragment=1"), None).await;
            assert_eq!(status, StatusCode::OK);
            assert!(!frag.contains("<html"), "{path}: a fragment is only the main");
        }
        let (status, _, body) = get(&app, "/healthz", None).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
        // Which build answers, without signing in (sc-8599).
        let (status, _, body) = get(&app, "/version", None).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!((status, v["version"].as_str()), (StatusCode::OK, Some(env!("CARGO_PKG_VERSION"))));
        assert_eq!(v["commit"].as_str(), fleetlayer_protocol::build::commit());
        let (_, _, css) = get(&app, "/_/assets/dashboard.css", None).await;
        assert!(css.contains("--color-accent"));
    }

    #[tokio::test]
    async fn questions_approvals_and_to_do_lead_to_needs_you() {
        let app = demo();
        for old in ["/questions", "/approvals", "/todo"] {
            let (status, headers, _) = get(&app, old, None).await;
            assert_eq!(status, StatusCode::PERMANENT_REDIRECT, "{old}");
            assert_eq!(headers[header::LOCATION], "/needs-you", "{old}");
        }
    }

    #[tokio::test]
    async fn usage_joins_the_sidebar_with_a_second_account() {
        let one = Arc::new(App::new(
            Source::Demo(crate::demo::Demo::of(crate::demo::Fleet::One)),
            Auth::open(),
            Some("http://127.0.0.1:7690".into()),
            vec![],
        ));
        let (_, _, body) = get(&one, "/", None).await;
        assert!(!body.contains(r#"<a href="/usage""#), "a newcomer with no account read yet: {body}");
        let (_, _, body) = get(&one, "/usage", None).await;
        assert!(body.contains(r#"<a href="/usage" aria-current="page">"#), "its own page keeps it");
        let (_, _, body) = get(&demo(), "/", None).await;
        assert!(body.contains(r#"<a href="/usage">"#), "the demo's three accounts");
    }

    #[tokio::test]
    async fn the_sidebar_has_seven_entries_and_the_rest_are_tabs() {
        let app = demo();
        let (_, _, body) = get(&app, "/capacity", None).await;
        let side = &body[body.find(r#"<nav class="side-nav""#).unwrap()..];
        let side = &side[..side.find("</nav>").unwrap()];
        assert_eq!(side.matches("<li>").count(), 7, "{side}");
        assert!(!side.contains("nav-label"), "no group headings: {side}");
        // Capacity is a tab of Fleet: the Fleet entry is the current one.
        assert_eq!(side.matches(r#"aria-current="page""#).count(), 1, "{side}");
        assert!(side.contains(r#"<a href="/machines" aria-current="page">"#), "{side}");
        assert!(side.contains("<span>Fleet</span>"), "{side}");
        assert!(body.contains(r#"<nav class="tabbar" aria-label="Fleet">"#), "{body}");
        assert!(body.contains(r#"<a href="/capacity" aria-current="page">Capacity</a>"#), "{body}");
        assert!(body.contains(r#"aria-controls="side" aria-expanded="false""#), "the phone's menu button");
        // Every page is still at its own address, as its section's tab.
        for (_, path, _) in NAV {
            let (status, _, _) = get(&app, path, None).await;
            assert_eq!(status, StatusCode::OK, "{path}");
        }
    }

    #[tokio::test]
    async fn spend_is_on_usage_not_capacity() {
        let app = demo();
        let (_, _, body) = get(&app, "/usage?tag=ci", None).await;
        assert!(
            body.contains("Hetzner build server") && body.contains(r#"data-refresh="/usage?fragment=1&amp;tag=ci""#),
            "{body}"
        );
        let (_, _, body) = get(&app, "/capacity", None).await;
        assert!(!body.contains("Spend this month") && body.contains("Waiting for room"), "{body}");
    }

    /// The Leases page's live view stays on its tab (sc-10266; the page itself is tested in leases.rs).
    #[tokio::test]
    async fn the_leases_page_keeps_its_tab() {
        let (status, _, body) = get(&demo(), "/leases?kind=mail-filter", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(r#"data-refresh="/leases?fragment=1&amp;kind=mail-filter""#), "{body}");
    }

    #[tokio::test]
    async fn without_a_session_pages_send_you_to_sign_in() {
        let app = keyed();
        let (status, h, _) = get(&app, "/sessions?node=build", None).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(h[header::LOCATION], "/_/login?next=%2Fsessions%3Fnode%3Dbuild");
        // The live view's read and a page's script hear that they're signed out (401), never a redirect: followed to
        // the sign-in service, another origin, it failed like a lost connection ("that didn't go through").
        let (status, _, _) = get(&app, "/?fragment=1", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let req = Request::post("/_/questions/laptop/s1/f1")
            .header(header::ACCEPT, "application/json")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("csrf=x&version=1"))
            .unwrap();
        let r = router(app.clone()).oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap()).unwrap();
        assert_eq!(v["signedOut"], true, "{v}");
        assert_eq!(v["ok"], false, "{v}");
        let (status, _, body) = get(&app, "/_/login", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Login key"));
        let sid = app.auth.start(None).await;
        let (status, _, body) = get(&app, "/", Some(&format!("{}={sid}", auth::COOKIE))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Sign out"));
    }

    #[tokio::test]
    async fn an_action_needs_the_form_s_token() {
        let app = keyed();
        let sid = app.auth.start(None).await;
        let cookie = format!("{}={sid}", auth::COOKIE);
        let post = |body: &'static str| {
            Request::post("/_/approvals/ap_7d21")
                .header(header::COOKIE, cookie.clone())
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::REFERER, "https://d.example/access")
                .body(Body::from(body))
                .unwrap()
        };
        let r = router(app.clone()).oneshot(post("csrf=wrong&decision=approve")).await.unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let csrf = app
            .auth
            .viewer(&{
                let mut h = HeaderMap::new();
                h.insert(header::COOKIE, cookie.parse().unwrap());
                h
            })
            .await
            .unwrap()
            .csrf;
        let body: &'static str = Box::leak(format!("csrf={csrf}&decision=approve").into_boxed_str());
        let r = router(app.clone()).oneshot(post(body)).await.unwrap();
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        assert!(r.headers()[header::LOCATION].to_str().unwrap().starts_with("/needs-you?msg=Demo"));
    }

    /// What reached the fake control plane: each decision or close, and who it was for.
    type Seen = Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;

    /// A control plane that answers like the real one for a delegate token, and remembers who each decision was for.
    async fn fake_control(scope: &'static str) -> (String, Seen) {
        use axum::routing::{delete, get, post};
        let seen: Seen = Arc::default();
        let s1 = seen.clone();
        let s2 = seen.clone();
        let person = |h: &HeaderMap| h.get("fleetlayer-person").and_then(|v| v.to_str().ok()).map(str::to_string);
        fn sid_of(h: &HeaderMap) -> String {
            h.get("fleetlayer-sid").and_then(|v| v.to_str().ok()).unwrap_or("none").to_string()
        }
        let router = Router::new()
            .route("/v1/token", get(move || async move { axum::Json(serde_json::json!({"scope": scope, "name": "dashboard", "tenant": "default", "tenantSlug": "home"})) }))
            .route("/v1/nodes/ownerless", get(|| async { axum::Json(serde_json::json!({"nodes": ["build"]})) }))
            .route("/v1/outside-agents", get(|| async { axum::Json(serde_json::json!({"agents": [], "admin": false})) }))
            .route(
                "/v1/search",
                post(|h: HeaderMap, axum::Json(b): axum::Json<serde_json::Value>| async move {
                    // As the real one: as the person the request names, only their sessions' hits.
                    let hit = |tab: &str, node: &str, excerpt: &str| serde_json::json!({"node": node, "sessionId": format!("id-{tab}"),
                        "tab": tab, "offset": 42, "excerpt": excerpt, "score": 900});
                    let q = b["q"].as_str().unwrap_or_default().to_string();
                    let hits = match h.get("fleetlayer-person").and_then(|v| v.to_str().ok()) {
                        Some("p_sam") => vec![hit("api-tab", "laptop", &format!("deployed {q} <script>alert(1)</script>"))],
                        Some("p_kim") => vec![hit("invoices-tab", "billing", &format!("{q} for invoices"))],
                        _ => return (StatusCode::FORBIDDEN, "a transcript search runs as a person").into_response(),
                    };
                    axum::Json(serde_json::json!({"hits": hits, "missing": [{"node": "studio", "why": "offline"}]})).into_response()
                }),
            )
            .route(
                "/v1/fleet",
                get(move |h: HeaderMap| async move {
                    // As the real one: with a delegate token, a named person gets only the sessions they may read
                    // (Sam: api; Kim: invoices); the token alone, or another scope, every one.
                    let h = if scope == "delegate" { h } else { HeaderMap::new() };
                    let api = serde_json::json!({"sessionId": "s1", "node": "laptop", "meta": {"tab": "api-tab", "status": "idle", "harness": "claude", "running": true,
                        "restartNeeded": ["Claude Code 2.1.338 is installed, and it runs 2.1.337"],
                        "capabilities": {"say": {"pictures": {}, "files": {}}, "prompts": {"answer": {}}},
                        "prompt": {"id": "p1", "kind": "permission", "tool": {"name": "Bash", "kind": "shell", "command": "make deploy"},
                            "options": [{"n": 1, "label": "Yes"}, {"n": 2, "label": "No, and tell Claude what to do differently"}]},
                        "forms": [{"id": "q_1", "version": 2, "plugin": "questions", "askedAt": "2026-12-07T10:00:00Z", "questions": [{"question": "Ship it now?", "kind": "yesNo", "options": [{"label": "Yes"}, {"label": "No"}]}]},
                            {"id": "q_kim", "version": 1, "to": "kim", "askedAt": "2026-12-07T10:01:00Z", "questions": [{"question": "Kim's alone", "kind": "text"}]}]}});
                    let inv = serde_json::json!({"sessionId": "s2", "node": "billing", "meta": {"tab": "invoices-tab", "status": "idle"}});
                    let laptop = serde_json::json!({"name": "laptop", "online": true});
                    let billing = serde_json::json!({"name": "billing", "online": true});
                    let (nodes, sessions) = match h.get("fleetlayer-person").and_then(|v| v.to_str().ok()) {
                        Some("p_sam") => (vec![laptop], vec![api]),
                        Some("p_kim") => (vec![billing], vec![inv]),
                        Some(_) => (vec![], vec![]),
                        None => (vec![laptop, billing], vec![api, inv]),
                    };
                    axum::Json(serde_json::json!({"nodes": nodes, "sessions": sessions}))
                }),
            )
            .route(
                "/v1/events",
                get(move |h: HeaderMap| async move {
                    let h = if scope == "delegate" { h } else { HeaderMap::new() };
                    let e = |id: i64, subject: &str| serde_json::json!({"id": id, "channel": "session.status", "kind": "session.idle",
                        "subject": subject, "summary": format!("{subject} is idle"), "source": "control plane", "at": 1, "deliveries": []});
                    let events = match h.get("fleetlayer-person").and_then(|v| v.to_str().ok()) {
                        Some("p_sam") => vec![e(1, "api-tab@laptop")],
                        Some("p_kim") => vec![e(2, "invoices-tab@billing")],
                        Some(_) => vec![],
                        None => vec![e(1, "api-tab@laptop"), e(2, "invoices-tab@billing")],
                    };
                    axum::Json(serde_json::json!({"events": events}))
                }),
            )
            .route(
                "/v1/readings",
                get(move |h: HeaderMap| async move {
                    // As the real one: the token alone sees every reading; a named person only those from nodes
                    // they may read (here, the laptop).
                    let laptop = serde_json::json!({"kind": "capacity.host", "key": "laptop", "node": "laptop", "at": jiff::Timestamp::now().to_string(), "data": {"state": "ok", "memTotal": 1000, "memAvailable": 500}});
                    let studio = serde_json::json!({"kind": "capacity.host", "key": "studio", "node": "studio", "at": jiff::Timestamp::now().to_string(), "data": {"state": "ok", "memTotal": 1000, "memAvailable": 500}});
                    let spend = serde_json::json!({"kind": "spend.month", "key": "cloud/acme", "node": "billing", "at": "2026-11-29T00:00:00Z", "data": {"spent": 120}});
                    let as_person = scope == "delegate" && h.contains_key("fleetlayer-person");
                    let readings = if as_person { vec![laptop] } else { vec![laptop, studio, spend] };
                    axum::Json(serde_json::json!({"readings": readings}))
                }),
            )
            .route(
                "/v1/usage/trend",
                get(|h: HeaderMap| async move {
                    // Only the person's own figures: a pool named after them, so the test can tell whose it is.
                    let now = jiff::Timestamp::now();
                    let at = |h: i64| (now - jiff::SignedDuration::from_hours(h)).to_string();
                    let who = h.get("fleetlayer-person").and_then(|v| v.to_str().ok()).unwrap_or("token").to_string();
                    let series: Vec<serde_json::Value> =
                        (0..3).rev().map(|h| serde_json::json!({"at": at(h), "left": 200.0 - h as f64})).collect();
                    axum::Json(serde_json::json!({"now": now.to_string(), "since": at(168), "accounts": [],
                        "fleets": {who: {"accounts": 2, "capacity": 200.0, "left": 120.0, "avgPerHour": 0.5, "series": series}}}))
                }),
            )
            .route(
                "/v1/tools",
                get(|| async {
                    axum::Json(serde_json::json!({"tools": [{"name": "laptop-browser", "node": "laptop", "online": true},
                        {"name": "billing-ledger", "node": "billing", "online": true}]}))
                }),
            )
            .route("/v1/windows", get(|| async { axum::Json(serde_json::json!({"roles": [], "windows": []})) }))
            .route(
                "/v1/sessions/say",
                post({
                    let s5 = seen.clone();
                    move |h: HeaderMap, axum::Json(b): axum::Json<serde_json::Value>| async move {
                        // As the real one: a person's `attach`; Sam may say things in s1 only, and nothing past 409.
                        let to = b["to"].as_str().unwrap_or_default().to_string();
                        let mut pics = b["images"].as_array().map(|i| i.iter().map(|p| format!(" +{}", p["mediaType"].as_str().unwrap_or_default())).collect::<String>()).unwrap_or_default();
                        pics += &b["files"].as_array().map(|i| i.iter().map(|f| format!(" +file:{}", f["name"].as_str().unwrap_or_default())).collect::<String>()).unwrap_or_default();
                        s5.lock().unwrap().push((format!("say {to} {}{pics}", b["text"].as_str().unwrap_or_default()), person(&h)));
                        match (person(&h).as_deref(), to.as_str()) {
                            (Some("p_sam"), "s1@laptop") if b["text"] == "busy" => (StatusCode::CONFLICT, axum::Json(serde_json::json!({"message": "api-tab@laptop is waiting on a prompt: answer it first"}))).into_response(),
                            (Some("p_sam"), "s1@laptop") => axum::Json(serde_json::json!({"node": "laptop", "sessionId": "s1", "tab": "api-tab", "done": "queued"})).into_response(),
                            _ => (StatusCode::FORBIDDEN, "may not attach").into_response(),
                        }
                    }
                })
                // As the real one: a message with pictures may be up to 14 MB.
                .layer(axum::extract::DefaultBodyLimit::max(14 << 20)),
            )
            .route(
                "/v1/sessions/answer",
                post({
                    let s7 = seen.clone();
                    move |h: HeaderMap, axum::Json(b): axum::Json<serde_json::Value>| async move {
                        s7.lock().unwrap().push((format!("answer {} {} {}", b["to"].as_str().unwrap_or_default(), b["prompt"].as_str().unwrap_or_default(), b["answers"]), person(&h)));
                        axum::Json(serde_json::json!({"done": "answered"}))
                    }
                }),
            )
            .route(
                "/v1/sessions/form-answer",
                post({
                    let s8 = seen.clone();
                    move |h: HeaderMap, axum::Json(b): axum::Json<serde_json::Value>| async move {
                        s8.lock().unwrap().push((format!("form {} {} v{} {}{}", b["to"].as_str().unwrap_or_default(), b["formId"].as_str().unwrap_or_default(), b["version"], b["answers"], if b["dismiss"] == true { " dismiss" } else { "" }), person(&h)));
                        if b["answers"][0]["text"] == "late" {
                            return axum::Json(serde_json::json!({"done": "refused", "form": {"taken": false, "reason": "answered", "answeredBy": {"person": "kim", "from": "Kim's phone", "at": "2026-12-07T10:02:00Z"}}}));
                        }
                        let note = (b["answers"][0]["chosen"][0] == 0).then_some("Its session had ended: answering resumed it (api-tab), with your answer as its first message.");
                        axum::Json(serde_json::json!({"done": "taken", "form": {"taken": true, "note": note}}))
                    }
                }),
            )
            .route(
                "/v1/sessions/form-typing",
                post({
                    let st = seen.clone();
                    move |h: HeaderMap, axum::Json(b): axum::Json<serde_json::Value>| async move {
                        st.lock().unwrap().push((format!("typing {} {}", b["to"].as_str().unwrap_or_default(), b["formId"].as_str().unwrap_or_default()), person(&h)));
                        axum::Json(serde_json::json!({"sent": true}))
                    }
                }),
            )
            .route(
                "/v1/nodes/restart",
                post({
                    let s9 = seen.clone();
                    move |h: HeaderMap, axum::Json(b): axum::Json<serde_json::Value>| async move {
                        s9.lock().unwrap().push((format!("restart node {} needed={}", b["node"].as_str().unwrap_or_default(), b["needed"]), person(&h)));
                        if b["needed"] == true {
                            return (StatusCode::CONFLICT, "laptop: its sessions are being restarted already").into_response();
                        }
                        axum::Json(serde_json::json!({"node": "laptop", "sessions": 1})).into_response()
                    }
                })
                .delete({
                    let s10 = seen.clone();
                    move |h: HeaderMap, axum::extract::RawQuery(q): axum::extract::RawQuery| async move {
                        s10.lock().unwrap().push((format!("stop restart {}", q.unwrap_or_default()), person(&h)));
                        axum::Json(serde_json::json!({"node": "laptop", "done": 1, "of": 3}))
                    }
                }),
            )
            .route(
                "/v1/sessions/restart",
                post({
                    let s8 = seen.clone();
                    move |h: HeaderMap, axum::Json(b): axum::Json<serde_json::Value>| async move {
                        s8.lock().unwrap().push((format!("restart {} now={}", b["to"].as_str().unwrap_or_default(), b["now"]), person(&h)));
                        let (done, note) = if b["now"] == true { ("restarted", None) } else { ("skipped", Some("a prompt is waiting for an answer")) };
                        axum::Json(serde_json::json!({"done": done, "note": note}))
                    }
                }),
            )
            .route(
                "/v1/sessions/interrupt",
                post({
                    let s6 = seen.clone();
                    move |h: HeaderMap, axum::Json(b): axum::Json<serde_json::Value>| async move {
                        s6.lock().unwrap().push((format!("interrupt {}", b["to"].as_str().unwrap_or_default()), person(&h)));
                        axum::Json(serde_json::json!({"done": "stopped"}))
                    }
                }),
            )
            .route(
                "/v1/sessions/timeline",
                get({
                    let s4 = seen.clone();
                    move |h: HeaderMap, Query(q): Query<std::collections::HashMap<String, String>>| async move {
                        // As the real one: only as a person, and only a session they may read (Sam: s1).
                        let to = q.get("to").cloned().unwrap_or_default();
                        s4.lock().unwrap().push((format!("timeline {to}"), person(&h)));
                        if q.contains_key("before") {
                            return (StatusCode::FORBIDDEN, "person:sam may not read s1@laptop: deny[0] (old history)").into_response();
                        }
                        match (person(&h).as_deref(), to.as_str()) {
                            (Some("p_sam"), "s1@laptop") => axum::Json(serde_json::json!({"sessionId": "s1", "epoch": "e", "size": 900, "offset": 300, "next": 900,
                                "items": [{"id": "300.0", "kind": "user", "at": "2026-12-03T10:00:00Z", "text": "ship it <script>alert(1)</script>"},
                                          {"id": "600.0", "kind": "assistant", "at": "2026-12-03T10:01:00Z", "text": "Shipped the api."}]})).into_response(),
                            (None, _) => (StatusCode::UNAUTHORIZED, "a transcript is read as a person").into_response(),
                            _ => (StatusCode::FORBIDDEN, "may not read").into_response(),
                        }
                    }
                }),
            )
            .route(
                "/v1/handoffs",
                get(move |h: HeaderMap| async move {
                    // As the real one: filtered for the person named; an end they can't read comes blank.
                    let handoffs = match person(&h).as_deref() {
                        Some("p_sam") => serde_json::json!([{"id": "h1", "from": "", "to": "api-tab@laptop", "toSessionId": "s1", "by": "", "createdAt": "2026-12-03T09:00:00Z"}]),
                        _ => serde_json::json!([]),
                    };
                    axum::Json(serde_json::json!({"handoffs": handoffs}))
                }),
            )
            .route(
                "/v1/approvals",
                get(move |h: HeaderMap| async move {
                    // Kim isn't an admin: the control plane answers with her own request, read-only.
                    if person(&h).as_deref() == Some("p_kim") {
                        return axum::Json(serde_json::json!({"approvals": [
                            {"id": "ap_kim", "line": "k@kims-laptop asks to use tool:kim@n", "from": "k@kims-laptop",
                             "verb": "use_tool", "to": "tool:kim@n", "status": "pending", "createdAt": 1,
                             "mayDecide": false}]}));
                    }
                    axum::Json(serde_json::json!({"approvals": [
                        {"id": "ap_tool", "line": "a@n asks to use tool:b@n", "from": "a@n", "verb": "use_tool",
                         "to": "tool:b@n", "status": "pending", "createdAt": 1, "mayDecide": true},
                        {"id": "ap_win", "line": "a@n asks to open the ops window", "from": "a@n", "verb": "activate",
                         "to": "window:ops", "status": "pending", "createdAt": 1, "mayDecide": true}]}))
                }),
            )
            .route(
                "/v1/approvals/{id}",
                post(move |UrlPath(id): UrlPath<String>, h: HeaderMap| async move {
                    s1.lock().unwrap().push((id.clone(), person(&h)));
                    axum::Json(serde_json::json!({"id": id, "approved": true}))
                }),
            )
            .route(
                "/v1/people/{action}",
                post({
                    let s3 = seen.clone();
                    move |UrlPath(action): UrlPath<String>, h: HeaderMap| async move {
                        s3.lock().unwrap().push((format!("people {action}"), person(&h)));
                        s3.lock().unwrap().push((format!("people-sid {}", sid_of(&h)), person(&h)));
                        axum::Json(serde_json::json!({"code": "c0de"}))
                    }
                }),
            )
            .route(
                "/v1/shares",
                get({
                    let s5 = seen.clone();
                    move |h: HeaderMap, Query(q): Query<std::collections::HashMap<String, String>>| async move {
                        // As the real one: Sam may share his own session s1; anyone else hears may_share false.
                        let target = q.get("target").cloned().unwrap_or_default();
                        s5.lock().unwrap().push((format!("shares {target}"), person(&h)));
                        let mine = person(&h).as_deref() == Some("p_sam") && target == "session:s1@laptop";
                        let shares = if mine {
                            serde_json::json!([{"id": "sh_1", "to": target, "with": {"id": "p_kim", "handle": "kim", "name": "Kim Ito"},
                                "by": "person:sam", "level": "read", "agents": true, "until": null}])
                        } else {
                            serde_json::json!([])
                        };
                        axum::Json(serde_json::json!({"shares": shares, "may_share": mine}))
                    }
                })
                .post({
                    let s6 = seen.clone();
                    move |h: HeaderMap, axum::Json(b): axum::Json<serde_json::Value>| async move {
                        s6.lock().unwrap().push((format!("share {b}"), person(&h)));
                        s6.lock().unwrap().push((format!("share-sid {}", sid_of(&h)), person(&h)));
                        if person(&h).is_none() {
                            return (StatusCode::FORBIDDEN, "a session is shared by a person").into_response();
                        }
                        if b["to"] == "nobody" {
                            return (StatusCode::FORBIDDEN, "nobody here is called nobody").into_response();
                        }
                        axum::Json(serde_json::json!({"share": {"id": "sh_2", "to": b["target"], "with": {"handle": b["to"]},
                            "level": b["verb"], "agents": b["agents"]}})).into_response()
                    }
                }),
            )
            .route(
                "/v1/shares/people",
                get(move |h: HeaderMap| async move {
                    let people = match person(&h).as_deref() {
                        Some("p_sam") => serde_json::json!([{"handle": "kim", "name": "Kim Ito"}]),
                        _ => serde_json::json!([]),
                    };
                    axum::Json(serde_json::json!({"people": people, "teams": ["qa"]}))
                }),
            )
            .route(
                "/v1/shares/{id}/end",
                post({
                    let s7 = seen.clone();
                    move |UrlPath(id): UrlPath<String>, h: HeaderMap| async move {
                        s7.lock().unwrap().push((format!("end {id}"), person(&h)));
                        axum::Json(serde_json::json!({"ended": true}))
                    }
                }),
            )
            .route(
                "/v1/me/notifications",
                get(move |h: HeaderMap| async move {
                    if person(&h).is_none() {
                        return (StatusCode::UNAUTHORIZED, "as their person").into_response();
                    }
                    axum::Json(serde_json::json!({"kinds": {"shared": {"chosen": true, "routes": ["email"]},
                        "mentioned": {"chosen": false, "routes": ["default"]}}, "routes": ["slack", "email"]}))
                    .into_response()
                })
                .put({
                    let s8 = seen.clone();
                    move |h: HeaderMap, axum::Json(b): axum::Json<serde_json::Value>| async move {
                        s8.lock().unwrap().push((format!("notify {b}"), person(&h)));
                        axum::Json(serde_json::json!({"kinds": {}}))
                    }
                }),
            )
            .route(
                "/v1/windows/{role}",
                delete(move |UrlPath(role): UrlPath<String>, h: HeaderMap| async move {
                    s2.lock().unwrap().push((format!("close {role}"), person(&h)));
                    axum::Json(serde_json::json!({"role": role, "closed": true}))
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
        (url, seen)
    }

    pub(super) async fn signed_in_person(
        scope: &'static str,
    ) -> (Arc<App>, String, String, Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>) {
        let (url, seen) = fake_control(scope).await;
        let f = fleetlayer_oidc::testing::FakeIssuer::start().await;
        let oidc = fleetlayer_oidc::Oidc::new(&f.url, "dashboard", "s", "https://d.example").unwrap();
        let checker = auth::Checker::Fixed(Box::new(|_: &str, _: &str| Ok(true)));
        let auth = Auth::new(None, Some(oidc), Some(checker), "dashboard".into(), false).unwrap();
        let control = crate::control::Control::new(&url, "t").unwrap();
        let mut app = App::new(Source::Control(control), auth, Some("https://d.example".into()), vec![]);
        app.issuer = Some("https://signin.example".into());
        let app = Arc::new(app);
        let person = fleetlayer_oidc::Person {
            sub: "p_sam".into(),
            tenant: "home".into(),
            handle: Some("sam".into()),
            name: None,
            sid: None,
        };
        let sid = app.auth.start(Some(person)).await;
        let cookie = format!("{}={sid}", auth::COOKIE);
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, cookie.parse().unwrap());
        let csrf = app.auth.viewer(&h).await.unwrap().csrf;
        (app, cookie, csrf, seen)
    }

    /// A person signed in through the sign-in service sees the link to its put form on Machines, for her tenant.
    #[tokio::test]
    async fn machines_link_a_person_to_the_put_form_at_her_sign_in_service() {
        let (app, sam, _, _) = signed_in_person("delegate").await;
        let page = get_page(&app, "/machines", &sam).await;
        assert!(page.contains(r#"href="https://signin.example/account/secrets?tenant=home""#), "{page}");
    }

    async fn post_form(app: &Arc<App>, path: &str, cookie: &str, body: String) -> Response {
        let req = Request::post(path)
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::REFERER, "https://d.example/access")
            .body(Body::from(body))
            .unwrap();
        router(app.clone()).oneshot(req).await.unwrap()
    }

    pub(super) async fn get_page(app: &Arc<App>, path: &str, cookie: &str) -> String {
        let req = Request::get(path).header(header::COOKIE, cookie).body(Body::empty()).unwrap();
        let r = router(app.clone()).oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        String::from_utf8(b.to_vec()).unwrap()
    }

    /// The Notifications section on Access shows the person's own settings, and saving them goes to the control
    /// plane as that person, only with the form's token.
    #[tokio::test]
    async fn notification_settings_are_saved_as_the_person_with_the_forms_token() {
        let (app, cookie, csrf, seen) = signed_in_person("delegate").await;
        let page = get_page(&app, "/access", &cookie).await;
        assert!(page.contains(r#"action="/_/notifications""#), "{page}");
        assert!(page.contains(r#"name="shared_email" value="1" checked"#), "{page}");
        assert!(page.contains(r#"name="shared_slack" value="1">"#), "not chosen: unticked");
        assert!(page.contains(r#"name="mentioned_default" value="1""#) && page.contains("Not chosen yet"));
        let notified =
            || seen.lock().unwrap().iter().filter(|(w, _)| w.starts_with("notify ")).cloned().collect::<Vec<_>>();

        let r = post_form(&app, "/_/notifications", &cookie, "csrf=wrong&shared_slack=1".into()).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert!(notified().is_empty(), "nothing saved without the form's token");

        let r = post_form(
            &app,
            "/_/notifications",
            &cookie,
            format!("csrf={csrf}&shared_slack=1&shared_email=1&mentioned_default=1"),
        )
        .await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let r = post_form(
            &app,
            "/_/notifications",
            &cookie,
            format!("csrf={csrf}&mentioned_email=1&mentioned_default=1&reset=shared&pages_email=1"),
        )
        .await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let r = post_form(&app, "/_/notifications", &cookie, format!("csrf={csrf}")).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let got: Vec<(serde_json::Value, Option<String>)> = notified()
            .into_iter()
            .map(|(w, p)| (serde_json::from_str(w.trim_start_matches("notify ")).unwrap(), p))
            .collect();
        let as_sam = Some("p_sam".to_string());
        assert_eq!(
            got,
            [
                (
                    serde_json::json!({"kinds": {"shared": ["slack", "email"], "mentioned": null, "pages": null}}),
                    as_sam.clone()
                ),
                (
                    serde_json::json!({"kinds": {"shared": null, "mentioned": ["email"], "pages": ["email"]}}),
                    as_sam.clone()
                ),
                (serde_json::json!({"kinds": {"shared": [], "mentioned": [], "pages": null}}), as_sam),
            ]
        );
    }

    /// Two people signed in at once each see their own sessions and events, never the other's: the fleet and events
    /// are read as each of them (sc-8662).
    #[tokio::test]
    async fn two_viewers_see_their_own_sessions_and_events() {
        let (app, sam, _, _) = signed_in_person("delegate").await;
        let kim = fleetlayer_oidc::Person {
            sub: "p_kim".into(),
            tenant: "home".into(),
            handle: Some("kim".into()),
            name: None,
            sid: None,
        };
        let kim = format!("{}={}", auth::COOKIE, app.auth.start(Some(kim)).await);
        for _ in 0..2 {
            // Twice: what's cached for one is never served to the other.
            let page = get_page(&app, "/sessions", &sam).await;
            assert!(page.contains("api-tab") && !page.contains("invoices-tab"), "{page}");
            let page = get_page(&app, "/sessions", &kim).await;
            assert!(page.contains("invoices-tab") && !page.contains("api-tab"), "{page}");
            let page = get_page(&app, "/events", &sam).await;
            assert!(page.contains("api-tab@laptop") && !page.contains("invoices-tab"), "{page}");
            let page = get_page(&app, "/events", &kim).await;
            assert!(page.contains("invoices-tab@billing") && !page.contains("api-tab"), "{page}");
        }
        // Tools only on the nodes the control plane showed each of them.
        let page = get_page(&app, "/machines", &sam).await;
        assert!(page.contains("laptop-browser") && !page.contains("billing-ledger"), "{page}");
        let page = get_page(&app, "/machines", &kim).await;
        assert!(page.contains("billing-ledger") && !page.contains("laptop-browser"), "{page}");
        // The dashboard's own health check reads with the token alone.
        assert_eq!(app.problem().await, None);
    }

    /// Nodes with no owner (nobody signed in reads them) are named on Machines to the dashboard's admins only
    /// (sc-8002).
    #[tokio::test]
    async fn the_dashboards_admins_see_nodes_without_an_owner() {
        let (app, sam, _, _) = signed_in_person("delegate").await;
        let page = get_page(&app, "/machines", &sam).await;
        assert!(page.contains("1 node has no owner (build)"), "{page}");
        let (url, _seen) = fake_control("delegate").await;
        let f = fleetlayer_oidc::testing::FakeIssuer::start().await;
        let oidc = fleetlayer_oidc::Oidc::new(&f.url, "dashboard", "s", "https://d.example").unwrap();
        let checker = auth::Checker::Fixed(Box::new(|can: &str, _: &str| Ok(can != "admin")));
        let auth = Auth::new(None, Some(oidc), Some(checker), "dashboard".into(), false).unwrap();
        let control = crate::control::Control::new(&url, "t").unwrap();
        let member_app = Arc::new(App::new(Source::Control(control), auth, Some("https://d.example".into()), vec![]));
        let kim = fleetlayer_oidc::Person {
            sub: "p_kim".into(),
            tenant: "home".into(),
            handle: Some("kim".into()),
            name: None,
            sid: None,
        };
        let kim = format!("{}={}", auth::COOKIE, member_app.auth.start(Some(kim)).await);
        let page = get_page(&member_app, "/machines", &kim).await;
        assert!(!page.contains("no owner"), "{page}");
    }

    /// Pending requests are read as the signed-in person: someone who isn't an admin sees only the control plane's
    /// answer for them (their own, read-only, without buttons); an admin sees every request (sc-8671).
    #[tokio::test]
    async fn a_member_sees_only_their_own_requests_without_buttons() {
        let (url, _seen) = fake_control("delegate").await;
        let f = fleetlayer_oidc::testing::FakeIssuer::start().await;
        let oidc = fleetlayer_oidc::Oidc::new(&f.url, "dashboard", "s", "https://d.example").unwrap();
        // Kim may sign in but isn't an admin of the dashboard.
        let checker = auth::Checker::Fixed(Box::new(|can: &str, _: &str| Ok(can != "admin")));
        let auth = Auth::new(None, Some(oidc), Some(checker), "dashboard".into(), false).unwrap();
        let control = crate::control::Control::new(&url, "t").unwrap();
        let app = Arc::new(App::new(Source::Control(control), auth, Some("https://d.example".into()), vec![]));
        let kim = fleetlayer_oidc::Person {
            sub: "p_kim".into(),
            tenant: "home".into(),
            handle: Some("kim".into()),
            name: None,
            sid: None,
        };
        let kim = format!("{}={}", auth::COOKIE, app.auth.start(Some(kim)).await);
        let page = get_page(&app, "/needs-you", &kim).await;
        assert!(!page.contains("tool:b@n"), "{page}");
        assert!(page.contains("tool:kim@n") && page.contains("Someone else decides"), "{page}");
        assert!(!page.contains("/_/approvals/ap_kim"), "no buttons on it: {page}");
        // An admin sees them.
        let (admin_app, sam, _, _) = signed_in_person("delegate").await;
        let page = get_page(&admin_app, "/needs-you", &sam).await;
        assert!(page.contains("tool:b@n"), "{page}");
    }

    /// The Sessions page's search runs as the signed-in person: their hits, never another's, the text shown as text,
    /// the nodes it couldn't search named, and only from a form with its token (sc-8150).
    #[tokio::test]
    async fn the_search_box_searches_as_the_person() {
        let (app, sam, csrf, _) = signed_in_person("delegate").await;
        let page = get_page(&app, "/sessions", &sam).await;
        assert!(page.contains(r#"action="/_/search""#) && page.contains(r#"name="q""#), "the box is on Sessions");
        let r = post_form(&app, "/_/search", &sam, format!("csrf={csrf}&q=deploy")).await;
        assert_eq!(r.status(), StatusCode::OK);
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        let page = String::from_utf8(b.to_vec()).unwrap();
        assert!(page.contains("api-tab@laptop") && !page.contains("invoices-tab"), "{page}");
        assert!(page.contains("&lt;script&gt;") && !page.contains("<script>alert"), "an excerpt is text: {page}");
        assert!(page.contains("Not searched: studio (offline)"), "{page}");
        assert!(page.contains("--offset 42"), "{page}");
        // Kim, signed in at the same time, gets her own.
        let kim = fleetlayer_oidc::Person {
            sub: "p_kim".into(),
            tenant: "home".into(),
            handle: Some("kim".into()),
            name: None,
            sid: None,
        };
        let kim = format!("{}={}", auth::COOKIE, app.auth.start(Some(kim)).await);
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, kim.parse().unwrap());
        let kim_csrf = app.auth.viewer(&h).await.unwrap().csrf;
        let r = post_form(&app, "/_/search", &kim, format!("csrf={kim_csrf}&q=deploy")).await;
        let page = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
        assert!(page.contains("invoices-tab@billing") && !page.contains("api-tab"), "{page}");
        // A form without its token, or too short a text, searches nothing.
        let r = post_form(&app, "/_/search", &sam, "csrf=wrong&q=deploy".into()).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let r = post_form(&app, "/_/search", &sam, format!("csrf={csrf}&q=ab")).await;
        let page = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
        assert!(page.contains("at least 3 characters"), "{page}");
    }

    #[tokio::test]
    async fn a_person_sees_only_the_readings_they_may_read() {
        // With a delegate token: as the person, and the page says what it left out.
        let (app, cookie, _, _) = signed_in_person("delegate").await;
        let page = get_page(&app, "/capacity", &cookie).await;
        assert!(page.contains("laptop") && !page.contains(">studio<"), "{page}");
        assert!(
            !page.contains("machine hidden") && !page.contains("machines hidden"),
            "no count of the machines they can't read: {page}"
        );
        let page = get_page(&app, "/readings", &cookie).await;
        assert!(!page.contains("spend.month"), "{page}");
        // Other pages keep the shared view (machine health is for everyone who may look).
        // With a token that can't act as the person: spend is left out, the rest shown.
        let (app, cookie, _, _) = signed_in_person("admin").await;
        let page = get_page(&app, "/readings", &cookie).await;
        assert!(!page.contains("spend.month") && page.contains("capacity.host"), "{page}");
        assert!(page.contains("Spend is hidden"), "{page}");
        let page = get_page(&app, "/usage", &cookie).await;
        assert!(page.contains("Spend is hidden") && !page.contains("Spend this month"), "{page}");
        // As the person, Usage has no note about machines.
        let (app, cookie, _, _) = signed_in_person("delegate").await;
        let page = get_page(&app, "/usage", &cookie).await;
        assert!(!page.contains("machine hidden"), "{page}");
    }

    #[tokio::test]
    async fn the_usage_page_shows_the_trend_the_person_may_see() {
        let (app, cookie, _, _) = signed_in_person("delegate").await;
        let page = get_page(&app, "/usage", &cookie).await;
        assert!(page.contains("Burn rate and forecast") && page.contains("<h3>p_sam</h3>"), "{page}");
        assert!(page.contains("60%"), "120 of 200 left: {page}");
        // Other pages don't ask for it.
        let page = get_page(&app, "/capacity", &cookie).await;
        assert!(!page.contains("Burn rate and forecast"), "{page}");
    }

    #[tokio::test]
    async fn a_signed_in_person_decides_as_themselves_and_opens_windows_only_through_their_passkey() {
        let (app, cookie, csrf, seen) = signed_in_person("delegate").await;
        // An ordinary request, and closing a window: sent as the person.
        let r = post_form(&app, "/_/approvals/ap_tool", &cookie, format!("csrf={csrf}&decision=approve")).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let r = post_form(&app, "/_/windows/ops/close", &cookie, format!("csrf={csrf}")).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            *seen.lock().unwrap(),
            [("ap_tool".to_string(), Some("p_sam".to_string())), ("close ops".to_string(), Some("p_sam".to_string()))]
        );
        // A window request: Needs you offers the passkey page, which comes back to the confirm page here.
        let (_, _, page) = get(&app, "/needs-you?item=approval%2Fap_win", Some(&cookie)).await;
        let want = "https://signin.example/stepup?tenant=home&amp;approval=ap_win&amp;return=https%3A%2F%2Fd.example%2F_%2Fapprovals%2Fap_win%2Fconfirm";
        assert!(page.contains(want), "{page}");
        let (status, _, page) = get(&app, "/_/approvals/ap_win/confirm", Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Open the window") && page.contains(r#"action="/_/approvals/ap_win""#), "{page}");
        let r = post_form(&app, "/_/approvals/ap_win", &cookie, format!("csrf={csrf}&decision=approve")).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        assert_eq!(seen.lock().unwrap().last().cloned(), Some(("ap_win".to_string(), Some("p_sam".to_string()))));
    }

    #[tokio::test]
    async fn with_an_admin_token_a_signed_in_person_does_nothing_and_no_window_is_approved() {
        let (app, cookie, csrf, seen) = signed_in_person("admin").await;
        let r = post_form(&app, "/_/approvals/ap_tool", &cookie, format!("csrf={csrf}&decision=approve")).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "the admin token would record 'admin token', not the person");
        let r = post_form(&app, "/_/approvals/ap_win", &cookie, format!("csrf={csrf}&decision=approve")).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let (_, _, page) = get(&app, "/needs-you", Some(&cookie)).await;
        assert!(!page.contains("stepup") && !page.contains(r#"value="approve""#), "{page}");
        assert!(seen.lock().unwrap().is_empty(), "nothing reached the control plane");
    }

    /// The login key's holder, with a dashboard whose token is `scope`.
    async fn keyed_control(scope: &'static str, url: Option<String>) -> (Arc<App>, String, String, Seen) {
        let (fake, seen) = fake_control(scope).await;
        let key = auth::LoginKey::new("k".repeat(40)).unwrap();
        let auth = Auth::new(Some(key), None, None, "dashboard".into(), false).unwrap();
        let control = crate::control::Control::new(&url.unwrap_or(fake), "t").unwrap();
        let app = Arc::new(App::new(Source::Control(control), auth, Some("https://d.example".into()), vec![]));
        let sid = app.auth.start(None).await;
        let cookie = format!("{}={sid}", auth::COOKIE);
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, cookie.parse().unwrap());
        let csrf = app.auth.viewer(&h).await.unwrap().csrf;
        (app, cookie, csrf, seen)
    }

    /// A control plane that can't be reached (restarting for a deploy) never shows "Nothing waiting": the live view's
    /// refresh answers 503, so the questions on screen stay, and a fresh load says the questions can't be read.
    #[tokio::test]
    async fn questions_never_read_as_none_while_the_fleet_cannot_be_read() {
        let (app, cookie, _, _) = keyed_control("admin", Some("http://127.0.0.1:1".into())).await;
        let (status, _, _) = get(&app, "/needs-you?fragment=1", Some(&cookie)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let (status, _, page) = get(&app, "/needs-you", Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Can’t reach the control plane") && !page.contains("Nothing waiting"), "{page}");
    }

    #[tokio::test]
    async fn the_login_key_never_opens_a_window_and_an_unreadable_request_is_never_approved() {
        let (app, cookie, csrf, seen) = keyed_control("admin", None).await;
        // An empty cache can't let a window through: the request is read afresh.
        app.cache.forget().await;
        let r = post_form(&app, "/_/approvals/ap_win", &cookie, format!("csrf={csrf}&decision=approve&back=/")).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        assert!(
            r.headers()[header::LOCATION].to_str().unwrap().starts_with("/?err=Opening"),
            "back to the form's page, as a refusal (sc-12723)"
        );
        assert!(seen.lock().unwrap().is_empty(), "nothing reached the control plane");
        // An ordinary request goes ahead with the admin token; denying a window does too.
        let r = post_form(&app, "/_/approvals/ap_tool", &cookie, format!("csrf={csrf}&decision=approve")).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let r = post_form(&app, "/_/approvals/ap_win", &cookie, format!("csrf={csrf}&decision=deny")).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        assert_eq!(seen.lock().unwrap().len(), 2);

        // A control plane that can't be read: the dashboard can't tell what its token is, so it acts for nobody.
        let (app, cookie, csrf, _) = keyed_control("admin", Some("http://127.0.0.1:9".into())).await;
        let r = post_form(&app, "/_/approvals/ap_tool", &cookie, format!("csrf={csrf}&decision=approve")).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn someone_signed_in_to_another_tenant_sees_nothing() {
        let (app, _, _, _) = signed_in_person("delegate").await;
        let elsewhere =
            fleetlayer_oidc::Person { sub: "p_x".into(), tenant: "other".into(), handle: None, name: None, sid: None };
        let sid = app.auth.start(Some(elsewhere)).await;
        let (status, _, body) = get(&app, "/", Some(&format!("{}={sid}", auth::COOKIE))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(body.contains("Not this dashboard"), "{body}");
        assert!(app.tenant_ok("home").await && app.tenant_ok("default").await && !app.tenant_ok("").await);
    }

    #[tokio::test]
    async fn coming_back_from_the_passkey_page_reaches_the_confirm_page() {
        let (app, cookie, _, _) = signed_in_person("delegate").await;
        // Cross-site, so no cookie: one round through a page here, which the browser then visits with it.
        let (status, _, body) = get(&app, "/_/approvals/ap_win/confirm", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("/_/approvals/ap_win/confirm?again=1"), "{body}");
        let (status, _, body) = get(&app, "/_/approvals/ap_win/confirm?again=1", Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("Open the window"), "{body}");
        // Signed out by then: to sign-in, and back to the confirm page after.
        let (status, h, _) = get(&app, "/_/approvals/ap_win/confirm?again=1", None).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(h[header::LOCATION], "/_/login?next=%2F_%2Fapprovals%2Fap_win%2Fconfirm");
    }

    #[tokio::test]
    async fn people_changes_go_as_the_person_and_removing_someone_asks_for_the_passkey_again() {
        let (app, cookie, csrf, seen) = signed_in_person("delegate").await;
        // Their session has no recent passkey: removing someone goes by the sign-in service first.
        let r =
            post_form(&app, "/_/people/member_remove", &cookie, format!("csrf={csrf}&handle=lee&back=/people")).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.starts_with("/_/login/start?fresh=1&next=%2Fpeople%3Fmsg%3D"), "{to}");
        assert!(seen.lock().unwrap().is_empty());
        // So does an invite: every change grants or takes away rights.
        let r = post_form(&app, "/_/people/invite", &cookie, format!("csrf={csrf}&handle=kim&role=admin")).await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().starts_with("/_/login/start?fresh=1"));
        assert!(seen.lock().unwrap().is_empty());
        // With a fresh passkey, changes go ahead as them; an invite's link is shown once, never in an address.
        let person =
            fleetlayer_oidc::Person { sub: "p_sam".into(), tenant: "home".into(), handle: None, name: None, sid: None };
        let sid = app.auth.start_at(Some(person), Some(jiff::Timestamp::now().as_second())).await;
        let fresh = format!("{}={sid}", auth::COOKIE);
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, fresh.parse().unwrap());
        let csrf = app.auth.viewer(&h).await.unwrap().csrf;
        let r =
            post_form(&app, "/_/people/member_remove", &fresh, format!("csrf={csrf}&handle=lee&back=/people")).await;
        assert!(r.headers()[header::LOCATION].to_str().unwrap().starts_with("/people?msg=Removed+lee.&t="));
        let r = post_form(&app, "/_/people/invite", &fresh, format!("csrf={csrf}&handle=kim&role=member")).await;
        assert_eq!(r.headers()[header::LOCATION], "/people", "no code in the address");
        let changes: Vec<_> =
            seen.lock().unwrap().iter().filter(|(w, _)| !w.starts_with("people-sid ")).cloned().collect();
        assert_eq!(
            changes,
            [
                ("people member_remove".to_string(), Some("p_sam".to_string())),
                ("people invite".to_string(), Some("p_sam".to_string()))
            ]
        );
        assert_eq!(app.take_flash("invite", &csrf).await.as_deref(), Some("c0de"));
        assert_eq!(app.take_flash("invite", &csrf).await, None, "once");
    }

    #[tokio::test]
    async fn the_demo_shows_people_teams_and_rules() {
        let app = demo();
        for (path, want) in [("/people", "Invite someone"), ("/teams", "platform"), ("/rules", "may never")] {
            let (status, _, body) = get(&app, path, None).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert!(body.contains(want), "{path}: {body}");
        }
    }

    #[tokio::test]
    async fn services_show_only_what_the_policy_lets_this_person_use() {
        let f = fleetlayer_oidc::testing::FakeIssuer::start().await;
        let oidc = fleetlayer_oidc::Oidc::new(&f.url, "dashboard", "s", "https://d.example").unwrap();
        // They may sign in to the dashboard and to pages, and use the handbook link; nothing else.
        let checker = auth::Checker::Fixed(Box::new(|can: &str, to: &str| {
            Ok(matches!((can, to), ("sign_in", "service:dashboard" | "service:pages") | ("use", "service:handbook")))
        }));
        let auth = Auth::new(None, Some(oidc), Some(checker), "dashboard".into(), false).unwrap();
        let app =
            Arc::new(App::new(Source::Demo(crate::demo::Demo::new()), auth, Some("https://d.example".into()), vec![]));
        let person =
            fleetlayer_oidc::Person { sub: "p_jun".into(), tenant: "home".into(), handle: None, name: None, sid: None };
        let sid = app.auth.start(Some(person)).await;
        let (status, _, body) = get(&app, "/services", Some(&format!("{}={sid}", auth::COOKIE))).await;
        assert_eq!(status, StatusCode::OK);
        for shown in
            ["https://pages.fleet.example.com", "https://dashboard.fleet.example.com", "https://handbook.example.com"]
        {
            assert!(body.contains(shown), "{shown} missing: {body}");
        }
        for hidden in ["executor", "grafana", "control.fleet", "https://ci.example.com"] {
            assert!(!body.contains(hidden), "{hidden} shown: {body}");
        }
        // Services sits with the fleet's pages, after Machines and before Architecture.
        let m = body.find(r#"href="/machines""#).unwrap();
        let sv = body.find(r#"href="/services""#).unwrap();
        let g = body.find(r#"href="/architecture""#).unwrap();
        assert!(m < sv && sv < g);
    }

    #[test]
    fn next_stays_on_this_site() {
        assert_eq!(safe_next(Some("/events")), "/events");
        assert_eq!(safe_next(Some("//evil.example")), "/");
        assert_eq!(safe_next(Some("https://evil.example")), "/");
        assert_eq!(safe_next(Some("/_/logout")), "/");
        assert_eq!(safe_next(Some("/_/approvals/ap_1/confirm")), "/_/approvals/ap_1/confirm");
        assert_eq!(safe_next(Some("/_/approvals/ap_1/confirm?again=1")), "/_/approvals/ap_1/confirm?again=1");
        assert_eq!(safe_next(Some("/_/approvals/../logout/confirm")), "/");
    }
}
