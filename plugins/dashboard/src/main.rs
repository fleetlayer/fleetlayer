//! fleetlayer-dashboard: Fleetlayer's web dashboard (`docs/dashboard.md`). Machines and their plugins, sessions, live
//! events, approvals and admin windows, readings, and an architecture diagram of the fleet, behind Fleetlayer's sign-in. It reads and
//! acts only through the control plane's API, with a token of its own: anything it shows or does, the CLI and the API
//! can do too.
//!
//! ```yaml
//! - name: dashboard
//!   command: fleetlayer-dashboard
//!   grants: [access.check]
//!   config:
//!     listen: 127.0.0.1:0
//!     base_url: https://dashboard.example.com
//!     control:
//!       url: https://control.example.com
//!       token_file: ~/.config/fleetlayer/dashboard/control-token
//!     signin:
//!       issuer: https://signin.example.com
//!       secret_file: ~/.config/fleetlayer/signin-clients/dashboard
//! ```
//!
//! Run by a node, it serves as long as the node keeps it running. `fleetlayer-dashboard serve <config.json>` runs the
//! same service on its own; `fleetlayer-dashboard demo` serves a made-up fleet on this machine, for trying it out and
//! for screenshots.

mod admin;
mod arch;
mod auth;
mod browser_keys;
mod capacity;
mod chat;
mod control;
mod demo;
mod first_run;
mod icons;
mod leases;
mod live;
mod managers;
mod model;
mod names;
mod new_session;
mod out_of_usage;
mod overflow_cap;
mod panel;
mod pictures;
mod prompt;
mod questions;
mod services;
mod session_store;
mod settings;
mod share;
mod sync;
mod through_node;
mod todo;
mod trend;
mod usage;
mod view_only;
mod views;
mod waiting;
mod web;

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{self, NodeMeta, PluginMeta, Roles, meta_key};
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    listen: SocketAddr,
    /// The address people open (`https://dashboard.example.com`). Required with `signin`.
    #[serde(default)]
    base_url: Option<String>,
    /// In place of `base_url`, a file holding it, read at start (a hosted cell's, from its own Secret: the settings
    /// are the same for every cell). While the file isn't there, the dashboard says sign-in isn't set up yet.
    #[serde(default)]
    base_url_file: Option<PathBuf>,
    /// The control plane this dashboard shows.
    control: ControlConfig,
    /// Sign people in through Fleetlayer's sign-in service (`docs/plugins/signin.md`).
    #[serde(default)]
    signin: Option<Signin>,
    /// A login key's file (at least 32 random characters), for a dashboard without the sign-in service. Whoever has
    /// the key may do everything the dashboard's token allows.
    #[serde(default)]
    login_file: Option<PathBuf>,
    #[serde(default)]
    trusted_proxies: Vec<IpAddr>,
    #[serde(default)]
    heartbeat: Option<Heartbeat>,
    /// Show everything and change nothing: the routes that would change something aren't served, their forms aren't
    /// shown, and session pages say the dashboard is view-only where the message box would be.
    #[serde(default)]
    view_only: bool,
    /// Sign browsers in with their own keys, paired by the plane's owner from the Fleetlayer app
    /// (`docs/browser-keys.md`): for a view-only dashboard with no sign-in service (a hosted cell's), with a `view`
    /// token and `base_url`, the address browsers are paired on.
    #[serde(default)]
    browser_keys: bool,
    /// All its state: the sign-in sessions (`sessions.json`), so a restart signs nobody out. By default
    /// `~/.local/state/fleetlayer/dashboard`.
    #[serde(default)]
    state_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlConfig {
    /// The control plane's API address (`https://control.example.com`, or `http://127.0.0.1:7600` on one machine).
    url: String,
    /// A token from `fleetlayer admin token add dashboard --scope delegate`, so each signed-in person decides as
    /// themselves (or `admin` for a login key only, `read` to only look), in a file only this Unix user reads. Not
    /// needed by a view-only dashboard with no way to sign in yet, which asks the control plane nothing.
    #[serde(default)]
    token_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Signin {
    issuer: String,
    /// The client's name in the sign-in service's `clients`, and `service:<name>` in the policy.
    #[serde(default = "dashboard_client")]
    client: String,
    secret_file: PathBuf,
}

fn dashboard_client() -> String {
    "dashboard".into()
}

/// Pushed every minute (Gatus external-endpoint style), failing when the control plane can't be read with the
/// dashboard's token: the dashboard would show nothing then, though it still answers.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Heartbeat {
    url: String,
    token_file: PathBuf,
}

fn expand(home: &Path, p: &Path) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p.to_path_buf(),
    }
}

fn read_secret(home: &Path, f: &Path, what: &str) -> anyhow::Result<String> {
    let f = expand(home, f);
    let s = std::fs::read_to_string(&f).map_err(|e| anyhow::anyhow!("reading {what} {}: {e}", f.display()))?;
    let s = s.trim().to_string();
    anyhow::ensure!(!s.is_empty(), "{what} {} is empty", f.display());
    Ok(s)
}

/// Fill `base_url` from `base_url_file`: false while the file isn't there (or empty).
fn base_url_from_file(cfg: &mut Config, home: &Path) -> anyhow::Result<bool> {
    let Some(f) = cfg.base_url_file.as_deref() else {
        return Ok(true);
    };
    anyhow::ensure!(cfg.base_url.is_none(), "base_url and base_url_file: give one or the other");
    let f = expand(home, f);
    match std::fs::read_to_string(&f) {
        Ok(t) if !t.trim().is_empty() => {
            cfg.base_url = Some(t.trim().to_string());
            Ok(true)
        }
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => anyhow::bail!("reading base_url_file {}: {e}", f.display()),
    }
}

fn check_base_url(base: Option<&str>) -> anyhow::Result<()> {
    if let Some(b) = base.and_then(|b| b.strip_prefix("http://")) {
        let host = b.split(['/', ':']).next().unwrap_or_default();
        anyhow::ensure!(
            host == "localhost" || host.ends_with(".localhost") || host == "127.0.0.1",
            "base_url uses plain http, which is only allowed on this machine (localhost); use https behind a proxy"
        );
    }
    Ok(())
}

fn build(
    cfg: Config,
    home: &Path,
    peer: Option<&Peer>,
) -> anyhow::Result<(Arc<web::App>, SocketAddr, Option<Heartbeat>)> {
    check_base_url(cfg.base_url.as_deref())?;
    let token_file = cfg.control.token_file.as_deref().ok_or_else(|| anyhow::anyhow!("control needs token_file"))?;
    let token = read_secret(home, token_file, "the control plane token")?;
    let source = model::Source::Control(control::Control::new(&cfg.control.url, &token)?);
    let key = match &cfg.login_file {
        Some(f) => Some(auth::LoginKey::new(read_secret(home, f, "the login file")?)?),
        None => None,
    };
    let oidc = match &cfg.signin {
        Some(s) => {
            let base = cfg.base_url.as_deref().ok_or_else(|| anyhow::anyhow!("signin needs base_url"))?;
            let secret = read_secret(home, &s.secret_file, "the sign-in client secret")?;
            Some(fleetlayer_oidc::Oidc::new(&s.issuer, &s.client, &secret, base)?)
        }
        None => None,
    };
    let checker = peer.map(|p| auth::Checker::Node(p.clone()));
    let client = cfg.signin.as_ref().map(|s| s.client.clone()).unwrap_or_else(dashboard_client);
    let browser = if cfg.browser_keys {
        anyhow::ensure!(cfg.view_only, "browser_keys is for a view_only dashboard only");
        let base = cfg.base_url.as_deref().ok_or_else(|| anyhow::anyhow!("browser_keys needs base_url"))?;
        Some(browser_keys::Browser::new(base)?)
    } else {
        None
    };
    let state_dir =
        cfg.state_dir.as_deref().map_or_else(|| home.join(".local/state/fleetlayer/dashboard"), |d| expand(home, d));
    let mut app = web::App::new(
        source,
        auth::Auth::new(key, oidc, checker, client, browser.is_some())?.keep_sessions_in(&state_dir),
        cfg.base_url.map(|b| b.trim_end_matches('/').to_string()),
        cfg.trusted_proxies,
    );
    app.issuer = cfg.signin.as_ref().map(|s| s.issuer.trim_end_matches('/').to_string());
    app.view_only = cfg.view_only;
    app.browser = browser;
    app.node = peer.cloned();
    if let Some(p) = peer {
        app.cache.open_through(p.clone());
    }
    let heartbeat = cfg.heartbeat.map(|h| Heartbeat { token_file: expand(home, &h.token_file), ..h });
    Ok((Arc::new(app), cfg.listen, heartbeat))
}

async fn beat(hb: &Heartbeat, problem: Option<&str>) {
    let token = match std::fs::read_to_string(&hb.token_file) {
        Ok(t) => t,
        Err(e) => return tracing::warn!("reading the heartbeat token {}: {e}", hb.token_file.display()),
    };
    let mut url = format!("{}{}success={}", hb.url, if hb.url.contains('?') { '&' } else { '?' }, problem.is_none());
    if let Some(p) = problem {
        url.push_str("&error=");
        url.push_str(&form_urlencoded::byte_serialize(p.as_bytes()).collect::<String>());
    }
    let res = reqwest::Client::new().post(&url).bearer_auth(token.trim()).timeout(Duration::from_secs(20)).send().await;
    if let Err(e) = res.and_then(|r| r.error_for_status()) {
        tracing::warn!("the heartbeat: {e}");
    }
}

fn loopback_if_any(a: SocketAddr) -> SocketAddr {
    if a.ip().is_unspecified() { SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), a.port()) } else { a }
}

/// The web service and its heartbeat, until the web service stops. Under a node, it tells the node where it listens,
/// so a gateway routes `dashboard.<domain>` to it.
async fn run(
    app: Arc<web::App>,
    listen: SocketAddr,
    heartbeat: Option<Heartbeat>,
    peer: Option<Peer>,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(listen).await?;
    let bound = loopback_if_any(listener.local_addr()?);
    tracing::info!(%bound, "dashboard listening");
    if let Some(peer) = &peer {
        peer.notify(
            ext::method::SERVICE_LISTENING,
            &ext::ServiceListening {
                name: "dashboard".into(),
                url: format!("http://{bound}"),
                health: Some("/healthz".into()),
                hosts: vec![],
                address: app.base_url.clone(),
            },
        );
    }
    // Pages show what's kept and this reads it again in the background, so no page waits on the control plane.
    tokio::spawn(crate::model::Cache::refresher(app.clone()));
    let a = app.clone();
    tokio::spawn(async move {
        let mut last: Option<String> = None;
        loop {
            a.refresh_scope().await;
            let problem = a.problem().await;
            if problem != last {
                match &problem {
                    Some(p) => tracing::warn!("{p}"),
                    None if last.is_some() => tracing::info!("the control plane answers again"),
                    None => {}
                }
                last = problem.clone();
            }
            // Every minute, so the node notices if this loop stops (it says so after a silence).
            if let Some(peer) = &peer {
                peer.notify(
                    ext::method::PLUGIN_STATUS,
                    &ext::PluginStatusReport { problem: problem.clone(), detail: json!({}) },
                );
            }
            if let Some(hb) = &heartbeat {
                beat(hb, problem.as_deref()).await;
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    web::serve(app, listener).await
}

#[derive(Default)]
struct Plugin {
    started: Mutex<bool>,
}

struct Shared(Arc<Plugin>);

#[async_trait]
impl Handler for Shared {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-dashboard runs under a Fleetlayer node"))?;
                let cfg: Config = serde_json::from_value(node.config.clone()).map_err(RpcError::invalid_params)?;
                let (app, listen, heartbeat) =
                    build(cfg, Path::new(&node.home), Some(peer)).map_err(|e| RpcError::refused(e.to_string()))?;
                let mut started = self.0.started.lock().await;
                if !*started {
                    *started = true;
                    let peer = peer.clone();
                    tokio::spawn(async move {
                        if let Err(e) = run(app, listen, heartbeat, Some(peer)).await {
                            // Exiting makes the node restart the plugin, with backoff, and report it.
                            tracing::error!("the web service stopped: {e}");
                            std::process::exit(1);
                        }
                    });
                }
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &PluginMeta::new(Roles::default()))),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-dashboard".into(),
                        title: Some("Dashboard".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

/// A view-only dashboard with no way to sign in yet (a hosted cell's, until its plane's devices can sign in to it):
/// one page that says so, and the health check. It holds no token and asks the control plane nothing.
async fn run_waiting(listen: SocketAddr) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!(%listen, "the dashboard is view-only and waits for sign-in to be set up");
    axum::serve(listener, waiting_router()).await?;
    Ok(())
}

/// What a view-only dashboard with no sign-in serves: its health check, and one page saying so for every path.
fn waiting_router() -> axum::Router {
    axum::Router::new()
        .route("/healthz", axum::routing::get(|| async { "ok" }))
        .fallback(|| async {
            fleetlayer_web::pane_response(
                axum::http::StatusCode::OK,
                "Dashboard",
                None,
                WAITING_HEADING,
                "<p>This dashboard opens once your fleet's admin devices can sign in to it.</p>",
            )
        })
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors))
}

const WAITING_HEADING: &str = "Sign-in isn't set up yet";

/// Where `demo --frozen` pins the clock: 1 December 2026, 12:00 UTC.
const FROZEN_AT: i64 = 1_796_126_400_000;

const USAGE: &str = "usage: fleetlayer-dashboard [serve <config.json> | demo [--listen <addr>] [--frozen] [--fleet full|one|none|unread|capped|choose|choose-many] [--public] [--view-only] [--browser-keys]]";

/// `serve` with no file takes its settings (JSON) from this variable.
const CONFIG_ENV: &str = "FLEETLAYER_DASHBOARD_CONFIG";

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("FLEETLAYER_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let result = match args.first().map(String::as_str) {
        Some("serve") => {
            match args.get(1).map(std::fs::read).or_else(|| {
                // A hosted cell's dashboard: its settings in the pod spec, which the admission policy pins.
                std::env::var(CONFIG_ENV).ok().map(|c| Ok(c.into_bytes()))
            }) {
                Some(config) => async {
                    let mut cfg: Config = serde_json::from_slice(&config?)?;
                    if !base_url_from_file(&mut cfg, &home)? {
                        tracing::warn!("base_url_file isn't there yet, so sign-in isn't set up yet");
                        return run_waiting(cfg.listen).await;
                    }
                    if cfg.signin.is_none() && cfg.login_file.is_none() && !cfg.browser_keys {
                        anyhow::ensure!(
                            cfg.view_only,
                            "set signin, login_file, browser_keys, or more than one (only a view_only dashboard may \
                             have none: it says sign-in isn't set up yet)"
                        );
                        return run_waiting(cfg.listen).await;
                    }
                    let (app, listen, heartbeat) = build(cfg, &home, None)?;
                    run(app, listen, heartbeat, None).await
                }
                .await,
                None => {
                    eprintln!("{USAGE}");
                    std::process::exit(2);
                }
            }
        }
        Some("demo") => {
            let listen = match args.iter().position(|a| a == "--listen") {
                Some(i) => match args.get(i + 1).map(|a| a.parse::<SocketAddr>()) {
                    Some(Ok(a)) => a,
                    _ => {
                        eprintln!("{USAGE}");
                        std::process::exit(2);
                    }
                },
                None => SocketAddr::from(([127, 0, 0, 1], 7690)),
            };
            // A fixed clock: the made-up fleet stops moving and its times never change, so two runs match pixel for pixel.
            if args.iter().any(|a| a == "--frozen") {
                views::freeze(FROZEN_AT);
            }
            // The public demo (demo.fleetlayer.ai): any address, behind HTTPS (a proxy in front), with a banner, a
            // per-address limit and notices only for the visitor who caused them. Without it, loopback only.
            let public = args.iter().any(|a| a == "--public");
            if !public && !listen.ip().is_loopback() {
                eprintln!(
                    "fleetlayer-dashboard demo serves without sign-in, so only on loopback (127.0.0.1); --public serves a public demo"
                );
                std::process::exit(2);
            }
            // The public demo's cookies are Secure (it's served over HTTPS); the local one's aren't.
            let base_url = (!public).then(|| format!("http://{listen}"));
            // A hosted plane's dashboard as its owner sees it: view-only, signed in with a browser key.
            let browser = args.iter().any(|a| a == "--browser-keys");
            let auth = if browser { auth::Auth::open_as_browser() } else { auth::Auth::open() };
            // How much of the fleet: all of it, or a newcomer's first run (one computer, or none yet).
            let fleet = match args.iter().position(|a| a == "--fleet") {
                None => demo::Fleet::Full,
                Some(i) => match args.get(i + 1).and_then(|w| demo::Fleet::parse(w)) {
                    Some(f) => f,
                    None => {
                        eprintln!("{USAGE}");
                        std::process::exit(2);
                    }
                },
            };
            let mut app = web::App::new(model::Source::Demo(demo::Demo::of(fleet)), auth, base_url, vec![]);
            app.view_only = browser || args.iter().any(|a| a == "--view-only");
            if public {
                app.public = Some(web::Public::default());
            }
            let app = Arc::new(app);
            println!("A made-up fleet at http://{listen}/{}", if public { " (public)" } else { "" });
            run(app, listen, None, None).await
        }
        Some("--version") => {
            println!("fleetlayer-dashboard {}", fleetlayer_protocol::build::VERSION_LINE);
            Ok(())
        }
        Some(other) => {
            eprintln!("fleetlayer-dashboard: unknown command {other:?}\n{USAGE}");
            std::process::exit(2);
        }
        None => {
            fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(Plugin::default())))).await;
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("fleetlayer-dashboard: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use tower::ServiceExt;

    #[test]
    fn a_cells_base_url_comes_from_its_file_once_it_is_there() {
        let d = std::env::temp_dir().join(format!("dashboard-base-url-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("base-url");
        let _ = std::fs::remove_file(&f);
        let parse = |extra: &str| -> crate::Config {
            serde_json::from_str(&format!(
                r#"{{"listen":"0.0.0.0:7690","control":{{"url":"http://control:7600"}},"view_only":true{extra}}}"#
            ))
            .unwrap()
        };
        let file = format!(r#","base_url_file":"{}""#, f.display());
        let mut cfg = parse(&format!(r#","browser_keys":true{file}"#));
        assert!(!crate::base_url_from_file(&mut cfg, &d).unwrap(), "not there: waiting");
        std::fs::write(&f, "https://acme.cells.example\n").unwrap();
        assert!(crate::base_url_from_file(&mut cfg, &d).unwrap());
        assert_eq!(cfg.base_url.as_deref(), Some("https://acme.cells.example"));
        let mut cfg = parse(&format!(r#","base_url":"https://x.example"{file}"#));
        assert!(crate::base_url_from_file(&mut cfg, &d).is_err(), "one or the other");
        let mut cfg = parse("");
        assert!(crate::base_url_from_file(&mut cfg, &d).unwrap(), "no file named: as before");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[tokio::test]
    async fn a_dashboard_with_no_sign_in_says_so_on_every_page_and_shows_nothing_else() {
        for path in ["/", "/sessions", "/_/approvals"] {
            let r = super::waiting_router().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(r.status(), StatusCode::OK);
            assert!(r.headers()[header::CONTENT_SECURITY_POLICY].to_str().is_ok());
            let b = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
            assert!(b.contains("Sign-in isn&#39;t set up yet"), "{path}: {b}");
            fleetlayer_web::check_page(&b, None).unwrap();
        }
        let r = super::waiting_router().oneshot(Request::get("/healthz").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }
}
