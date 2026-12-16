//! The web app: the spaces you may read, each space's pages newest first, and the page itself, live.
//!
//! Paths: `/` (spaces), `/<space>/` (its pages), `/<space>/<folder>/` (a page), `/<space>/<folder>/<file>` (its files,
//! served sandboxed). The app's own routes live under `/_/`, which no space or page can be named.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use futures::Stream;
use serde::Deserialize;

use crate::apps;
use crate::auth::{self, Access, Auth, Viewer};
use crate::chat;
use crate::render::{self, Kind, Rendered};
use crate::share;
use crate::space::{self, Cache, SpaceConfig, Summary};

pub struct App {
    pub spaces: BTreeMap<String, SpaceConfig>,
    /// Every version of every page (`history.rs`); none when its folder can't be made.
    pub history: Option<Arc<crate::history::History>>,
    /// The service's state folder.
    pub state: std::path::PathBuf,
    /// Who is editing which page now (`edit.rs`).
    pub editing: crate::edit::Editing,
    pub auth: Auth,
    pub trusted_proxies: Vec<IpAddr>,
    pub login_hint: Option<String>,
    pub cache: Cache,
    /// The pages site's own address (`https://pages.example`): apps send people here to sign in.
    pub base_url: Option<String>,
    /// The domain apps live under: app `recipes` of space `personal` is `recipes--personal.<apps_domain>`.
    pub apps_domain: Option<String>,
    pub broker: apps::Broker,
    /// Chat with a page's agent, when `control:` is set.
    pub chat: Option<Arc<chat::Chat>>,
    /// Pages shared with anyone who has the link, when `public:` is set (`share.rs`, `public.rs`).
    pub shares: Option<Arc<share::Shares>>,
    /// The private site is meant to be reached through Cloudflare (Cloudflare Access in front of it), so its headers
    /// aren't taken as a sign that the share tunnel points at the wrong port.
    pub private_behind_cloudflare: bool,
}

pub(crate) type Ctx = State<Arc<App>>;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/_/healthz", get(healthz))
        .route("/_/login", get(login_page).post(login))
        .route("/_/login/start", get(login_start))
        .route("/_/auth/callback", get(auth_callback))
        .route("/_/signed-out", get(signed_out))
        .route("/_/auth/backchannel-logout", post(backchannel_logout))
        .route("/_/logout", post(logout))
        .route("/_/assets/{name}", get(asset))
        .route("/_/events", get(events))
        .route("/_/apps/authorize", get(authorize).post(authorize_confirmed))
        .route("/_/apps/{space}/{name}/icon", get(app_icon))
        .route(
            "/_/chat/{space}/{folder}",
            get(chat_get).post(chat_post).layer(axum::extract::DefaultBodyLimit::max(CHAT_BODY_MAX)),
        )
        .route("/_/chat/{space}/{folder}/resume", post(chat_resume))
        .route("/_/chat/{space}/{folder}/stop", post(chat_stop))
        .route("/_/chat/{space}/{folder}/events", get(chat_events))
        .route("/_/history/{space}/{folder}", get(add_slash_history))
        .route("/_/history/{space}/{folder}/", get(crate::edit::history_page))
        .route("/_/history/{space}/{folder}/{n}/", get(crate::edit::version_page))
        .route("/_/history/{space}/{folder}/{n}/restore", post(crate::edit::restore))
        .route("/_/history/{space}/{folder}/cut/{hash}", get(crate::cut::serve))
        .route("/_/edit/{space}/{folder}/start", post(crate::edit::start))
        .route("/_/edit/{space}/{folder}/preview", post(crate::edit::preview))
        .route("/_/edit/{space}/{folder}/beat", post(crate::edit::beat))
        .route("/_/edit/{space}/{folder}/theirs", post(crate::edit::theirs))
        .route("/_/edit/{space}/{folder}/merge", post(crate::edit::merge))
        .route("/_/edit/{space}/{folder}/save", post(crate::edit::save))
        .route("/_/edit/{space}/{folder}/cancel", post(crate::edit::cancel))
        .route(
            "/_/edit/{space}/{folder}/upload",
            post(crate::edit::upload).layer(axum::extract::DefaultBodyLimit::max(crate::edit::MAX_PICTURE + 1024)),
        )
        .route("/_/share/{space}/{folder}", get(share_get).post(share_post))
        .route("/_/share/{space}/{folder}/unshare", post(share_unshare))
        .route("/_/share/{space}/{folder}/people", post(people_add))
        .route("/_/share/{space}/{folder}/people/suggest", get(people_suggest))
        .route("/_/share/{space}/{folder}/people/{id}/remove", post(people_remove))
        .route("/", get(spaces_page))
        .route("/{space}", get(add_slash))
        .route("/{space}/", get(space_page))
        .route("/{space}/{folder}", get(add_slash2))
        .route("/{space}/{folder}/", get(page_view))
        .route("/{space}/{folder}/{*file}", get(file))
        .fallback(not_found_any)
        .layer(axum::middleware::map_response(security_headers))
        .layer(axum::middleware::from_fn_with_state(app.clone(), by_host))
        .layer(axum::middleware::from_fn_with_state(app.clone(), not_through_the_tunnel))
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors))
        .with_state(app)
}

/// With sharing on, a request that came through Cloudflare (its `CF-Connecting-IP` or `CF-Ray` header) reaching the
/// private site means the tunnel points at the wrong port: refuse it, and say so in the log, rather than put the
/// private site on the internet. `public.private_behind_cloudflare` turns this off for a private site that's meant to
/// be reached through Cloudflare (behind Cloudflare Access).
async fn not_through_the_tunnel(
    State(app): Ctx,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if app.shares.is_some()
        && !app.private_behind_cloudflare
        && (req.headers().contains_key("cf-connecting-ip") || req.headers().contains_key("cf-ray"))
    {
        tracing::error!(
            "a request came through Cloudflare to the private pages site: point the tunnel at public.listen, never at listen"
        );
        return (StatusCode::MISDIRECTED_REQUEST, "This address isn't served here.").into_response();
    }
    next.run(req).await
}

/// Requests for an app's host go to the app; everything else is the pages site.
async fn by_host(State(app): Ctx, req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    if let Some(domain) = &app.apps_domain {
        let host = req
            .headers()
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .map(str::to_string)
            .or_else(|| req.uri().host().map(str::to_string));
        if let Some(host) = host
            && let Some((space, name)) = apps::parse_host(&host, domain)
        {
            let host = apps::host_for(&space, &name, domain);
            return apps::handle(app.clone(), host, space, name, req).await;
        }
    }
    next.run(req).await
}

pub async fn serve(app: Arc<App>, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    axum::serve(listener, router(app).into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

impl App {
    /// The host pattern for apps, relative to the gateway's domain (the pages site's domain without its first label):
    /// `apps_domain: apps.localhost` with `base_url: http://pages.localhost:7680` gives `*--*.apps`. None without apps,
    /// or when the apps domain isn't under the pages site's domain.
    pub fn apps_host_pattern(&self) -> Option<String> {
        let apps = self.apps_domain.as_deref()?;
        let base = self.base_url.as_deref()?.split_once("://")?.1;
        let host = base.split(['/', ':']).next()?;
        let domain = host.split_once('.')?.1;
        if apps == domain {
            return Some("*--*".into());
        }
        let rel = apps.strip_suffix(domain)?.strip_suffix('.')?;
        Some(format!("*--*.{rel}"))
    }
}

// ------------------------------------------------------------ headers

/// The app's own policy: scripts and styles from the service, plus the inline styles of Fleetlayer's shared pages
/// (the first paint's background, the sign-in hop), allowed by their hashes. Pictures from `blob:` too: the chat's
/// previews of what it's about to send, which only this site's own script can make.
static CSP: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "default-src 'none'; script-src 'self'; style-src 'self' {}; style-src-attr 'unsafe-inline'; img-src 'self' blob:; \
        font-src 'self'; media-src 'self'; connect-src 'self'; frame-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        *fleetlayer_web::STYLE_SRC
    )
});

/// The app's pages: scripts and styles only from the service, frames only of its own files, nothing cached. A page's
/// own files get their own, stricter policy (see `file`), which this leaves alone.
async fn security_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    let set = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        h.insert(header::HeaderName::from_static(k), HeaderValue::from_static(v));
    };
    if !h.contains_key(header::CONTENT_SECURITY_POLICY) {
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_str(&CSP).expect("a header value"));
        set(h, "x-frame-options", "DENY");
    }
    set(h, "referrer-policy", "no-referrer");
    set(h, "x-content-type-options", "nosniff");
    if !h.contains_key(header::CACHE_CONTROL) {
        set(h, "cache-control", "no-store");
    }
    res
}

/// For a page's own files: no scripts at all, even in an SVG or HTML file opened on its own; framed only by the app.
/// `allow-same-origin` keeps the sign-in cookie on the mock-up's own CSS and images; with no `allow-scripts`, nothing
/// can use that origin. Links may open new tabs (`allow-popups`), outside the sandbox, as on a public page.
pub(crate) const FILE_CSP: &str = "sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox; default-src 'self'; script-src 'none'; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; media-src 'self'; \
    form-action 'none'; frame-ancestors 'self'; base-uri 'none'";

/// For a video or audio file opened on its own. Safari plays a bare video with its own scripted controls, which a
/// sandbox without `allow-scripts` stops: a direct link showed a broken-video icon on an iPhone (sc-13250). A media
/// document holds no markup of the page's (every answer is `nosniff`, and its type comes from its extension), so it's
/// left unsandboxed and allowed to load nothing but itself.
pub(crate) const MEDIA_CSP: &str =
    "default-src 'none'; media-src 'self'; form-action 'none'; frame-ancestors 'self'; base-uri 'none'";

/// Whether a file is played by the browser's own player ([`MEDIA_CSP`]).
pub(crate) fn is_media(kind: &str) -> bool {
    kind.starts_with("video/") || kind.starts_with("audio/")
}

/// Whether a file's address asks for it as a download (`?save`): the Download button under a page's players, so an iPhone
/// offers to keep it (Download, then Files or Photos), which its inline player never does (sc-13250).
pub(crate) fn wants_save(query: Option<&str>) -> bool {
    query.is_some_and(|q| q.split('&').any(|p| p == "save" || p.starts_with("save=")))
}

/// Send a file as a download named after its last part, kept to characters every browser reads in a header.
pub(crate) fn save_as(h: &mut HeaderMap, path: &str) {
    let last = path.rsplit('/').next().unwrap_or_default();
    let name: String =
        last.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let name = if name.trim_matches(['.', '_']).is_empty() { "file".to_string() } else { name };
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
}

// ------------------------------------------------------------ assets

/// The pages site's stylesheet: Fleetlayer's faces first (web/fonts.css, at /_/fonts/, which every service serves),
/// then its own look.
pub(crate) const PAGES_CSS: &str = concat!(
    include_str!("../../../web/fonts.css"),
    include_str!("../web/pages.css"),
    include_str!("../web/review.css"),
    include_str!("../../../web/select.css"),
    include_str!("../../../web/segmented.css")
);

const ASSETS: &[(&str, &str, &str)] = &[
    ("pages.css", "text/css; charset=utf-8", PAGES_CSS),
    ("pages.js", "text/javascript; charset=utf-8", include_str!("../web/pages.js")),
    ("review.js", "text/javascript; charset=utf-8", include_str!("../web/review.js")),
    ("icon.svg", "image/svg+xml", include_str!("../web/icon.svg")),
    // CodeMirror, bundled by plugins/pages/editor (sc-8878): loaded only when someone starts editing.
    ("editor.js", "text/javascript; charset=utf-8", include_str!("../web/editor.js")),
];

pub(crate) async fn asset(UrlPath(name): UrlPath<String>) -> Response {
    match ASSETS.iter().find(|(n, _, _)| *n == name) {
        Some((_, kind, body)) => {
            ([(header::CONTENT_TYPE, *kind), (header::CACHE_CONTROL, "no-cache")], *body).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

// ------------------------------------------------------------ health

async fn healthz(State(app): Ctx) -> Response {
    let problems = app.problems();
    if problems.is_empty() {
        (StatusCode::OK, "ok").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, problems.join("\n")).into_response()
    }
}

impl App {
    /// Cookies are Secure unless the site is served over plain HTTP (only allowed on loopback; see `main.rs`).
    pub fn secure_cookies(&self) -> bool {
        !self.base_url.as_deref().is_some_and(|b| b.starts_with("http://"))
    }

    /// What's wrong with the spaces' folders, for `/healthz` and the heartbeat.
    pub fn problems(&self) -> Vec<String> {
        let mut problems: Vec<String> = self.spaces.iter().filter_map(|(n, c)| space::check(n, c).err()).collect();
        problems.extend(self.chat.as_ref().and_then(|c| c.fleet_problem()));
        problems.extend(self.history.as_ref().and_then(|h| h.disk_problem()));
        problems
    }

    /// The session that likely changed a page on disk: the one that pushed it, else the one it names.
    pub fn likely_writer(&self, space: &str, folder: &str) -> Option<String> {
        if let Some(p) = crate::chat::read_pushed(&self.state, space, folder).and_then(|p| p.session) {
            return Some(p);
        }
        let cfg = self.spaces.get(space)?;
        let page = render::page(&cfg.dir, Path::new(folder));
        page.front.session.clone()
    }
}

// ------------------------------------------------------------ sign-in

const LOGIN_HTML: &str = include_str!("../web/login.html");

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// Where to go after signing in: only a path on this site.
fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(n) if n.starts_with('/') && !n.starts_with("//") && !n.starts_with("/\\") => n.to_string(),
        _ => "/".into(),
    }
}

fn login_html(app: &App, msg: &str, next: &str) -> Html<String> {
    let enc_next: String = form_urlencoded::byte_serialize(next.as_bytes()).collect();
    let sso = if app.auth.oidc.is_some() {
        format!(
            r#"<a class="btn btn-primary btn-block" href="/_/login/start?next={}">Sign in with Fleetlayer</a>"#,
            esc(&enc_next)
        )
    } else {
        String::new()
    };
    let hint = app.login_hint.as_deref().map_or(String::new(), |h| format!(r#"<p class="login-hint">{}</p>"#, esc(h)));
    let (msg, invalid) = if msg.is_empty() {
        (String::new(), "")
    } else {
        (
            format!(r#"<p class="field-error" id="login-error" role="alert">{}</p>"#, esc(msg)),
            r#" aria-invalid="true" aria-describedby="login-error""#,
        )
    };
    let mut page = LOGIN_HTML.to_string();
    if app.auth.key.is_none() {
        // Only Fleetlayer's sign-in: no key form.
        if let (Some(a), Some(b)) = (page.find("<!--key-->"), page.find("<!--/key-->")) {
            page.replace_range(a..b + "<!--/key-->".len(), "");
        }
    } else if app.auth.oidc.is_some() {
        page = page
            .replace(">Sign in</button>", ">Sign in with the login key</button>")
            .replace("btn btn-primary btn-block\" type=\"submit\"", "btn btn-ghost btn-block\" type=\"submit\"");
    }
    Html(
        page.replace("{head_style}", fleetlayer_web::HEAD_STYLE)
            .replace("{sso}", &sso)
            .replace("{hint}", &hint)
            .replace("{msg}", &msg)
            .replace("{invalid}", invalid)
            .replace("{next}", &esc(next)),
    )
}

#[derive(Deserialize)]
struct NextQuery {
    next: Option<String>,
}

async fn login_page(State(app): Ctx, Query(q): Query<NextQuery>) -> Response {
    let next = safe_next(q.next.as_deref());
    if app.auth.oidc.is_some() && app.auth.key.is_none() {
        // Fleetlayer's sign-in only: straight there.
        let enc: String = form_urlencoded::byte_serialize(next.as_bytes()).collect();
        return Redirect::to(&format!("/_/login/start?next={enc}")).into_response();
    }
    login_html(&app, "", &next).into_response()
}

async fn signed_out(State(app): Ctx) -> Response {
    let Html(page) = login_html(&app, "", "/");
    Html(page.replacen("</h1></div>", r#"</h1></div><p class="login-hint">You're signed out.</p>"#, 1)).into_response()
}

/// The cookie that ties a sign-in to the browser that started it. Lax, since the issuer sends the browser back with
/// a cross-site navigation; scoped to the callback.
const OIDC_COOKIE: &str = "pages_oidc";

fn oidc_cookie(state: &str, secure: bool, max_age: u64) -> String {
    let s = if secure { "; Secure" } else { "" };
    format!("{OIDC_COOKIE}={state}; HttpOnly{s}; SameSite=Lax; Path=/_/auth; Max-Age={max_age}")
}

async fn login_start(State(app): Ctx, Query(q): Query<NextQuery>) -> Response {
    let next = safe_next(q.next.as_deref());
    let Some(oidc) = &app.auth.oidc else { return Redirect::to("/_/login").into_response() };
    match oidc.start(&next).await {
        Ok((url, state)) => (
            StatusCode::SEE_OTHER,
            [(header::SET_COOKIE, oidc_cookie(&state, app.secure_cookies(), 600)), (header::LOCATION, url)],
        )
            .into_response(),
        Err(e) => {
            tracing::warn!("starting a sign-in: {e:#}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                login_html(&app, "The sign-in service can't be reached right now. Try again in a minute.", &next),
            )
                .into_response()
        }
    }
}

#[derive(Deserialize)]
struct CallbackQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let c = headers.get(header::COOKIE)?.to_str().ok()?;
    c.split(';').find_map(|p| p.trim().strip_prefix(&format!("{name}=")).map(str::to_string))
}

async fn auth_callback(State(app): Ctx, headers: HeaderMap, Query(q): Query<CallbackQuery>) -> Response {
    let Some(oidc) = &app.auth.oidc else { return Redirect::to("/_/login").into_response() };
    let secure = app.secure_cookies();
    let fail = |status: StatusCode, msg: &str| {
        ([(header::SET_COOKIE, oidc_cookie("", secure, 0))], (status, login_html(&app, msg, "/"))).into_response()
    };
    if let Some(e) = &q.error {
        tracing::info!("the sign-in service sent back {e:?}");
        return fail(
            StatusCode::FORBIDDEN,
            "Signing in didn't finish. Try again, or ask whoever runs this service for access.",
        );
    }
    let (Some(code), Some(state)) = (&q.code, &q.state) else {
        return fail(StatusCode::BAD_REQUEST, "That sign-in link isn't complete. Sign in again.");
    };
    let bound = cookie_value(&headers, OIDC_COOKIE);
    match oidc.finish(code, state, bound.as_deref()).await {
        Ok((person, next)) => {
            tracing::info!(who = %person.sub, handle = ?person.handle, "signed in to pages");
            let sid = app.auth.start(Viewer { person: Some(person) }).await;
            // A page, not a redirect: the session cookie is SameSite=Strict, and a redirect still counts as the
            // issuer's cross-site navigation, so the browser wouldn't send the cookie with it.
            let body = fleetlayer_web::continue_page(&next, fleetlayer_web::Hop::SignIn, "Pages");
            let mut res = Html(body).into_response();
            let h = res.headers_mut();
            h.append(header::SET_COOKIE, auth::cookie(&sid, secure).parse().expect("a cookie"));
            h.append(header::SET_COOKIE, oidc_cookie("", secure, 0).parse().expect("a cookie"));
            res
        }
        Err(e) => {
            tracing::warn!("a sign-in failed: {e:#}");
            fail(StatusCode::FORBIDDEN, "Signing in didn't work. Sign in again.")
        }
    }
}

#[derive(Deserialize)]
struct LoginForm {
    login: String,
    #[serde(default)]
    next: Option<String>,
}

async fn login(
    State(app): Ctx,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(f): Form<LoginForm>,
) -> Response {
    let next = safe_next(f.next.as_deref());
    let Some(key) = &app.auth.key else { return Redirect::to("/_/login").into_response() };
    let ip = auth::client_ip(peer.ip(), &headers, &app.trusted_proxies);
    if key.locked_out(ip).await {
        return (StatusCode::TOO_MANY_REQUESTS, login_html(&app, "Too many tries: wait 15 minutes.", &next))
            .into_response();
    }
    if !key.check(&f.login) {
        key.failed(ip).await;
        tracing::warn!(%ip, "a failed pages login");
        return (StatusCode::UNAUTHORIZED, login_html(&app, "That isn't the login key for pages.", &next))
            .into_response();
    }
    let sid = app.auth.start(Viewer { person: None }).await;
    ([(header::SET_COOKIE, auth::cookie(&sid, app.secure_cookies()))], Redirect::to(&next)).into_response()
}

#[derive(Deserialize)]
struct BackchannelForm {
    logout_token: Option<String>,
}

/// OpenID Connect back-channel logout: the sign-in service says someone signed out there, so their sessions here,
/// on the site and in apps, end too. A token that doesn't check out is refused and ends nothing.
async fn backchannel_logout(State(app): Ctx, axum::Form(f): axum::Form<BackchannelForm>) -> Response {
    let no_store = [(header::CACHE_CONTROL, "no-store")];
    let Some(oidc) = &app.auth.oidc else { return (StatusCode::NOT_FOUND, no_store).into_response() };
    let Some(token) = f.logout_token else { return (StatusCode::BAD_REQUEST, no_store).into_response() };
    match oidc.verify_logout(&token).await {
        Ok(out) => {
            if let Some(chat) = &app.chat {
                let mut subs = app.auth.signed_out_people(&out).await;
                // After a restart nobody is signed in here, but what they left waiting is still on disk.
                if out.sid.is_none()
                    && let Some(sub) = &out.sub
                {
                    subs.push(sub.clone());
                }
                subs.dedup();
                for sub in subs {
                    chat.signed_out(&sub).await;
                }
            }
            let ended = app.auth.end_signed_out(&out).await + app.broker.end_signed_out(&out).await;
            tracing::info!(ended, "signed out by the sign-in service");
            (StatusCode::OK, no_store).into_response()
        }
        Err(e) => {
            tracing::warn!("a back-channel logout was refused: {e:#}");
            (StatusCode::BAD_REQUEST, no_store).into_response()
        }
    }
}

async fn logout(State(app): Ctx, headers: HeaderMap) -> Response {
    let ended = app.auth.end(&headers).await;
    if let (Some(chat), Some(p)) = (&app.chat, ended.as_ref().and_then(|v| v.person.as_ref())) {
        chat.signed_out(&p.sub).await;
    }
    let clear = [(header::SET_COOKIE, auth::clear_cookie(app.secure_cookies()))];
    // Someone who signed in through Fleetlayer signs out there too. A page that moves on, not a redirect: the form's
    // `form-action 'self'` would stop a redirect to the sign-in service.
    if ended.is_some_and(|v| v.person.is_some())
        && let Some(oidc) = &app.auth.oidc
        && let Some(url) = oidc.logout_url().await
    {
        let body = fleetlayer_web::continue_page(&url, fleetlayer_web::Hop::SignOut, "Pages");
        return (clear, Html(body)).into_response();
    }
    (StatusCode::SEE_OTHER, clear, [(header::LOCATION, "/_/signed-out")]).into_response()
}

/// The viewer, or the response that sends them to sign in.
#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
pub(crate) async fn viewer(app: &App, headers: &HeaderMap, here: &str) -> Result<Viewer, Response> {
    match app.auth.viewer(headers).await {
        Some(v) => Ok(v),
        None => {
            let next: String = form_urlencoded::byte_serialize(here.as_bytes()).collect();
            Err(Redirect::to(&format!("/_/login?next={next}")).into_response())
        }
    }
}

/// The space's config, when it exists and the viewer may read `target` in it (`page:<space>/*`,
/// `page:<space>/<folder>`, `app:<space>/<name>`). Something they may not read is "not found"; when access can't be
/// checked, a page that says so (never the content).
#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
pub(crate) async fn readable<'a>(
    app: &'a App,
    v: &Viewer,
    name: &str,
    target: &str,
    missing: &str,
) -> Result<&'a SpaceConfig, Response> {
    let Some(cfg) = app.spaces.get(name) else { return Err(not_found(missing)) };
    match app.auth.may(v, target).await {
        Access::Yes => Ok(cfg),
        Access::No => Err(not_found(missing)),
        Access::CantTell(_) => Err(cant_check()),
    }
}

/// When the access check can't be made: fail closed, and say why.
pub(crate) fn cant_check() -> Response {
    html_page(
        StatusCode::SERVICE_UNAVAILABLE,
        layout(
            "Can't check your access · Pages",
            &[],
            r#"<main class="wrap empty-page"><div class="empty"><h1>Can't check your access right now</h1><p>Fleetlayer didn't answer when asked who may read this, so it isn't shown. Try again in a minute.</p></div></main>"#,
            None,
            true,
        ),
    )
}

// ------------------------------------------------------------ layout

pub(crate) struct Crumb {
    pub(crate) label: String,
    pub(crate) href: Option<String>,
}

pub(crate) fn layout(title: &str, crumbs: &[Crumb], body: &str, live: Option<&str>, signed_in: bool) -> String {
    layout_with(title, crumbs, body, live, signed_in, false)
}

/// `wide`: the whole page, app bar included, uses the window's width (a mock-up).
fn layout_with(title: &str, crumbs: &[Crumb], body: &str, live: Option<&str>, signed_in: bool, wide: bool) -> String {
    layout_full(title, crumbs, body, live, signed_in, wide, "")
}

/// [`layout_with`], with more attributes on `<body>` (already escaped).
pub(crate) fn layout_full(
    title: &str,
    crumbs: &[Crumb],
    body: &str,
    live: Option<&str>,
    signed_in: bool,
    wide: bool,
    body_attrs: &str,
) -> String {
    let mut nav = String::from(
        r#"<a class="brand" href="/"><img src="/_/assets/icon.svg" alt="" width="24" height="24"><span>Pages</span></a>"#,
    );
    for c in crumbs {
        nav.push_str(r#"<span class="crumb-sep" aria-hidden="true">/</span>"#);
        match &c.href {
            Some(h) => nav.push_str(&format!(r#"<a class="crumb" href="{}">{}</a>"#, esc(h), esc(&c.label))),
            None => {
                nav.push_str(&format!(r#"<span class="crumb crumb-here" aria-current="page">{}</span>"#, esc(&c.label)))
            }
        }
    }
    let mut live_attr = live.map_or(String::new(), |p| format!(r#" data-live="{}""#, esc(p)));
    live_attr.push_str(body_attrs);
    if wide {
        live_attr.push_str(r#" class="wide""#);
    }
    let live_badge = if live.is_some() {
        r#"<span class="live" id="live" data-state="connecting" title="Updates as the files change"><span class="live-dot"></span><span class="live-label">Live</span></span>"#
    } else {
        ""
    };
    let signout = if signed_in {
        r#"<form method="post" action="/_/logout"><button class="btn btn-ghost btn-sm signout" type="submit" aria-label="Sign out" title="Sign out"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 4h3a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-3M10 17l5-5-5-5M15 12H4"/></svg><span class="live-label">Sign out</span></button></form>"#
    } else {
        ""
    };
    let select = &*fleetlayer_web::SELECT_SCRIPT;
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
{head}
<meta name="robots" content="noindex">
<title>{title}</title>
<link rel="icon" href="/_/assets/icon.svg" type="image/svg+xml">
<link rel="stylesheet" href="/_/assets/pages.css">
<script src="/_/assets/pages.js" defer></script>
<script src="/_/assets/review.js" defer></script>
{select}
</head>
<body{live_attr}>
<header class="appbar"><div class="wrap appbar-row"><nav class="crumbs" aria-label="Where you are">{nav}</nav><div class="appbar-end">{live_badge}{signout}</div></div></header>
{body}
</body>
</html>
"#,
        head = fleetlayer_web::HEAD,
        title = esc(title),
    )
}

pub(crate) fn html_page(status: StatusCode, s: String) -> Response {
    (status, Html(s)).into_response()
}

fn not_found_body(what: &str) -> String {
    format!(
        r#"<main class="wrap empty-page"><div class="empty"><h1>Not here</h1><p>{}</p><a class="btn" href="/">All pages</a></div></main>"#,
        esc(what)
    )
}

async fn not_found_any(State(app): Ctx, headers: HeaderMap) -> Response {
    let signed_in = app.auth.viewer(&headers).await.is_some();
    html_page(
        StatusCode::NOT_FOUND,
        layout("Not found · Pages", &[], &not_found_body("There's nothing at this address."), None, signed_in),
    )
}

pub(crate) fn not_found(what: &str) -> Response {
    html_page(StatusCode::NOT_FOUND, layout("Not found · Pages", &[], &not_found_body(what), None, true))
}

// ------------------------------------------------------------ spaces

async fn spaces_page(State(app): Ctx, headers: HeaderMap) -> Response {
    let v = match viewer(&app, &headers, "/").await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let mut rows = vec![];
    for (name, cfg) in &app.spaces {
        match app.auth.may(&v, &format!("page:{name}/*")).await {
            Access::Yes => {}
            Access::No => continue,
            Access::CantTell(_) => return cant_check(),
        }
        rows.push((name.clone(), cfg.clone(), app.cache.list(cfg)));
    }
    let shared = shared_with_me(&app, &v).await;
    if rows.len() == 1 && shared.is_empty() {
        return Redirect::to(&format!("/{}/", rows[0].0)).into_response();
    }
    let heading = if rows.is_empty() && !shared.is_empty() { "Shared with you" } else { "Spaces" };
    let mut body = format!(r#"<main class="wrap"><header class="page-head"><h1>{heading}</h1></header>"#);
    if rows.is_empty() && shared.is_empty() {
        body.push_str(r#"<div class="empty"><h2>Nothing shared with you yet</h2><p>Ask whoever runs this service to share some pages with you.</p></div>"#);
    } else if !rows.is_empty() {
        body.push_str(r#"<ul class="spaces">"#);
        for (name, cfg, pages) in rows.iter() {
            let title = cfg.title.clone().unwrap_or_else(|| name.clone());
            let latest =
                pages.first().map_or("No pages yet".to_string(), |p| format!("Latest {}", pretty_date(&p.date)));
            body.push_str(&format!(
                r#"<li><a class="space-row" href="/{n}/"><span class="space-title">{t}</span><span class="space-meta">{c} · {l}</span></a></li>"#,
                n = esc(name),
                t = esc(&title),
                c = count(pages.len(), "page"),
                l = esc(&latest),
            ));
        }
        body.push_str("</ul>");
    }
    if !shared.is_empty() {
        if !rows.is_empty() {
            body.push_str(r#"<h2 class="section-label">Shared with you</h2>"#);
        }
        body.push_str(r#"<ul class="pages shared-with-you">"#);
        for (space, folder, title, by) in &shared {
            let by = if by.is_empty() { String::new() } else { format!(r#"<span>From {}</span>"#, esc(by)) };
            body.push_str(&format!(
                r#"<li><a class="row" href="/{s}/{f}/"><span class="row-title">{t}</span><span class="row-meta"><span class="mono row-folder">{fe}</span>{by}</span></a></li>"#,
                s = url_seg(space),
                f = url_seg(folder),
                t = esc(title),
                fe = esc(folder),
            ));
        }
        body.push_str("</ul>");
    }
    body.push_str("</main>");
    html_page(StatusCode::OK, layout("Pages", &[], &body, None, true))
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// `2026-11-27` → `27 Nov 2026`.
pub(crate) fn pretty_date(d: &str) -> String {
    let parts: Vec<&str> = d.split('-').collect();
    match parts.as_slice() {
        [y, m, day] => {
            let m: usize = m.parse().unwrap_or(0);
            let day: u32 = day.parse().unwrap_or(0);
            match MONTHS.get(m.wrapping_sub(1)) {
                Some(mon) => format!("{day} {mon} {y}"),
                None => d.to_string(),
            }
        }
        _ => d.to_string(),
    }
}

#[derive(Deserialize)]
struct FragmentQuery {
    fragment: Option<String>,
}

async fn add_slash(UrlPath(space): UrlPath<String>) -> Redirect {
    Redirect::permanent(&format!("/{}/", url_seg(&space)))
}

async fn add_slash_history(UrlPath((space, folder)): UrlPath<(String, String)>) -> Redirect {
    Redirect::permanent(&format!("/_/history/{}/{}/", url_seg(&space), url_seg(&folder)))
}

async fn add_slash2(UrlPath((space, folder)): UrlPath<(String, String)>) -> Redirect {
    Redirect::permanent(&format!("/{}/{}/", url_seg(&space), url_seg(&folder)))
}

/// A path segment, percent-encoded.
pub(crate) fn url_seg(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn space_list_html(name: &str, cfg: &SpaceConfig, pages: &[Summary], shares: Option<&share::Shares>) -> String {
    if pages.is_empty() {
        return format!(
            r#"<div class="empty"><h2>No pages yet</h2><p>A page is a folder here with an <code>index.md</code> or <code>index.html</code> in it. It shows up as soon as it's saved.</p><p class="empty-path mono">{}/&lt;date&gt;-&lt;name&gt;/index.md</p></div>"#,
            esc(name)
        );
    }
    let _ = cfg;
    let mut out = String::new();
    let mut current = String::new();
    for p in pages {
        if p.date != current {
            if !current.is_empty() {
                out.push_str("</ul></section>");
            }
            current = p.date.clone();
            out.push_str(&format!(
                r#"<section class="day"><h2 class="day-label"><time datetime="{d}">{pd}</time></h2><ul class="pages">"#,
                d = esc(&p.date),
                pd = esc(&pretty_date(&p.date)),
            ));
        }
        let summary =
            p.summary.as_deref().map_or(String::new(), |s| format!(r#"<p class="row-summary">{}</p>"#, esc(s)));
        let badge = if p.problems > 0 {
            format!(r#"<span class="badge badge-warn">{}</span>"#, count(p.problems, "problem"))
        } else {
            String::new()
        };
        let kind = if p.kind == Kind::Html { r#"<span class="badge">Mock-up</span>"# } else { "" };
        let shared = if shares.is_some_and(|s| s.for_page(name, &p.folder).is_some()) {
            r#"<span class="badge badge-shared" title="Anyone with the link can see this page">Shared</span>"#
        } else {
            ""
        };
        out.push_str(&format!(
            r#"<li><a class="row" href="/{s}/{f}/"><span class="row-title">{t}</span>{summary}<span class="row-meta"><span class="mono row-folder">{fe}</span>{kind}{shared}{badge}</span></a></li>"#,
            s = url_seg(name),
            f = url_seg(&p.folder),
            t = esc(&p.title),
            fe = esc(&p.folder),
        ));
    }
    out.push_str("</ul></section>");
    out
}

async fn space_page(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath(name): UrlPath<String>,
    Query(q): Query<FragmentQuery>,
) -> Response {
    let v = match viewer(&app, &headers, &format!("/{name}/")).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let cfg = match readable(&app, &v, &name, &format!("page:{name}/*"), "There's no space by that name.").await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let pages = app.cache.list(cfg);
    let app_list = apps::list(&name, cfg);
    let mut list = apps_html(&app, &app_list);
    if !app_list.is_empty() && !pages.is_empty() {
        list.push_str(r#"<h2 class="section-label">Pages</h2>"#);
    }
    if !(pages.is_empty() && !app_list.is_empty()) {
        list.push_str(&space_list_html(&name, cfg, &pages, app.shares.as_deref()));
    }
    if q.fragment.is_some() {
        return Html(list).into_response();
    }
    let title = cfg.title.clone().unwrap_or_else(|| name.clone());
    let mut sub = count(pages.len(), "page");
    if !app_list.is_empty() {
        sub.push_str(&format!(" · {}", count(app_list.len(), "app")));
    }
    let body = format!(
        r#"<main class="wrap"><header class="page-head"><h1>{t}</h1><p class="page-sub">{c}</p></header><div id="content" class="space-list">{list}</div></main>"#,
        t = esc(&title),
        c = esc(&sub),
    );
    let crumbs = [Crumb { label: title.clone(), href: None }];
    html_page(StatusCode::OK, layout(&format!("{title} · Pages"), &crumbs, &body, Some(&name), true))
}

// ------------------------------------------------------------ apps

/// The address of an app, with the pages site's scheme (and port, when it has one).
fn app_url(app: &App, space: &str, name: &str) -> Option<String> {
    let domain = app.apps_domain.as_deref()?;
    Some(format!("{}/", app_origin(app, &apps::host_for(space, name, domain))))
}

fn app_origin(app: &App, host: &str) -> String {
    let base = app.base_url.as_deref().unwrap_or("https://");
    let (scheme, rest) = base.split_once("://").unwrap_or(("https", ""));
    let authority = rest.split('/').next().unwrap_or_default();
    match authority.rsplit_once(':') {
        Some((_, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => {
            format!("{scheme}://{host}:{port}")
        }
        _ => format!("{scheme}://{host}"),
    }
}

/// A space's apps, above its pages. Nothing at all when it has none.
fn apps_html(app: &App, list: &[apps::Info]) -> String {
    if list.is_empty() {
        return String::new();
    }
    let mut out = String::from(r#"<h2 class="section-label">Apps</h2><ul class="apps">"#);
    for a in list {
        let url = app_url(app, &a.space, &a.name);
        let host = url.as_deref().map(|u| u.split("://").nth(1).unwrap_or(u).trim_end_matches('/')).unwrap_or("");
        let problems = if a.problems.is_empty() {
            String::new()
        } else {
            let items: String = a.problems.iter().map(|p| format!("<li>{}</li>", esc(&p.message))).collect();
            format!(r#"<ul class="app-problems">{items}</ul>"#)
        };
        let badge = if a.problems.is_empty() {
            String::new()
        } else {
            format!(r#"<span class="badge badge-warn">{}</span>"#, count(a.problems.len(), "problem"))
        };
        let summary = a
            .manifest
            .description
            .as_deref()
            .map_or(String::new(), |d| format!(r#"<span class="row-summary">{}</span>"#, esc(d)));
        let open = match &url {
            Some(u) => format!(r#"href="{}" target="_blank" rel="noopener""#, esc(u)),
            None => String::new(),
        };
        out.push_str(&format!(
            r#"<li class="app-item"><a class="app-row" {open}><img class="app-icon" src="/_/apps/{s}/{n}/icon" alt="" width="40" height="40"><span class="app-text"><span class="row-title">{t}</span>{summary}<span class="row-meta"><span class="mono row-folder">{h}</span>{badge}</span></span></a>{problems}</li>"#,
            s = url_seg(&a.space),
            n = url_seg(&a.name),
            t = esc(&a.title()),
            h = esc(host),
        ));
    }
    out.push_str("</ul>");
    out
}

async fn app_icon(State(app): Ctx, headers: HeaderMap, UrlPath((space, name)): UrlPath<(String, String)>) -> Response {
    let Some(v) = app.auth.viewer(&headers).await else { return StatusCode::UNAUTHORIZED.into_response() };
    let Ok(cfg) = readable(&app, &v, &space, &format!("app:{space}/{name}"), "").await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(info) = apps::inspect(&space, cfg, &name) else { return StatusCode::NOT_FOUND.into_response() };
    let file = info.manifest.icon.as_deref().and_then(|i| space::resolve(&info.root, i));
    let (kind, body) = match file {
        Some(f) => match tokio::fs::read(&f).await {
            Ok(b) => (content_type(&f), b),
            Err(_) => return StatusCode::NOT_FOUND.into_response(),
        },
        None => ("image/svg+xml", apps::default_icon(&info.title()).into_bytes()),
    };
    let mut res = (StatusCode::OK, body).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(FILE_CSP));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    res
}

#[derive(Deserialize)]
struct AuthorizeQuery {
    app: String,
    state: String,
}

/// The pages site's side of an app's sign-in: the person signs in here, the policy is checked, and the app's own host
/// (worked out from its name) gets a one-time code. Apps from untrusted spaces show a notice first.
async fn authorize(State(app): Ctx, headers: HeaderMap, Query(q): Query<AuthorizeQuery>) -> Response {
    authorize_inner(&app, &headers, q, false).await
}

async fn authorize_confirmed(State(app): Ctx, headers: HeaderMap, Form(q): Form<AuthorizeQuery>) -> Response {
    authorize_inner(&app, &headers, q, true).await
}

async fn authorize_inner(app: &App, headers: &HeaderMap, q: AuthorizeQuery, confirmed: bool) -> Response {
    let here = format!(
        "/_/apps/authorize?app={}&state={}",
        form_urlencoded::byte_serialize(q.app.as_bytes()).collect::<String>(),
        form_urlencoded::byte_serialize(q.state.as_bytes()).collect::<String>(),
    );
    let v = match viewer(app, headers, &here).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some((space, name)) = q.app.split_once('/') else { return not_found("There's no app by that name.") };
    let Some(domain) = app.apps_domain.as_deref() else { return not_found("There's no app by that name.") };
    let cfg = match readable(app, &v, space, &format!("app:{space}/{name}"), "There's no app by that name.").await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Some(info) = apps::inspect(space, cfg, name) else { return not_found("There's no app by that name.") };
    if q.state.len() < 32 || q.state.len() > 128 || !q.state.chars().all(|c| c.is_ascii_alphanumeric()) {
        return not_found("That sign-in link isn't valid: open the app again.");
    }
    if cfg.untrusted && !confirmed {
        let crumbs = [Crumb { label: info.title(), href: None }];
        return html_page(
            StatusCode::OK,
            layout(
                &format!("Open {}? · Pages", info.title()),
                &crumbs,
                &apps::notice_html(&info, &q.state),
                None,
                true,
            ),
        );
    }
    let host = apps::host_for(space, name, domain);
    let code = app.broker.issue(&host, &q.state, v).await;
    Redirect::to(&format!("{}/_fl/callback?code={code}&state={}", app_origin(app, &host), q.state)).into_response()
}

// ------------------------------------------------------------ a page

fn problems_html(r: &Rendered) -> String {
    if r.problems.is_empty() {
        return String::new();
    }
    let mut s = format!(
        r#"<aside class="problems" id="problems" role="note"><p class="problems-title">{} on this page</p><ul>"#,
        if r.problems.len() == 1 { "A problem".to_string() } else { format!("{} problems", r.problems.len()) }
    );
    for p in &r.problems {
        s.push_str(&format!("<li>{}</li>", esc(&p.message)));
    }
    s.push_str("</ul></aside>");
    s
}

/// A page's HTML inside `#content`. `version` changes whenever any file in the page's folder does: a mock-up's frame
/// loads `index.html?v=<version>`, so a live refresh opens it as a new document that fetches its files again.
pub(crate) fn page_content(space: &str, folder: &str, r: &Rendered, date: &str, version: &str) -> String {
    let title = r.title.clone().unwrap_or_else(|| folder.to_string());
    let summary = r.summary.as_deref().map_or(String::new(), |s| format!(r#"<p class="lead">{}</p>"#, esc(s)));
    let meta = format!(
        r#"<p class="meta"><time datetime="{d}">{pd}</time><span aria-hidden="true">·</span><span class="mono">{f}</span></p>"#,
        d = esc(date),
        pd = esc(&pretty_date(date)),
        f = esc(folder),
    );
    match r.kind {
        Kind::Markdown => format!(
            r#"<article class="doc"><header class="doc-head"><h1>{t}</h1>{summary}{meta}</header>{problems}<div class="prose">{body}</div></article>"#,
            t = esc(&title),
            problems = problems_html(r),
            body = r.body,
        ),
        Kind::Html => format!(
            r#"<div class="mock"><header class="doc-head doc-head-mock"><div><h1>{t}</h1>{summary}{meta}</div><a class="btn btn-sm" href="/{s}/{f}/index.html?v={v}" target="_blank" rel="noopener">Open on its own</a></header>{problems}<iframe class="mock-frame" src="/{s}/{f}/index.html?v={v}" title="{t}" sandbox="allow-same-origin allow-popups allow-popups-to-escape-sandbox" referrerpolicy="no-referrer"></iframe></div>"#,
            t = esc(&title),
            s = url_seg(space),
            f = url_seg(folder),
            v = esc(version),
            problems = problems_html(r),
        ),
        Kind::Empty => format!(
            r#"<article class="doc"><header class="doc-head"><h1>{t}</h1>{meta}</header>{problems}</article>"#,
            t = esc(&title),
            problems = problems_html(r),
        ),
    }
}

async fn page_view(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((name, folder)): UrlPath<(String, String)>,
    Query(q): Query<FragmentQuery>,
) -> Response {
    let v = match viewer(&app, &headers, &format!("/{name}/{folder}/")).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let cfg = match readable(&app, &v, &name, &format!("page:{name}/{folder}"), "There's no page by that name.").await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !space::valid_folder(&folder) || !cfg.dir.join(&folder).is_dir() {
        return not_found("There's no page by that name in this space.");
    }
    let mut r = render::page(&cfg.dir, Path::new(&folder));
    let mut chat_attrs = chat_context(&app, &v, &headers, &name, &folder, cfg, &mut r).await;
    chat_attrs.push_str(&share_attrs(&app, &v, &headers, &name, &folder));
    chat_attrs.push_str(&crate::edit::attrs(&app, &v, &headers, &name, &folder, r.kind));
    let date = space::folder_date(&folder).map(str::to_string).unwrap_or_else(|| {
        space::day(
            std::fs::metadata(cfg.dir.join(&folder))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs()),
        )
    });
    let version = if r.kind == Kind::Html {
        let dir = cfg.dir.join(&folder);
        let fp = tokio::task::spawn_blocking(move || space::fingerprint(&dir)).await.unwrap_or_default();
        fp.get(..10).unwrap_or_default().to_string()
    } else {
        String::new()
    };
    let content = page_content(&name, &folder, &r, &date, &version);
    if q.fragment.is_some() {
        return Html(content).into_response();
    }
    let space_title = cfg.title.clone().unwrap_or_else(|| name.clone());
    let title = r.title.clone().unwrap_or_else(|| folder.clone());
    let wide = r.kind == Kind::Html;
    let body = format!(
        r#"<main class="wrap"><div id="content">{content}</div></main><dialog class="lightbox" id="lightbox" aria-label="Image"></dialog>"#
    );
    let crumbs = [
        Crumb { label: space_title, href: Some(format!("/{}/", url_seg(&name))) },
        Crumb { label: title.clone(), href: None },
    ];
    html_page(
        StatusCode::OK,
        layout_full(
            &format!("{title} · Pages"),
            &crumbs,
            &body,
            Some(&format!("{name}/{folder}")),
            true,
            wide,
            &chat_attrs,
        ),
    )
}

// ------------------------------------------------------------ chat

/// The chat's attributes on `<body>` when the viewer may chat with the page's session (the page's script builds the
/// chat from them), and a problem on the page when it names a session that can't write it.
async fn chat_context(
    app: &App,
    v: &Viewer,
    headers: &HeaderMap,
    space: &str,
    folder: &str,
    cfg: &SpaceConfig,
    r: &mut Rendered,
) -> String {
    let (Some(chat), Some(person)) = (&app.chat, &v.person) else { return String::new() };
    // No chat, on purpose: nothing to say about it.
    if r.front.chat_off {
        return String::new();
    }
    let Some(s) = chat.claimed(space, folder, &r.front) else {
        let problem = match (r.front.session.is_some(), r.kind) {
            (true, _) => "The frontmatter's session isn't <tab>@<node>, so this page has no chat.",
            (false, render::Kind::Html) => {
                "Nobody can chat about this page: name the session that made it, with <meta name=\"fleetlayer-session\" content=\"<tab>@<node>\">."
            }
            (false, render::Kind::Markdown) => {
                "Nobody can chat about this page: name the session that made it, with session: <tab>@<node> in the frontmatter."
            }
            (false, render::Kind::Empty) => return String::new(),
        };
        r.problems.push(render::Problem::new(problem));
        return String::new();
    };
    match chat.believed(&app.auth, cfg, space, folder, &s).await {
        Ok(true) => {}
        Ok(false) => {
            r.problems.push(render::Problem::new(format!(
                "The page names {}, which its chat may not speak to (only the session that pushed it, one the space lists, \
                 or one the policy lets write it), so this page has no chat.",
                s.address
            )));
            return String::new();
        }
        Err(e) => {
            tracing::warn!(session = %s.address, "checking a page's session: {e}");
            return String::new();
        }
    }
    // Anyone who reads the page sees its chat and can tag people in it; asking the agent is checked when they send
    // (`canAsk` in the chat's state).
    let Some(sid) = auth::session_id(headers) else { return String::new() };
    let quotes = r.kind == Kind::Markdown;
    format!(
        r#" data-chat="{}/{}" data-chat-session="{}" data-chat-token="{}" data-chat-me="{}"{}"#,
        esc(space),
        esc(folder),
        esc(&s.address),
        chat_token(&sid),
        esc(&person.handle.as_ref().map_or_else(|| person.sub.clone(), |h| format!("person:{h}"))),
        if quotes { r#" data-chat-quotes="1""# } else { "" }
    )
}

/// The token a page's script sends with chat requests: from the sign-in's cookie, which no other site can read. An app
/// on a sibling subdomain is the same "site" to the browser, so SameSite alone wouldn't stop it posting.
pub(crate) fn chat_token(sid: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(&Sha256::digest(format!("fleetlayer-pages-chat:{sid}").as_bytes())[..16])
}

/// A chat request's origin and token are this site's own.
fn same_site_request(app: &App, headers: &HeaderMap) -> bool {
    same_site_with(app, headers, "x-pages-chat", chat_token)
}

/// A request's origin is this site's own, and header `name` carries `token(<session ID>)`.
pub(crate) fn same_site_with(app: &App, headers: &HeaderMap, name: &str, token: fn(&str) -> String) -> bool {
    let Some(sid) = auth::session_id(headers) else { return false };
    let token_ok = headers.get(name).and_then(|v| v.to_str().ok()).is_some_and(|t| {
        let want = token(&sid);
        t.len() == want.len() && t.bytes().zip(want.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
    });
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let origin_ok = match (&app.base_url, origin) {
        (Some(base), Some(o)) => {
            let own = base.split('/').take(3).collect::<Vec<_>>().join("/");
            o == own
        }
        (None, Some(o)) => {
            let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or_default();
            o.split_once("://").is_some_and(|(_, h)| h == host)
        }
        _ => false,
    };
    token_ok && origin_ok
}

pub(crate) fn json_error(status: StatusCode, msg: &str) -> Response {
    (status, axum::Json(serde_json::json!({ "error": msg }))).into_response()
}

/// Everything a chat request needs, once the viewer may chat with this page's session.
struct ChatGate<'a> {
    chat: Arc<chat::Chat>,
    person: auth::Person,
    session: chat::PageSession,
    cfg: &'a SpaceConfig,
    rendered: Rendered,
    /// They may ask the page's agent (`attach` on its session, or a `chat` share). Reading the chat and tagging
    /// people need only reading the page.
    can_ask: bool,
}

/// The refusal for asking the agent without being allowed to.
fn cant_ask() -> Response {
    json_error(StatusCode::FORBIDDEN, "you may not talk to this page's session: tag a person with @handle instead")
}

#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
async fn chat_gate<'a>(
    app: &'a App,
    headers: &HeaderMap,
    space: &str,
    folder: &str,
    posting: bool,
) -> Result<ChatGate<'a>, Response> {
    let Some(chat) = app.chat.clone() else { return Err(json_error(StatusCode::NOT_FOUND, "chat isn't set up here")) };
    let Some(v) = app.auth.viewer(headers).await else {
        return Err(json_error(StatusCode::UNAUTHORIZED, "sign in again"));
    };
    let Some(person) = v.person.clone() else {
        return Err(json_error(StatusCode::FORBIDDEN, "chat needs you signed in as yourself, not with the login key"));
    };
    if posting && !same_site_request(app, headers) {
        return Err(json_error(StatusCode::FORBIDDEN, "this request didn't come from the page"));
    }
    let Some(cfg) = app.spaces.get(space) else { return Err(json_error(StatusCode::NOT_FOUND, "no such page")) };
    match app.auth.may(&v, &format!("page:{space}/{folder}")).await {
        Access::Yes => {}
        Access::No => return Err(json_error(StatusCode::NOT_FOUND, "no such page")),
        Access::CantTell(_) => {
            return Err(json_error(StatusCode::SERVICE_UNAVAILABLE, "your access can't be checked right now"));
        }
    }
    if !space::valid_folder(folder) || !cfg.dir.join(folder).is_dir() {
        return Err(json_error(StatusCode::NOT_FOUND, "no such page"));
    }
    let rendered = render::page(&cfg.dir, Path::new(folder));
    if rendered.front.chat_off {
        return Err(json_error(StatusCode::NOT_FOUND, "this page has no chat"));
    }
    let Some(session) = chat.claimed(space, folder, &rendered.front) else {
        return Err(json_error(StatusCode::NOT_FOUND, "this page has no chat"));
    };
    let ok = chat.believed(&app.auth, cfg, space, folder, &session).await.map_err(|e| {
        tracing::warn!("checking a page's session: {e}");
        json_error(StatusCode::SERVICE_UNAVAILABLE, "access can't be checked right now")
    })?;
    if !ok {
        return Err(json_error(StatusCode::NOT_FOUND, "this page has no chat"));
    }
    let can_ask = match chat.may_attach(&app.auth, &person, &session.address).await {
        Ok(true) => true,
        // Someone the page was shared with may ask its agent when the sharer let them (a `chat` share): the control
        // plane checks it again when it's said.
        Ok(false) => chat.chat_shared(&person, space, folder, &session.address).await,
        Err(_) => return Err(json_error(StatusCode::SERVICE_UNAVAILABLE, "access can't be checked right now")),
    };
    Ok(ChatGate { chat, person, session, cfg, rendered, can_ask })
}

/// Whether a reader who may not ask the page's agent sees a message: one they wrote, or one addressed to them.
fn seen_by_reader(m: &chat::Message, p: &auth::Person) -> bool {
    let me = p.handle.as_ref().map_or_else(|| p.sub.clone(), |h| format!("person:{h}"));
    m.from == me || p.handle.as_ref().is_some_and(|h| m.to_people.iter().any(|t| t == h))
}

fn chat_state(g: &ChatGate, space: &str, folder: &str) -> serde_json::Value {
    let seen = g.chat.seen(&g.session.address);
    // Only a session ID seen at this address (in the fleet or its status events), never one a page names.
    let id = g.chat.last_id(&g.session.address);
    let offline = seen.as_ref().is_none_or(|s| s.status == "gone");
    let takes = chat::takes(seen.as_ref().and_then(|s| s.say.as_ref()));
    serde_json::json!({
        "session": g.session.address,
        "status": seen.as_ref().map(|s| s.status.clone()).unwrap_or_else(|| "gone".into()),
        "since": seen.as_ref().and_then(|s| s.since.clone()),
        "canResume": offline && id.is_some() && g.can_ask,
        "canAsk": g.can_ask,
        "maxText": chat::MAX_TEXT,
        // What can go with a message (pictures, files), so the page offers only that.
        "takes": {"pictures": takes.0, "files": takes.1},
        // Someone who may only read the page sees what they wrote and what was addressed to them, never the page's
        // conversation with its agent or what's between other people.
        "messages": g.chat.history(space, folder).iter().filter(|m| g.can_ask || seen_by_reader(m, &g.person)).map(|m| {
            let mut v = m.shown();
            if m.state.is_none() {
                v["html"] = serde_json::json!(render::chat_html(&m.text));
            }
            v
        }).collect::<Vec<_>>(),
    })
}

async fn chat_get(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
) -> Response {
    match chat_gate(&app, &headers, &space, &folder, false).await {
        Ok(g) => {
            let mut v = chat_state(&g, &space, &folder);
            v["cuts"] = crate::cut::cuts(&app, &space, &folder, &g.chat.history(&space, &folder)).await;
            axum::Json(v).into_response()
        }
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct QuoteIn {
    /// The block's `data-src` (`<start>-<end>`).
    src: String,
    text: String,
    #[serde(default)]
    offset: Option<usize>,
}

#[derive(Deserialize)]
struct ChatIn {
    #[serde(default)]
    text: String,
    #[serde(default)]
    quote: Option<QuoteIn>,
    /// Pictures, shrunk in the browser to a JPEG (which leaves their metadata behind): `[{data}]`, base64.
    #[serde(default)]
    images: Vec<PictureIn>,
    /// Files of any kind: `[{name, data}]`, base64.
    #[serde(default)]
    files: Vec<FileIn>,
    /// A review of one of the page's audio or video files; its marked frames are the pictures, in order.
    #[serde(default)]
    review: Option<crate::review::Review>,
}

#[derive(Deserialize)]
struct PictureIn {
    data: String,
}

#[derive(Deserialize)]
struct FileIn {
    name: String,
    data: String,
}

/// The most a chat message's request may be: its attachments as base64 (8 MB of bytes) and its words.
const CHAT_BODY_MAX: usize = 12 << 20;

/// A message's pictures' bytes, and its files' names and bytes.
type Decoded = (Vec<Vec<u8>>, Vec<(String, Vec<u8>)>);

/// The attachments' bytes, or why they didn't arrive.
fn decoded(m: &mut ChatIn) -> Result<Decoded, String> {
    use base64::Engine as _;
    let b64 = |d: &str| base64::engine::general_purpose::STANDARD.decode(d.as_bytes());
    let pictures = std::mem::take(&mut m.images)
        .into_iter()
        .map(|p| b64(&p.data).map_err(|_| "A picture didn't arrive whole: add it again.".to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let files = std::mem::take(&mut m.files)
        .into_iter()
        .map(|f| match b64(&f.data) {
            Ok(d) => Ok((f.name, d)),
            Err(_) => {
                Err(format!("{} didn't arrive whole: add it again.", f.name.chars().take(60).collect::<String>()))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((pictures, files))
}

async fn chat_post(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
    axum::Json(mut m): axum::Json<ChatIn>,
) -> Response {
    let g = match chat_gate(&app, &headers, &space, &folder, true).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let (pictures, files) = match decoded(&mut m) {
        Ok(x) => x,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, &e),
    };
    let attaching = !(pictures.is_empty() && files.is_empty());
    let text = m.text.trim().to_string();
    if let Some(r) = &m.review
        && let Err(e) =
            crate::review::check_file(&g.cfg.dir, &folder, r, m.quote.is_some(), pictures.len(), files.len())
    {
        return json_error(StatusCode::BAD_REQUEST, &e);
    }
    if let Some(r) = &mut m.review {
        let cut = crate::cut::current(&app, &space, &folder, &g.cfg.dir, &r.file).await;
        crate::review::stamp(r, cut);
    }
    if (text.is_empty() && !attaching && m.review.is_none()) || text.chars().count() > chat::MAX_TEXT {
        return json_error(
            StatusCode::BAD_REQUEST,
            &format!("a message is 1 to {} characters", chat::thousands(chat::MAX_TEXT)),
        );
    }
    if text.starts_with('/') || text.starts_with('!') {
        // The line said starts with the page's name, so a command can't run; still, it isn't a chat message.
        return json_error(StatusCode::BAD_REQUEST, "a message can't start with / or !");
    }
    // A message that starts with @handles is for those people: kept here and told to them, never said to the agent,
    // so reading the page is enough to send it.
    let to_people = chat::leading_mentions(&text);
    if to_people.is_empty() && !g.can_ask {
        return cant_ask();
    }
    if m.review.is_some() && !to_people.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "A review goes to the page's agent: send it without @names.");
    }
    if attaching && !to_people.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Pictures and files go to the page's agent: send them without @names.",
        );
    }
    // Checked against what the session takes now; the control plane and its node check them again.
    let uploads = if attaching {
        let say = g.chat.seen(&g.session.address).and_then(|s| s.say);
        match chat::check_uploads(say.as_ref(), pictures, files) {
            Ok(u) => u,
            Err(e) => return json_error(StatusCode::BAD_REQUEST, &e),
        }
    } else {
        vec![]
    };
    let quote = match m.quote {
        None => None,
        Some(q) => {
            if g.rendered.kind != Kind::Markdown {
                return json_error(StatusCode::BAD_REQUEST, "quotes work on Markdown pages only");
            }
            let qt = q.text.trim();
            if qt.is_empty() || qt.chars().count() > chat::MAX_TEXT {
                return json_error(StatusCode::BAD_REQUEST, "select less text to quote");
            }
            let src =
                space::read_beneath(&g.cfg.dir, &format!("{folder}/index.md"), render::MAX_SOURCE).unwrap_or_default();
            let span = q.src.split_once('-').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
            let Some(at) = span.and_then(|(a, b)| render::locate(&src, a, b, qt, q.offset)) else {
                return json_error(StatusCode::CONFLICT, "The page changed since you selected that: select it again.");
            };
            let lines = if at.first_line == at.last_line {
                at.first_line.to_string()
            } else {
                format!("{}-{}", at.first_line, at.last_line)
            };
            Some(chat::Quote {
                text: qt.to_string(),
                file: "index.md".into(),
                lines,
                heading: at.heading,
                exact: at.exact,
            })
        }
    };
    let from = match &g.person.handle {
        Some(h) => format!("person:{h}"),
        None => g.person.sub.clone(),
    };
    let page = format!("page:{space}/{folder}");
    let link = app.base_url.as_ref().map(|b| format!("{b}/{space}/{folder}/"));
    if !to_people.is_empty() {
        let told = g.chat.tell(&g.person.sub, None, &to_people, &page, &text, link).await;
        return match g.chat.note(&space, &folder, from, text, quote, to_people, Some(told)).await {
            Ok(msg) => axum::Json(serde_json::json!({ "message": msg.shown() })).into_response(),
            Err(e) => json_error(StatusCode::BAD_REQUEST, &e),
        };
    }
    // Someone mentioned further in: the agent gets the message as always, and they're told too.
    let others = chat::all_mentions(&text);
    // The page's words are outside data when its space's agent, or whoever pushed it, reads outside input.
    let untrusted = g.cfg.untrusted || g.session.pusher_untrusted;
    match g
        .chat
        .send(
            &space,
            &folder,
            from,
            g.person.sub.clone(),
            g.person.tenant.clone(),
            &g.session,
            text.clone(),
            match (quote, m.review) {
                (_, Some(r)) => chat::About::Review(r),
                (Some(q), None) => chat::About::Quote(q),
                (None, None) => chat::About::Page,
            },
            untrusted,
            uploads,
        )
        .await
    {
        Ok(msg) => {
            let mut out = serde_json::json!({ "message": msg.shown() });
            if !others.is_empty() {
                out["told"] = g.chat.tell(&g.person.sub, None, &others, &page, &text, link).await;
            }
            axum::Json(out).into_response()
        }
        Err(e) => json_error(StatusCode::BAD_REQUEST, &e),
    }
}

async fn chat_resume(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
) -> Response {
    let g = match chat_gate(&app, &headers, &space, &folder, true).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    if !g.can_ask {
        return cant_ask();
    }
    if g.chat.seen(&g.session.address).is_some_and(|s| s.status != "gone") {
        return json_error(StatusCode::CONFLICT, "it's running already");
    }
    let Some(id) = g.chat.last_id(&g.session.address) else {
        return json_error(StatusCode::CONFLICT, "this session's ID isn't known, so it can't be resumed from here");
    };
    match g.chat.control.resume(&g.person.sub, &g.session.node, &id).await {
        Ok(_) => {
            g.chat.saw(
                &g.session.address,
                chat::Seen { status: "unknown".into(), session_id: Some(id), since: Some(chat::now()), say: None },
            );
            axum::Json(serde_json::json!({})).into_response()
        }
        Err(e) => json_error(StatusCode::BAD_GATEWAY, &e),
    }
}

/// The Stop button: interrupts the page's session as the person, as their Esc in it would (`POST
/// /v1/sessions/interrupt`, checked as their `attach`), and sends what's waiting for it as soon as it's idle.
async fn chat_stop(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
) -> Response {
    let g = match chat_gate(&app, &headers, &space, &folder, true).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    if !g.can_ask {
        return cant_ask();
    }
    match g.chat.control.interrupt(&g.person.sub, &g.session.address, &format!("page:{space}/{folder}")).await {
        Ok(v) => {
            g.chat.stopped(&g.session.address);
            axum::Json(serde_json::json!({ "done": v["done"] })).into_response()
        }
        Err((409, e)) => json_error(StatusCode::CONFLICT, &e),
        Err((403, e)) => json_error(StatusCode::FORBIDDEN, &e),
        Err((429, e)) => json_error(StatusCode::TOO_MANY_REQUESTS, &e),
        Err((_, e)) => json_error(StatusCode::BAD_GATEWAY, &e),
    }
}

async fn chat_events(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
) -> Response {
    let g = match chat_gate(&app, &headers, &space, &folder, false).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let page = format!("{space}/{folder}");
    let session = format!("@{}", g.session.address);
    let rx = g.chat.updates.subscribe();
    // Every event carries data: a browser never dispatches one whose data is empty, so a chat whose `ready` had none
    // never loaded its messages, and never showed a reply as it came (sc-10566).
    let stream = futures::stream::unfold((rx, true), move |(mut rx, first)| {
        let (page, session) = (page.clone(), session.clone());
        async move {
            if first {
                return Some((Ok::<_, Infallible>(Event::default().event("ready").data("ready")), (rx, false)));
            }
            loop {
                match rx.recv().await {
                    Ok(k) if k == page || k == session => {
                        return Some((Ok(Event::default().event("chat").data("chat")), (rx, false)));
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        return Some((Ok(Event::default().event("chat").data("chat")), (rx, false)));
                    }
                    Err(_) => return None,
                }
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))).into_response()
}

/// A session's reply or history read, already allowed by the control plane (`_fleetlayer.dev/pages/chat`).
pub async fn agent_chat(
    app: &App,
    req: fleetlayer_protocol::link::PagesChatServe,
) -> Result<serde_json::Value, fleetlayer_protocol::rpc::RpcError> {
    use fleetlayer_protocol::rpc::RpcError;
    let chat = app.chat.as_ref().ok_or_else(|| RpcError::refused("chat isn't set up on this pages service"))?;
    let cfg = app.spaces.get(&req.space).ok_or_else(|| RpcError::not_here(format!("no space {}", req.space)))?;
    if !space::valid_folder(&req.folder) || !cfg.dir.join(&req.folder).is_dir() {
        return Err(RpcError::not_here(format!("no page {}/{}", req.space, req.folder)));
    }
    let rendered = render::page(&cfg.dir, Path::new(&req.folder));
    if rendered.front.chat_off {
        return Err(RpcError::refused(format!("{}/{} has no chat (chat: off)", req.space, req.folder)));
    }
    let session = chat.claimed(&req.space, &req.folder, &rendered.front);
    match req.text {
        Some(text) => {
            let done = chat
                .reply(&req.space, &req.folder, &req.caller, &text, req.done.as_ref(), session.as_ref(), req.untrusted)
                .await
                .map_err(RpcError::invalid_params)?;
            // An agent that mentions a person (`@nathan, it's ready`) tells them, as this service relaying it.
            let mentioned = chat::all_mentions(&text);
            let told = if mentioned.is_empty() || req.untrusted {
                serde_json::Value::Null
            } else {
                let page = format!("page:{}/{}", req.space, req.folder);
                let link = app.base_url.as_ref().map(|b| format!("{b}/{}/{}/", req.space, req.folder));
                chat.tell("", Some(&req.caller), &mentioned, &page, &text, link).await
            };
            Ok(serde_json::json!({ "posted": true, "told": told, "done": done }))
        }
        // Messages between people are counted, never shown to an agent.
        None => Ok(serde_json::json!({
            "session": session.map(|s| s.address),
            "messages": chat.history(&req.space, &req.folder).iter().map(chat::Message::shown_to_agent).collect::<Vec<_>>(),
        })),
    }
}

// ------------------------------------------------------------ sharing

/// The Share button's attributes on `<body>`: for a person signed in through Fleetlayer, where sharing with people
/// (`control:`) or with a link (`public:`) is set up. Whether they may share is asked when they open the pane, so a
/// page view costs no access check.
fn share_attrs(app: &App, v: &Viewer, headers: &HeaderMap, space: &str, folder: &str) -> String {
    if v.person.is_none() || (app.shares.is_none() && app.chat.is_none()) {
        return String::new();
    }
    let Some(sid) = auth::session_id(headers) else { return String::new() };
    let shared = app.shares.as_ref().is_some_and(|s| s.for_page(space, folder).is_some());
    format!(
        r#" data-share="{}/{}" data-share-token="{}"{}{}{}"#,
        esc(space),
        esc(folder),
        share_token(&sid),
        if app.shares.is_some() { r#" data-share-link="1""# } else { "" },
        if app.chat.is_some() { r#" data-share-people="1""# } else { "" },
        if shared { r#" data-shared="1""# } else { "" }
    )
}

/// The token the Share pane sends with its requests (see `chat_token`).
fn share_token(sid: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(&Sha256::digest(format!("fleetlayer-pages-share:{sid}").as_bytes())[..16])
}

fn who(p: &auth::Person) -> String {
    p.handle.as_ref().map_or_else(|| p.sub.clone(), |h| format!("person:{h}"))
}

fn sharer(p: &auth::Person) -> share::Sharer {
    share::Sharer { by: who(p), sub: p.sub.clone(), tenant: p.tenant.clone() }
}

/// Whether the person may share the page: `share` on it. Only a person reaches this (an agent never signs in to
/// pages), and `peek` only looks; otherwise the decision, with `why`, goes in the control plane's audit log.
async fn may_share(
    app: &App,
    p: &auth::Person,
    space: &str,
    folder: &str,
    why: Option<String>,
) -> Result<fleetlayer_protocol::link::AccessDecision, String> {
    app.auth
        .ask(fleetlayer_protocol::link::AccessCheck {
            tenant: p.tenant.clone(),
            who: p.sub.clone(),
            can: "share".into(),
            to: format!("page:{space}/{folder}"),
            peek: why.is_none(),
            why,
        })
        .await
}

/// The sharing store and the person, once they may read the page; a POST must also come from the page itself.
#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
async fn share_gate(
    app: &App,
    headers: &HeaderMap,
    space: &str,
    folder: &str,
    posting: bool,
) -> Result<(Arc<share::Shares>, auth::Person), Response> {
    let Some(shares) = app.shares.clone() else {
        return Err(json_error(StatusCode::NOT_FOUND, "sharing isn't set up here"));
    };
    Ok((shares, person_gate(app, headers, space, folder, posting).await?))
}

/// The person, once they may read the page, signed in as themselves; a POST must also come from the page itself.
#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
async fn person_gate(
    app: &App,
    headers: &HeaderMap,
    space: &str,
    folder: &str,
    posting: bool,
) -> Result<auth::Person, Response> {
    let Some(v) = app.auth.viewer(headers).await else {
        return Err(json_error(StatusCode::UNAUTHORIZED, "sign in again"));
    };
    let Some(person) = v.person.clone() else {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "sharing needs you signed in as yourself, not with the login key",
        ));
    };
    if posting && !same_site_with(app, headers, "x-pages-share", share_token) {
        return Err(json_error(StatusCode::FORBIDDEN, "this request didn't come from the page"));
    }
    if !app.spaces.contains_key(space) || !space::valid_folder(folder) {
        return Err(json_error(StatusCode::NOT_FOUND, "no such page"));
    }
    match app.auth.may(&v, &format!("page:{space}/{folder}")).await {
        Access::Yes => {}
        Access::No => return Err(json_error(StatusCode::NOT_FOUND, "no such page")),
        Access::CantTell(_) => {
            return Err(json_error(StatusCode::SERVICE_UNAVAILABLE, "your access can't be checked right now"));
        }
    }
    if !app.spaces[space].dir.join(folder).is_dir() {
        return Err(json_error(StatusCode::NOT_FOUND, "no such page"));
    }
    Ok(person)
}

/// Run every minute: stops links whose page folder is gone (from a space that's there) and links whose sharer may no
/// longer change the page, so a link never outlives the right that made it. A check that can't be made, or an answer
/// that waits on an approval, keeps the link.
pub async fn check_shares(app: &App) {
    check_people_shares(app).await;
    let Some(shares) = &app.shares else { return };
    let mut gone = std::collections::BTreeSet::new();
    let mut lost = std::collections::BTreeSet::new();
    for s in shares.all() {
        let Some(cfg) = app.spaces.get(&s.space) else { continue };
        if space::check(&s.space, cfg).is_ok()
            && std::fs::symlink_metadata(cfg.dir.join(&s.folder))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            gone.insert(s.id.clone());
            continue;
        }
        let ask = fleetlayer_protocol::link::AccessCheck {
            tenant: s.tenant.clone(),
            who: s.sub.clone(),
            can: "share".into(),
            to: format!("page:{}/{}", s.space, s.folder),
            peek: true,
            why: None,
        };
        // Only a definite no: an approval that's waiting, has lapsed or was never asked for (a peek can't tell those
        // from a no with approvals on) keeps the link.
        if let Ok(d) = app.auth.ask(ask).await
            && (d.refused.is_some() || (!d.allowed && d.pending.is_none() && !d.not_asked))
        {
            lost.insert(s.id.clone());
        }
    }
    for (ids, why) in [(&gone, "the page's folder is gone"), (&lost, "its sharer may no longer share the page")] {
        if ids.is_empty() {
            continue;
        }
        if let Err(e) = shares.prune(why, |s| !ids.contains(&s.id)) {
            tracing::error!("stopping links ({why}): {e:#}");
        }
    }
}

/// Ends the shares with people of pages whose folder is gone (from a space that's there), as the service itself, so a
/// folder made again under the same name never opens to whoever the old one was shared with. Every minute, with the
/// link check; a control plane that can't be asked is tried again next time. It also tells the control plane this
/// service's address (`base`), for the links in what people are told.
async fn check_people_shares(app: &App) {
    let Some(chat) = &app.chat else { return };
    let spaces: Vec<&str> = app.spaces.keys().map(String::as_str).collect();
    let mut path = format!("/v1/shares/hosted?spaces={}", spaces.join(","));
    // Its address, so the control plane can link to a page in what it tells the person it was shared with.
    if let Some(base) = &app.base_url {
        path.push_str("&base=");
        path.extend(form_urlencoded::byte_serialize(base.as_bytes()));
    }
    if let Ok(v) = chat.control.get_as(&path, "").await {
        let list = v["shares"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| Some((s["id"].as_str()?.to_string(), s["to"].as_str()?.to_string())))
            .collect();
        *chat.hosted.lock().unwrap_or_else(|e| e.into_inner()) = list;
    }
    sweep_gone_shares(app).await;
}

/// Ends the shares with people of pages whose folder is gone, from the list [`check_people_shares`] keeps: run every
/// few seconds, so a folder made again under the same name is never opened to whoever the old one was shared with.
pub async fn sweep_gone_shares(app: &App) {
    let Some(chat) = &app.chat else { return };
    let list = chat.hosted.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for (id, to) in list {
        let Some((space, folder)) = to.strip_prefix("page:").and_then(|t| t.split_once('/')) else { continue };
        let Some(cfg) = app.spaces.get(space) else { continue };
        let gone = space::check(space, cfg).is_ok()
            && std::fs::symlink_metadata(cfg.dir.join(folder)).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        if !gone {
            continue;
        }
        app.auth.forget(&to).await;
        match chat.control.post_as(&format!("/v1/shares/{id}/end"), "", &serde_json::json!({})).await {
            Ok(_) => tracing::info!("ended share {id} of {to}: its folder is gone"),
            Err((status, e)) => {
                tracing::warn!("ending share {id} of {to} ({status}): {e}");
                continue;
            }
        }
        chat.hosted.lock().unwrap_or_else(|e| e.into_inner()).retain(|(i, _)| *i != id);
    }
}

fn share_json(s: Option<&share::Share>) -> serde_json::Value {
    let ts = |t: i64| jiff::Timestamp::from_second(t).ok().map(|t| t.to_string());
    match s {
        Some(s) => serde_json::json!({
            "shared": true,
            "by": s.by,
            "at": ts(s.at),
            "expires": s.expires.and_then(ts),
        }),
        None => serde_json::json!({ "shared": false }),
    }
}

async fn share_get(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
) -> Response {
    let person = match person_gate(&app, &headers, &space, &folder, false).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let mut out = serde_json::json!({ "shared": false, "canShare": false });
    if let Some(shares) = &app.shares {
        let current = shares.for_page(&space, &folder);
        out = share_json(current.as_ref());
        out["mine"] = serde_json::json!(current.is_some_and(|s| s.sub == person.sub));
        match may_share(&app, &person, &space, &folder, None).await {
            Ok(d) => out["canShare"] = serde_json::json!(d.allowed),
            Err(e) => {
                tracing::warn!(who = %person.sub, "checking whether they may share {space}/{folder}: {e}");
                out["canShare"] = serde_json::json!(false);
                out["error"] = serde_json::json!("Your access can't be checked right now.");
            }
        }
    }
    out["link"] = serde_json::json!(app.shares.is_some());
    // A space whose agent reads outside input: its pages may carry text strangers wrote.
    out["untrusted"] = serde_json::json!(app.spaces[&space].untrusted);
    out["maxDays"] = serde_json::json!(share::MAX_DAYS);
    if let Some(chat) = &app.chat {
        out["people"] = people_state(&chat.control, &person, &space, &folder).await;
    }
    axum::Json(out).into_response()
}

// ------------------------------------------------------------ sharing with people

/// `page:<space>/<folder>`, as a query value.
pub(crate) fn page_query(space: &str, folder: &str) -> String {
    form_urlencoded::byte_serialize(format!("page:{space}/{folder}").as_bytes()).collect()
}

/// A share from the control plane, as the pane shows it.
fn person_share_json(s: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "id": s["id"],
        "handle": s["with"]["handle"],
        "name": s["with"]["name"],
        "by": s["by"].as_str().map(|b| b.strip_prefix("person:").unwrap_or(b)),
        "at": s["at"],
        "until": s["until"],
        "chat": s["chat"].as_bool().unwrap_or(false),
        "edit": s["edit"].as_bool().unwrap_or(false),
    })
}

/// The people a page is shared with, and whether the person may share it: the People section's state.
async fn people_state(control: &chat::Control, person: &auth::Person, space: &str, folder: &str) -> serde_json::Value {
    match control.get_as(&format!("/v1/shares?to={}", page_query(space, folder)), &person.sub).await {
        Ok(v) => serde_json::json!({
            "shares": v["shares"].as_array().map(|a| a.iter().map(person_share_json).collect::<Vec<_>>()).unwrap_or_default(),
            "mayShare": v["may_share"].as_bool().unwrap_or(false),
        }),
        Err((status, e)) => {
            tracing::warn!(who = %person.sub, "reading who {space}/{folder} is shared with ({status}): {e}");
            serde_json::json!({ "shares": [], "mayShare": false, "error": "Who it's shared with can't be read right now." })
        }
    }
}

/// An error from the control plane, for the pane: its reason when it refused, a plain line when it didn't answer.
fn control_error(status: u16, e: &str) -> Response {
    match status {
        0 | 500..=599 => {
            json_error(StatusCode::SERVICE_UNAVAILABLE, "Fleetlayer didn't answer. Try again in a minute.")
        }
        400..=499 if !e.is_empty() => json_error(StatusCode::FORBIDDEN, e),
        _ => json_error(StatusCode::FORBIDDEN, "That didn't work. Try again."),
    }
}

/// A handle as people type it: `david` or `person:david`.
fn handle_of(s: &str) -> Option<String> {
    let h = s.trim().trim_start_matches('@');
    let h = h.strip_prefix("person:").unwrap_or(h);
    (!h.is_empty() && h.len() <= 64 && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .then(|| h.to_ascii_lowercase())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PersonShareIn {
    /// Their handle.
    with: String,
    /// Days until the share ends; never when absent.
    #[serde(default)]
    days: Option<u32>,
    /// They may also ask the page's agent for changes through its chat.
    #[serde(default)]
    chat: bool,
    /// They may also change the page themselves, from the browser (`write` on it, sc-8878).
    #[serde(default)]
    edit: bool,
}

/// The control plane, when sharing with people is set up (`control:`).
#[allow(
    clippy::result_large_err,
    reason = "an axum Response as the error, built once per request and returned at once, never stored"
)]
fn people_control(app: &App) -> Result<&chat::Control, Response> {
    app.chat
        .as_ref()
        .map(|c| &c.control)
        .ok_or_else(|| json_error(StatusCode::NOT_FOUND, "sharing with people isn't set up here"))
}

/// Shares the page with a person, as the signed-in person: the control plane decides (`share` on the page) and
/// records it.
async fn people_add(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
    axum::Json(m): axum::Json<PersonShareIn>,
) -> Response {
    let control = match people_control(&app) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let person = match person_gate(&app, &headers, &space, &folder, true).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let Some(with) = handle_of(&m.with) else {
        return json_error(StatusCode::BAD_REQUEST, "Type the person's handle, such as david.");
    };
    if m.days.is_some_and(|d| d == 0 || d > share::MAX_DAYS) {
        return json_error(StatusCode::BAD_REQUEST, &format!("an expiry is 1 to {} days", share::MAX_DAYS));
    }
    let page = app.spaces.get(&space).map(|cfg| render::page(&cfg.dir, Path::new(&folder)));
    let mut body = serde_json::json!({
        "to": format!("page:{space}/{folder}"),
        "with": with,
        "why": format!("Share {space}/{folder} with {with}"),
        "chat": m.chat,
        "edit": m.edit,
        // For what the person is told: "Nathan shared “QA results” with you".
        "title": page.as_ref().and_then(|p| p.title.clone()),
    });
    // A chat share is for this page's agent, the session it names now.
    if m.chat {
        let session = page.as_ref().and_then(|p| {
            let front = &p.front;
            if front.chat_off { None } else { app.chat.as_ref().and_then(|c| c.claimed(&space, &folder, front)) }
        });
        match session {
            Some(s) => body["session"] = serde_json::json!(s.address),
            None => return json_error(StatusCode::BAD_REQUEST, "this page has no agent to ask"),
        }
    }
    if let Some(d) = m.days {
        let until = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(i64::from(d) * 86_400);
        body["until"] = serde_json::json!(until.to_string());
    }
    match control.post_as("/v1/shares", &person.sub, &body).await {
        Ok(v) => {
            let mut out = serde_json::json!({ "people": people_state(control, &person, &space, &folder).await });
            if let Some(id) = v["pending"].as_str() {
                out["pending"] = serde_json::json!(id);
                out["message"] = serde_json::json!(v["reason"].as_str().unwrap_or("It waits for approval."));
            } else {
                out["added"] = person_share_json(&v["share"]);
                if let (Some(id), Some(chat)) = (v["share"]["id"].as_str(), app.chat.as_ref()) {
                    chat.hosted
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((id.to_string(), format!("page:{space}/{folder}")));
                }
            }
            axum::Json(out).into_response()
        }
        Err((status, e)) => {
            tracing::info!(who = %person.sub, "sharing {space}/{folder} with {with} ({status}): {e}");
            control_error(status, &e)
        }
    }
}

/// Ends one of the page's shares with people: the control plane decides who may.
async fn people_remove(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder, id)): UrlPath<(String, String, String)>,
) -> Response {
    let control = match people_control(&app) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let person = match person_gate(&app, &headers, &space, &folder, true).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return json_error(StatusCode::NOT_FOUND, "no such share");
    }
    match control.post_as(&format!("/v1/shares/{id}/end"), &person.sub, &serde_json::json!({})).await {
        Ok(_) => {
            // The person it was shared with loses the page now, not when their remembered decision runs out.
            app.auth.forget(&format!("page:{space}/{folder}")).await;
            axum::Json(serde_json::json!({ "people": people_state(control, &person, &space, &folder).await }))
                .into_response()
        }
        Err((status, e)) => {
            tracing::info!(who = %person.sub, "ending share {id} of {space}/{folder} ({status}): {e}");
            control_error(status, &e)
        }
    }
}

/// The people the person may share the page with, for the field's suggestions.
async fn people_suggest(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
) -> Response {
    let control = match people_control(&app) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let person = match person_gate(&app, &headers, &space, &folder, false).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    match control.get_as(&format!("/v1/shares/people?to={}", page_query(&space, &folder)), &person.sub).await {
        Ok(v) => axum::Json(serde_json::json!({ "people": v["people"].as_array().cloned().unwrap_or_default() }))
            .into_response(),
        Err((status, e)) => control_error(status, &e),
    }
}

/// The pages shared with the person that this service hosts, newest share first: `(space, folder, title, by)`.
async fn shared_with_me(app: &App, v: &Viewer) -> Vec<(String, String, String, String)> {
    let (Some(chat), Some(person)) = (&app.chat, &v.person) else { return vec![] };
    let list = match chat.control.get_as("/v1/shares?with=me", &person.sub).await {
        Ok(v) => v["shares"].as_array().cloned().unwrap_or_default(),
        Err((status, e)) => {
            tracing::warn!(who = %person.sub, "reading the pages shared with them ({status}): {e}");
            return vec![];
        }
    };
    let mut out = vec![];
    for s in &list {
        let Some((space, folder)) =
            s["to"].as_str().and_then(|t| t.strip_prefix("page:")).and_then(|t| t.split_once('/'))
        else {
            continue;
        };
        let Some(cfg) = app.spaces.get(space) else { continue };
        if !space::valid_folder(folder) {
            continue;
        }
        let title = app
            .cache
            .list(cfg)
            .iter()
            .find(|p| p.folder == folder)
            .map_or_else(|| folder.to_string(), |p| p.title.clone());
        let by = s["by"].as_str().map(|b| b.strip_prefix("person:").unwrap_or(b)).unwrap_or_default().to_string();
        out.push((space.to_string(), folder.to_string(), title, by));
    }
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareIn {
    /// Days until the link stops working; never when absent.
    #[serde(default)]
    days: Option<u32>,
}

async fn share_post(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
    axum::Json(m): axum::Json<ShareIn>,
) -> Response {
    let (shares, person) = match share_gate(&app, &headers, &space, &folder, true).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    if m.days.is_some_and(|d| d == 0 || d > share::MAX_DAYS) {
        return json_error(StatusCode::BAD_REQUEST, &format!("an expiry is 1 to {} days", share::MAX_DAYS));
    }
    let why = format!("Share {space}/{folder} with anyone who has the link");
    match may_share(&app, &person, &space, &folder, Some(why)).await {
        Ok(d) if d.allowed => {}
        Ok(d) if d.pending.is_some() => return json_error(StatusCode::FORBIDDEN, &d.reason),
        Ok(_) => return json_error(StatusCode::FORBIDDEN, "Only someone who may change this page can share it."),
        Err(e) => {
            tracing::warn!(who = %person.sub, "checking whether they may share {space}/{folder}: {e}");
            return json_error(StatusCode::SERVICE_UNAVAILABLE, "Your access can't be checked right now.");
        }
    }
    match shares.create(&space, &folder, &sharer(&person), m.days) {
        Ok((s, url)) => {
            let mut out = share_json(Some(&s));
            out["url"] = serde_json::json!(url);
            out["canShare"] = serde_json::json!(true);
            out["mine"] = serde_json::json!(true);
            axum::Json(out).into_response()
        }
        Err(e) => {
            tracing::error!("sharing {space}/{folder}: {e:#}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "The share couldn't be saved.")
        }
    }
}

/// Stops the page's link: for whoever shared it, or anyone who may share it now.
async fn share_unshare(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((space, folder)): UrlPath<(String, String)>,
) -> Response {
    let (shares, person) = match share_gate(&app, &headers, &space, &folder, true).await {
        Ok(g) => g,
        Err(r) => return r,
    };
    let Some(current) = shares.for_page(&space, &folder) else {
        return axum::Json(share_json(None)).into_response();
    };
    if current.sub.is_empty() || current.sub != person.sub {
        let why = format!("Stop sharing {space}/{folder} with anyone who has the link");
        match may_share(&app, &person, &space, &folder, Some(why)).await {
            Ok(d) if d.allowed => {}
            Ok(_) => {
                return json_error(StatusCode::FORBIDDEN, "Only someone who may change this page can stop sharing it.");
            }
            Err(_) => return json_error(StatusCode::SERVICE_UNAVAILABLE, "Your access can't be checked right now."),
        }
    }
    match shares.revoke(&space, &folder, &who(&person)) {
        Ok(_) => axum::Json(share_json(None)).into_response(),
        Err(e) => {
            tracing::error!("unsharing {space}/{folder}: {e:#}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "The change couldn't be saved, so the link still works.")
        }
    }
}

// ------------------------------------------------------------ files

pub(crate) fn content_type(path: &Path) -> &'static str {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "css" => "text/css; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "md" | "txt" | "log" | "csv" | "diff" | "patch" => "text/plain; charset=utf-8",
        "json" | "map" => "application/json",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "webmanifest" => "application/manifest+json",
        "ico" => "image/x-icon",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => "application/octet-stream",
    }
}

async fn file(
    State(app): Ctx,
    headers: HeaderMap,
    UrlPath((name, folder, rest)): UrlPath<(String, String, String)>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> Response {
    let v = match viewer(&app, &headers, &format!("/{name}/{folder}/{rest}")).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let cfg = match readable(&app, &v, &name, &format!("page:{name}/{folder}"), "There's no file by that name.").await {
        Ok(c) => c,
        Err(r) => return r,
    };
    // A folder inside the page (a static site's `blog/post/`) shows its index.html.
    let rest = if rest.is_empty() || rest.ends_with('/') { format!("{rest}index.html") } else { rest };
    // Opened part by part without following a symbolic link: an agent that writes the space can't make a page's file
    // show one outside it, even by swapping a link in between a check and the read.
    let Some((f, m)) = space::open_page_file(&cfg.dir, &folder, &rest) else {
        // A folder named without its slash goes to it with one, so its index.html's own links resolve inside it.
        if space::open_page_file(&cfg.dir, &folder, &format!("{rest}/index.html")).is_some() {
            let last = rest.rsplit('/').next().unwrap_or_default();
            return Redirect::permanent(&format!("{}/", url_seg(last))).into_response();
        }
        return not_found("There's no file by that name.");
    };
    let rel = format!("{folder}/{rest}");
    let kind = content_type(Path::new(&rel));
    let mut res = file_body(f, m.len(), &headers, None);
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    let csp = if is_media(kind) { MEDIA_CSP } else { FILE_CSP };
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(csp));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    if kind == "application/octet-stream" {
        h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    } else if wants_save(query.as_deref()) {
        save_as(h, &rest);
    }
    res
}

/// Limits on sending one file, for the public listener: a slot of a limit on how many files are sent at once, held
/// until the file is sent or given up on, and how long a reader may take nothing before it's cut off.
pub(crate) struct SendLimits {
    pub permit: tokio::sync::SemaphorePermit<'static>,
    pub stall: Duration,
}

/// A file's contents, streamed rather than read into memory, answering one byte range (`Range: bytes=a-b`, which
/// Safari needs to play a video) with 206. With `limits`, the file is read by a task of its own that holds the slot
/// and gives up when the reader takes nothing for `stall`, or takes longer than 30 seconds plus a second for each
/// 32 KB being sent: the slot and the file are let go then, whatever the connection does.
pub(crate) fn file_body(f: std::fs::File, len: u64, headers: &HeaderMap, limits: Option<SendLimits>) -> Response {
    use futures::StreamExt;
    use std::io::{Seek, SeekFrom};
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(|r| byte_range(r, len));
    if headers.contains_key(header::RANGE) && range.is_none() && len > 0 {
        let mut res = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        if let Ok(v) = HeaderValue::from_str(&format!("bytes */{len}")) {
            res.headers_mut().insert(header::CONTENT_RANGE, v);
        }
        return res;
    }
    let (start, end) = range.unwrap_or((0, len.saturating_sub(1)));
    let count = if len == 0 { 0 } else { end - start + 1 };
    let mut f = f;
    if f.seek(SeekFrom::Start(start)).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let reader = tokio::io::AsyncReadExt::take(tokio::fs::File::from_std(f), count);
    let body = match limits {
        None => axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(reader)),
        Some(SendLimits { permit, stall }) => {
            let total = Duration::from_secs(30 + count / (32 * 1024));
            let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<axum::body::Bytes>>(1);
            tokio::spawn(async move {
                let _slot = permit;
                let started = tokio::time::Instant::now();
                let mut chunks = tokio_util::io::ReaderStream::new(reader);
                while let Some(chunk) = chunks.next().await {
                    let left = total.saturating_sub(started.elapsed());
                    if left.is_zero()
                        || !matches!(tokio::time::timeout(stall.min(left), tx.send(chunk)).await, Ok(Ok(())))
                    {
                        break;
                    }
                }
            });
            axum::body::Body::from_stream(futures::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|c| (c, rx))
            }))
        }
    };
    let mut res = Response::new(body);
    let h = res.headers_mut();
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(count));
    if range.is_some() {
        *res.status_mut() = StatusCode::PARTIAL_CONTENT;
        if let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")) {
            res.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    res
}

/// One range of `bytes=a-b`, `bytes=a-` or `bytes=-n` within a file of `len` bytes; None for anything else (several
/// ranges, out of bounds).
pub(crate) fn byte_range(r: &str, len: u64) -> Option<(u64, u64)> {
    let spec = r.trim().strip_prefix("bytes=")?;
    if spec.contains(',') || len == 0 {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        if n == 0 {
            return None;
        }
        (len.saturating_sub(n), len - 1)
    } else {
        let start: u64 = a.parse().ok()?;
        let end = if b.is_empty() { len - 1 } else { b.parse::<u64>().ok()?.min(len - 1) };
        (start, end)
    };
    (start <= end && start < len).then_some((start, end))
}

// ------------------------------------------------------------ live

#[derive(Deserialize)]
struct EventsQuery {
    path: String,
}

/// Server-sent events for one space's list or one page: `change` when its files change. The folder is checked every
/// second for a page and every five for a list (polling: filesystem events miss writes made on the far side of a
/// network or virtual-machine share).
async fn events(State(app): Ctx, headers: HeaderMap, Query(q): Query<EventsQuery>) -> Response {
    let Some(v) = app.auth.viewer(&headers).await else { return StatusCode::UNAUTHORIZED.into_response() };
    let mut parts = q.path.splitn(2, '/');
    let name = parts.next().unwrap_or_default().to_string();
    let folder = parts.next().map(str::to_string);
    let target = match &folder {
        Some(f) => format!("page:{name}/{f}"),
        None => format!("page:{name}/*"),
    };
    let cfg = match readable(&app, &v, &name, &target, "").await {
        Ok(c) => c,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    let (dir, every) = match &folder {
        Some(f) if space::valid_folder(f) => (cfg.dir.join(f), Duration::from_secs(1)),
        Some(_) => return StatusCode::NOT_FOUND.into_response(),
        None => (cfg.dir.clone(), Duration::from_secs(5)),
    };
    Sse::new(watch(dir, every)).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))).into_response()
}

pub(crate) fn watch(dir: std::path::PathBuf, every: Duration) -> impl Stream<Item = Result<Event, Infallible>> {
    futures::stream::unfold((dir, None::<String>), move |(dir, last)| async move {
        let mut last = last;
        loop {
            let d = dir.clone();
            let Some(fp) = tokio::task::spawn_blocking(move || space::fingerprint_if_read(&d)).await.ok().flatten()
            else {
                tokio::time::sleep(every).await;
                continue;
            };
            match &last {
                None => {
                    last = Some(fp.clone());
                    return Some((Ok(Event::default().event("ready").data(fp)), (dir, last)));
                }
                Some(l) if *l != fp => {
                    return Some((Ok(Event::default().event("change").data(fp.clone())), (dir, Some(fp))));
                }
                _ => {}
            }
            tokio::time::sleep(every).await;
        }
    })
}

#[cfg(test)]
#[allow(clippy::cloned_ref_to_slice_refs, reason = "tests build one-item lists from references")]
pub(crate) mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    const KEY: &str = "0123456789abcdef0123456789abcdef-key";

    fn app() -> (Arc<App>, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(space::MARKER), "").unwrap();
        std::fs::create_dir_all(d.path().join("2026-11-27-qa/img")).unwrap();
        std::fs::write(d.path().join("2026-11-27-qa/index.md"), "# QA round\n\nWhat it shows.\n\n![A](img/a.svg)\n")
            .unwrap();
        std::fs::write(
            d.path().join("2026-11-27-qa/img/a.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#,
        )
        .unwrap();
        std::fs::create_dir_all(d.path().join("2026-11-26-mock")).unwrap();
        std::fs::write(d.path().join("2026-11-26-mock/index.html"), "<title>Mock</title><p>hi</p>").unwrap();
        let mut spaces = BTreeMap::new();
        spaces.insert(
            "personal".into(),
            SpaceConfig {
                dir: d.path().to_path_buf(),
                title: None,
                owner: None,
                tenant: None,
                apps: None,
                untrusted: false,
                sessions: vec![],
            },
        );
        let app = App {
            history: Some(Arc::new(crate::history::History::new(&d.path().join(".state")).unwrap())),
            state: std::path::PathBuf::new(),
            editing: Default::default(),
            spaces,
            auth: auth::Auth::new(Some(auth::LoginKey::new(KEY.into()).unwrap()), None, None).unwrap(),
            trusted_proxies: vec![],
            login_hint: None,
            cache: Cache::default(),
            base_url: None,
            apps_domain: None,
            broker: apps::Broker::default(),
            chat: None,
            shares: None,
            private_behind_cloudflare: false,
        };
        (Arc::new(app), d)
    }

    pub(crate) async fn get(app: &Arc<App>, path: &str, cookie: Option<&str>) -> Response {
        let mut req = Request::get(path);
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, format!("{}={c}", auth::COOKIE));
        }
        let mut req = req.body(Body::empty()).unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        router(app.clone()).oneshot(req).await.unwrap()
    }

    pub(crate) async fn body(r: Response) -> String {
        String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
    }

    async fn signed_in(app: &Arc<App>) -> String {
        app.auth.start(Viewer { person: None }).await
    }

    /// Nothing a browser lands on paints unstyled or white in dark mode (sc-9172): sign-in, signed out, a page, a 404,
    /// the sign-in hop, and a plain-text refusal opened in a browser.
    #[tokio::test]
    async fn every_page_a_browser_lands_on_is_styled() {
        let (app, _d) = app();
        let sid = signed_in(&app).await;
        let css = Some("/_/assets/pages.css");
        for (path, cookie) in [
            ("/_/login", None),
            ("/_/signed-out", None),
            ("/personal/", Some(sid.as_str())),
            ("/personal/2026-11-27-qa/", Some(sid.as_str())),
            ("/personal/nope/", Some(sid.as_str())),
            ("/nope/at/all/here", Some(sid.as_str())),
        ] {
            let r = get(&app, path, cookie).await;
            let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
            assert!(csp.contains(fleetlayer_web::STYLE_SRC.as_str()), "{path}: {csp}");
            assert!(csp.contains("font-src 'self'"), "{path}: {csp}");
            let b = body(r).await;
            fleetlayer_web::check_page(&b, css).unwrap_or_else(|e| panic!("{path}: {e}\n{b}"));
        }
        // The stylesheet is in Fleetlayer's faces, served here, and so is an app's default icon.
        assert!(PAGES_CSS.starts_with(fleetlayer_web::FONT_FACES));
        assert_eq!(fleetlayer_web::system_font_in(PAGES_CSS), None);
        assert_eq!(fleetlayer_web::system_font_in(&crate::apps::default_icon("Notes")), None);
        assert_eq!(get(&app, "/_/fonts/inter.woff2", None).await.status(), StatusCode::OK);
        let mut req = Request::get("/_/events?path=personal")
            .header("sec-fetch-mode", "navigate")
            .header("accept", "text/html")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let r = router(app.clone()).oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        fleetlayer_web::check_page(&body(r).await, None).unwrap();
    }

    #[tokio::test]
    async fn everything_but_health_and_sign_in_needs_the_login() {
        let (app, _d) = app();
        let r = get(&app, "/personal/2026-11-27-qa/", None).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        assert_eq!(r.headers()[header::LOCATION], "/_/login?next=%2Fpersonal%2F2026-11-27-qa%2F");
        assert_eq!(get(&app, "/personal/2026-11-27-qa/img/a.svg", None).await.status(), StatusCode::SEE_OTHER);
        assert_eq!(get(&app, "/healthz", None).await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/_/login", None).await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/_/events?path=personal", None).await.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_space_lists_its_pages_and_a_page_renders() {
        let (app, _d) = app();
        let sid = signed_in(&app).await;
        // One space: the root goes straight to it.
        let r = get(&app, "/", Some(&sid)).await;
        assert_eq!(r.headers()[header::LOCATION], "/personal/");
        let r = get(&app, "/personal/", Some(&sid)).await;
        assert_eq!(r.status(), StatusCode::OK);
        let b = body(r).await;
        assert!(b.find("QA round").unwrap() < b.find("Mock").unwrap(), "newest first");
        let r = get(&app, "/personal/2026-11-27-qa/", Some(&sid)).await;
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
        assert!(csp.contains("script-src 'self'"));
        let b = body(r).await;
        assert!(b.contains("<h1>QA round</h1>"));
        assert!(b.contains(r#"<p class="lead">What it shows.</p>"#));
        assert!(!b.contains(r#"id="problems""#));
        assert_eq!(get(&app, "/personal/2026-11-27-qa", Some(&sid)).await.status(), StatusCode::PERMANENT_REDIRECT);
    }

    #[tokio::test]
    async fn a_pages_history_lists_its_versions_and_only_a_person_may_restore_one() {
        let (app, d) = app();
        let sid = signed_in(&app).await;
        let h = app.history.clone().unwrap();
        h.sweep(&app.spaces, &|_, _| None);
        let page = d.path().join("2026-11-27-qa");
        std::fs::write(page.join("index.md"), "# QA round\n\nWhat it shows now.\n").unwrap();
        h.record("personal", "2026-11-27-qa", &page, "person:nathan").unwrap();
        let b = body(get(&app, "/personal/2026-11-27-qa/", Some(&sid)).await).await;
        assert!(b.contains(r#"data-history="/_/history/personal/2026-11-27-qa/""#), "{b}");
        assert!(!b.contains("data-edit="), "the login key can't change pages");
        let b = body(get(&app, "/_/history/personal/2026-11-27-qa/", Some(&sid)).await).await;
        assert!(b.contains("#2") && b.contains("nathan") && b.contains("first kept"), "{b}");
        let b = b.split_once("</head>").unwrap().1;
        assert!(b.find("#2").unwrap() < b.find("#1").unwrap(), "newest first");
        let b = body(get(&app, "/_/history/personal/2026-11-27-qa/2/", Some(&sid)).await).await;
        assert!(b.contains("diff-add") && b.contains("What it shows now."), "{b}");
        let b = body(get(&app, "/_/history/personal/2026-11-27-qa/1/", Some(&sid)).await).await;
        assert!(!b.contains(r#"id="restore""#), "no Restore for the login key: {b}");
        assert_eq!(get(&app, "/_/history/personal/2026-11-27-qa/9/", Some(&sid)).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(get(&app, "/_/history/personal/nothing/", Some(&sid)).await.status(), StatusCode::NOT_FOUND);
        let mut req = Request::post("/_/history/personal/2026-11-27-qa/1/restore")
            .header(header::COOKIE, format!("{}={sid}", auth::COOKIE))
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let r = router(app.clone()).oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert!(std::fs::read_to_string(page.join("index.md")).unwrap().contains("now"), "not restored");
    }

    /// A page with an audio line plays it in place: the player is on the page, the page's policy lets it load the
    /// file, and the file comes as audio, a range at a time (sc-12387).
    #[tokio::test]
    async fn a_page_plays_its_audio_in_place() {
        let (app, d) = app();
        let sid = signed_in(&app).await;
        let page = d.path().join("2026-11-27-qa");
        std::fs::write(page.join("index.md"), "# Voices\n\nPick one.\n\n![Calm](calm.mp3)\n").unwrap();
        std::fs::write(page.join("calm.mp3"), b"0123456789").unwrap();
        let r = get(&app, "/personal/2026-11-27-qa/", Some(&sid)).await;
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
        assert!(csp.contains("media-src 'self'"), "{csp}");
        let b = body(r).await;
        assert!(b.contains(r#"<audio controls preload="metadata" src="calm.mp3?v="#), "{b}");
        let mut req = Request::get("/personal/2026-11-27-qa/calm.mp3")
            .header(header::COOKIE, format!("{}={sid}", auth::COOKIE))
            .header(header::RANGE, "bytes=2-5")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let r = router(app.clone()).oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "audio/mpeg");
        assert_eq!(body(r).await, "2345");
    }

    /// A video or audio file opened on its own plays in the browser's own player, which a sandbox stops in Safari;
    /// each player on a page has a Download button that sends the same file as a download (sc-13250).
    #[tokio::test]
    async fn a_page_s_video_plays_on_its_own_and_saves() {
        let (app, d) = app();
        let sid = signed_in(&app).await;
        let page = d.path().join("2026-11-27-qa");
        std::fs::write(page.join("index.md"), "# Launch\n\n![The launch](launch-film.mp4)\n").unwrap();
        std::fs::write(page.join("launch-film.mp4"), b"0123456789").unwrap();
        let b = body(get(&app, "/personal/2026-11-27-qa/", Some(&sid)).await).await;
        assert!(
            b.contains(r#"<a class="btn btn-sm save" href="launch-film.mp4?v="#)
                && b.contains(r#"&amp;save" download>Download</a>"#),
            "{b}"
        );
        let r = get(&app, "/personal/2026-11-27-qa/launch-film.mp4", Some(&sid)).await;
        assert_eq!(r.headers()[header::CONTENT_TYPE], "video/mp4");
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert_eq!(csp, MEDIA_CSP);
        assert!(!csp.contains("sandbox") && csp.contains("default-src 'none'"), "{csp}");
        assert!(r.headers().get(header::CONTENT_DISPOSITION).is_none(), "plays in place");
        let r = get(&app, "/personal/2026-11-27-qa/launch-film.mp4?v=1&save", Some(&sid)).await;
        assert_eq!(r.headers()[header::CONTENT_DISPOSITION], r#"attachment; filename="launch-film.mp4""#);
        // Anything else stays sandboxed, even asked to save.
        let r = get(&app, "/personal/2026-11-27-qa/img/a.svg?save", Some(&sid)).await;
        assert!(r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().starts_with("sandbox"));
    }

    #[test]
    fn only_a_save_part_asks_for_a_download_and_its_name_is_plain() {
        assert!(wants_save(Some("save")) && wants_save(Some("v=1&save")) && wants_save(Some("save=1")));
        assert!(!wants_save(None) && !wants_save(Some("v=save")) && !wants_save(Some("saved")));
        let mut h = HeaderMap::new();
        save_as(&mut h, "a/b/\"evil\r\n.mp4");
        assert_eq!(h[header::CONTENT_DISPOSITION], r#"attachment; filename="_evil__.mp4""#);
        save_as(&mut h, "dir/..");
        assert_eq!(h[header::CONTENT_DISPOSITION], r#"attachment; filename="file""#);
    }

    #[tokio::test]
    async fn a_page_s_files_are_sandboxed_and_hidden_files_are_not_served() {
        let (app, _d) = app();
        let sid = signed_in(&app).await;
        let r = get(&app, "/personal/2026-11-27-qa/img/a.svg", Some(&sid)).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "image/svg+xml");
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.starts_with("sandbox") && csp.contains("script-src 'none'"), "{csp}");
        assert_eq!(
            get(&app, "/personal/2026-11-27-qa/../../etc/passwd", Some(&sid)).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(get(&app, "/personal/.fleetlayer-space/x", Some(&sid)).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(get(&app, "/nope/", Some(&sid)).await.status(), StatusCode::NOT_FOUND);
    }

    /// A static site's folders show their index.html, and its `_` folders are served once it has a `.nojekyll`
    /// (sc-9192); a page without one keeps them private, and hidden files stay hidden either way.
    #[tokio::test]
    async fn a_static_site_serves_its_folders_and_underscore_assets() {
        let (app, d) = app();
        let sid = signed_in(&app).await;
        let site = d.path().join("2026-11-25-blog");
        for f in ["_astro/a.css", "blog/post/index.html", ".git/config"] {
            std::fs::create_dir_all(site.join(f).parent().unwrap()).unwrap();
            std::fs::write(site.join(f), "x").unwrap();
        }
        std::fs::write(site.join("index.html"), "<title>Blog</title>").unwrap();
        let status = |r: Response| r.status();
        assert_eq!(
            status(get(&app, "/personal/2026-11-25-blog/_astro/a.css", Some(&sid)).await),
            StatusCode::NOT_FOUND
        );
        std::fs::write(site.join(".nojekyll"), "").unwrap();
        let css = get(&app, "/personal/2026-11-25-blog/_astro/a.css", Some(&sid)).await;
        assert_eq!(css.status(), StatusCode::OK);
        assert_eq!(css.headers()[header::CONTENT_TYPE], "text/css; charset=utf-8");
        let post = get(&app, "/personal/2026-11-25-blog/blog/post/", Some(&sid)).await;
        assert_eq!(post.status(), StatusCode::OK);
        assert!(post.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
        assert!(post.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("script-src 'none'"));
        let bare = get(&app, "/personal/2026-11-25-blog/blog/post", Some(&sid)).await;
        assert_eq!(bare.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(bare.headers()[header::LOCATION], "post/");
        for hidden in [".git/config", ".nojekyll"] {
            let r = get(&app, &format!("/personal/2026-11-25-blog/{hidden}"), Some(&sid)).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{hidden}");
        }
        assert_eq!(get(&app, "/personal/2026-11-25-blog/nope/", Some(&sid)).await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_mock_up_is_framed_sandboxed() {
        let (app, _d) = app();
        let sid = signed_in(&app).await;
        let b = body(get(&app, "/personal/2026-11-26-mock/", Some(&sid)).await).await;
        assert!(b.contains(r#"sandbox="allow-same-origin allow-popups allow-popups-to-escape-sandbox""#), "{b}");
        assert!(!b.contains("allow-scripts"));
    }

    fn frame_src(b: &str) -> String {
        let open = r#"<iframe class="mock-frame" src=""#;
        let at = b.find(open).expect("a frame") + open.len();
        b[at..].split('"').next().unwrap().to_string()
    }

    #[tokio::test]
    async fn a_mock_up_s_frame_url_changes_when_any_of_its_files_does() {
        let (app, d) = app();
        let sid = signed_in(&app).await;
        let first = frame_src(&body(get(&app, "/personal/2026-11-26-mock/?fragment=1", Some(&sid)).await).await);
        assert!(first.starts_with("/personal/2026-11-26-mock/index.html?v="), "{first}");
        assert_eq!(first, frame_src(&body(get(&app, "/personal/2026-11-26-mock/", Some(&sid)).await).await));
        // An image the mock-up shows, replaced: index.html is the same but the frame gets a new URL.
        std::fs::write(d.path().join("2026-11-26-mock/shot.jpg"), b"new screenshot").unwrap();
        let second = frame_src(&body(get(&app, "/personal/2026-11-26-mock/?fragment=1", Some(&sid)).await).await);
        assert_ne!(first, second);
        // The versioned URL serves the file.
        let r = get(&app, &second, Some(&sid)).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert!(body(r).await.contains("<title>Mock</title>"));
    }

    #[tokio::test]
    async fn a_markdown_page_s_images_are_versioned_and_served_with_the_version() {
        let (app, d) = app();
        let sid = signed_in(&app).await;
        let b = body(get(&app, "/personal/2026-11-27-qa/?fragment=1", Some(&sid)).await).await;
        let at = b.find(r#"<img src=""#).unwrap() + r#"<img src=""#.len();
        let first = b[at..].split('"').next().unwrap().to_string();
        assert!(first.starts_with("img/a.svg?v="), "{b}");
        let r = get(&app, &format!("/personal/2026-11-27-qa/{first}"), Some(&sid)).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "image/svg+xml");
        assert_eq!(r.headers()[header::CACHE_CONTROL], "private, no-cache");
        // Same name, new contents: a new URL.
        std::fs::write(d.path().join("2026-11-27-qa/img/a.svg"), r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#)
            .unwrap();
        let b = body(get(&app, "/personal/2026-11-27-qa/?fragment=1", Some(&sid)).await).await;
        assert!(!b.contains(&first), "{b}");
        assert!(b.contains(r#"<img src="img/a.svg?v="#), "{b}");
    }

    #[tokio::test]
    async fn a_query_doesn_t_open_hidden_or_outside_files() {
        let (app, _d) = app();
        let sid = signed_in(&app).await;
        for path in [
            "/personal/2026-11-27-qa/../../etc/passwd?v=1",
            "/personal/2026-11-27-qa/%2e%2e/%2e%2e/etc/passwd?v=1",
            "/personal/.fleetlayer-space/x?v=1",
            "/personal/2026-11-27-qa/img/nope.svg?v=1",
            "/personal/2026-11-27-qa/img/a.svg%3Fv=1",
        ] {
            assert_eq!(get(&app, path, Some(&sid)).await.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[tokio::test]
    async fn health_fails_when_a_space_s_marker_is_gone() {
        let (app, d) = app();
        std::fs::remove_file(d.path().join(space::MARKER)).unwrap();
        let r = get(&app, "/healthz", None).await;
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(body(r).await.contains("personal"));
    }

    fn app_with_apps(untrusted: bool) -> (Arc<App>, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        let pages = d.path().join("pages");
        let appsdir = d.path().join("apps");
        std::fs::create_dir_all(pages.join("2026-11-27-qa")).unwrap();
        std::fs::write(pages.join("2026-11-27-qa/index.md"), "# QA\n\nS.\n").unwrap();
        std::fs::create_dir_all(appsdir.join("recipes/node_modules/x")).unwrap();
        std::fs::create_dir_all(appsdir.join("other")).unwrap();
        for dir in [&pages, &appsdir] {
            std::fs::write(dir.join(space::MARKER), "").unwrap();
        }
        std::fs::write(
            appsdir.join("recipes/index.html"),
            "<html><head><title>R</title></head><body><script src=\"app.js\"></script></body></html>",
        )
        .unwrap();
        std::fs::write(appsdir.join("recipes/app.js"), "console.log(1)").unwrap();
        std::fs::write(appsdir.join("recipes/node_modules/x/index.js"), "secret").unwrap();
        std::fs::write(appsdir.join("recipes/app.json"), r#"{"name":"Recipes","network":["https://api.example.com"]}"#)
            .unwrap();
        std::fs::write(appsdir.join("other/index.html"), "<p>other</p>").unwrap();
        let mut spaces = BTreeMap::new();
        spaces.insert(
            "personal".into(),
            SpaceConfig {
                dir: pages,
                title: None,
                owner: None,
                tenant: None,
                apps: Some(appsdir),
                untrusted,
                sessions: vec![],
            },
        );
        let app = App {
            history: None,
            state: std::path::PathBuf::new(),
            editing: Default::default(),
            spaces,
            auth: auth::Auth::new(Some(auth::LoginKey::new(KEY.into()).unwrap()), None, None).unwrap(),
            trusted_proxies: vec![],
            login_hint: None,
            cache: Cache::default(),
            base_url: Some("https://pages.test".into()),
            apps_domain: Some("apps.test".into()),
            broker: apps::Broker::default(),
            chat: None,
            shares: None,
            private_behind_cloudflare: false,
        };
        (Arc::new(app), d)
    }

    async fn req(
        app: &Arc<App>,
        method: &str,
        host: &str,
        path: &str,
        cookies: &[String],
        form: Option<&str>,
    ) -> Response {
        let mut r = Request::builder().method(method).uri(path).header(header::HOST, host);
        if !cookies.is_empty() {
            r = r.header(header::COOKIE, cookies.join("; "));
        }
        let body = match form {
            Some(f) => {
                r = r.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
                Body::from(f.to_string())
            }
            None => Body::empty(),
        };
        let mut r = r.body(body).unwrap();
        r.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        router(app.clone()).oneshot(r).await.unwrap()
    }

    fn location(r: &Response) -> String {
        r.headers()[header::LOCATION].to_str().unwrap().to_string()
    }

    /// `name=value` from a response's Set-Cookie headers.
    fn set_cookie(r: &Response, name: &str) -> String {
        r.headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .find(|c| c.starts_with(&format!("{name}=")))
            .map(|c| c.split(';').next().unwrap().to_string())
            .unwrap()
    }

    fn param(url: &str, key: &str) -> String {
        let q = url.split_once('?').unwrap().1;
        form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == key).unwrap().1.into_owned()
    }

    #[tokio::test]
    async fn an_app_signs_in_through_the_pages_site_with_a_one_time_code() {
        let (app, _d) = app_with_apps(false);
        let host = "recipes--personal.apps.test";
        let pages_cookie = format!("{}={}", auth::COOKIE, signed_in(&app).await);

        // No session on the app: off to the pages site, with a state kept in a cookie on the app.
        let r = req(&app, "GET", host, "/list?x=1", &[], None).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let to = location(&r);
        assert!(to.starts_with("https://pages.test/_/apps/authorize?app=personal/recipes&state="), "{to}");
        let state = param(&to, "state");
        let state_cookie = set_cookie(&r, "__Host-fl_state");

        // The pages site sends a code to the app's own host, worked out from its name.
        let path = to.trim_start_matches("https://pages.test");
        let r = req(&app, "GET", "pages.test", path, &[pages_cookie.clone()], None).await;
        let back = location(&r);
        assert!(back.starts_with(&format!("https://{host}/_fl/callback?code=")), "{back}");
        let cb = back.trim_start_matches(&format!("https://{host}"));

        // Exchanging it sets the app's own cookie and returns to where the person was going.
        let r = req(&app, "GET", host, cb, &[state_cookie.clone()], None).await;
        assert_eq!(location(&r), "/list?x=1");
        let session = set_cookie(&r, "__Host-fl_app");
        let raw = r
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(raw.contains("__Host-fl_app=") && raw.contains("Secure; HttpOnly; SameSite=Lax; Path=/"), "{raw}");

        // The app works, with its own policy and the home-screen manifest added.
        let r = req(&app, "GET", host, "/", &[session.clone()], None).await;
        assert_eq!(r.status(), StatusCode::OK);
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
        assert!(csp.contains("connect-src 'self' https://api.example.com;"), "{csp}");
        assert!(body(r).await.contains(r#"<link rel="manifest" href="/_fl/manifest.webmanifest">"#));
        // A single-page app's own route gets index.html; node_modules and app.json never.
        assert_eq!(req(&app, "GET", host, "/settings", &[session.clone()], None).await.status(), StatusCode::OK);
        assert_eq!(
            req(&app, "GET", host, "/node_modules/x/index.js", &[session.clone()], None).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(req(&app, "GET", host, "/app.json", &[session.clone()], None).await.status(), StatusCode::NOT_FOUND);

        // The code works once, only for its host and state.
        assert_eq!(req(&app, "GET", host, cb, &[state_cookie.clone()], None).await.status(), StatusCode::BAD_REQUEST);
        // The session doesn't open another app.
        let r = req(&app, "GET", "other--personal.apps.test", "/", &[session.clone()], None).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        assert!(location(&r).contains("app=personal/other"));
        let _ = state;
    }

    #[tokio::test]
    async fn a_code_for_one_app_doesn_t_open_another() {
        let (app, _d) = app_with_apps(false);
        let pages_cookie = format!("{}={}", auth::COOKIE, signed_in(&app).await);
        let state = "a".repeat(64);
        let r = req(
            &app,
            "GET",
            "pages.test",
            &format!("/_/apps/authorize?app=personal/recipes&state={state}"),
            &[pages_cookie],
            None,
        )
        .await;
        let back = location(&r);
        let code = param(&back, "code");
        let state_cookie = format!("__Host-fl_state={state}.{}", hex::encode("/"));
        let r = req(
            &app,
            "GET",
            "other--personal.apps.test",
            &format!("/_fl/callback?code={code}&state={state}"),
            &[state_cookie],
            None,
        )
        .await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn signing_in_to_an_app_needs_the_pages_login_and_a_real_app() {
        let (app, _d) = app_with_apps(false);
        let state = "b".repeat(64);
        let r =
            req(&app, "GET", "pages.test", &format!("/_/apps/authorize?app=personal/recipes&state={state}"), &[], None)
                .await;
        assert!(location(&r).starts_with("/_/login?next="), "{}", location(&r));
        let pages_cookie = format!("{}={}", auth::COOKIE, signed_in(&app).await);
        let r = req(
            &app,
            "GET",
            "pages.test",
            &format!("/_/apps/authorize?app=personal/nope&state={state}"),
            &[pages_cookie.clone()],
            None,
        )
        .await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        let r =
            req(&app, "GET", "pages.test", "/_/apps/authorize?app=personal/recipes&state=short", &[pages_cookie], None)
                .await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn an_untrusted_space_s_app_shows_a_notice_and_reaches_no_other_site() {
        let (app, _d) = app_with_apps(true);
        let pages_cookie = format!("{}={}", auth::COOKIE, signed_in(&app).await);
        let state = "c".repeat(64);
        let r = req(
            &app,
            "GET",
            "pages.test",
            &format!("/_/apps/authorize?app=personal/recipes&state={state}"),
            &[pages_cookie.clone()],
            None,
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK);
        let b = body(r).await;
        assert!(b.contains("reads messages from outside") && b.contains("can't reach any other site"), "{b}");
        let r = req(
            &app,
            "POST",
            "pages.test",
            "/_/apps/authorize",
            &[pages_cookie],
            Some(&format!("app=personal%2Frecipes&state={state}")),
        )
        .await;
        assert!(location(&r).contains("/_fl/callback?code="));
        let info = apps::inspect("personal", &app.spaces["personal"], "recipes").unwrap();
        assert!(info.network.is_empty());
        assert!(apps::csp(&info).contains("connect-src 'self';"));
        assert!(info.problems.iter().any(|p| p.message.contains("can't reach other sites")));
    }

    #[tokio::test]
    async fn a_space_lists_its_apps_only_when_it_has_some() {
        let (app, _d) = app_with_apps(false);
        let sid = signed_in(&app).await;
        let b = body(get_host(&app, "pages.test", "/personal/", &sid).await).await;
        assert!(b.contains("Recipes") && b.contains("recipes--personal.apps.test"), "{b}");
        let (app2, _d2) = self::app();
        let sid2 = signed_in(&app2).await;
        let b = body(get(&app2, "/personal/", Some(&sid2)).await).await;
        assert!(!b.contains("Apps"), "{b}");
    }

    async fn get_host(app: &Arc<App>, host: &str, path: &str, sid: &str) -> Response {
        req(app, "GET", host, path, &[format!("{}={sid}", auth::COOKIE)], None).await
    }

    #[test]
    fn the_apps_host_pattern_is_relative_to_the_pages_site_s_domain() {
        let (mut a, _d) = app();
        let m = Arc::get_mut(&mut a).unwrap();
        m.base_url = Some("http://pages.localhost:7680".into());
        m.apps_domain = Some("apps.localhost".into());
        assert_eq!(a.apps_host_pattern().as_deref(), Some("*--*.apps"));
        let m = Arc::get_mut(&mut a).unwrap();
        m.base_url = Some("https://pages.home.example".into());
        m.apps_domain = Some("home.example".into());
        assert_eq!(a.apps_host_pattern().as_deref(), Some("*--*"));
        let m = Arc::get_mut(&mut a).unwrap();
        m.apps_domain = Some("apps.other.example".into());
        assert_eq!(a.apps_host_pattern(), None);
    }

    #[test]
    fn after_signing_in_only_local_paths() {
        assert_eq!(safe_next(Some("/personal/")), "/personal/");
        assert_eq!(safe_next(Some("//evil.example")), "/");
        assert_eq!(safe_next(Some("https://evil.example")), "/");
        assert_eq!(safe_next(None), "/");
    }

    /// A site with Fleetlayer's sign-in only, against a fake issuer; the checker lets alice read `personal` only, and
    /// can't be reached for `down`.
    async fn signin_app() -> (Arc<App>, tempfile::TempDir, Arc<fleetlayer_oidc::testing::FakeIssuer>) {
        let (base, d) = app();
        let f = fleetlayer_oidc::testing::FakeIssuer::start().await;
        let oidc = crate::oidc::Oidc::new(&f.url, "pages", "s3cret", "https://pages.test").unwrap();
        let checker = auth::Checker::Fixed(Box::new(|t: &str| match t {
            "page:personal/*" | "page:personal/2026-11-27-qa" => Ok(true),
            t if t.starts_with("page:down/") => Err("no answer".into()),
            _ => Ok(false),
        }));
        let mut spaces = base.spaces.clone();
        let mut down = spaces["personal"].clone();
        down.title = Some("Down".into());
        spaces.insert("down".into(), down);
        let app = App {
            history: None,
            state: std::path::PathBuf::new(),
            editing: Default::default(),
            spaces,
            auth: auth::Auth::new(None, Some(oidc), Some(checker)).unwrap(),
            trusted_proxies: vec![],
            login_hint: None,
            cache: Cache::default(),
            base_url: Some("https://pages.test".into()),
            apps_domain: None,
            broker: apps::Broker::default(),
            chat: None,
            shares: None,
            private_behind_cloudflare: false,
        };
        (Arc::new(app), d, f)
    }

    async fn get_with(app: &Arc<App>, path: &str, cookie: &str) -> Response {
        let mut req = Request::get(path).header(header::COOKIE, cookie).body(Body::empty()).unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        router(app.clone()).oneshot(req).await.unwrap()
    }

    fn cookie_set(r: &Response, name: &str) -> Option<String> {
        r.headers().get_all(header::SET_COOKIE).iter().filter_map(|v| v.to_str().ok()).find_map(|c| {
            c.strip_prefix(&format!("{name}=")).map(|rest| rest.split(';').next().unwrap_or_default().to_string())
        })
    }

    /// Signed in through the fake issuer with a session `sid` at the sign-in service: the pages session cookie.
    async fn signed_in_with_sid(app: &Arc<App>, f: &fleetlayer_oidc::testing::FakeIssuer, sid: &str) -> String {
        let r = get(app, "/_/login/start?next=/personal/", None).await;
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        let state = fleetlayer_oidc::testing::param(&to, "state");
        let mut claims = f.claims(&fleetlayer_oidc::testing::param(&to, "nonce"));
        claims["sid"] = serde_json::json!(sid);
        *f.token.lock().unwrap() = Some(fleetlayer_oidc::testing::good(f, claims));
        let r = get_with(app, &format!("/_/auth/callback?code=c&state={state}"), &format!("pages_oidc={state}")).await;
        assert_eq!(r.status(), StatusCode::OK);
        cookie_set(&r, auth::COOKIE).unwrap()
    }

    async fn backchannel(app: &Arc<App>, token: &str) -> StatusCode {
        let form = format!("logout_token={token}");
        let req = Request::post("/_/auth/backchannel-logout")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form))
            .unwrap();
        router(app.clone()).oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn a_back_channel_logout_ends_that_sign_in_session_here_and_a_bad_one_ends_nothing() {
        use fleetlayer_oidc::testing::{logout_claims, logout_token};
        let (app, _d, f) = signin_app().await;
        let laptop = signed_in_with_sid(&app, &f, "s-laptop").await;
        let phone = signed_in_with_sid(&app, &f, "s-phone").await;
        assert_eq!(get(&app, "/personal/", Some(&laptop)).await.status(), StatusCode::OK);

        // Refused, and nothing ends: another audience, a forged signature, no token.
        let mut other = logout_claims(&f, "s-laptop");
        other["aud"] = serde_json::json!("hub");
        assert_eq!(backchannel(&app, &logout_token(&f, other)).await, StatusCode::BAD_REQUEST);
        let mut forged = logout_token(&f, logout_claims(&f, "s-laptop"));
        forged.truncate(forged.len() - 4);
        forged.push_str("AAAA");
        assert_eq!(backchannel(&app, &forged).await, StatusCode::BAD_REQUEST);
        assert_eq!(backchannel(&app, "").await, StatusCode::BAD_REQUEST);
        assert_eq!(get(&app, "/personal/", Some(&laptop)).await.status(), StatusCode::OK);

        // The laptop's sign-in session ended: its pages session ends, the phone's doesn't.
        let token = logout_token(&f, logout_claims(&f, "s-laptop"));
        assert_eq!(backchannel(&app, &token).await, StatusCode::OK);
        assert_ne!(get(&app, "/personal/", Some(&laptop)).await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/personal/", Some(&phone)).await.status(), StatusCode::OK);
        // The same token again is a replay.
        assert_eq!(backchannel(&app, &token).await, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn signing_in_through_fleetlayer_then_reading_what_the_policy_allows() {
        let (app, _d, f) = signin_app().await;
        // No key: the login page goes straight to the sign-in service.
        let r = get(&app, "/_/login?next=/personal/", None).await;
        assert_eq!(r.headers()[header::LOCATION], "/_/login/start?next=%2Fpersonal%2F");
        let r = get(&app, "/_/login/start?next=/personal/", None).await;
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        assert!(to.starts_with(&format!("{}/authorize?", f.url)), "{to}");
        let bound = cookie_set(&r, "pages_oidc").unwrap();
        let state = fleetlayer_oidc::testing::param(&to, "state");
        assert_eq!(bound, state);
        *f.token.lock().unwrap() =
            Some(fleetlayer_oidc::testing::good(&f, f.claims(&fleetlayer_oidc::testing::param(&to, "nonce"))));

        // Coming back without the browser's cookie fails; with it, signed in.
        let cb = format!("/_/auth/callback?code=c1&state={state}");
        assert_eq!(get(&app, &cb, None).await.status(), StatusCode::FORBIDDEN);
        let r = get(&app, "/_/login/start?next=/personal/", None).await;
        let to = r.headers()[header::LOCATION].to_str().unwrap().to_string();
        let state = fleetlayer_oidc::testing::param(&to, "state");
        *f.token.lock().unwrap() =
            Some(fleetlayer_oidc::testing::good(&f, f.claims(&fleetlayer_oidc::testing::param(&to, "nonce"))));
        let r =
            get_with(&app, &format!("/_/auth/callback?code=c2&state={state}"), &format!("pages_oidc={state}")).await;
        assert_eq!(r.status(), StatusCode::OK);
        let sid = cookie_set(&r, auth::COOKIE).unwrap();
        assert!(body(r).await.contains(r#"url=/personal/"#));
        // The same state again is refused.
        let r =
            get_with(&app, &format!("/_/auth/callback?code=c2&state={state}"), &format!("pages_oidc={state}")).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);

        // Alice reads personal, not work-only spaces, and sees "can't check" (not the page) when the check fails.
        assert_eq!(get(&app, "/personal/", Some(&sid)).await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/personal/2026-11-27-qa/", Some(&sid)).await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/personal/2026-11-26-mock/", Some(&sid)).await.status(), StatusCode::NOT_FOUND);
        let r = get(&app, "/down/2026-11-27-qa/", Some(&sid)).await;
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!body(r).await.contains("QA round"));
        assert_eq!(get(&app, "/", Some(&sid)).await.status(), StatusCode::SERVICE_UNAVAILABLE);
        // The key form isn't there, and posting a key does nothing.
        let r = get(&app, "/_/signed-out", None).await;
        let b = body(r).await;
        assert!(b.contains("Sign in with Fleetlayer") && !b.contains("Login key"), "{b}");

        // Signing out ends the session here and sends the browser to the sign-in service's logout.
        let mut req = Request::post("/_/logout")
            .header(header::COOKIE, format!("{}={sid}", auth::COOKIE))
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let r = router(app.clone()).oneshot(req).await.unwrap();
        let b = body(r).await;
        assert!(b.contains(&format!("url={}/logout?", f.url)) && b.contains("signed-out"), "{b}");
        assert_eq!(get(&app, "/personal/", Some(&sid)).await.status(), StatusCode::SEE_OTHER);
    }

    // ------------------------------------------------ chat

    /// A control plane that records what it's asked.
    async fn fake_control() -> (String, Arc<std::sync::Mutex<Vec<(String, String, serde_json::Value)>>>) {
        let seen: Arc<std::sync::Mutex<Vec<(String, String, serde_json::Value)>>> = Default::default();
        let s = seen.clone();
        let rec = move |path: &'static str| {
            let s = s.clone();
            move |h: HeaderMap, axum::Json(v): axum::Json<serde_json::Value>| {
                let s = s.clone();
                async move {
                    let who = h.get("fleetlayer-person").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
                    s.lock().unwrap().push((path.to_string(), who, v));
                    axum::Json(serde_json::json!({}))
                }
            }
        };
        let r = Router::new()
            .route("/v1/sessions/say", post(rec("say")))
            .route("/v1/sessions/resume", post(rec("resume")))
            .route("/v1/sessions/interrupt", post(rec("interrupt")))
            .route(
                "/v1/mentions",
                post({
                    let s = seen.clone();
                    move |h: HeaderMap, axum::Json(v): axum::Json<serde_json::Value>| {
                        let s = s.clone();
                        async move {
                            let who = h
                                .get("fleetlayer-person")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_string();
                            let results: Vec<_> = v["to"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .map(|t| serde_json::json!({"handle": t, "told": true}))
                                .collect();
                            s.lock().unwrap().push(("mentions".into(), who, v));
                            axum::Json(serde_json::json!({ "results": results }))
                        }
                    }
                }),
            )
            .route(
                "/v1/fleet",
                axum::routing::get(|| async {
                    axum::Json(serde_json::json!({"sessions": [
                        {"sessionId": "s-1", "node": "agents", "meta": {"tab": "review", "status": "idle"}}]}))
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
        (url, seen)
    }

    /// Pages with chat: `review@agents` may write the page and `p_1` may attach to it; `p_2` may read but not attach.
    pub(crate) type Recorded = Arc<std::sync::Mutex<Vec<(String, String, serde_json::Value)>>>;

    pub(crate) async fn chat_app(src: &str) -> (Arc<App>, tempfile::TempDir, Recorded) {
        chat_app_with(src, false, vec![]).await
    }

    async fn chat_app_with(
        src: &str,
        untrusted: bool,
        sessions: Vec<String>,
    ) -> (Arc<App>, tempfile::TempDir, Recorded) {
        let (base, d) = app();
        std::fs::write(d.path().join("2026-11-27-qa/index.md"), src).unwrap();
        let (url, seen) = fake_control().await;
        let tok = d.path().join("token");
        std::fs::write(&tok, "delegate-token").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tok, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let control = chat::Control::new(&chat::ControlConfig { url, token_file: tok }, d.path()).unwrap();
        let chat = Arc::new(chat::Chat::new(control, &d.path().join(".state")).unwrap());
        let checker = auth::Checker::Fixed(Box::new(|q: &str| {
            Ok(match q {
                "review@agents write page:personal/2026-11-27-qa" => true,
                "p_1 attach review@agents" => true,
                q if q.contains(" write ") || q.contains(" attach ") => false,
                q => q.starts_with("page:personal"),
            })
        }));
        let mut spaces = base.spaces.clone();
        if let Some(s) = spaces.get_mut("personal") {
            s.untrusted = untrusted;
            s.sessions = sessions;
        }
        let app = App {
            history: None,
            state: std::path::PathBuf::new(),
            editing: Default::default(),
            spaces,
            auth: auth::Auth::new(Some(auth::LoginKey::new(KEY.into()).unwrap()), None, Some(checker)).unwrap(),
            trusted_proxies: vec![],
            login_hint: None,
            cache: Cache::default(),
            base_url: Some("https://pages.example".into()),
            apps_domain: None,
            broker: apps::Broker::default(),
            chat: Some(chat),
            shares: None,
            private_behind_cloudflare: false,
        };
        (Arc::new(app), d, seen)
    }

    pub(crate) async fn person(app: &Arc<App>, sub: &str) -> String {
        app.auth
            .start(Viewer {
                person: Some(auth::Person {
                    sub: sub.into(),
                    tenant: "home".into(),
                    handle: Some(
                        match sub {
                            "p_1" => "alice",
                            "p_3" => "carol",
                            _ => "bob",
                        }
                        .into(),
                    ),
                    name: None,
                    sid: None,
                }),
            })
            .await
    }

    pub(crate) async fn post_chat(
        app: &Arc<App>,
        sid: &str,
        token: Option<&str>,
        origin: Option<&str>,
        body: serde_json::Value,
    ) -> Response {
        post_chat_at(app, "", sid, token, origin, body).await
    }

    /// A post to the chat's API, or to one of its actions (`/stop`).
    async fn post_chat_at(
        app: &Arc<App>,
        action: &str,
        sid: &str,
        token: Option<&str>,
        origin: Option<&str>,
        body: serde_json::Value,
    ) -> Response {
        let mut req = Request::post(format!("/_/chat/personal/2026-11-27-qa{action}"))
            .header(header::COOKIE, format!("{}={sid}", auth::COOKIE))
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(t) = token {
            req = req.header("x-pages-chat", t);
        }
        if let Some(o) = origin {
            req = req.header(header::ORIGIN, o);
        }
        let mut req = req.body(Body::from(body.to_string())).unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        router(app.clone()).oneshot(req).await.unwrap()
    }

    pub(crate) const CHAT_PAGE: &str = "---\nsession: review@agents\n---\n# QA round\n\nWhat it shows.\n\n## The answers\n\nToday every **MFA** method is good.\n";

    #[tokio::test]
    async fn a_page_offers_its_chat_to_its_readers_and_asking_its_agent_only_to_those_who_may() {
        let (app, _d, _) = chat_app(CHAT_PAGE).await;
        let alice = person(&app, "p_1").await;
        let b = body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await;
        assert!(b.contains(r#"data-chat="personal/2026-11-27-qa""#), "{b}");
        assert!(b.contains(r#"data-chat-session="review@agents""#));
        assert!(b.contains(&format!(r#"data-chat-token="{}""#, chat_token(&alice))));
        assert!(b.contains(r#"data-src=""#));
        let bob = person(&app, "p_2").await;
        let b = body(get(&app, "/personal/2026-11-27-qa/", Some(&bob)).await).await;
        assert!(b.contains("data-chat="), "bob reads the page, so he sees its chat");
        let state = json(get(&app, "/_/chat/personal/2026-11-27-qa", Some(&bob)).await).await;
        assert_eq!(state["canAsk"], false, "but he may not attach to its session");
        let tok = chat_token(&bob);
        let r = post_chat(
            &app,
            &bob,
            Some(&tok),
            Some("https://pages.example"),
            serde_json::json!({"text": "change the title"}),
        )
        .await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        // The login key reads everything but isn't a person: no chat.
        let key = signed_in(&app).await;
        assert!(!body(get(&app, "/personal/2026-11-27-qa/", Some(&key)).await).await.contains("data-chat="));
    }

    /// A message that starts with @handles is for those people: kept in the chat and told to them, never said to the
    /// agent, so a reader who may not ask the agent can still send it. An agent sees only that there was one.
    #[tokio::test]
    async fn a_message_to_people_is_told_to_them_and_never_said_to_the_agent() {
        let (app, _d, seen) = chat_app(CHAT_PAGE).await;
        let bob = person(&app, "p_2").await;
        let tok = chat_token(&bob);
        let r = post_chat(
            &app,
            &bob,
            Some(&tok),
            Some("https://pages.example"),
            serde_json::json!({"text": "@alice can you look at this?"}),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK);
        let out = json(r).await;
        assert_eq!(out["message"]["toPeople"][0], "alice");
        assert_eq!(out["message"]["told"][0]["told"], true);
        let seen = seen.lock().unwrap().clone();
        assert!(!seen.iter().any(|(p, ..)| p == "say"), "never said to the session");
        let m = seen.iter().find(|(p, ..)| p == "mentions").expect("told");
        assert_eq!(
            (m.1.as_str(), &m.2["to"][0], &m.2["where"]),
            ("p_2", &serde_json::json!("alice"), &serde_json::json!("page:personal/2026-11-27-qa"))
        );
        let req = fleetlayer_protocol::link::PagesChatServe {
            space: "personal".into(),
            folder: "2026-11-27-qa".into(),
            caller: "review@agents".into(),
            text: None,
            done: None,
            untrusted: false,
        };
        let h = agent_chat(&app, req).await.unwrap();
        assert_eq!(h["messages"][0]["betweenPeople"], true);
        // A reader who may not ask the agent sees what they wrote or what's addressed to them, nothing else.
        let carol = person(&app, "p_3").await;
        let seen = json(get(&app, "/_/chat/personal/2026-11-27-qa", Some(&carol)).await).await;
        assert_eq!(seen["messages"].as_array().unwrap().len(), 0, "{seen}");
        let seen = json(get(&app, "/_/chat/personal/2026-11-27-qa", Some(&bob)).await).await;
        assert_eq!(seen["messages"].as_array().unwrap().len(), 1, "bob wrote it");
        assert!(!h["messages"][0]["text"].as_str().unwrap().contains("alice"), "{h}");
    }

    #[test]
    fn a_chat_share_is_for_the_session_it_was_made_for() {
        let v =
            serde_json::json!({"shares": [{"with": {"id": "p_david"}, "chat": true, "chatSession": "review@agents"}]});
        assert!(chat::chat_share_for(&v, "p_david", "review@agents"));
        assert!(!chat::chat_share_for(&v, "p_david", "deploy@agents"), "the page now names another session");
        assert!(!chat::chat_share_for(&v, "p_sam", "review@agents"));
    }

    #[test]
    fn mentions_at_the_start_address_a_message() {
        assert_eq!(chat::leading_mentions("@david, @sam: both of you"), ["david", "sam"]);
        assert!(chat::leading_mentions("ask @david first").is_empty());
        assert_eq!(chat::all_mentions("ask @david, not david@example.com"), ["david"]);
    }

    #[tokio::test]
    async fn a_page_with_chat_off_has_no_chat_and_no_problem_about_it() {
        let (app, _d, _) = chat_app("---\nchat: off\n---\n# Q\n\nS.\n").await;
        let alice = person(&app, "p_1").await;
        let b = body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await;
        assert!(!b.contains("data-chat=") && !b.contains("Nobody can chat"), "{b}");
        let tok = chat_token(&alice);
        let r =
            post_chat(&app, &alice, Some(&tok), Some("https://pages.example"), serde_json::json!({"text": "hi"})).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "no chat means no posts either");
        let (app, _d, _) = chat_app("# Q\n\nS.\n").await;
        let alice = person(&app, "p_1").await;
        assert!(body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await.contains("Nobody can chat"));
    }

    #[tokio::test]
    async fn a_page_naming_a_session_that_cant_write_it_has_no_chat() {
        let (app, _d, _) = chat_app(&CHAT_PAGE.replace("review@agents", "deploy@server")).await;
        let alice = person(&app, "p_1").await;
        let b = body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await;
        assert!(!b.contains("data-chat="));
        assert!(b.contains("deploy@server, which its chat may not speak to"), "{b}");
        assert_eq!(get(&app, "/_/chat/personal/2026-11-27-qa", Some(&alice)).await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_review_is_of_the_pages_own_media_and_goes_to_its_agent_as_one_line() {
        let (app, d, seen) = chat_app(CHAT_PAGE).await;
        let (alice, o) = (person(&app, "p_1").await, Some("https://pages.example"));
        let token = chat_token(&alice);
        let review = |file: &str| serde_json::json!({"text": "Close.", "review": {"file": file, "comments": [{"at": 1500, "text": "Slower."}]}});
        for bad in ["cut.mp4", "../cut.mp4", "index.md"] {
            let r = post_chat(&app, &alice, Some(&token), o, review(bad)).await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{bad}");
        }
        std::fs::write(d.path().join("2026-11-27-qa/cut.mp4"), b"not really a video").unwrap();
        let mut tagged = review("cut.mp4");
        tagged["text"] = "@bob Close.".into();
        assert_eq!(post_chat(&app, &alice, Some(&token), o, tagged).await.status(), StatusCode::BAD_REQUEST);
        let r = post_chat(&app, &alice, Some(&token), o, review("cut.mp4")).await;
        assert_eq!(r.status(), StatusCode::OK, "{}", body(r).await);
        let chat = app.chat.clone().unwrap();
        chat.saw(
            "review@agents",
            chat::Seen { status: "idle".into(), session_id: Some("s-1".into()), since: None, say: None },
        );
        chat.deliver(&app, "personal", "2026-11-27-qa").await;
        let calls = seen.lock().unwrap().clone();
        let text = calls[0].2["text"].as_str().unwrap();
        assert_eq!(
            text,
            "[personal/2026-11-27-qa, review of \"cut.mp4\", round 1, 1 comment] Close. ⏎ 1. 0:01.5: Slower."
        );
        assert_eq!(chat.history("personal", "2026-11-27-qa")[0].review.as_ref().unwrap().file, "cut.mp4");
    }

    #[tokio::test]
    async fn a_message_needs_the_pages_token_and_origin_then_is_said_as_the_person() {
        let (app, _d, seen) = chat_app(CHAT_PAGE).await;
        let alice = person(&app, "p_1").await;
        let token = chat_token(&alice);
        let msg = serde_json::json!({"text": "Soften this.", "quote": {"src": "", "text": "every MFA method"}});
        // Another site (an app on a sibling subdomain is the same "site" to the browser) can't post.
        let r = post_chat(&app, &alice, None, Some("https://pages.example"), msg.clone()).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let r = post_chat(&app, &alice, Some(&token), Some("https://app--personal.apps.example"), msg.clone()).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let r = post_chat(&app, &alice, Some(&token), None, msg.clone()).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        // A quote that isn't a block of the file: the page changed.
        let r = post_chat(&app, &alice, Some(&token), Some("https://pages.example"), msg).await;
        assert_eq!(r.status(), StatusCode::CONFLICT);
        let page = body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await;
        let src = page
            .match_indices("data-src=\"")
            .map(|(i, m)| {
                let rest = &page[i + m.len()..];
                rest[..rest.find('"').unwrap()].to_string()
            })
            .find(|s| {
                let (a, _) = s.split_once('-').unwrap();
                CHAT_PAGE[a.parse::<usize>().unwrap()..].starts_with("Today")
            })
            .unwrap();
        let msg = serde_json::json!({"text": "Soften this.", "quote": {"src": src, "text": "every MFA method"}});
        let r = post_chat(&app, &alice, Some(&token), Some("https://pages.example"), msg).await;
        assert_eq!(r.status(), StatusCode::OK, "{}", body(r).await);
        let chat = app.chat.clone().unwrap();
        // Waiting on a prompt: it waits (while it works, it's said: Claude Code queues it).
        chat.saw(
            "review@agents",
            chat::Seen { status: "blocked".into(), session_id: Some("s-1".into()), since: None, say: None },
        );
        chat.deliver(&app, "personal", "2026-11-27-qa").await;
        assert!(seen.lock().unwrap().is_empty());
        let h = chat.history("personal", "2026-11-27-qa");
        assert_eq!(h[0].state.as_deref(), Some("waiting"));
        // Idle: said, as alice, with the quote found in the file.
        chat.saw(
            "review@agents",
            chat::Seen { status: "idle".into(), session_id: Some("s-1".into()), since: None, say: None },
        );
        chat.deliver(&app, "personal", "2026-11-27-qa").await;
        let calls = seen.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!((calls[0].0.as_str(), calls[0].1.as_str()), ("say", "p_1"));
        assert_eq!(calls[0].2["to"], "review@agents");
        assert_eq!(calls[0].2["from"], "a page");
        assert_eq!(
            calls[0].2["text"],
            r#"[personal/2026-11-27-qa, index.md line 10, under "The answers", quoted: "every MFA method"] Soften this."#
        );
        assert_eq!(chat.history("personal", "2026-11-27-qa")[0].state.as_deref(), Some("sent"));
        // What the browser sees never carries the person's ID or the line.
        let st = body(get(&app, "/_/chat/personal/2026-11-27-qa", Some(&alice)).await).await;
        assert!(!st.contains("p_1") && !st.contains("\"line\""), "{st}");
    }

    #[tokio::test]
    async fn stop_interrupts_the_session_as_the_person_and_sends_whats_waiting_right_after() {
        let (app, _d, seen) = chat_app(CHAT_PAGE).await;
        let alice = person(&app, "p_1").await;
        let token = chat_token(&alice);
        let origin = Some("https://pages.example");
        let chat = app.chat.clone().unwrap();
        chat.saw(
            "review@agents",
            chat::Seen { status: "working".into(), session_id: Some("s-1".into()), since: None, say: None },
        );
        let r =
            post_chat(&app, &alice, Some(&token), origin, serde_json::json!({"text": "Look at the login page"})).await;
        assert_eq!(r.status(), StatusCode::OK);
        // Only from the page, and only for someone who may attach to its session.
        let r = post_chat_at(&app, "/stop", &alice, None, origin, serde_json::json!({})).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let bob = person(&app, "p_2").await;
        let r = post_chat_at(&app, "/stop", &bob, Some(&chat_token(&bob)), origin, serde_json::json!({})).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert!(seen.lock().unwrap().is_empty());
        let r = post_chat_at(&app, "/stop", &alice, Some(&token), origin, serde_json::json!({})).await;
        assert_eq!(r.status(), StatusCode::OK, "{}", body(r).await);
        let calls = seen.lock().unwrap().clone();
        assert_eq!((calls[0].0.as_str(), calls[0].1.as_str()), ("interrupt", "p_1"));
        // With its page: the control plane takes this service's token only from a page's chat.
        assert_eq!(calls[0].2, serde_json::json!({"to": "review@agents", "page": "page:personal/2026-11-27-qa"}));
        // No longer believed to be working, so the waiting message is tried at once (the node refuses it while busy).
        assert_eq!(chat.seen("review@agents").unwrap().status, "unknown");
        chat.deliver(&app, "personal", "2026-11-27-qa").await;
        let calls = seen.lock().unwrap().clone();
        assert_eq!(calls[1].0, "say");
        assert_eq!(chat.history("personal", "2026-11-27-qa")[0].state.as_deref(), Some("sent"));
    }

    /// The chat's stream says it's ready with data, as a browser needs to dispatch the event at all.
    #[tokio::test]
    async fn the_chats_stream_events_carry_data() {
        let (app, _d, _) = chat_app(CHAT_PAGE).await;
        let alice = person(&app, "p_1").await;
        let r = get(&app, "/_/chat/personal/2026-11-27-qa/events", Some(&alice)).await;
        assert_eq!(r.status(), StatusCode::OK);
        let mut body = r.into_body().into_data_stream();
        let first = futures::StreamExt::next(&mut body).await.unwrap().unwrap();
        assert_eq!(String::from_utf8_lossy(&first), "event: ready\ndata: ready\n\n");
    }

    /// Pictures and files go with a message to a session that takes them, kept here only while it waits; past the
    /// limit is refused, and words too long for one line go as a text file (sc-10554).
    #[tokio::test]
    async fn attachments_go_with_the_say_and_long_words_as_a_file() {
        use base64::Engine as _;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let (app, d, seen) = chat_app(CHAT_PAGE).await;
        let alice = person(&app, "p_1").await;
        let (token, origin) = (chat_token(&alice), Some("https://pages.example"));
        let chat = app.chat.clone().unwrap();
        let png = b"\x89PNG\r\n\x1a\nrest".to_vec();
        let file = serde_json::json!({"text": "", "files": [{"name": "../logs/run 1.txt", "data": b64(b"log")}]});
        let idle = |say: Option<serde_json::Value>| chat::Seen {
            status: "blocked".into(),
            session_id: Some("s-1".into()),
            since: None,
            say,
        };
        chat.saw("review@agents", idle(None));
        let r = post_chat(&app, &alice, Some(&token), origin, file.clone()).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        assert!(body(r).await.contains("doesn't take files"));
        chat.saw("review@agents", idle(Some(serde_json::json!({"pictures": {"max": 2}, "files": {}}))));
        let st = body(get(&app, "/_/chat/personal/2026-11-27-qa", Some(&alice)).await).await;
        assert!(st.contains(r#""maxText":10000"#) && st.contains(r#""pictures":{"max":2,"#), "{st}");
        // A picture is told by its bytes.
        let bad = serde_json::json!({"text": "x", "images": [{"data": b64(b"<svg/>")}]});
        let r = post_chat(&app, &alice, Some(&token), origin, bad).await;
        assert!(body(r).await.contains("PNG and JPEG"));
        let r = post_chat(&app, &alice, Some(&token), origin, serde_json::json!({"text": "x".repeat(10_001)})).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "past 10,000 characters");
        let r = post_chat(&app, &alice, Some(&token), origin, serde_json::json!({"text": "é".repeat(10_000)})).await;
        assert_eq!(r.status(), StatusCode::OK, "10,000 characters, whatever their bytes");
        let msg = serde_json::json!({"text": "See these", "images": [{"data": b64(&png)}],
            "files": [{"name": "../logs/run 1.txt", "data": b64(b"log")}]});
        let r = post_chat(&app, &alice, Some(&token), origin, msg).await;
        let v: serde_json::Value = serde_json::from_str(&body(r).await).unwrap();
        let names: Vec<_> = v["message"]["attachments"].as_array().unwrap().iter().map(|a| a["name"].clone()).collect();
        assert_eq!(names, ["picture-1.png", "run 1.txt"]);
        let kept = d.path().join(".state/chat-files/personal/2026-11-27-qa").join(v["message"]["id"].as_str().unwrap());
        assert!(kept.join("0").exists() && kept.join("1").exists(), "kept while it waits");
        // Line breaks flattened past what one line holds: the words go as a file.
        let r = post_chat(&app, &alice, Some(&token), origin, serde_json::json!({"text": "a\n".repeat(4000)})).await;
        assert_eq!(r.status(), StatusCode::OK);
        chat.saw("review@agents", chat::Seen { status: "idle".into(), ..idle(None) });
        for _ in 0..3 {
            chat.deliver(&app, "personal", "2026-11-27-qa").await;
            let mut s = chat.seen("review@agents").unwrap();
            s.status = "idle".into();
            chat.saw("review@agents", s);
        }
        let calls = seen.lock().unwrap().clone();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert!(calls[0].2.get("images").is_none(), "words alone carry nothing more");
        assert_eq!(calls[1].2["text"], "[personal/2026-11-27-qa] See these");
        assert_eq!(calls[1].2["images"][0]["mediaType"], "image/png");
        assert_eq!(calls[1].2["images"][0]["data"], b64(&png));
        assert_eq!(calls[1].2["files"][0], serde_json::json!({"name": "run 1.txt", "data": b64(b"log")}));
        assert!(!kept.exists(), "gone once it's sent");
        let said = calls[2].2["text"].as_str().unwrap();
        assert!(said.starts_with("[personal/2026-11-27-qa] (my message is in the attached message-"), "{said}");
        let words = base64::engine::general_purpose::STANDARD.decode(calls[2].2["files"][0]["data"].as_str().unwrap());
        assert_eq!(words.unwrap(), "a\n".repeat(4000).trim().as_bytes());
    }

    #[tokio::test]
    async fn an_agents_reply_shows_in_the_chat_and_says_who_wrote_it() {
        let (app, _d, _) = chat_app(CHAT_PAGE).await;
        let reply = |caller: &str, text: &str| fleetlayer_protocol::link::PagesChatServe {
            space: "personal".into(),
            folder: "2026-11-27-qa".into(),
            caller: caller.into(),
            text: Some(text.into()),
            done: None,
            untrusted: caller.ends_with("@laptop"),
        };
        agent_chat(&app, reply("review@agents", "Done: **softened**.")).await.unwrap();
        agent_chat(&app, reply("other@laptop", "Me too <script>")).await.unwrap();
        let alice = person(&app, "p_1").await;
        let v: serde_json::Value =
            serde_json::from_str(&body(get(&app, "/_/chat/personal/2026-11-27-qa", Some(&alice)).await).await).unwrap();
        let m = v["messages"].as_array().unwrap();
        assert_eq!(m[0]["html"], "<p>Done: <strong>softened</strong>.</p>\n");
        assert_eq!(m[0].get("otherAgent"), None);
        assert_eq!(m[1]["otherAgent"], true);
        assert_eq!(m[1]["outside"], true);
        assert!(m[1]["html"].as_str().unwrap().contains("&lt;script&gt;"));
        let h =
            agent_chat(&app, fleetlayer_protocol::link::PagesChatServe { text: None, ..reply("review@agents", "") })
                .await
                .unwrap();
        assert_eq!(h["session"], "review@agents");
        assert_eq!(h["messages"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_untrusted_space_believes_only_its_listed_sessions_or_who_pushed_the_page() {
        // review@agents may write the page, but the space reads outside input and lists nobody: no chat.
        let (app, d, _) = chat_app_with(CHAT_PAGE, true, vec![]).await;
        let alice = person(&app, "p_1").await;
        assert!(!body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await.contains("data-chat="));
        // A push record (written by the receiver, in the state folder) is evidence.
        chat::record_push(&d.path().join(".state"), "personal", "2026-11-27-qa", "review@agents", false).unwrap();
        assert!(body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await.contains("data-chat="));
        // A space's list decides, whatever the policy says.
        let triage = CHAT_PAGE.replace("review@agents", "inbox@triage");
        let (app, _d, _) = chat_app_with(&triage, true, vec!["*@triage".into()]).await;
        let alice = person(&app, "p_1").await;
        let b = body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await;
        // Alice may not attach to inbox@triage: she sees its chat (to tag people) but may not ask it.
        assert!(b.contains("data-chat="), "it's believed: the list names it");
        assert!(!b.contains("may not speak to"));
        assert_eq!(json(get(&app, "/_/chat/personal/2026-11-27-qa", Some(&alice)).await).await["canAsk"], false);
        let (app, _d, _) = chat_app_with(CHAT_PAGE, false, vec!["*@triage".into()]).await;
        let alice = person(&app, "p_1").await;
        let b = body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await;
        assert!(!b.contains("data-chat=") && b.contains("review@agents, which its chat may not speak to"), "{b}");
    }

    #[tokio::test]
    async fn a_page_pushed_by_one_session_cant_name_another_without_a_list() {
        // Everyone may write the page here, but triage pushed a page that names review@agents.
        let (app, d, _) = chat_app(CHAT_PAGE).await;
        chat::record_push(&d.path().join(".state"), "personal", "2026-11-27-qa", "inbox@triage", true).unwrap();
        let alice = person(&app, "p_1").await;
        let b = body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await;
        assert!(!b.contains("data-chat=") && b.contains("review@agents, which its chat may not speak to"), "{b}");
    }

    // ------------------------------------------------------------ sharing

    /// The test site with sharing on: alice (`p_1`) may share the QA page, bob (`p_2`) only reads.
    pub(crate) fn app_with_shares() -> (Arc<App>, tempfile::TempDir) {
        let (base, d) = app();
        let checker = auth::Checker::Fixed(Box::new(|q: &str| {
            Ok(match q {
                "p_1 share page:personal/2026-11-27-qa" | "p_1 share page:personal/2026-11-26-mock" => true,
                q if q.contains(" write ") || q.contains(" share ") => false,
                q => q.starts_with("page:personal"),
            })
        }));
        let shares = share::Shares::open(&d.path().join(".state"), "https://share.example.com").unwrap();
        let app = App {
            history: None,
            state: std::path::PathBuf::new(),
            editing: Default::default(),
            spaces: base.spaces.clone(),
            auth: auth::Auth::new(Some(auth::LoginKey::new(KEY.into()).unwrap()), None, Some(checker)).unwrap(),
            trusted_proxies: vec![],
            login_hint: None,
            cache: Cache::default(),
            base_url: Some("https://pages.example".into()),
            apps_domain: None,
            broker: apps::Broker::default(),
            chat: None,
            shares: Some(Arc::new(shares)),
            private_behind_cloudflare: false,
        };
        (Arc::new(app), d)
    }

    async fn share_req(app: &Arc<App>, path: &str, sid: &str, token: Option<&str>, body: &str) -> Response {
        let mut req = Request::post(path)
            .header(header::COOKIE, format!("{}={sid}", auth::COOKIE))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, "https://pages.example");
        if let Some(t) = token {
            req = req.header("x-pages-share", t);
        }
        let mut req = req.body(Body::from(body.to_string())).unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        router(app.clone()).oneshot(req).await.unwrap()
    }

    async fn json(r: Response) -> serde_json::Value {
        serde_json::from_str(&body(r).await).unwrap()
    }

    #[tokio::test]
    async fn a_person_who_may_change_a_page_shares_it_and_stops_sharing_it() {
        let (app, _d) = app_with_shares();
        let alice = person(&app, "p_1").await;
        let page = body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await;
        let tok = share_token(&alice);
        assert!(page.contains(&format!(r#"data-share="personal/2026-11-27-qa" data-share-token="{tok}""#)), "{page}");
        assert!(!page.contains("data-shared"));
        let st = json(get(&app, "/_/share/personal/2026-11-27-qa", Some(&alice)).await).await;
        assert_eq!(st["shared"], false);
        assert_eq!(st["canShare"], true);

        let r = share_req(&app, "/_/share/personal/2026-11-27-qa", &alice, Some(&tok), r#"{"days":7}"#).await;
        assert_eq!(r.status(), StatusCode::OK);
        let made = json(r).await;
        let url = made["url"].as_str().unwrap().to_string();
        assert!(url.starts_with("https://share.example.com/s/"), "{url}");
        assert_eq!(made["by"], "person:alice");
        assert_eq!(made["mine"], true, "the pane says 'Shared by you' straight after sharing");
        assert!(made["expires"].is_string());
        // The link isn't shown again: only its hash is kept.
        let st = json(get(&app, "/_/share/personal/2026-11-27-qa", Some(&alice)).await).await;
        assert_eq!(st["shared"], true);
        assert!(st.get("url").is_none());
        let page = body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await;
        assert!(page.contains(r#"data-shared="1""#));
        let list = body(get(&app, "/personal/", Some(&alice)).await).await;
        assert!(list.contains("badge-shared"), "{list}");

        let token = url.trim_end_matches('/').rsplit('/').next().unwrap();
        assert!(app.shares.as_ref().unwrap().find(token).is_some());
        let r = share_req(&app, "/_/share/personal/2026-11-27-qa/unshare", &alice, Some(&tok), "").await;
        assert_eq!(r.status(), StatusCode::OK);
        assert!(app.shares.as_ref().unwrap().find(token).is_none());
    }

    #[tokio::test]
    async fn sharing_is_refused_to_readers_the_login_key_and_requests_from_elsewhere() {
        let (app, _d) = app_with_shares();
        let bob = person(&app, "p_2").await;
        let bob_tok = share_token(&bob);
        let st = json(get(&app, "/_/share/personal/2026-11-27-qa", Some(&bob)).await).await;
        assert_eq!(st["canShare"], false);
        let r = share_req(&app, "/_/share/personal/2026-11-27-qa", &bob, Some(&bob_tok), "{}").await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);

        let key = signed_in(&app).await;
        let page = body(get(&app, "/personal/2026-11-27-qa/", Some(&key)).await).await;
        assert!(!page.contains("data-share"), "no Share button for the login key");
        let r = share_req(&app, "/_/share/personal/2026-11-27-qa", &key, Some(&share_token(&key)), "{}").await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);

        let alice = person(&app, "p_1").await;
        // No token, someone else's token, or another origin.
        assert_eq!(
            share_req(&app, "/_/share/personal/2026-11-27-qa", &alice, None, "{}").await.status(),
            StatusCode::FORBIDDEN
        );
        let r = share_req(&app, "/_/share/personal/2026-11-27-qa", &alice, Some(&bob_tok), "{}").await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let r = share_req(&app, "/_/share/personal/2026-11-27-qa", &alice, Some(&chat_token(&alice)), "{}").await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "the chat's token isn't the share's");
        let mut req = Request::post("/_/share/personal/2026-11-27-qa")
            .header(header::COOKIE, format!("{}={alice}", auth::COOKIE))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, "https://evil.example")
            .header("x-pages-share", share_token(&alice))
            .body(Body::from("{}"))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        assert_eq!(router(app.clone()).oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
        // A page that isn't there, an expiry out of range.
        let tok = share_token(&alice);
        let r = share_req(&app, "/_/share/personal/2026-11-01-gone", &alice, Some(&tok), "{}").await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        let r = share_req(&app, "/_/share/personal/2026-11-27-qa", &alice, Some(&tok), r#"{"days":0}"#).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        assert!(app.shares.as_ref().unwrap().for_page("personal", "2026-11-27-qa").is_none());

        // Bob can't stop alice's share either.
        share_req(&app, "/_/share/personal/2026-11-27-qa", &alice, Some(&tok), "{}").await;
        let r = share_req(&app, "/_/share/personal/2026-11-27-qa/unshare", &bob, Some(&bob_tok), "").await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert!(app.shares.as_ref().unwrap().for_page("personal", "2026-11-27-qa").is_some());
    }

    /// A fleet the chat can't read for longer than a plane's restart is a problem on `/healthz`, and a read that works
    /// clears it (sc-11863).
    #[tokio::test]
    async fn a_fleet_the_chat_cant_read_shows_on_healthz() {
        let (app, _d, _seen) = chat_app_with("---\nsession: review@agents\n---\n# T\n\nS.\n", false, vec![]).await;
        let chat = app.chat.clone().unwrap();
        assert!(app.problems().is_empty());
        chat.fleet_failed_for_test("503 Service Unavailable: no", Duration::from_secs(30));
        assert!(app.problems().is_empty(), "a short failure isn't a problem yet");
        chat.fleet_failed_for_test("503 Service Unavailable: no", Duration::from_secs(180));
        let p = app.problems();
        assert!(p.len() == 1 && p[0].contains("can't read the fleet") && p[0].contains("503"), "{p:?}");
        chat.read_fleet().await;
        assert!(app.problems().is_empty(), "{:?}", app.problems());
    }

    /// A chat reading the fleet from the control plane at `url`, with its folder.
    fn chat_on(url: String) -> (chat::Chat, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        let tok = d.path().join("token");
        std::fs::write(&tok, "delegate-token").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tok, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let control = chat::Control::new(&chat::ControlConfig { url, token_file: tok }, d.path()).unwrap();
        (chat::Chat::new(control, &d.path().join(".state")).unwrap(), d)
    }

    /// A fleet read that fails (the plane restarting) is tried again in seconds, not at the idle five-minute read, so a
    /// short restart is over before it's a problem (sc-11863).
    #[tokio::test]
    async fn a_failed_fleet_read_is_retried_soon() {
        // Nothing listens there: a plane that's down.
        let down = format!("http://127.0.0.1:{}", {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        });
        let (chat, _d) = chat_on(down);
        assert_eq!(chat.idle_read_after_for_test(), Duration::from_secs(300));
        chat.read_fleet().await;
        assert_eq!(chat.idle_read_after_for_test(), Duration::from_secs(5));
        assert!(chat.fleet_problem().is_none(), "not a problem while a restart may be going on");
    }

    /// A plane that refuses the token (403) is up and won't change its mind: a problem at once (sc-11879).
    #[tokio::test]
    async fn a_refused_fleet_read_is_a_problem_at_once() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut c, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = c.read(&mut buf).await;
                let body = r#"{"code":"forbidden","message":"this token can't read the fleet"}"#;
                let answer = format!(
                    "HTTP/1.1 403 Forbidden\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = c.write_all(answer.as_bytes()).await;
            }
        });
        let (chat, _d) = chat_on(url);
        chat.read_fleet().await;
        let p = chat.fleet_problem().expect("a refusal is a problem at once");
        assert!(p.contains("403") && p.contains("can't read the fleet"), "{p}");
    }

    #[tokio::test]
    async fn a_link_stops_when_its_sharer_loses_the_right_or_its_folder_goes() {
        let (app, d) = app_with_shares();
        let shares = app.shares.as_ref().unwrap();
        let alice = share::Sharer { by: "person:alice".into(), sub: "p_1".into(), tenant: "home".into() };
        let bob = share::Sharer { by: "person:bob".into(), sub: "p_2".into(), tenant: "home".into() };
        shares.create("personal", "2026-11-27-qa", &alice, None).unwrap();
        // Shared by someone who may no longer share it (the checker says p_2 may share nothing).
        shares.create("personal", "2026-11-26-mock", &bob, None).unwrap();
        check_shares(&app).await;
        assert!(shares.for_page("personal", "2026-11-27-qa").is_some());
        assert!(shares.for_page("personal", "2026-11-26-mock").is_none());
        std::fs::remove_dir_all(d.path().join("2026-11-27-qa")).unwrap();
        check_shares(&app).await;
        assert!(shares.for_page("personal", "2026-11-27-qa").is_none());
    }

    #[tokio::test]
    async fn a_link_stays_while_an_approval_waits_lapses_or_was_never_asked_and_stops_on_a_refusal() {
        use fleetlayer_protocol::link::AccessDecision;
        let (base, d) = app_with_shares();
        for f in ["2026-11-20-pending", "2026-11-21-not-asked", "2026-11-22-refused", "2026-11-23-no"] {
            std::fs::create_dir_all(d.path().join(f)).unwrap();
        }
        let checker = auth::Checker::Full(Box::new(|a: &fleetlayer_protocol::link::AccessCheck| {
            assert!(a.peek, "the minute's check only looks");
            Ok(match a.to.as_str() {
                "page:personal/2026-11-20-pending" => {
                    AccessDecision { pending: Some("ap_1".into()), ..Default::default() }
                }
                "page:personal/2026-11-21-not-asked" => AccessDecision { not_asked: true, ..Default::default() },
                "page:personal/2026-11-22-refused" => {
                    AccessDecision { refused: Some("ap_2".into()), ..Default::default() }
                }
                _ => AccessDecision::default(),
            })
        }));
        let shares = base.shares.clone().unwrap();
        let app = Arc::new(App {
            history: None,
            state: std::path::PathBuf::new(),
            editing: Default::default(),
            spaces: base.spaces.clone(),
            auth: auth::Auth::new(Some(auth::LoginKey::new(KEY.into()).unwrap()), None, Some(checker)).unwrap(),
            trusted_proxies: vec![],
            login_hint: None,
            cache: Cache::default(),
            base_url: Some("https://pages.example".into()),
            apps_domain: None,
            broker: apps::Broker::default(),
            chat: None,
            shares: Some(shares.clone()),
            private_behind_cloudflare: false,
        });
        let alice = share::Sharer { by: "person:alice".into(), sub: "p_1".into(), tenant: "home".into() };
        for f in ["2026-11-20-pending", "2026-11-21-not-asked", "2026-11-22-refused", "2026-11-23-no"] {
            shares.create("personal", f, &alice, None).unwrap();
        }
        check_shares(&app).await;
        assert!(shares.for_page("personal", "2026-11-20-pending").is_some());
        assert!(shares.for_page("personal", "2026-11-21-not-asked").is_some());
        assert!(shares.for_page("personal", "2026-11-22-refused").is_none());
        assert!(shares.for_page("personal", "2026-11-23-no").is_none());
    }

    #[tokio::test]
    async fn with_sharing_on_a_request_through_the_tunnel_never_reaches_the_private_site() {
        let (app, _d) = app_with_shares();
        let alice = person(&app, "p_1").await;
        let mut req = Request::get("/personal/2026-11-27-qa/")
            .header(header::COOKIE, format!("{}={alice}", auth::COOKIE))
            .header("cf-connecting-ip", "203.0.113.9")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        assert_eq!(router(app.clone()).oneshot(req).await.unwrap().status(), StatusCode::MISDIRECTED_REQUEST);
        // Without sharing, Cloudflare's headers are nothing special.
        let (plain, _d2) = tests::app();
        let key = signed_in(&plain).await;
        let mut req = Request::get("/personal/2026-11-27-qa/")
            .header(header::COOKIE, format!("{}={key}", auth::COOKIE))
            .header("cf-connecting-ip", "203.0.113.9")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        assert_eq!(router(plain.clone()).oneshot(req).await.unwrap().status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_reader_that_stops_taking_a_file_lets_its_slot_go_and_a_range_sends_only_its_bytes() {
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("big.bin");
        std::fs::write(&path, vec![7u8; 256 * 1024]).unwrap();
        // Nobody reads the body: the slot comes back once the reader has stalled.
        let limits = SendLimits { permit: SLOTS.try_acquire().unwrap(), stall: Duration::from_millis(100) };
        let res = file_body(std::fs::File::open(&path).unwrap(), 256 * 1024, &HeaderMap::new(), Some(limits));
        assert_eq!(SLOTS.available_permits(), 0);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(SLOTS.available_permits(), 1, "a stalled body gives its slot back");
        drop(res);
        // A range of a big file sends just those bytes, and the slot comes back when it's done.
        let mut h = HeaderMap::new();
        h.insert(header::RANGE, HeaderValue::from_static("bytes=1000-1009"));
        let limits = SendLimits { permit: SLOTS.try_acquire().unwrap(), stall: Duration::from_secs(30) };
        let res = file_body(std::fs::File::open(&path).unwrap(), 256 * 1024, &h, Some(limits));
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        let got = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 10);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(SLOTS.available_permits(), 1);
    }

    // ------------------------------------------------------------ sharing with people

    type Calls = Arc<std::sync::Mutex<Vec<(String, String, serde_json::Value)>>>;

    /// A control plane that keeps shares with people in memory. `p_1` (alice) may share every page; a handle `nobody`
    /// is refused and `later` waits for an approval.
    async fn fake_share_control() -> (String, Calls) {
        use std::collections::HashMap;
        let calls: Calls = Default::default();
        let store: Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Default::default();
        let person =
            |h: &HeaderMap| h.get("fleetlayer-person").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let (c1, s1) = (calls.clone(), store.clone());
        let list = move |h: HeaderMap, Query(q): Query<HashMap<String, String>>| {
            let (c, s) = (c1.clone(), s1.clone());
            async move {
                let who = person(&h);
                c.lock().unwrap().push(("list".into(), who.clone(), serde_json::json!(q)));
                let all = s.lock().unwrap().clone();
                if q.get("with").map(String::as_str) == Some("me") {
                    let mine: Vec<_> = all.into_iter().filter(|x| x["with"]["id"] == who.as_str()).collect();
                    return axum::Json(serde_json::json!({ "shares": mine }));
                }
                let to = q.get("to").cloned().unwrap_or_default();
                let of: Vec<_> = all.into_iter().filter(|x| x["to"] == to.as_str()).collect();
                axum::Json(serde_json::json!({ "shares": of, "may_share": who == "p_1" }))
            }
        };
        let (c2, s2) = (calls.clone(), store.clone());
        let add = move |h: HeaderMap, axum::Json(v): axum::Json<serde_json::Value>| {
            let (c, s) = (c2.clone(), s2.clone());
            async move {
                c.lock().unwrap().push(("share".into(), person(&h), v.clone()));
                let with = v["with"].as_str().unwrap_or_default().to_string();
                match with.as_str() {
                    "nobody" => {
                        return (
                            StatusCode::FORBIDDEN,
                            axum::Json(serde_json::json!({"error": "There's no one called nobody here."})),
                        );
                    }
                    "later" => {
                        return (
                            StatusCode::ACCEPTED,
                            axum::Json(
                                serde_json::json!({"pending": "ap_1", "reason": "It waits for Nathan's approval."}),
                            ),
                        );
                    }
                    _ => {}
                }
                let mut s = s.lock().unwrap();
                let share = serde_json::json!({
                    "id": format!("sh_{}", s.len() + 1),
                    "to": v["to"],
                    "with": {"id": format!("p_{with}"), "handle": with, "name": "David Example"},
                    "by": "person:alice",
                    "at": "2026-12-01T00:00:00Z",
                    "until": v["until"],
                });
                s.push(share.clone());
                (StatusCode::OK, axum::Json(serde_json::json!({ "share": share })))
            }
        };
        let (c3, s3) = (calls.clone(), store.clone());
        let end = move |h: HeaderMap, UrlPath(id): UrlPath<String>| {
            let (c, s) = (c3.clone(), s3.clone());
            async move {
                c.lock().unwrap().push(("end".into(), person(&h), serde_json::json!(id)));
                s.lock().unwrap().retain(|x| x["id"] != id.as_str());
                axum::Json(serde_json::json!({ "ended": true }))
            }
        };
        let (c4, s4) = (calls.clone(), store.clone());
        let hosted = move |h: HeaderMap, Query(q): Query<HashMap<String, String>>| {
            let (c, s) = (c4.clone(), s4.clone());
            async move {
                c.lock().unwrap().push(("hosted".into(), person(&h), serde_json::json!(q)));
                let all: Vec<_> =
                    s.lock().unwrap().iter().map(|x| serde_json::json!({"id": x["id"], "to": x["to"]})).collect();
                axum::Json(serde_json::json!({ "shares": all }))
            }
        };
        let r = Router::new()
            .route("/v1/shares/hosted", axum::routing::get(hosted))
            .route("/v1/shares", axum::routing::get(list).post(add))
            .route("/v1/shares/{id}/end", post(end))
            .route(
                "/v1/shares/people",
                axum::routing::get(|| async {
                    axum::Json(serde_json::json!({"people": [{"handle": "david", "name": "David Example"}]}))
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
        (url, calls)
    }

    /// Pages with sharing with people (`control:`) and no link sharing: alice (`p_1`) reads the space, `p_david` reads
    /// only the QA page (as a share would let them).
    async fn people_app() -> (Arc<App>, tempfile::TempDir, Calls) {
        let (base, d) = app();
        let (url, calls) = fake_share_control().await;
        let tok = d.path().join("token");
        std::fs::write(&tok, "delegate-token").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tok, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let control = chat::Control::new(&chat::ControlConfig { url, token_file: tok }, d.path()).unwrap();
        let chat = Arc::new(chat::Chat::new(control, &d.path().join(".state")).unwrap());
        // The whole question, so who is asking counts (a `Fixed` checker sees only the target of a read).
        let checker = auth::Checker::Full(Box::new(|a: &fleetlayer_protocol::link::AccessCheck| {
            let allowed = match (a.who.as_str(), a.can.as_str(), a.to.as_str()) {
                ("p_david", "read", "page:personal/2026-11-27-qa") => true,
                ("p_david", ..) => false,
                (_, "write" | "attach", _) => false,
                (_, _, t) => t.starts_with("page:personal"),
            };
            Ok(fleetlayer_protocol::link::AccessDecision { allowed, ..Default::default() })
        }));
        let app = App {
            history: None,
            state: std::path::PathBuf::new(),
            editing: Default::default(),
            spaces: base.spaces.clone(),
            auth: auth::Auth::new(Some(auth::LoginKey::new(KEY.into()).unwrap()), None, Some(checker)).unwrap(),
            trusted_proxies: vec![],
            login_hint: None,
            cache: Cache::default(),
            base_url: Some("https://pages.example".into()),
            apps_domain: None,
            broker: apps::Broker::default(),
            chat: Some(chat),
            shares: None,
            private_behind_cloudflare: false,
        };
        (Arc::new(app), d, calls)
    }

    async fn someone(app: &Arc<App>, sub: &str, handle: &str) -> String {
        app.auth
            .start(Viewer {
                person: Some(auth::Person {
                    sub: sub.into(),
                    tenant: "home".into(),
                    handle: Some(handle.into()),
                    name: None,
                    sid: None,
                }),
            })
            .await
    }

    #[tokio::test]
    async fn a_person_shares_a_page_with_someone_and_takes_it_back() {
        let (app, _d, calls) = people_app().await;
        let alice = someone(&app, "p_1", "alice").await;
        let page = body(get(&app, "/personal/2026-11-27-qa/", Some(&alice)).await).await;
        assert!(page.contains(r#"data-share-people="1""#) && !page.contains("data-share-link"), "{page}");
        let st = json(get(&app, "/_/share/personal/2026-11-27-qa", Some(&alice)).await).await;
        assert_eq!(st["link"], false);
        assert_eq!(st["people"]["mayShare"], true);
        assert_eq!(st["people"]["shares"], serde_json::json!([]));
        let (to, who, q) = calls.lock().unwrap().last().cloned().unwrap();
        assert_eq!((to.as_str(), who.as_str()), ("list", "p_1"));
        assert_eq!(q["to"], "page:personal/2026-11-27-qa");

        let tok = share_token(&alice);
        let people = "/_/share/personal/2026-11-27-qa/people";
        let r = share_req(&app, people, &alice, Some(&tok), r#"{"with":"@David","days":7}"#).await;
        assert_eq!(r.status(), StatusCode::OK);
        let out = json(r).await;
        assert_eq!(out["added"]["handle"], "david");
        assert_eq!(out["people"]["shares"][0]["name"], "David Example");
        assert_eq!(out["people"]["shares"][0]["by"], "alice");
        let sent = calls.lock().unwrap().iter().find(|c| c.0 == "share").cloned().unwrap();
        assert_eq!(sent.1, "p_1", "as the signed-in person");
        assert_eq!(sent.2["to"], "page:personal/2026-11-27-qa");
        assert_eq!(sent.2["with"], "david");
        assert!(sent.2["until"].as_str().is_some_and(|u| u.starts_with("20")), "{sent:?}");
        assert!(sent.2["why"].as_str().unwrap().contains("david"));

        let id = out["people"]["shares"][0]["id"].as_str().unwrap().to_string();
        let r = share_req(&app, &format!("{people}/{id}/remove"), &alice, Some(&tok), "{}").await;
        assert_eq!(json(r).await["people"]["shares"], serde_json::json!([]));
        assert!(calls.lock().unwrap().iter().any(|c| c.0 == "end" && c.2 == serde_json::json!(id)));
    }

    #[tokio::test]
    async fn a_share_with_people_ends_when_its_pages_folder_goes() {
        let (app, d, calls) = people_app().await;
        let alice = someone(&app, "p_1", "alice").await;
        let tok = share_token(&alice);
        let r =
            share_req(&app, "/_/share/personal/2026-11-27-qa/people", &alice, Some(&tok), r#"{"with":"david"}"#).await;
        assert_eq!(r.status(), StatusCode::OK);
        check_shares(&app).await;
        assert!(!calls.lock().unwrap().iter().any(|c| c.0 == "end"), "the folder is there: the share stays");
        std::fs::remove_dir_all(d.path().join("2026-11-27-qa")).unwrap();
        check_shares(&app).await;
        let calls = calls.lock().unwrap();
        let end = calls.iter().find(|c| c.0 == "end").expect("ended");
        assert_eq!(end.1, "", "ended as the service itself, naming no person");
        assert!(calls.iter().any(|c| c.0 == "hosted" && c.2["spaces"] == "personal"));
    }

    #[tokio::test]
    async fn sharing_with_people_is_refused_from_elsewhere_and_says_what_the_control_plane_said() {
        let (app, _d, calls) = people_app().await;
        let alice = someone(&app, "p_1", "alice").await;
        let tok = share_token(&alice);
        let people = "/_/share/personal/2026-11-27-qa/people";
        assert_eq!(share_req(&app, people, &alice, None, r#"{"with":"david"}"#).await.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            share_req(&app, people, &alice, Some(&tok), r#"{"with":"da vid"}"#).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            share_req(&app, people, &alice, Some(&tok), r#"{"with":"david","days":0}"#).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert!(!calls.lock().unwrap().iter().any(|c| c.0 == "share"), "nothing reached the control plane");
        let r = share_req(&app, people, &alice, Some(&tok), r#"{"with":"nobody"}"#).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert_eq!(json(r).await["error"], "There's no one called nobody here.");
        let r = share_req(&app, people, &alice, Some(&tok), r#"{"with":"later"}"#).await;
        assert_eq!(r.status(), StatusCode::OK);
        let out = json(r).await;
        assert_eq!(out["pending"], "ap_1");
        assert_eq!(out["message"], "It waits for Nathan's approval.");
        // A page the person can't read isn't there to share.
        let david = someone(&app, "p_david", "david").await;
        let r = share_req(
            &app,
            "/_/share/personal/2026-11-26-mock/people",
            &david,
            Some(&share_token(&david)),
            r#"{"with":"alice"}"#,
        )
        .await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        let r = get(&app, "/_/share/personal/2026-11-27-qa/people/suggest", Some(&alice)).await;
        assert_eq!(json(r).await["people"][0]["handle"], "david");
    }

    #[tokio::test]
    async fn a_page_shared_with_someone_opens_for_them_and_is_listed_on_their_front_page() {
        let (app, _d, _calls) = people_app().await;
        let alice = someone(&app, "p_1", "alice").await;
        let r = share_req(
            &app,
            "/_/share/personal/2026-11-27-qa/people",
            &alice,
            Some(&share_token(&alice)),
            r#"{"with":"david"}"#,
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK);
        let david = someone(&app, "p_david", "david").await;
        let r = get(&app, "/", Some(&david)).await;
        assert_eq!(r.status(), StatusCode::OK);
        let b = body(r).await;
        assert!(b.contains("<h1>Shared with you</h1>") && b.contains(r#"href="/personal/2026-11-27-qa/""#), "{b}");
        assert!(b.contains("QA round") && b.contains("From alice") && !b.contains("Nothing shared"), "{b}");
        // The page, its files and its live updates open; the space list doesn't.
        assert!(body(get(&app, "/personal/2026-11-27-qa/", Some(&david)).await).await.contains("<h1>QA round</h1>"));
        assert_eq!(get(&app, "/personal/2026-11-27-qa/img/a.svg", Some(&david)).await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/_/events?path=personal/2026-11-27-qa", Some(&david)).await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/personal/", Some(&david)).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(get(&app, "/personal/2026-11-26-mock/", Some(&david)).await.status(), StatusCode::NOT_FOUND);
        // Someone with a space and a shared page sees both.
        let r = get(&app, "/", Some(&alice)).await;
        assert_eq!(r.headers()[header::LOCATION], "/personal/", "alice has one space and nothing shared with her");
    }
}
