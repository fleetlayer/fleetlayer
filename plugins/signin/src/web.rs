//! The sign-in service's web side: an OpenID Connect provider (discovery, JWKS, authorize with PKCE, token,
//! userinfo, end-session), passkey sign-in and invite pages, a chooser for people in several places, `/api/check`
//! and `/healthz`. `docs/sso.md` is the design.

use fleetlayer_web::MESSAGE_SLOT;
use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;
use url::Url;
use webauthn_rs::prelude::*;

use crate::control::{Control, Membership};
use crate::keys::Keys;
use crate::store::{Credentials, Session, Store, StoredPasskey, now_ms, sha256_hex};

/// How long things last.
const CODE_MS: i64 = 60_000;
const TOKEN_SECS: i64 = 600;
const SESSION_MS: i64 = 14 * 86_400_000;
const CEREMONY_MS: i64 = 5 * 60_000;

/// A service that signs people in here (an OpenID Connect client), named as in the policy (`service:<name>`).
/// How recently a person must have used their passkey for an app on their device to be signed in.
const DEVICE_MAX_AGE_SECS: i64 = 300;
/// How fresh the passkey behind adding a device must be: used for that "Add this device", not earlier.
const DEVICE_ADD_FRESH_MS: i64 = 60_000;

#[derive(Debug, Clone)]
pub struct Client {
    pub name: String,
    pub redirect_uris: Vec<String>,
    /// None: a public client (PKCE alone). PKCE is required of every client either way.
    pub secret: Option<String>,
    pub post_logout_redirect_uris: Vec<String>,
    /// Where it takes back-channel logouts, if it does.
    pub backchannel_logout_uri: Option<String>,
    /// An app on a person's own device: its token response carries a device token for the control plane.
    pub device: bool,
    /// What the sign-in pages call it (`Fleetlayer app`); its name when none.
    pub label: Option<String>,
}

pub struct Settings {
    /// The issuer, without a trailing slash.
    pub issuer: String,
    pub origin: Url,
    /// What passkeys are made for, and whether they'd stop working if sign-in moved (localhost, a machine name).
    pub passkey_domain: String,
    pub passkeys_fixed: bool,
    pub clients: Vec<Client>,
    /// Addresses it had before (`host[:port]`), still pointed here while services are repointed: discovery there
    /// redirects to the issuer, the JWKS is served, and everything else redirects to the same path at the issuer.
    pub previous_issuers: Vec<String>,
    /// Forward-auth, for services that can't speak OpenID Connect.
    pub forward: Option<crate::forward::Settings>,
    /// Origins a passkey step-up may send the browser back to, besides the issuer's and the clients' (`/stepup`).
    pub stepup_return_origins: Vec<String>,
    /// The dashboard's address, where admins manage people, invites and teams.
    pub dashboard: Option<String>,
    /// The fleet's address people type into the phone app, for the signed-in page's next step.
    pub fleet: Option<String>,
    /// Proxies in front that add to X-Forwarded-For (`workload::source`): 0, the default, believes none of it.
    pub trusted_proxies: usize,
}

struct Code {
    client: String,
    redirect_uri: String,
    person: String,
    tenant: String,
    nonce: Option<String>,
    challenge: String,
    /// The sign-in session's `sid`, for back-channel logout.
    sid: String,
    auth_time: i64,
    expires: i64,
    /// The `email` scope was asked for.
    email: bool,
    /// A device's approver keys, shown with its fingerprints on the page the person said yes on: enrolled with the
    /// device (`stepup::enrol_new`).
    approver: Option<crate::stepup::NewKeys>,
}

struct Access {
    person: String,
    tenant: String,
    expires: i64,
    email: bool,
}

enum Purpose {
    /// A new account (or a recovery) from an invite.
    Invite { code: String, display_name: String },
}

struct Registering {
    state: PasskeyRegistration,
    user_id: Uuid,
    purpose: Purpose,
    expires: i64,
}

#[derive(Default)]
pub(crate) struct Pending {
    registering: HashMap<String, Registering>,
    authenticating: HashMap<String, (DiscoverableAuthentication, i64)>,
    /// Passkey step-ups under way (`/stepup`).
    pub(crate) stepping: HashMap<String, crate::stepup::Stepping>,
    /// What a step-up page showed, by a random ID the page carries to `/stepup/start` (`stepup::Shown`).
    pub(crate) shown: HashMap<String, crate::stepup::Shown>,
    /// The approver key a "Do these match" page showed the fingerprints of, by a random ID its form carries.
    pub(crate) matching: HashMap<String, crate::stepup::Matching>,
    codes: HashMap<String, Code>,
    access: HashMap<String, Access>,
    /// A passkey given for adding or removing one (`passkeys`), by a random ID.
    pub(crate) confirming: HashMap<String, crate::passkeys::Confirming>,
    /// A new passkey's registration under way, after its confirmation.
    pub(crate) adding: HashMap<String, crate::passkeys::Adding>,
    /// Links to an upstream account under way from the account page (`links`), by the token their sign-in carries.
    pub(crate) linking: HashMap<String, crate::links::Linking>,
}

impl Pending {
    /// Forget every code not yet exchanged for tokens that `person` was given: they were signed out everywhere, so
    /// none may still bring a device or a token.
    pub(crate) fn forget_codes_of(&mut self, person: &str) {
        self.codes.retain(|_, c| c.person != person);
    }

    pub(crate) fn sweep(&mut self) {
        let now = now_ms();
        self.registering.retain(|_, r| r.expires > now);
        self.authenticating.retain(|_, (_, e)| *e > now);
        self.stepping.retain(|_, st| st.expires > now);
        self.shown.retain(|_, s| s.expires > now);
        self.matching.retain(|_, m| m.expires > now);
        self.codes.retain(|_, c| c.expires > now);
        self.access.retain(|_, a| a.expires > now);
        self.confirming.retain(|_, c| c.expires > now);
        self.adding.retain(|_, a| a.expires > now);
        self.linking.retain(|_, l| l.expires > now);
    }
}

pub struct App {
    pub settings: Settings,
    /// Upstream providers people may sign in with.
    pub(crate) upstreams: Vec<crate::upstream::Upstream>,
    pub store: Store,
    pub keys: Keys,
    /// Why the last key refresh failed, if it did (a problem until one succeeds).
    pub(crate) key_error: std::sync::Mutex<Option<String>>,
    /// Forward-auth decisions, reused for a minute.
    pub(crate) forward_cache: crate::forward::Cache,
    /// How reading upstream groups is going (step 4b).
    pub(crate) teams_tracker: crate::teams::Tracker,
    pub control: Control,
    pub(crate) webauthn: Webauthn,
    pub(crate) pending: Mutex<Pending>,
    /// Workload tokens for nodes (`workload.rs`), when set up.
    pub workload: Option<crate::workload::Workload>,
}

pub(crate) fn random(n: usize) -> String {
    let bytes: Vec<u8> = (0..n).map(|_| rand::random::<u8>()).collect();
    B64.encode(bytes)
}

pub(crate) fn bad(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({"error": msg.into()}))).into_response()
}

impl App {
    #[cfg(test)]
    pub fn new(settings: Settings, store: Store, keys: Keys, control: Control) -> anyhow::Result<App> {
        App::with_upstreams(settings, store, keys, control, vec![])
    }

    pub fn with_upstreams(
        settings: Settings,
        store: Store,
        keys: Keys,
        control: Control,
        upstreams: Vec<crate::upstream::Upstream>,
    ) -> anyhow::Result<App> {
        let webauthn =
            WebauthnBuilder::new(&settings.passkey_domain, &settings.origin)?.rp_name("Fleetlayer").build()?;
        Ok(App {
            settings,
            upstreams,
            store,
            keys,
            key_error: std::sync::Mutex::new(None),
            forward_cache: Default::default(),
            teams_tracker: crate::teams::Tracker::new(),
            control,
            webauthn,
            pending: Mutex::new(Pending::default()),
            workload: None,
        })
    }

    pub(crate) fn client(&self, id: &str) -> Option<&Client> {
        self.settings.clients.iter().find(|c| c.name == id)
    }

    fn cookie_name(&self) -> &'static str {
        if self.settings.issuer.starts_with("https://") { "__Host-fleetlayer-signin" } else { "fleetlayer-signin" }
    }

    /// The session cookie's header value, for the tests.
    #[cfg(test)]
    pub fn session_cookie_header(&self, value: &str, max_age_secs: i64) -> String {
        self.session_cookie(value, max_age_secs).to_str().unwrap().to_string()
    }

    pub(crate) fn session_cookie(&self, value: &str, max_age_secs: i64) -> HeaderValue {
        let secure = if self.settings.issuer.starts_with("https://") { "; Secure" } else { "" };
        HeaderValue::from_str(&format!(
            "{}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}{secure}",
            self.cookie_name()
        ))
        .expect("a cookie of safe characters")
    }

    /// The person signed in on this browser, if any.
    pub(crate) async fn signed_in(&self, headers: &HeaderMap) -> Option<String> {
        self.session(headers).await.map(|(s, _)| s.person)
    }

    /// This browser's session, and its cookie's value (for the CSRF token).
    pub(crate) async fn session(&self, headers: &HeaderMap) -> Option<(Session, String)> {
        let value = cookie(headers, self.cookie_name())?;
        let sessions = self.store.sessions.lock().await;
        let s = sessions.sessions.get(&sha256_hex(&value))?;
        (s.expires_at > now_ms()).then(|| (s.clone(), value.clone()))
    }

    /// Mark a session as verified now by the passkey `passkey` (`passkeys::id_of`).
    pub(crate) async fn verified_by(&self, session_key: &str, passkey: &str) {
        let mut sessions = self.store.sessions.lock().await;
        if let Some(s) = sessions.sessions.get_mut(session_key) {
            s.verified_at = now_ms();
            s.passkey = Some(passkey.to_string());
        }
        if let Err(e) = self.store.save_sessions(&sessions) {
            tracing::error!("saving the session: {e:#}");
        }
    }

    /// Where a request came from, for the security events: its connection's address, or what the trusted proxies in
    /// front say (sc-11826).
    pub fn seen(&self, headers: &HeaderMap, peer: crate::workload::Peer) -> crate::control::Seen {
        crate::control::Seen::from(headers, peer.0, self.settings.trusted_proxies)
    }

    /// A session after a passkey check (signing in, or a passkey made with an invite): the control plane is told, for
    /// changes to people that need a recent passkey.
    /// A new session verified by the passkey `passkey` (`passkeys::id_of`), its use reported to the control plane.
    async fn start_session(&self, person: &str, held: bool, passkey: &str) -> anyhow::Result<(String, HeaderValue)> {
        let started = self.start_session_via(person, None).await?;
        let key = sha256_hex(&started.0);
        self.verified_by(&key, passkey).await;
        self.control.passkey_used(person, held, passkey, &crate::logout::sid(&key)).await;
        Ok(started)
    }

    /// A new session, as its cookie's value and the header that sets it; `via_tenant` when it came through an upstream
    /// provider, which signs in for that tenant only.
    pub(crate) async fn start_session_via(
        &self,
        person: &str,
        via_tenant: Option<&str>,
    ) -> anyhow::Result<(String, HeaderValue)> {
        let value = random(32);
        let mut sessions = self.store.sessions.lock().await;
        let now = now_ms();
        sessions.sessions.retain(|_, s| s.expires_at > now);
        sessions.sessions.insert(
            sha256_hex(&value),
            Session {
                person: person.into(),
                created_at: now,
                expires_at: now + SESSION_MS,
                verified_at: now,
                via_tenant: via_tenant.map(String::from),
                clients: Default::default(),
                forward: Default::default(),
                passkey: None,
            },
        );
        self.store.save_sessions(&sessions)?;
        let header = self.session_cookie(&value, SESSION_MS / 1000);
        Ok((value, header))
    }

    /// End this browser's session and send its logouts to the services it signed in to.
    async fn end_session(&self, headers: &HeaderMap) -> anyhow::Result<Option<String>> {
        let Some(value) = cookie(headers, self.cookie_name()) else { return Ok(None) };
        let key = sha256_hex(&value);
        let gone = {
            let mut sessions = self.store.sessions.lock().await;
            let gone = sessions.sessions.remove(&key);
            self.store.save_sessions(&sessions)?;
            gone
        };
        let Some(s) = gone else { return Ok(None) };
        self.forward_cache.forget(&s.person).await;
        self.queue(self.logouts_for(&key, &s, now_ms())).await?;
        Ok(Some(s.person))
    }

    /// Drop every access token a person holds (signing out everywhere).
    pub(crate) async fn drop_access_tokens(&self, person: &str) {
        self.pending.lock().await.access.retain(|_, a| a.person != person);
    }

    /// Rotate the signing key when it's due, and pick up a rotation made by the `keys rotate` command (every minute,
    /// from a blocking task: making a key is slow).
    pub fn refresh_keys(&self) {
        let mut result = self.keys.refresh(now_ms()).map_err(|e| format!("{e:#}"));
        if let Some(w) = &self.workload
            && let Err(e) = w.keys.refresh(now_ms())
        {
            result = Err(format!("the workload keys: {e:#}"));
        }
        if let Err(e) = &result {
            tracing::warn!("rotating the token-signing key: {e}");
        }
        *self.key_error.lock().expect("key error lock") = result.err();
    }

    /// What's wrong, for `/healthz` and the heartbeat.
    pub async fn problems(&self) -> Vec<String> {
        let mut out = vec![];
        if !self.store.writable() {
            out.push(format!("the sign-in folder {} can't be written", self.store.dir.display()));
        }
        if !self.control.reachable().await {
            out.push("the control plane doesn't answer".into());
        }
        if let Some(e) = self.key_error.lock().expect("key error lock").clone() {
            out.push(format!("rotating the token-signing key: {e}"));
        }
        if let Some(late) = self.late_logouts().await {
            out.push(late);
        }
        out.extend(self.teams_problems().await);
        // Workload identity with nobody trusted to confirm a node's key: say how to add the first admin.
        let config = self.workload.as_ref().map_or(&[][..], |w| w.admins.as_slice());
        if self.workload.is_some()
            && crate::admins::effective(&self.store.dir, config).map(|a| a.is_empty()).unwrap_or(true)
        {
            out.push(format!(
                "workload identity is on, but no admin is listed to confirm node keys: on this machine, run \
                 `fleetlayer-signin admins add --dir {} --tenant <tenant ID> --person <person ID>`",
                self.store.dir.display()
            ));
        }
        out
    }

    /// A person's email for the `email` scope: the one an operator set on the control plane, else the latest one a
    /// linked provider verified. Either way it's verified; an address nobody vouched for is never given.
    pub(crate) async fn email(&self, person: &crate::control::Person) -> Option<String> {
        if let Some(e) = &person.email {
            return Some(e.clone());
        }
        let people = self.store.people.lock().await;
        let c = people.people.get(&person.id)?;
        c.links.iter().filter(|l| l.email.is_some()).max_by_key(|l| l.added_at).and_then(|l| l.email.clone())
    }

    /// The claims of an ID token (and userinfo) for a person in one of their tenants; with `email`, their verified
    /// email too, when they have one.
    async fn claims(&self, person: &crate::control::Person, m: &Membership, email: bool) -> Value {
        let mut c = self.base_claims(person, m);
        if email && let Some(e) = self.email(person).await {
            c["email"] = json!(e);
            c["email_verified"] = json!(true);
        }
        c
    }

    fn base_claims(&self, person: &crate::control::Person, m: &Membership) -> Value {
        json!({
            "sub": person.id,
            "name": person.display_name,
            "preferred_username": m.handle,
            "fleetlayer.dev/tenant": m.slug,
            "fleetlayer.dev/tenant_id": m.tenant,
            "fleetlayer.dev/principal": format!("person:{}", m.handle),
            "fleetlayer.dev/role": m.role,
            "fleetlayer.dev/teams": m.teams,
            "groups": m.groups,
        })
    }
}

/// A reason as the start of a sentence: the control plane writes them lower-case, to follow a colon.
pub(crate) fn sentence(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect::<String>() + if s.ends_with('.') { "" } else { "." },
        None => String::new(),
    }
}

/// The page for someone the policy doesn't let use a service: which one, where, whom to ask, and why.
fn no_access(service: &str, place: &str, reason: &str) -> Response {
    page_with(
        StatusCode::FORBIDDEN,
        Some(Mark::Refused),
        "No access",
        &format!(
            "<p>You don't have access to <b>{}</b> in {}. If you need it, ask one of its admins.</p>\
             <p class=\"why\">{}</p>",
            esc(service),
            esc(place),
            esc(for_people(reason))
        ),
    )
}

/// A refusal's reason as a person reads it: without the control plane's closing line ("report it to your person" for
/// agents, "ask one of your fleet's admins" for people), which this page says in its own words.
fn for_people(reason: &str) -> &str {
    let r = reason.split(" If this stops you doing your job").next().unwrap_or(reason);
    r.split(fleetlayer_protocol::copy::refusal::ASK_ADMINS).next().unwrap_or(r).trim_end()
}

pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|c| {
        let (k, v) = c.trim().split_once('=')?;
        (k == name).then(|| v.to_string())
    })
}

/// A path on this site to go back to after signing in: relative, and never to another site.
pub(crate) fn safe_return(r: Option<&str>) -> String {
    match r {
        // The Fleetlayer phone app, coming back from the system sign-in sheet (a passkey asked for again, sc-9064):
        // exactly its scheme and a plain path, never a host, query, fragment or escape, so it opens only that app and
        // carries nothing (what the passkey did is recorded here and at the control plane, which the app asks).
        Some(r) if app_return(r) => r.to_string(),
        // No control characters or spaces: browsers drop a tab or newline, so `/<tab>/evil.example` is
        // `//evil.example`, another site (and a newline can't go in a Location header).
        Some(r)
            if r.starts_with('/')
                && !r.starts_with("//")
                && !r.contains('\\')
                && !r.chars().any(|c| c.is_control() || c.is_whitespace()) =>
        {
            r.to_string()
        }
        _ => "/".to_string(),
    }
}

/// The phone app's own address: `ai.fleetlayer.mobile:/` and a path of letters, digits, `-`, `_`, `.` and `/` (not
/// starting with `/`, which would make it `scheme://host`), with no `..`.
pub(crate) const APP_SCHEME: &str = "ai.fleetlayer.mobile:/";

fn app_return(r: &str) -> bool {
    let Some(path) = r.strip_prefix(APP_SCHEME) else { return false };
    !path.starts_with('/')
        && !path.contains("..")
        && path.len() <= 200
        && path.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
}

pub fn router(app: Arc<App>) -> axum::Router {
    axum::Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/jwks", get(jwks))
        .route("/authorize", get(authorize))
        .route("/token", post(token))
        .route("/userinfo", get(userinfo))
        .route("/logout", get(logout).post(logout))
        .route("/logout/everywhere", post(logout_everywhere))
        .route("/forward-auth", get(crate::forward::check))
        .route("/forward/start", get(crate::forward::start))
        .route("/login", get(login_page))
        .route("/stepup", get(crate::stepup::page_for))
        .route("/stepup/start", post(crate::stepup::start))
        .route("/stepup/finish", post(crate::stepup::finish))
        .route("/stepup/done", get(crate::stepup::done))
        .route("/stepup/match", post(crate::stepup::match_post))
        .route("/stepup/enrolled", get(crate::stepup::enrolled))
        .route("/stepup/refused", get(crate::stepup::refused))
        .route("/invite", get(invite_page))
        .route("/invite/join", post(invite_join))
        .route("/passkey/login/start", post(login_start))
        .route("/passkey/login/finish", post(login_finish))
        .route("/passkey/register/start", post(register_start))
        .route("/passkey/register/finish", post(register_finish))
        .route("/account/passkeys", get(crate::passkeys::page_get))
        .route("/account/passkeys/confirm", post(crate::passkeys::confirm))
        .route("/account/passkeys/add/start", post(crate::passkeys::add_start))
        .route("/account/passkeys/add/finish", post(crate::passkeys::add_finish))
        .route("/account/passkeys/remove", post(crate::passkeys::remove))
        .route("/account/passkeys/rename", post(crate::passkeys::rename))
        .route("/account/links", get(crate::links::page_get))
        .route("/account/links/confirm", post(crate::links::confirm))
        .route("/account/links/start", post(crate::links::start))
        .route("/account/links/unlink", post(crate::links::unlink))
        .route("/api/check", post(api_check))
        .route("/workload/jwks", get(crate::workload::jwks))
        .route("/workload/approver_keys/{key}", get(crate::workload::approver_key))
        .route("/workload/enrol", post(crate::workload::enrol))
        .route("/workload/node_keys", post(crate::workload::post_node_keys))
        .route("/workload/node_keys/{tenant}/{node}", get(crate::workload::get_node_keys))
        .route("/workload/whoami", post(crate::workload::whoami))
        .route("/workload/owner", post(crate::workload::owner))
        .route("/workload/confirm", get(crate::workload::confirm_page).post(crate::workload::confirm))
        .route("/workload/confirm_many", post(crate::workload::waiting::post))
        .route("/workload/token", post(crate::workload::token))
        .route("/workload/devices", post(crate::workload::devices::query))
        .route("/account/devices", get(crate::workload::devices::page_get))
        .route("/account/devices/add", get(crate::workload::devices::add_page).post(crate::workload::devices::add))
        .route("/account/devices/remove", post(crate::workload::devices::remove))
        .route("/account/secrets", get(crate::workload::puts::page_get))
        .route("/account/secrets/age.js", get(crate::workload::puts::age_js))
        .route("/account/secrets/put", post(crate::workload::puts::post))
        .route("/workload/passkeys/{tenant}/{id}", get(crate::workload::puts::passkey_key))
        .route("/workload/owners", get(crate::workload::owners::page_get).post(crate::workload::owners::post))
        .route("/workload/nodes", get(crate::workload::nodes_page))
        .route("/workload/revoke", post(crate::workload::revoke))
        .route("/workload/admins", get(crate::workload::admins_page).post(crate::workload::admins_post))
        .route("/workload/admins/done", get(crate::workload::admins_done_page))
        .route("/workload/confirmed", get(crate::workload::confirmed_page))
        .route("/workload/revoked", get(crate::workload::revoked_page))
        .route("/healthz", get(healthz))
        .route("/upstream/{name}/start", get(crate::upstream::start))
        .route("/upstream/{name}/callback", get(crate::upstream::callback))
        .route("/", get(home))
        .layer(axum::middleware::from_fn_with_state(app.clone(), previous_issuer))
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors))
        .with_state(app)
}

/// A request to one of the `previous_issuers` (by its `Host`): the JWKS as it is, so tokens issued there still
/// verify; anything else is sent to the same path at the issuer. Only ever to the configured issuer, never to an
/// address from the request. Services must still be repointed: a client won't follow a redirect on a POST (the
/// token endpoint), and tokens from now on name the new issuer.
async fn previous_issuer(
    State(app): State<Arc<App>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).map(str::to_ascii_lowercase);
    let old = host.is_some_and(|h| app.settings.previous_issuers.contains(&h));
    if !old || req.uri().path() == "/jwks" || req.uri().path() == "/workload/jwks" {
        return next.run(req).await;
    }
    let path = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let to = format!("{}{path}", app.settings.issuer);
    (StatusCode::PERMANENT_REDIRECT, [(header::LOCATION, to)]).into_response()
}

async fn discovery(State(app): State<Arc<App>>) -> Json<Value> {
    let i = &app.settings.issuer;
    Json(json!({
        "issuer": i,
        "authorization_endpoint": format!("{i}/authorize"),
        "token_endpoint": format!("{i}/token"),
        "userinfo_endpoint": format!("{i}/userinfo"),
        "jwks_uri": format!("{i}/jwks"),
        "end_session_endpoint": format!("{i}/logout"),
        "backchannel_logout_supported": true,
        "backchannel_logout_session_supported": true,
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["RS256"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post", "none"],
        "scopes_supported": ["openid", "profile", "email"],
        "claims_supported": ["sub", "name", "preferred_username", "email", "email_verified", "groups", "fleetlayer.dev/tenant",
            "fleetlayer.dev/principal", "fleetlayer.dev/role", "fleetlayer.dev/teams"],
        // Fleetlayer's own: workload tokens for nodes, with keys of their own (never the ID tokens' keys).
        "fleetlayer_workload_jwks_uri": app.workload.as_ref().map(|_| format!("{i}/workload/jwks")),
        "fleetlayer_workload_token_endpoint": app.workload.as_ref().map(|_| format!("{i}/workload/token")),
    }))
}

async fn jwks(State(app): State<Arc<App>>) -> Json<Value> {
    Json(app.keys.jwks())
}

#[derive(Deserialize)]
pub struct AuthorizeQuery {
    response_type: Option<String>,
    client_id: Option<String>,
    redirect_uri: Option<String>,
    scope: Option<String>,
    state: Option<String>,
    nonce: Option<String>,
    code_challenge: Option<String>,
    code_challenge_method: Option<String>,
    /// Which tenant (its slug or ID): `tenant` or `fleetlayer.dev/tenant`.
    tenant: Option<String>,
    #[serde(rename = "fleetlayer.dev/tenant")]
    fleetlayer_tenant: Option<String>,
    /// A person's yes to adding a device, from the page that asks (`device_confirm`).
    fleetlayer_confirm: Option<String>,
    /// A device's approver keys (base64 of each P-256 public key), to enrol with it: the page shows their fingerprints,
    /// and the person's passkey there also says they match (`docs/approvals.md`).
    fleetlayer_approver_sign: Option<String>,
    fleetlayer_approver_read: Option<String>,
    /// OpenID Connect's `max_age`: the person must have used their passkey within this many seconds, or sign in
    /// again first. A service asks for it before a change that's hard to undo (the dashboard: removing someone).
    max_age: Option<i64>,
}

/// How long after a passkey check `max_age=0` still counts it as just done (the redirect back from signing in).
const MAX_AGE_SLACK_MS: i64 = 10_000;

/// Back to the client with an error, once its redirect URI is known to be its own.
fn to_client_error(redirect_uri: &str, error: &str, state: Option<&str>) -> Response {
    if Url::parse(redirect_uri).is_err() {
        return bad(StatusCode::BAD_REQUEST, error);
    }
    Redirect::to(&client_error_url(redirect_uri, error, state)).into_response()
}

/// The client's redirect URI with an error (and its `state`): where `to_client_error` sends the browser.
fn client_error_url(redirect_uri: &str, error: &str, state: Option<&str>) -> String {
    let Ok(mut u) = Url::parse(redirect_uri) else { return String::new() };
    u.query_pairs_mut().append_pair("error", error);
    if let Some(s) = state {
        u.query_pairs_mut().append_pair("state", s);
    }
    u.to_string()
}

async fn authorize(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    peer: crate::workload::Peer,
    uri: axum::http::Uri,
    Query(q): Query<AuthorizeQuery>,
) -> Response {
    // Until the client and its redirect URI check out, errors are shown here, never sent anywhere.
    let Some(client) = q.client_id.as_deref().and_then(|c| app.client(c)) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Unknown service",
            "<p>This service isn't registered for sign-in here.</p>",
        );
    };
    let Some(redirect_uri) = q.redirect_uri.as_deref().filter(|r| client.redirect_uris.iter().any(|x| x == r)) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Wrong return address",
            "<p>That return address isn't registered for this service.</p>",
        );
    };
    let state = q.state.as_deref();
    if q.response_type.as_deref() != Some("code") {
        return to_client_error(redirect_uri, "unsupported_response_type", state);
    }
    if !q.scope.as_deref().unwrap_or("").split(' ').any(|s| s == "openid") {
        return to_client_error(redirect_uri, "invalid_scope", state);
    }
    let challenge = match (&q.code_challenge, q.code_challenge_method.as_deref()) {
        (Some(c), Some("S256")) if c.len() >= 43 => c.clone(),
        _ => return to_client_error(redirect_uri, "invalid_request", state),
    };
    let here = uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/authorize".into());
    // Approver keys come only from an app on a device, and only both of them.
    let approver = match crate::stepup::NewKeys::from(
        q.fleetlayer_approver_sign.as_deref(),
        q.fleetlayer_approver_read.as_deref(),
    ) {
        Ok(k) if client.device => k,
        Ok(None) => None,
        _ => return to_client_error(redirect_uri, "invalid_request", state),
    };
    // An app on a device gets a token that lasts, so nothing is handed over without the person's yes, given with a
    // passkey used for it just now: any app can open this address minutes after they signed in, and an agent driving
    // their browser could ride on an older passkey. The page's one passkey is that yes (`login_finish` adds it to the
    // address, bound to this browser's session and this request's challenge), whether it also signs them in or not.
    if client.device {
        let given = q.fleetlayer_confirm.as_deref().unwrap_or("");
        let request = without_yes(&here);
        let current = app.session(&headers).await;
        let yes = current.as_ref().is_some_and(|(s, value)| {
            s.via_tenant.is_none()
                && now_ms() - s.verified_at <= DEVICE_ADD_FRESH_MS + MAX_AGE_SLACK_MS
                && bool::from(device_confirm(value, s.verified_at, &request).as_bytes().ct_eq(given.as_bytes()))
        });
        if !yes {
            // Signed in here with their passkey: who as, and where the device would act, so someone else can sign
            // out first.
            let who = match &current {
                Some((s, _)) if s.via_tenant.is_none() => {
                    let view = app.control.person(&s.person).await.ok().flatten();
                    let wanted = q.tenant.as_deref().or(q.fleetlayer_tenant.as_deref());
                    // Named only among several (with one there's nothing to tell apart), and only once the request
                    // says which; without that, they choose after their passkey.
                    let place = view
                        .as_ref()
                        .filter(|p| p.tenants.len() > 1)
                        .and_then(|p| p.tenants.iter().find(|m| wanted.is_some_and(|w| m.slug == w || m.tenant == w)));
                    Some(Who {
                        name: view.as_ref().map(|p| p.display_name.clone()).unwrap_or_default(),
                        place: place.map(|m| m.name.clone()),
                    })
                }
                _ => None,
            };
            // Signed in already (just after accepting an invite, say): check the policy lets them use this app before
            // asking for a passkey that would end on "No access". Signed out, it's checked after the passkey.
            if let Some((s, _)) = current.as_ref().filter(|(s, _)| s.via_tenant.is_none())
                && let Ok(Some(view)) = app.control.person(&s.person).await
            {
                let wanted = q.tenant.as_deref().or(q.fleetlayer_tenant.as_deref());
                let m = match wanted {
                    Some(w) => view.tenants.iter().find(|m| m.slug == w || m.tenant == w),
                    None if view.tenants.len() == 1 => view.tenants.first(),
                    None => None,
                };
                let to = format!("service:{}", client.name);
                if let Some(m) = m
                    && let Ok(d) = app.control.check(&m.tenant, &view.id, "sign_in", &to).await
                    && !d.allowed
                {
                    app.control.event(&m.tenant, &view.id, "refused", Some(&to), &d.reason).await;
                    return no_access(&client.name, &m.name, &d.reason);
                }
            }
            let refuse = client_error_url(redirect_uri, "access_denied", state);
            let keys = approver.as_ref().map(|k| (k, refuse.as_str()));
            return device_page(client.label.as_deref().unwrap_or(&client.name), &request, who, keys);
        }
    }
    let Some((session, cookie_value)) = app.session(&headers).await else {
        let ret: String = form_urlencoded::byte_serialize(here.as_bytes()).collect();
        return Redirect::to(&format!("/login?return={ret}")).into_response();
    };
    // Too long since their passkey for what the service asks: sign in again (a new session), then come back here. A
    // few seconds' slack, or max_age=0 would send someone who just signed in straight back to sign in again.
    // A device gets a token that lasts, so it always takes a passkey used in the last few minutes.
    let max_age = match (q.max_age, client.device) {
        (Some(m), true) => Some(m.min(DEVICE_MAX_AGE_SECS)),
        (None, true) => Some(DEVICE_MAX_AGE_SECS),
        (m, false) => m,
    };
    if let Some(max) = max_age
        && now_ms() - session.verified_at > max.max(0).saturating_mul(1000) + MAX_AGE_SLACK_MS
    {
        let ret: String = form_urlencoded::byte_serialize(here.as_bytes()).collect();
        return Redirect::to(&format!("/login?return={ret}")).into_response();
    }
    let session_key = sha256_hex(&cookie_value);
    let person_id = session.person.clone();
    let person = match app.control.person(&person_id).await {
        Ok(Some(p)) => p,
        Ok(None) => return page(StatusCode::FORBIDDEN, "No account", "<p>This account no longer exists.</p>"),
        Err(e) => {
            tracing::error!("asking the control plane about {person_id}: {e}");
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again soon",
                "<p>Sign-in can't reach the rest of Fleetlayer right now.</p>",
            );
        }
    };
    // Signed in through an upstream provider: tokens for its tenant only.
    let mut person = person;
    if let Some(via) = &session.via_tenant {
        let wanted = q.tenant.as_deref().or(q.fleetlayer_tenant.as_deref());
        let elsewhere =
            wanted.is_some_and(|w| person.tenants.iter().any(|m| (m.slug == w || m.tenant == w) && m.tenant != *via));
        person.tenants.retain(|m| m.tenant == *via);
        if elsewhere {
            let ret: String = form_urlencoded::byte_serialize(here.as_bytes()).collect();
            return page(
                StatusCode::FORBIDDEN,
                "Sign in with your passkey",
                &format!(
                    "<p>The way you signed in works for one place only. <a href=\"/login?return={ret}\">Sign in \
                     with your passkey</a> for this one.</p>"
                ),
            );
        }
    }
    let wanted = q.tenant.as_deref().or(q.fleetlayer_tenant.as_deref());
    let membership = match wanted {
        Some(t) => person.tenants.iter().find(|m| m.slug == t || m.tenant == t),
        None if person.tenants.len() == 1 => person.tenants.first(),
        None => None,
    };
    let Some(m) = membership else {
        if person.tenants.is_empty() || wanted.is_some() {
            return page_with(
                StatusCode::FORBIDDEN,
                Some(Mark::Refused),
                "No access",
                &format!(
                    "<p>{} isn't a member here, so it can't sign in to {}.</p>",
                    esc(&person.display_name),
                    esc(&client.name)
                ),
            );
        }
        // Several: they choose, and the choice comes back as `tenant`.
        let links: String = person
            .tenants
            .iter()
            .map(|t| {
                let sep = if here.contains('?') { '&' } else { '?' };
                let href = format!(
                    "{here}{sep}tenant={}",
                    form_urlencoded::byte_serialize(t.slug.as_bytes()).collect::<String>()
                );
                format!("<li><a class=\"choice\" href=\"{}\">{}</a></li>", esc(&href), esc(&t.name))
            })
            .collect();
        return page(
            StatusCode::OK,
            "Choose",
            &format!(
                "<p>You're in more than one place. Sign in to <b>{}</b> for:</p><ul class=\"choices\">{links}</ul>",
                esc(&client.name)
            ),
        );
    };
    // The key rule: no code without `sign_in` on this service, decided by the tenant's policy.
    let to = format!("service:{}", client.name);
    match app.control.check(&m.tenant, &person.id, "sign_in", &to).await {
        Ok(d) if d.allowed => {}
        Ok(d) => {
            app.control.event(&m.tenant, &person.id, "refused", Some(&to), &d.reason).await;
            return no_access(&client.name, &m.name, &d.reason);
        }
        Err(e) => {
            tracing::error!("checking sign_in for {} on {to}: {e}", person.id);
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again soon",
                "<p>Sign-in can't reach the rest of Fleetlayer right now.</p>",
            );
        }
    }
    // An app on a device (their yes checked above): whether a device can be added for them here at all.
    if client.device
        && let Err(e) = app.control.device_addable(&m.tenant, &person.id).await
    {
        tracing::warn!("no device for {} in {}: {e}", person.id, m.tenant);
        return page_with(
            StatusCode::FORBIDDEN,
            Some(Mark::Refused),
            "This device can't be added",
            "<p>A device can't be added to your account here right now. If you already have many devices, remove \
             one first.</p>",
        );
    }
    // Remember the service, so signing out reaches it.
    {
        let mut sessions = app.store.sessions.lock().await;
        if let Some(s) = sessions.sessions.get_mut(&session_key)
            && s.clients.insert(client.name.clone())
            && let Err(e) = app.store.save_sessions(&sessions)
        {
            tracing::error!("saving the session: {e:#}");
            return page(StatusCode::INTERNAL_SERVER_ERROR, "Try again", "<p>Sign-in couldn't save that.</p>");
        }
    }
    // A device's approver keys are pinned at the token (`stepup::enrol_new`): only from a session whose passkey vouches
    // (not held, sc-9080). Otherwise the device is added without them, and enrols its key later with a passkey that
    // does.
    let approver_ok = approver.is_some()
        && session.via_tenant.is_none()
        && app.store.people.lock().await.vouches(&app.store.dir, &session.person, session.passkey.as_deref());
    let code = random(32);
    {
        let mut p = app.pending.lock().await;
        p.sweep();
        p.codes.insert(
            code.clone(),
            Code {
                client: client.name.clone(),
                redirect_uri: redirect_uri.to_string(),
                person: person.id.clone(),
                tenant: m.tenant.clone(),
                nonce: q.nonce.clone(),
                challenge,
                sid: crate::logout::sid(&session_key),
                // When they last used their passkey (the session's), not when this code was made.
                auth_time: session.verified_at / 1000,
                expires: now_ms() + CODE_MS,
                email: q.scope.as_deref().unwrap_or("").split(' ').any(|s| s == "email"),
                approver: approver_ok.then_some(approver).flatten(),
            },
        );
    }
    let seen = app.seen(&headers, peer);
    app.control.event_from(&m.tenant, &person.id, "signed_in", Some(&to), "passkey", &seen).await;
    let mut u = match Url::parse(redirect_uri) {
        Ok(u) => u,
        Err(_) => return bad(StatusCode::BAD_REQUEST, "invalid redirect_uri"),
    };
    u.query_pairs_mut().append_pair("code", &code);
    if let Some(s) = state {
        u.query_pairs_mut().append_pair("state", s);
    }
    Redirect::to(u.as_str()).into_response()
}

#[derive(Deserialize)]
pub struct TokenForm {
    grant_type: Option<String>,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    /// For a device client: what the person will see the device listed as (`Sam's iPhone`).
    device_label: Option<String>,
}

/// What a person's yes to adding a device looks like in the address: only their browser, holding their session's
/// cookie, can make it, and only for the request that carries this challenge.
///
/// It's bound to the whole request (client, return address, challenge, tenant), and to when the session last used a
/// passkey: any later passkey use in that session makes it stale.
fn device_confirm(cookie_value: &str, verified_at: i64, request: &str) -> String {
    sha256_hex(&format!("device-confirm:{cookie_value}:{verified_at}:{request}"))
}

/// An authorize address without any yes it came with.
fn without_yes(here: &str) -> String {
    let (path, query) = here.split_once('?').unwrap_or((here, ""));
    let kept: Vec<&str> =
        query.split('&').filter(|kv| !kv.is_empty() && !kv.starts_with("fleetlayer_confirm=")).collect();
    format!("{path}?{}", kept.join("&"))
}

/// Where a passkey used on a device's page goes next: its authorize address with the person's yes, bound to the
/// session that passkey left this browser with. Only that page's own script asks for it, right after the passkey.
fn with_yes(ret: &str, cookie_value: &str, verified_at: i64) -> String {
    if !ret.starts_with("/authorize?") {
        return ret.to_string();
    }
    let request = without_yes(ret);
    let yes = device_confirm(cookie_value, verified_at, &request);
    format!("{request}&fleetlayer_confirm={yes}")
}

/// Who is signed in on a device's page, and where the device would act when it's one of several places.
struct Who {
    name: String,
    place: Option<String>,
}

/// The page a device's sign-in shows until the person says yes: one passkey, which signs them in if they aren't and
/// is their yes either way. `who`: who is signed in here, if anyone is (an empty name when it couldn't be read).
fn device_page(
    app_name: &str,
    here: &str,
    who: Option<Who>,
    keys: Option<(&crate::stepup::NewKeys, &str)>,
) -> Response {
    let acts = "read your sessions, send them messages and answer their prompts, until you remove the device";
    let app_name = esc(app_name);
    let (title, text, button, after) = match who {
        Some(who) => {
            let out =
                format!("/logout?return={}", form_urlencoded::byte_serialize(here.as_bytes()).collect::<String>());
            let as_whom = if who.name.is_empty() { String::new() } else { format!(" as <b>{}</b>", esc(&who.name)) };
            let place = who.place.map(|p| format!(" in <b>{}</b>", esc(&p))).unwrap_or_default();
            (
                "Add this device?",
                format!("<p><b>{app_name}</b> on this device will act as you{place}: {acts}.</p>"),
                "Add this device with your passkey",
                format!(
                    "<p class=\"hint\">Signed in{as_whom}. <a href=\"{}\">Sign out</a> to use another account.</p>",
                    esc(&out)
                ),
            )
        }
        None => (
            "Sign in",
            format!("<p>Signing in adds <b>{app_name}</b> on this device. It will act as you: {acts}.</p>"),
            "Sign in with a passkey",
            String::new(),
        ),
    };
    // With its approver keys: their fingerprints, to compare with the device's, and the passkey also says they match.
    let (text, button, refuse) = match keys {
        Some((k, refuse_to)) => {
            let (approves, reads) = k.prints();
            (
                format!(
                    "{text}<p>It will also approve requests as you, with its fingerprint or face. Check both \
                     fingerprints are the same as the ones the device shows, character for character.</p>\
                     <table class=\"kv\"><tr><th>Approves</th><td><code>{}</code></td></tr>\
                     <tr><th>Reads</th><td><code>{}</code></td></tr></table>",
                    esc(&approves),
                    esc(&reads)
                ),
                format!("They match: {}", button.replacen("Add", "add", 1).replacen("Sign", "sign", 1)),
                // The panel first, then the answer to the app: whether or not the browser closes the page when the
                // app takes it, nobody is left on the page they just said no to.
                format!(
                    "<a id=\"no\" class=\"btn btn-block\" href=\"{}\">They don't match</a>\
                     <script>document.getElementById('no').addEventListener('click', e => {{\
                       e.preventDefault();\
                       const to = e.currentTarget.href;\
                       const card = document.querySelector('.login-card');\
                       card.innerHTML = '<h1>Not added</h1><p>This device wasn\\'t added, and its keys weren\\'t \
                         enrolled. If you didn\\'t start this, tell whoever looks after your fleet.</p>\
                         <p class=\"hint\">You can close this page.</p>';\
                       location.href = to;\
                     }});</script>",
                    esc(refuse_to)
                ),
            )
        }
        None => (text, button.to_string(), String::new()),
    };
    page(
        StatusCode::OK,
        title,
        &format!(
            "{text}<button id=\"go\" class=\"btn btn-primary btn-block\" data-return=\"{}\">{KEY_ICON}{button}</button>\
             {refuse}{MESSAGE_SLOT}{after}\
             <script>{PASSKEY_JS}\nsignIn('/passkey/login/start', '/passkey/login/finish', {{device: true}});</script>",
            esc(here)
        ),
    )
}

/// A device's label as the app sent it, made safe to keep: one line of at most 60 characters, `Phone` when empty.
fn device_label(given: Option<&str>) -> String {
    let clean: String = given.unwrap_or("").chars().filter(|c| !c.is_control()).collect();
    let clean: String = clean.trim().chars().take(60).collect();
    let clean = clean.trim();
    if clean.is_empty() { "Phone".into() } else { clean.into() }
}

fn token_error(status: StatusCode, error: &str) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(json!({"error": error}))).into_response()
}

/// The client a token request is from: HTTP Basic (`client_secret_basic`), the form's secret, or none (public).
fn client_auth(app: &App, headers: &HeaderMap, f: &TokenForm) -> Option<String> {
    let basic = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| s.split_once(':').map(|(i, p)| (i.to_string(), p.to_string())));
    let decode = |s: &str| form_urlencoded::parse(format!("x={s}").as_bytes()).next().map(|(_, v)| v.into_owned());
    let (id, secret) = match basic {
        Some((i, p)) => (decode(&i)?, Some(decode(&p)?)),
        None => (f.client_id.clone()?, f.client_secret.clone()),
    };
    let client = app.client(&id)?;
    match (&client.secret, secret) {
        (None, None) => Some(id),
        (Some(want), Some(got)) if bool::from(want.as_bytes().ct_eq(got.as_bytes())) => Some(id),
        _ => None,
    }
}

async fn token(State(app): State<Arc<App>>, headers: HeaderMap, Form(f): Form<TokenForm>) -> Response {
    if f.grant_type.as_deref() != Some("authorization_code") {
        return token_error(StatusCode::BAD_REQUEST, "unsupported_grant_type");
    }
    let Some(client) = client_auth(&app, &headers, &f) else {
        return token_error(StatusCode::UNAUTHORIZED, "invalid_client");
    };
    // A code is used once, whatever happens next.
    let code = match f.code.as_deref() {
        Some(c) => app.pending.lock().await.codes.remove(c),
        None => None,
    };
    let Some(code) = code.filter(|c| c.expires > now_ms()) else {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    let verifier_ok = f.code_verifier.as_deref().is_some_and(|v| {
        let got = B64.encode(Sha256::digest(v.as_bytes()));
        bool::from(got.as_bytes().ct_eq(code.challenge.as_bytes()))
    });
    if code.client != client || f.redirect_uri.as_deref() != Some(code.redirect_uri.as_str()) || !verifier_ok {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    // Its sign-in session must still be there: one signed out since gives nothing.
    if !app.session_alive(&code.sid).await {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    // Who they are now, in case they left the tenant since the code was issued.
    let person = match app.control.person(&code.person).await {
        Ok(Some(p)) => p,
        _ => return token_error(StatusCode::BAD_REQUEST, "invalid_grant"),
    };
    let Some(m) = person.tenants.iter().find(|m| m.tenant == code.tenant) else {
        return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    let now = now_ms() / 1000;
    let mut claims = app.claims(&person, m, code.email).await;
    claims["iss"] = json!(app.settings.issuer);
    claims["aud"] = json!(client);
    claims["iat"] = json!(now);
    claims["exp"] = json!(now + TOKEN_SECS);
    claims["auth_time"] = json!(code.auth_time);
    claims["sid"] = json!(code.sid);
    if let Some(n) = &code.nonce {
        claims["nonce"] = json!(n);
    }
    let id_token = match app.keys.sign(&claims) {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("signing a token: {e}");
            return token_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error");
        }
    };
    // An app on the person's own device also gets its device token: the one thing the control plane takes from it.
    let mut extra = serde_json::Map::new();
    if app.client(&client).is_some_and(|c| c.device) {
        let label = device_label(f.device_label.as_deref());
        match app.control.device(&m.tenant, &person.id, &label, &code.sid).await {
            // Signed out (everywhere, or that browser) while it was being added: it goes again at once, by its session.
            Ok(_) if !app.session_alive(&code.sid).await => {
                if let Err(e) = app.resend_device_signout(&person.id, &code.sid).await {
                    tracing::error!("queueing the removal of {}'s device added as they signed out: {e:#}", person.id);
                }
                app.deliver_device_signouts().await;
                return token_error(StatusCode::BAD_REQUEST, "invalid_grant");
            }
            Ok((id, token)) => {
                // Its approver key, which the person's passkey on the page with its fingerprints confirmed: enrolled
                // now. If that fails the device is still added, and the app enrols its key the usual way.
                if let Some(keys) = &code.approver {
                    match crate::stepup::enrol_new(&app, &m.tenant, &person.id, &token, &label, keys).await {
                        Ok(v) => {
                            extra.insert("fleetlayer_approver".into(), v);
                        }
                        Err(e) => tracing::warn!("enrolling the approver key of {}'s new device: {e}", person.id),
                    }
                }
                extra.insert("fleetlayer_device_id".into(), json!(id));
                extra.insert("fleetlayer_device_token".into(), json!(token));
            }
            Err(e) => {
                tracing::error!("adding a device for {}: {e}", person.id);
                return token_error(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable");
            }
        }
    }
    let access = random(32);
    app.pending.lock().await.access.insert(
        access.clone(),
        Access {
            person: person.id.clone(),
            tenant: m.tenant.clone(),
            expires: now_ms() + TOKEN_SECS * 1000,
            email: code.email,
        },
    );
    let mut body =
        json!({"access_token": access, "token_type": "Bearer", "expires_in": TOKEN_SECS, "id_token": id_token});
    if let Some(o) = body.as_object_mut() {
        o.extend(extra);
    }
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

async fn userinfo(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let token =
        headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    let access = match token {
        Some(t) => app
            .pending
            .lock()
            .await
            .access
            .get(t)
            .filter(|a| a.expires > now_ms())
            .map(|a| (a.person.clone(), a.tenant.clone(), a.email)),
        None => None,
    };
    let Some((person, tenant, email)) = access else {
        return token_error(StatusCode::UNAUTHORIZED, "invalid_token");
    };
    match app.control.person(&person).await {
        Ok(Some(p)) => match p.tenants.iter().find(|m| m.tenant == tenant) {
            Some(m) => Json(app.claims(&p, m, email).await).into_response(),
            None => token_error(StatusCode::UNAUTHORIZED, "invalid_token"),
        },
        _ => token_error(StatusCode::UNAUTHORIZED, "invalid_token"),
    }
}

#[derive(Deserialize)]
pub struct LogoutQuery {
    post_logout_redirect_uri: Option<String>,
    client_id: Option<String>,
    state: Option<String>,
    /// A page of this service to go back to (a device's sign-in, to use another account).
    #[serde(rename = "return")]
    ret: Option<String>,
}

async fn logout(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<LogoutQuery>) -> Response {
    let person = app.end_session(&headers).await.ok().flatten();
    if let Some(p) = &person
        && let Ok(Some(view)) = app.control.person(p).await
    {
        for m in &view.tenants {
            app.control.event(&m.tenant, p, "signed_out", None, "").await;
        }
    }
    let clear = app.session_cookie("", 0);
    // Back to a service only if that address is registered for it.
    let back = q.post_logout_redirect_uri.as_deref().filter(|u| {
        app.settings
            .clients
            .iter()
            .filter(|c| q.client_id.as_deref().is_none_or(|id| c.name == id))
            .any(|c| c.post_logout_redirect_uris.iter().any(|x| x == u))
    });
    let mut resp = match back {
        Some(u) => {
            let mut url = Url::parse(u).expect("a registered address parses");
            if let Some(s) = &q.state {
                url.query_pairs_mut().append_pair("state", s);
            }
            Redirect::to(url.as_str()).into_response()
        }
        // Only back to a device's sign-in (its "Sign out to use another account"): logout is a GET, so it mustn't
        // send anyone anywhere else.
        None if q.ret.as_deref().is_some_and(|r| r.starts_with("/authorize?") && safe_return(Some(r)) == r) => {
            Redirect::to(q.ret.as_deref().unwrap_or("/")).into_response()
        }
        None => page_with(
            StatusCode::OK,
            Some(Mark::Ok),
            "Signed out",
            "<p>You're signed out of Fleetlayer on this browser.</p><a class=\"btn btn-block\" href=\"/login\">Sign in again</a>",
        ),
    };
    resp.headers_mut().append(header::SET_COOKIE, clear);
    if let Some(f) = &app.settings.forward {
        resp.headers_mut().append(header::SET_COOKIE, crate::forward::fwd_cookie(&app, f, "", 0));
    }
    resp
}

/// "Sign out everywhere": every session this person has, on every browser, and the services each signed in to.
async fn logout_everywhere(State(app): State<Arc<App>>, headers: HeaderMap, peer: crate::workload::Peer) -> Response {
    let Some(person) = app.signed_in(&headers).await else { return Redirect::to("/login").into_response() };
    if let Err(e) = app.sign_out_everywhere(&person, now_ms()).await {
        tracing::error!("signing {person} out everywhere: {e:#}");
        return page(StatusCode::INTERNAL_SERVER_ERROR, "Try again", "<p>Signing out everywhere didn't work.</p>");
    }
    if let Ok(Some(view)) = app.control.person(&person).await {
        for m in &view.tenants {
            app.control
                .event_from(&m.tenant, &person, "signed_out", None, "everywhere", &app.seen(&headers, peer))
                .await;
        }
    }
    let mut resp = page_with(
        StatusCode::OK,
        Some(Mark::Ok),
        "Signed out everywhere",
        "<p>You're signed out on every browser and device, and of every service.</p>\
         <a class=\"btn btn-block\" href=\"/login\">Sign in again</a>",
    );
    resp.headers_mut().append(header::SET_COOKIE, app.session_cookie("", 0));
    if let Some(f) = &app.settings.forward {
        resp.headers_mut().append(header::SET_COOKIE, crate::forward::fwd_cookie(&app, f, "", 0));
    }
    resp
}

#[derive(Deserialize)]
pub struct ReturnQuery {
    #[serde(rename = "return")]
    ret: Option<String>,
}

async fn login_page(State(app): State<Arc<App>>, Query(q): Query<ReturnQuery>) -> Response {
    let ret = safe_return(q.ret.as_deref());
    page(
        StatusCode::OK,
        "Sign in",
        &format!(
            "<p>Use the passkey on this device or in your password manager.</p>\
         <button id=\"go\" class=\"btn btn-primary btn-block\" data-return=\"{}\">{KEY_ICON}Sign in with a passkey</button>\
         {MESSAGE_SLOT}{}<p class=\"hint\">New here? Open the invite link you were sent.</p>\
         <script>{PASSKEY_JS}\nsignIn();</script>",
            esc(&ret),
            crate::upstream::buttons(&app, &ret, None)
        ),
    )
}

#[derive(Deserialize)]
pub struct InviteQuery {
    code: Option<String>,
}

async fn invite_page(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<InviteQuery>) -> Response {
    let Some(code) = q.code else {
        return page(StatusCode::BAD_REQUEST, "No invite", "<p>This link has no invite in it.</p>");
    };
    // Checked first, so nobody makes a passkey for an invite that won't work.
    let invite = match app.control.invite_check(&code).await {
        Ok(v) => v,
        Err(why) => {
            return page_with(
                StatusCode::GONE,
                Some(Mark::Refused),
                "This invite can't be used",
                &format!(
                    "<p class=\"why\">{}</p><p>Nothing was made, so there's nothing to clean up.</p>",
                    esc(&sentence(&why))
                ),
            );
        }
    };
    // The place's name, unless it's still the built-in one nobody chose ("Join Default" means nothing to the person
    // invited). The handle isn't shown: it's the admins' word for them, not something they need to know.
    let place =
        invite["tenant_name"].as_str().filter(|n| !n.is_empty() && !(invite["tenant"] == "default" && *n == "Default"));
    let title = place.map(|p| format!("Join {p}")).unwrap_or_else(|| "You're invited".into());
    let warning = if app.settings.passkeys_fixed {
        "<p class=\"warn\">Passkeys made now stop working if sign-in moves to another address; use a domain you own to avoid that.</p>"
    } else {
        ""
    };
    let join = match app.signed_in(&headers).await {
        Some(p) => match app.control.person(&p).await {
            Ok(Some(view)) => format!(
                "<form method=\"post\" action=\"/invite/join\"><input type=\"hidden\" name=\"code\" value=\"{}\">\
                 <button class=\"btn btn-primary\">Join as {}</button></form><div class=\"or\">or make a separate account</div>",
                esc(&code),
                esc(&view.display_name)
            ),
            _ => String::new(),
        },
        None => String::new(),
    };
    page_with(
        StatusCode::OK,
        Some(Mark::Key),
        &title,
        &format!(
            "{join}<p>Choose the name people will see, then make a passkey on this device or in your password \
             manager.</p>{warning}\
             <label class=\"label\">Your name <input id=\"name\" class=\"input\" autocomplete=\"name\" maxlength=\"100\" \
             placeholder=\"Your full name\"></label>\
             <button id=\"go\" class=\"btn btn-primary btn-block\" data-code=\"{}\">{KEY_ICON}Make my passkey</button>\
             {MESSAGE_SLOT}{}<p class=\"hint\">New to Fleetlayer? <a href=\"{WHAT_IS}\">Here's what it \
             is</a>.</p><script>{PASSKEY_JS}\nregister();</script>",
            esc(&code),
            crate::upstream::buttons(&app, "/?joined=1", Some(&code))
        ),
    )
}

#[derive(Deserialize)]
pub struct JoinForm {
    code: String,
}

/// Someone signed in already accepts an invite with their account.
async fn invite_join(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    peer: crate::workload::Peer,
    Form(f): Form<JoinForm>,
) -> Response {
    let Some(person) = app.signed_in(&headers).await else { return Redirect::to("/login").into_response() };
    match app.control.redeem(&f.code, None, Some(&person)).await {
        Ok(r) => {
            app.control
                .event_from(&r.tenant, &person, "signed_in", None, "joined with an invite", &app.seen(&headers, peer))
                .await;
            page_with(
                StatusCode::OK,
                Some(Mark::Ok),
                "You've joined",
                &format!("<p>You can close this page, or go back to the service you were using.</p>{}", welcome_link()),
            )
        }
        Err(e) => page(StatusCode::BAD_REQUEST, "That didn't work", &format!("<p>{}</p>", esc(&e.to_string()))),
    }
}

async fn login_start(State(app): State<Arc<App>>) -> Response {
    match app.webauthn.start_discoverable_authentication() {
        Ok((mut options, state)) => {
            // A button, not autofill: the browser asks at once.
            options.mediation = None;
            let id = random(16);
            let mut p = app.pending.lock().await;
            p.sweep();
            p.authenticating.insert(id.clone(), (state, now_ms() + CEREMONY_MS));
            Json(json!({"id": id, "options": options})).into_response()
        }
        Err(e) => bad(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct LoginFinish {
    id: String,
    credential: PublicKeyCredential,
    #[serde(rename = "return")]
    ret: Option<String>,
    /// From a device's sign-in page: this passkey is the person's yes to adding it (`with_yes`).
    #[serde(default)]
    device: bool,
}

async fn login_finish(State(app): State<Arc<App>>, headers: HeaderMap, Json(f): Json<LoginFinish>) -> Response {
    let Some((state, _)) = app.pending.lock().await.authenticating.remove(&f.id) else {
        return bad(StatusCode::BAD_REQUEST, "that sign-in took too long; try again");
    };
    let Ok((user_id, cred_id)) = app.webauthn.identify_discoverable_authentication(&f.credential) else {
        return bad(StatusCode::BAD_REQUEST, "that passkey didn't say whose it is");
    };
    let mut people = app.store.people.lock().await;
    let found = people.people.iter_mut().find_map(|(pid, c)| {
        c.passkeys
            .iter_mut()
            .find(|k| k.user_id == user_id && AsRef::<[u8]>::as_ref(k.passkey.cred_id()) == cred_id)
            .map(|k| (pid.clone(), k))
    });
    let Some((person, stored)) = found else {
        return bad(StatusCode::UNAUTHORIZED, "this passkey isn't registered here");
    };
    match app.webauthn.finish_discoverable_authentication_v2(&f.credential, state, &stored.passkey) {
        Ok(result) => {
            stored.passkey.update_credential(&result);
            stored.last_used_at = Some(now_ms());
        }
        Err(e) => return bad(StatusCode::UNAUTHORIZED, format!("the passkey didn't check out: {e}")),
    }
    let used = crate::passkeys::id_of(&stored.passkey);
    // Reported with the use, so the control plane doesn't count a held passkey as fresh (sc-9087).
    let held = !people.vouches(&app.store.dir, &person, Some(&used));
    if let Err(e) = app.store.save_people(&people) {
        tracing::error!("saving people.json: {e}");
    }
    drop(people);
    let next = |cookie_value: &str, verified_at: i64| {
        let ret = safe_return(f.ret.as_deref());
        if f.device { with_yes(&ret, cookie_value, verified_at) } else { ret }
    };
    // Already signed in here as the same person (a passkey asked for again: adding a device, a step-up): the same
    // session, verified now. A new cookie would break a yes bound to this one (`device_confirm`), and the page would
    // ask again for ever.
    if let Some((s, value)) = app.session(&headers).await
        && s.person == person
        && s.via_tenant.is_none()
    {
        let mut sessions = app.store.sessions.lock().await;
        if let Some(live) = sessions.sessions.get_mut(&sha256_hex(&value)) {
            live.verified_at = now_ms();
            live.passkey = Some(used.clone());
            let verified_at = live.verified_at;
            if let Err(e) = app.store.save_sessions(&sessions) {
                tracing::error!("saving the session: {e:#}");
                return bad(StatusCode::INTERNAL_SERVER_ERROR, "sign-in couldn't save that");
            }
            drop(sessions);
            app.control.passkey_used(&person, held, &used, &crate::logout::sid(&sha256_hex(&value))).await;
            return Json(json!({"redirect": next(&value, verified_at)})).into_response();
        }
    }
    match app.start_session(&person, held, &used).await {
        Ok((value, cookie)) => {
            let verified_at =
                app.store.sessions.lock().await.sessions.get(&sha256_hex(&value)).map(|s| s.verified_at).unwrap_or(0);
            let mut resp = Json(json!({"redirect": next(&value, verified_at)})).into_response();
            resp.headers_mut().append(header::SET_COOKIE, cookie);
            resp
        }
        Err(e) => bad(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct RegisterStart {
    code: String,
    display_name: String,
}

async fn register_start(State(app): State<Arc<App>>, Json(r): Json<RegisterStart>) -> Response {
    let name = r.display_name.trim().to_string();
    if name.is_empty() || name.chars().count() > 100 {
        return bad(StatusCode::BAD_REQUEST, "a name is 1 to 100 characters");
    }
    // Before the browser makes a passkey: one made for an invite that then fails is left in the person's password
    // manager, registered nowhere.
    if let Err(why) = app.control.invite_check(&r.code).await {
        return bad(StatusCode::BAD_REQUEST, why);
    }
    let user_id = Uuid::new_v4();
    match app.webauthn.start_passkey_registration(user_id, &name, &name, None) {
        Ok((mut options, state)) => {
            // A passkey that names its person, so signing in needs no username.
            if let Some(sel) = options.public_key.authenticator_selection.as_mut() {
                sel.require_resident_key = true;
                sel.resident_key = Some(webauthn_rs_proto::ResidentKeyRequirement::Required);
            }
            let id = random(16);
            let mut p = app.pending.lock().await;
            p.sweep();
            p.registering.insert(
                id.clone(),
                Registering {
                    state,
                    user_id,
                    purpose: Purpose::Invite { code: r.code, display_name: name },
                    expires: now_ms() + CEREMONY_MS,
                },
            );
            Json(json!({"id": id, "options": options})).into_response()
        }
        Err(e) => bad(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct RegisterFinish {
    id: String,
    credential: RegisterPublicKeyCredential,
}

async fn register_finish(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    peer: crate::workload::Peer,
    Json(f): Json<RegisterFinish>,
) -> Response {
    let Some(reg) = app.pending.lock().await.registering.remove(&f.id) else {
        return bad(StatusCode::BAD_REQUEST, "that took too long; try again");
    };
    let passkey = match app.webauthn.finish_passkey_registration(&f.credential, &reg.state) {
        Ok(p) => p,
        Err(e) => return bad(StatusCode::BAD_REQUEST, format!("the passkey didn't check out: {e}")),
    };
    let used = crate::passkeys::id_of(&passkey);
    // A credential already registered here, to anyone, isn't taken again: checked before the invite is spent, and
    // again as it's kept (sc-9080: an authenticator chooses its own credential IDs). Two registrations of one
    // credential racing past this first check both spend their invites and the second is refused at the insert: the
    // redeem is a call to the control plane, and holding the people lock across it would stall every sign-in. A spent
    // invite costs a new one; no passkey is added twice.
    if app.store.people.lock().await.has_credential(AsRef::<[u8]>::as_ref(passkey.cred_id())) {
        return bad(StatusCode::CONFLICT, "that passkey is registered here already");
    }
    // The passkey is good: now the invite. A recovery invite gives back the person it's for.
    let Purpose::Invite { code, display_name } = reg.purpose;
    let redeemed = match app.control.redeem(&code, Some(&display_name), None).await {
        Ok(r) => r,
        Err(e) => return bad(StatusCode::BAD_REQUEST, format!("the invite didn't work: {e}")),
    };
    // An invite is the control plane's word alone. A passkey it adds to someone this service already knew (a recovery,
    // or a control plane naming an existing person), or to anyone on a workload admin list, is held: it signs in, but
    // vouches for no admin action until the operator approves it here (sc-9080).
    let admin_somewhere =
        crate::admins::effective(&app.store.dir, app.workload.as_ref().map_or(&[][..], |w| w.admins.as_slice()))
            .map(|a| a.tenants.values().any(|people| people.contains_key(&redeemed.person)))
            .unwrap_or(true);
    let held_now;
    {
        let mut people = app.store.people.lock().await;
        if people.has_credential(AsRef::<[u8]>::as_ref(passkey.cred_id())) {
            return bad(StatusCode::CONFLICT, "that passkey is registered here already");
        }
        // Under the same lock as the insert.
        let held = people.people.contains_key(&redeemed.person) || admin_somewhere;
        held_now = held;
        let creds = people.people.entry(redeemed.person.clone()).or_insert_with(|| Credentials {
            user_id: reg.user_id,
            passkeys: vec![],
            links: vec![],
        });
        let name = self_device_name(&headers);
        creds.passkeys.push(StoredPasskey {
            passkey,
            added_at: now_ms(),
            last_used_at: None,
            user_id: reg.user_id,
            name,
            held,
            how: Some(format!("{} invite to {}", if redeemed.recovery { "a recovery" } else { "an" }, redeemed.tenant)),
        });
        if let Err(e) = app.store.save_people(&people) {
            return bad(StatusCode::INTERNAL_SERVER_ERROR, format!("saving the passkey: {e}"));
        }
    }
    // The new passkey's name, as an add on the passkeys page sends it; joining or recovering is the control plane's
    // own event (member.joined, member.recovered).
    let how = if redeemed.recovery { "recovered with an invite" } else { "joined with an invite" };
    let detail = self_device_name(&headers).map_or_else(|| how.to_string(), |d| format!("{d}, {how}"));
    app.control
        .event_from(&redeemed.tenant, &redeemed.person, "passkey_added", None, &detail, &app.seen(&headers, peer))
        .await;
    match app.start_session(&redeemed.person, held_now, &used).await {
        Ok((_, cookie)) => {
            // The first person: the machines enrolled before anyone signed up are theirs now; the next page says so.
            // Someone new from an invite is welcomed, with a link to what Fleetlayer is; a recovery isn't.
            let joined = if redeemed.recovery { "" } else { "joined=1" };
            let to = match (redeemed.machines.len(), joined) {
                (0, "") => "/".to_string(),
                (0, j) => format!("/?{j}"),
                (n, "") => format!("/?machines={n}"),
                (n, j) => format!("/?machines={n}&{j}"),
            };
            let mut resp = Json(json!({"redirect": to})).into_response();
            resp.headers_mut().append(header::SET_COOKIE, cookie);
            resp
        }
        Err(e) => bad(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct CheckRequest {
    tenant: String,
    person: String,
    can: String,
    to: String,
}

/// For services that aren't Fleetlayer plugins: may this person do this, in this tenant? Authenticated as a client
/// with a secret, and only about that client's own service (`service:<name>` and below).
async fn api_check(State(app): State<Arc<App>>, headers: HeaderMap, Json(r): Json<CheckRequest>) -> Response {
    let f = TokenForm {
        grant_type: None,
        code: None,
        redirect_uri: None,
        code_verifier: None,
        client_id: None,
        client_secret: None,
        device_label: None,
    };
    let Some(client) = client_auth(&app, &headers, &f).filter(|c| app.client(c).is_some_and(|c| c.secret.is_some()))
    else {
        return bad(StatusCode::UNAUTHORIZED, "a client ID and secret (HTTP Basic) are needed");
    };
    let own = format!("service:{client}");
    if r.to != own && !r.to.starts_with(&format!("{own}/")) {
        return bad(StatusCode::FORBIDDEN, format!("{client} may ask only about {own} and what's under it"));
    }
    match app.control.check(&r.tenant, &r.person, &r.can, &r.to).await {
        Ok(d) => Json(json!({"allowed": d.allowed, "rules": d.rules, "reason": d.reason})).into_response(),
        Err(e) => bad(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

async fn healthz(State(app): State<Arc<App>>) -> Response {
    let problems = app.problems().await;
    if problems.is_empty() {
        (StatusCode::OK, "ok\n").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, format!("{}\n", problems.join("\n"))).into_response()
    }
}

#[derive(Deserialize, Default)]
pub struct HomeQuery {
    machines: Option<u32>,
    /// Just joined from an invite: the page welcomes them.
    joined: Option<u8>,
}

async fn home(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HomeQuery>) -> Response {
    match app.signed_in(&headers).await {
        Some(p) => {
            let (name, admin) = match app.control.person(&p).await {
                Ok(Some(v)) => {
                    let admin = v.tenants.iter().any(|m| m.role == "admin");
                    (v.display_name, admin)
                }
                _ => (p, false),
            };
            // People, invites and teams are managed on the dashboard, through the control plane's API.
            let manage = match (&app.settings.dashboard, admin) {
                (Some(d), true) => format!("<a class=\"btn btn-block\" href=\"{}/people\">Manage people</a>", esc(d)),
                (None, true) => "<p class=\"hint\">Manage people on the dashboard.</p>".to_string(),
                _ => String::new(),
            };
            let next = phone_app_next(&app.settings);
            let joined = q.joined.is_some_and(|j| j > 0);
            page_with(
                StatusCode::OK,
                Some(Mark::Ok),
                if joined { "Welcome" } else { "Signed in" },
                &format!(
                    "<p>You're signed in as <b>{}</b>. Services that use Fleetlayer let you straight in.</p>{mine}{welcome}{next}\
                     <div class=\"actions\">{manage}<a class=\"btn\" href=\"/account/passkeys\">Your passkeys</a>{links}<form method=\"post\" action=\"/logout\"><button class=\"btn\">Sign out</button></form>\
                     <form method=\"post\" action=\"/logout/everywhere\"><button class=\"btn btn-quiet-danger\">Sign out everywhere</button>\
                     </form></div><p class=\"hint\">Everywhere: every browser and device signed in as you, and every service \
                     they signed in to.</p>",
                    esc(&name),
                    links = if app.upstreams.is_empty() {
                        ""
                    } else {
                        "<a class=\"btn\" href=\"/account/links\">Linked accounts</a>"
                    },
                    mine = match q.machines.filter(|n| *n > 0) {
                        Some(1) => "<p>The machine already set up here is yours now: you're the first admin here.</p>"
                            .to_string(),
                        Some(n) => format!("<p>Your {n} machines are yours now: you're the first admin here.</p>"),
                        None => String::new(),
                    },
                    welcome = if joined { welcome_link() } else { String::new() },
                ),
            )
        }
        None => Redirect::to("/login").into_response(),
    }
}

/// Fleetlayer's phone app in the App Store.
const APP_STORE: &str = "https://apps.apple.com/app/fleetlayer/id6841242922";

/// The signed-in page's next step when an app on a phone signs in here: install it, type the fleet's address, sign in
/// with the passkey just made. Someone who has just accepted an invite lands on this page, and it's what they do next.
fn phone_app_next(s: &Settings) -> String {
    if !s.clients.iter().any(|c| c.device) {
        return String::new();
    }
    let Some(f) = &s.fleet else {
        return format!(
            "<div class=\"next\"><p><b>Next: the Fleetlayer app.</b> Install it on your phone \
             (<a href=\"{APP_STORE}\">App Store</a>), type your fleet's address when it asks (whoever invited you \
             has it), and sign in with the passkey you just made.</p></div>"
        );
    };
    // The app (0.2.1 on) opens on this fleet from the link, filled in, and waits for Continue (sc-10137). Without the
    // app, or with an older one, the link does nothing, so the address to type stays beside it.
    let link = format!(
        "ai.fleetlayer.mobile:/connect?fleet={}",
        form_urlencoded::byte_serialize(f.as_bytes()).collect::<String>()
    );
    format!(
        "<div class=\"next\"><p><b>Next: the Fleetlayer app.</b> Install it on your phone \
         (<a href=\"{APP_STORE}\">App Store</a>), type <b class=\"address\">{}</b> when it asks for your fleet, and \
         sign in with the passkey you just made.</p>\
         <a class=\"btn btn-block\" href=\"{}\">Open in the Fleetlayer app</a>\
         <p class=\"hint\">On a computer? Scan this with your phone's camera:</p>{}</div>",
        esc(f.trim_start_matches("https://")),
        esc(&link),
        qr_svg(&link)
    )
}

/// `text` as a QR code, an inline SVG (the pages' policy loads no images).
fn qr_svg(text: &str) -> String {
    let Ok(qr) = qrcode::QrCode::new(text.as_bytes()) else { return String::new() };
    let svg = qr
        .render::<qrcode::render::svg::Color<'_>>()
        .min_dimensions(160, 160)
        .dark_color(qrcode::render::svg::Color("#000000"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build();
    let svg = svg.find("<svg").map_or(svg.as_str(), |at| &svg[at..]);
    svg.replacen("<svg", r#"<svg class="qr" role="img" aria-label="The link to open the app, as a QR code""#, 1)
}

/// The public page that explains Fleetlayer to someone just invited (docs/what-is-fleetlayer.md). Its first tab is the
/// version for them, shown unless their browser chose the other before.
const WHAT_IS: &str = "https://fleetlayer.ai/docs/what-is-fleetlayer/";

/// For someone who has just joined: what Fleetlayer is, and what to do next.
fn welcome_link() -> String {
    format!(
        "<p class=\"welcome\">New to Fleetlayer? <a href=\"{WHAT_IS}\">Read what it is</a>, what your agents can do \
         for you and what stays private.</p>"
    )
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// The Fleetlayer mark (a light tile, the cells lit as an F), inline (the pages' policy loads no images).
pub(crate) const MARK: &str = "<svg viewBox=\"0 0 1024 1024\" aria-hidden=\"true\">\
     <rect width=\"1024\" height=\"1024\" rx=\"224\" fill=\"#f6f7fa\"/>\
     <g fill=\"#2f5fe0\">\
     <rect x=\"200\" y=\"200\" width=\"176\" height=\"176\" rx=\"40\"/>\
     <rect x=\"424\" y=\"200\" width=\"176\" height=\"176\" rx=\"40\"/>\
     <rect x=\"648\" y=\"200\" width=\"176\" height=\"176\" rx=\"40\"/>\
     <rect x=\"200\" y=\"424\" width=\"176\" height=\"176\" rx=\"40\"/>\
     <rect x=\"424\" y=\"424\" width=\"176\" height=\"176\" rx=\"40\"/>\
     <rect x=\"200\" y=\"648\" width=\"176\" height=\"176\" rx=\"40\"/>\
     </g><g fill=\"#cfdcfa\">\
     <rect x=\"648\" y=\"424\" width=\"176\" height=\"176\" rx=\"40\"/>\
     <rect x=\"424\" y=\"648\" width=\"176\" height=\"176\" rx=\"40\"/>\
     <rect x=\"648\" y=\"648\" width=\"176\" height=\"176\" rx=\"40\"/>\
     </g></svg>";

/// A status mark at the top of a card.
#[derive(Clone, Copy)]
pub(crate) enum Mark {
    Ok,
    Refused,
    Key,
}

impl Mark {
    fn html(self) -> &'static str {
        match self {
            Mark::Ok => {
                "<div class=\"mark is-ok\"><svg class=\"i\" viewBox=\"0 0 24 24\"><path d=\"M5 12.5l4.5 4.5L19 7.5\"/></svg></div>"
            }
            Mark::Refused => {
                "<div class=\"mark is-bad\"><svg class=\"i\" viewBox=\"0 0 24 24\"><rect x=\"5\" y=\"11\" width=\"14\" height=\"9\" rx=\"2\"/><path d=\"M8.5 11V8a3.5 3.5 0 0 1 7 0v3\"/></svg></div>"
            }
            Mark::Key => {
                "<div class=\"mark\"><svg class=\"i\" viewBox=\"0 0 24 24\"><circle cx=\"8\" cy=\"15\" r=\"4\"/><path d=\"M11 12l8-8M16 7l2 2M14 9l2 2\"/></svg></div>"
            }
        }
    }
}

/// An icon for a passkey button.
pub(crate) const KEY_ICON: &str = "<svg class=\"i\" viewBox=\"0 0 24 24\"><circle cx=\"8\" cy=\"15\" r=\"4\"/><path d=\"M11 12l8-8M16 7l2 2M14 9l2 2\"/></svg>";

/// Every page's content security policy: its own inline scripts and styles, its fonts, requests to itself only.
const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; font-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'";

fn document(status: StatusCode, title: &str, body_class: &str, inner: &str) -> Response {
    document_csp(status, title, body_class, inner, CSP)
}

fn document_csp(status: StatusCode, title: &str, body_class: &str, inner: &str, csp: &'static str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head>{head}<meta name=\"robots\" content=\"noindex\">\
         <title>{title} · Fleetlayer</title><style>{CSS}</style></head><body class=\"{body_class}\">{inner}</body></html>",
        head = fleetlayer_web::HEAD,
        title = esc(title)
    );
    let mut resp = (status, Html(html)).into_response();
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("content-security-policy", HeaderValue::from_static(csp));
    // A page's address can carry a request's return key: never send it on (hosted audit, 9 Dec 2026).
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    resp
}

/// A page with one card: sign-in, invites, refusals, confirmations.
pub(crate) fn page(status: StatusCode, title: &str, body: &str) -> Response {
    page_with(status, None, title, body)
}

pub(crate) fn page_with(status: StatusCode, mark: Option<Mark>, title: &str, body: &str) -> Response {
    let inner = format!(
        "<main class=\"login\"><a class=\"login-brand\" href=\"/\">{MARK}<span class=\"brand-name\">Fleetlayer</span></a>\
         <section class=\"login-card\">{}<h1>{}</h1>{body}</section></main>",
        mark.map(Mark::html).unwrap_or(""),
        esc(title)
    );
    document(status, title, "login-body", &inner)
}

/// [`page_with`], also allowing scripts this service serves itself (the put form's sealing, pinned by its hash in the
/// page).
pub(crate) fn page_with_own_scripts(status: StatusCode, mark: Option<Mark>, title: &str, body: &str) -> Response {
    const OWN: &str = "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'unsafe-inline'; font-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'";
    let inner = format!(
        "<main class=\"login\"><a class=\"login-brand\" href=\"/\">{MARK}<span class=\"brand-name\">Fleetlayer</span></a>\
         <section class=\"login-card\">{}<h1>{}</h1>{body}</section></main>",
        mark.map(Mark::html).unwrap_or(""),
        esc(title)
    );
    document_csp(status, title, "login-body", &inner, OWN)
}

/// Fleetlayer's shared look, then what only sign-in shows.
pub(crate) const CSS: &str = concat!(
    include_str!("../../../web/fonts.css"),
    include_str!("../../../web/fleetlayer.css"),
    include_str!("../../../web/select.css"),
    include_str!("../web/signin.css")
);

/// The browser half of the passkey ceremonies: options from the server, base64url to bytes and back. `msg(kind, text)`
/// fills the page's message line ([`fleetlayer_web::MESSAGE_SLOT`], before this script).
pub(crate) const PASSKEY_JS: &str = r#"
const b2u = b => btoa(String.fromCharCode(...new Uint8Array(b))).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
const u2b = s => Uint8Array.from(atob(s.replace(/-/g,'+').replace(/_/g,'/') + '==='.slice((s.length+3)%4)), c => c.charCodeAt(0));
const msg = (kind, t) => showMessage(kind, t);
const busy = (go, on) => { go.classList.toggle('is-loading', on); go.disabled = on; };
async function post(path, body) {
  const r = await fetch(path, {method:'POST', headers:{'content-type':'application/json'}, body: JSON.stringify(body)});
  const j = await r.json(); if (!r.ok) throw new Error(j.error || r.statusText); return j;
}
function signIn(start = '/passkey/login/start', finish = '/passkey/login/finish', extra = {}, auto = false) {
  const go = document.getElementById('go');
  // quiet: started by the page itself (auto), so a browser that wants a click first just leaves the button.
  go.onclick = async (quiet) => {
    msg('info', ''); busy(go, true);
    try {
      const {id, options} = await post(start, extra);
      const pk = options.publicKey; pk.challenge = u2b(pk.challenge);
      (pk.allowCredentials||[]).forEach(c => c.id = u2b(c.id));
      const c = await navigator.credentials.get({publicKey: pk});
      const credential = {id: c.id, rawId: b2u(c.rawId), type: c.type, extensions: {}, response: {
        authenticatorData: b2u(c.response.authenticatorData), clientDataJSON: b2u(c.response.clientDataJSON),
        signature: b2u(c.response.signature), userHandle: c.response.userHandle ? b2u(c.response.userHandle) : null}};
      const done = await post(finish, {...extra, id, credential, return: go.dataset.return});
      location.href = done.redirect;
    } catch (e) {
      busy(go, false);
      // Started by the page: any failure (no focus yet, a browser that wants a click) just leaves the button.
      if (quiet === true) return;
      msg('error', e.name === 'NotAllowedError' ? 'The passkey was cancelled or timed out. Try again.' : e.message);
    }
  };
  if (auto) go.onclick(true);
}
function register() {
  const go = document.getElementById('go');
  go.onclick = async () => {
    const display_name = document.getElementById('name').value.trim();
    if (!display_name) { msg('error', 'Type your name first.'); document.getElementById('name').focus(); return; }
    msg('info', ''); busy(go, true);
    try {
      const {id, options} = await post('/passkey/register/start', {code: go.dataset.code, display_name});
      const pk = options.publicKey; pk.challenge = u2b(pk.challenge); pk.user.id = u2b(pk.user.id);
      (pk.excludeCredentials||[]).forEach(c => c.id = u2b(c.id));
      const c = await navigator.credentials.create({publicKey: pk});
      const credential = {id: c.id, rawId: b2u(c.rawId), type: c.type, extensions: {}, response: {
        attestationObject: b2u(c.response.attestationObject), clientDataJSON: b2u(c.response.clientDataJSON),
        transports: c.response.getTransports ? c.response.getTransports() : []}};
      const done = await post('/passkey/register/finish', {id, credential});
      location.href = done.redirect;
    } catch (e) { busy(go, false); msg('error', e.name === 'NotAllowedError' ? 'The passkey was cancelled or timed out. Try again.' : e.message); }
  };
}
"#;

/// A new passkey's default name: the device that made it ("Safari on macOS").
fn self_device_name(headers: &HeaderMap) -> Option<String> {
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default();
    crate::control::device_of(ua)
}
