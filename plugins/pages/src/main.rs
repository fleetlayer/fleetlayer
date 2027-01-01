//! fleetlayer-pages: pages for people (QA screenshots, reports, mock-ups), written by any agent as plain folders in a
//! synced vault, hosted with access per space. `docs/plugins/pages.md` describes the format and the service.
//!
//! ```yaml
//! - name: pages
//!   command: fleetlayer-pages
//!   config:
//!     listen: 10.0.0.5:7670
//!     spaces:
//!       personal: { dir: /srv/pages/personal, owner: "person:alice" }
//!     login_file: /etc/fleetlayer-pages/login
//! ```
//!
//! Run by a node, it serves the web app as long as the node keeps it running. `fleetlayer-pages serve <config.json>`
//! runs the same service on its own (the plugin config as JSON), for trying changes locally.

mod apps;
mod auth;
mod chat;
mod cut;
mod demo;
mod edit;
mod email;
mod history;
mod public;
mod share;
use fleetlayer_oidc as oidc;
mod receive;
mod render;
mod review;
mod space;
mod web;

use std::collections::BTreeMap;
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

use crate::space::{Cache, SpaceConfig};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    listen: SocketAddr,
    /// The address people open, for the links the service prints (optional).
    #[serde(default)]
    base_url: Option<String>,
    /// The domain apps live under (`apps.home.example`): app `recipes` of space `personal` is
    /// `recipes--personal.apps.home.example`. No apps when absent.
    #[serde(default)]
    apps_domain: Option<String>,
    spaces: BTreeMap<String, SpaceConfig>,
    /// The login key's file (at least 32 random characters). Optional once `signin` is set: drop it to turn the key off.
    #[serde(default)]
    login_file: Option<PathBuf>,
    /// Sign people in through Fleetlayer's sign-in service (`docs/plugins/signin.md`).
    #[serde(default)]
    signin: Option<Signin>,
    #[serde(default)]
    trusted_proxies: Vec<IpAddr>,
    #[serde(default)]
    login_hint: Option<String>,
    #[serde(default)]
    heartbeat: Option<Heartbeat>,
    /// Chat with a page's agent from the page: the control plane and this service's speak token
    /// (`docs/plugins/pages.md`, "Chat"). No chat when absent.
    #[serde(default)]
    control: Option<chat::ControlConfig>,
    /// Where the service keeps its state (page chats, shared pages). Default: `~/.local/state/fleetlayer/pages`.
    #[serde(default)]
    state_dir: Option<PathBuf>,
    /// The public listener for pages a person shares with a link (`docs/plugins/pages.md`, "Sharing a page"). No
    /// sharing when absent.
    #[serde(default)]
    public: Option<Public>,
}

/// Where shared pages are served to anyone with the link: its own port, which a tunnel or proxy puts on the internet.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Public {
    listen: SocketAddr,
    /// The address people open (`https://share.example.com`): the links start with it.
    base_url: String,
    /// The private site is itself reached through Cloudflare (Cloudflare Access): don't refuse its requests for
    /// carrying Cloudflare's headers.
    #[serde(default)]
    private_behind_cloudflare: bool,
}

/// The sign-in service, and this site's client there.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Signin {
    /// Its address (`https://signin.example`).
    issuer: String,
    /// The client's name in the sign-in service's `clients` (and `service:<name>` in the policy).
    #[serde(default = "pages_client")]
    client: String,
    /// The client's secret, in a file only this user reads.
    secret_file: PathBuf,
}

fn pages_client() -> String {
    "pages".into()
}

/// Pushed every minute (Gatus external-endpoint style: `?success=true|false&error=…`, with a bearer token), failing
/// when a space's folder or marker can't be read, so a share that has dropped alerts.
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

/// What `build` gives `run`.
struct Built {
    app: Arc<web::App>,
    listen: SocketAddr,
    public: Option<SocketAddr>,
    heartbeat: Option<Heartbeat>,
}

fn build(mut cfg: Config, home: &Path, peer: Option<&Peer>) -> anyhow::Result<Built> {
    anyhow::ensure!(!cfg.spaces.is_empty(), "no spaces configured");
    for (name, s) in cfg.spaces.iter_mut() {
        anyhow::ensure!(
            space::valid_name(name) && name != "healthz",
            "space name {name:?}: use lower-case letters, digits and hyphens"
        );
        s.dir = expand(home, &s.dir);
        s.apps = s.apps.as_ref().map(|a| expand(home, a));
        if s.apps.is_some() {
            anyhow::ensure!(apps::valid_name(name), "space {name:?} has apps, so its name can't contain \"--\"");
            anyhow::ensure!(cfg.apps_domain.is_some(), "space {name:?} has apps: set apps_domain");
        }
    }
    if let Some(b) = cfg.base_url.as_deref().and_then(|b| b.strip_prefix("http://")) {
        let host = b.split(['/', ':']).next().unwrap_or_default();
        anyhow::ensure!(
            host == "localhost" || host.ends_with(".localhost") || host == "127.0.0.1",
            "base_url uses plain http, which is only allowed on this machine (localhost); use https behind a proxy"
        );
    }
    if cfg.apps_domain.is_some() {
        anyhow::ensure!(
            cfg.base_url.as_deref().is_some_and(|b| b.starts_with("https://") || b.starts_with("http://")),
            "apps need base_url (the pages site's own address, such as https://pages.example)"
        );
    }
    let key = match &cfg.login_file {
        Some(f) => {
            let f = expand(home, f);
            let key = std::fs::read_to_string(&f)
                .map_err(|e| anyhow::anyhow!("reading the login file {}: {e}", f.display()))?;
            Some(auth::LoginKey::new(key)?)
        }
        None => None,
    };
    let oidc = match &cfg.signin {
        Some(s) => {
            let base = cfg
                .base_url
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("signin needs base_url (the pages site's own address)"))?;
            let f = expand(home, &s.secret_file);
            let secret = std::fs::read_to_string(&f)
                .map_err(|e| anyhow::anyhow!("reading the sign-in client secret {}: {e}", f.display()))?;
            Some(oidc::Oidc::new(&s.issuer, &s.client, &secret, base)?)
        }
        None => None,
    };
    let checker = peer.map(|p| auth::Checker::Node(p.clone()));
    let state = cfg.state_dir.as_ref().map_or_else(|| home.join(".local/state/fleetlayer/pages"), |d| expand(home, d));
    let shares = check_public(&cfg, home, cfg.signin.is_some() && peer.is_some())?;
    let chat = match &cfg.control {
        Some(ctl) => {
            anyhow::ensure!(
                peer.is_some() && cfg.signin.is_some(),
                "chat (control:) needs pages to run under a node, with signin: it speaks as the signed-in person"
            );
            Some(Arc::new(chat::Chat::new(chat::Control::new(ctl, home)?.with_node(peer.cloned()), &state)?))
        }
        None => None,
    };
    let history = match history::History::new(&state) {
        Ok(h) => Some(Arc::new(h)),
        Err(e) => {
            tracing::warn!("pages' history can't be kept in {}: {e}", state.display());
            None
        }
    };
    let app = web::App {
        history,
        state: state.clone(),
        editing: Default::default(),
        spaces: cfg.spaces,
        auth: auth::Auth::new(key, oidc, checker)?,
        trusted_proxies: cfg.trusted_proxies,
        login_hint: cfg.login_hint,
        cache: Cache::default(),
        base_url: cfg.base_url.map(|b| b.trim_end_matches('/').to_string()),
        apps_domain: cfg.apps_domain.map(|d| d.trim_matches('.').to_ascii_lowercase()),
        broker: apps::Broker::default(),
        chat,
        shares,
        private_behind_cloudflare: cfg.public.as_ref().is_some_and(|p| p.private_behind_cloudflare),
    };
    let heartbeat = cfg.heartbeat.map(|h| Heartbeat { token_file: expand(home, &h.token_file), ..h });
    Ok(Built { app: Arc::new(app), listen: cfg.listen, public: cfg.public.map(|p| p.listen), heartbeat })
}

/// The sharing store, when `public:` is set and its settings hold together. `signed_in`: people sign in through
/// Fleetlayer, under a node (only a person shares).
fn check_public(cfg: &Config, home: &Path, signed_in: bool) -> anyhow::Result<Option<Arc<share::Shares>>> {
    let Some(p) = cfg.public.clone() else { return Ok(None) };
    let p = &p;
    let state = cfg.state_dir.as_ref().map_or_else(|| home.join(".local/state/fleetlayer/pages"), |d| expand(home, d));
    anyhow::ensure!(
        signed_in,
        "public: needs signin, under a node: only a person signed in through Fleetlayer shares a page"
    );
    let b = p.base_url.trim_end_matches('/');
    let local = b.strip_prefix("http://").map(|h| h.split(['/', ':']).next().unwrap_or_default());
    anyhow::ensure!(
        b.starts_with("https://")
            || local.is_some_and(|h| h == "localhost" || h.ends_with(".localhost") || h == "127.0.0.1"),
        "public.base_url must be https:// (plain http only on localhost)"
    );
    anyhow::ensure!(
        b.split_once("://").is_some_and(|(_, h)| !h.is_empty() && !h.contains('/')),
        "public.base_url is the site's address only (https://share.example.com), with no path"
    );
    anyhow::ensure!(
        cfg.base_url.as_deref().map(|x| x.trim_end_matches('/')) != Some(b),
        "public.base_url must be its own address, not the pages site's"
    );
    anyhow::ensure!(p.listen != cfg.listen, "public.listen must be a port of its own, not listen's");
    // Agents write the spaces: the links' store must be out of their reach.
    let canon = |d: &Path| {
        d.canonicalize().unwrap_or_else(|_| match (d.parent(), d.file_name()) {
            (Some(p), Some(n)) => p.canonicalize().map_or_else(|_| d.to_path_buf(), |p| p.join(n)),
            _ => d.to_path_buf(),
        })
    };
    for (name, sp) in &cfg.spaces {
        for dir in std::iter::once(&sp.dir).chain(sp.apps.as_ref()) {
            anyhow::ensure!(
                !canon(&state).starts_with(canon(dir)),
                "state_dir {} is inside space {name}'s folder {}, where agents write: put it elsewhere",
                state.display(),
                dir.display()
            );
        }
    }
    Ok(Some(Arc::new(share::Shares::open(&state, b)?)))
}

async fn beat(hb: &Heartbeat, problems: &[String]) {
    let token = match std::fs::read_to_string(&hb.token_file) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("reading the heartbeat token {}: {e}", hb.token_file.display());
            return;
        }
    };
    let mut url = format!("{}{}success={}", hb.url, if hb.url.contains('?') { '&' } else { '?' }, problems.is_empty());
    if !problems.is_empty() {
        url.push_str("&error=");
        url.push_str(&form_urlencoded::byte_serialize(problems.join("; ").as_bytes()).collect::<String>());
    }
    let res = reqwest::Client::new().post(&url).bearer_auth(token.trim()).timeout(Duration::from_secs(20)).send().await;
    if let Err(e) = res.and_then(|r| r.error_for_status()) {
        tracing::warn!("the heartbeat: {e}");
    }
}

/// Subscribe page chats to `session.status`. The plugin can start before its node links to the control plane (and
/// the node never says when it does), so an answer that may change ("isn't linked now", busy, no answer in time) is
/// tried again, waiting `first` and then twice as long each time up to `most`. The control plane keeps the
/// subscription once made, so a relink doesn't need it again. A refusal (no `event.subscribe` grant) is final: the
/// chats read the fleet every 10 seconds instead. True once subscribed.
async fn follow_statuses(peer: Peer, first: Duration, most: Duration) -> bool {
    use fleetlayer_protocol::rpc::code;
    let mut wait = first;
    let mut said = false;
    loop {
        let r = peer
            .request_within::<_, Value>(
                ext::method::EVENT_SUBSCRIBE,
                &json!({"channel": "session.status"}),
                Duration::from_secs(15),
            )
            .await;
        let e = match r {
            Ok(_) => {
                tracing::info!("page chats follow session.status");
                return true;
            }
            Err(e) => e,
        };
        if !matches!(e.code, code::NOT_HERE | code::BUSY | code::RATE_LIMITED | code::INTERNAL_ERROR) {
            tracing::warn!(
                "page chats can't subscribe to session.status ({}): statuses update every 10 seconds instead",
                e.message
            );
            return false;
        }
        if !said {
            tracing::warn!(
                "page chats can't subscribe to session.status yet ({}): statuses update every 10 seconds until they can; trying again",
                e.message
            );
            said = true;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(most);
    }
}

fn loopback_if_any(a: SocketAddr) -> SocketAddr {
    if a.ip().is_unspecified() { SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), a.port()) } else { a }
}

/// The web service and its heartbeat, until the web service stops. Under a node, it tells the node where it listens
/// once bound (`listen` may use port 0), and which hosts it serves, so a gateway can route to it.
async fn run(built: Built, peer: Option<Peer>) -> anyhow::Result<()> {
    let Built { app, listen, public, heartbeat } = built;
    let listener = tokio::net::TcpListener::bind(listen).await?;
    let bound = loopback_if_any(listener.local_addr()?);
    tracing::info!(%bound, "pages listening");
    // Shared pages, on a port of their own. Never announced to the node: no gateway routes to it.
    let public = match public {
        Some(a) => {
            let l = tokio::net::TcpListener::bind(a)
                .await
                .map_err(|e| anyhow::anyhow!("binding the public listener {a}: {e}"))?;
            tracing::info!(bound = %l.local_addr()?, "shared pages listening");
            Some(l)
        }
        None => None,
    };
    let status_peer = peer.clone();
    if let Some(peer) = peer {
        let hosts = app.apps_host_pattern().into_iter().collect();
        peer.notify(
            ext::method::SERVICE_LISTENING,
            &ext::ServiceListening {
                name: "pages".into(),
                url: format!("http://{bound}"),
                health: Some("/healthz".into()),
                hosts,
                address: app.base_url.clone(),
            },
        );
        // So `fleetlayer pages push` from other machines finds these spaces.
        let spaces: Vec<&String> = app.spaces.keys().collect();
        peer.notify(ext::method::PAGES_SPACES, &json!({ "spaces": spaces }));
        if let Some(chat) = app.chat.clone() {
            // Status changes as they happen; the fleet is read too, so without the grant it's only slower.
            tokio::spawn(follow_statuses(peer.clone(), Duration::from_secs(1), Duration::from_secs(60)));
            tokio::spawn(chat.run(app.clone()));
        }
    }
    {
        let a = app.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                web::sweep_gone_shares(&a).await;
            }
        });
    }
    {
        let a = app.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                edit::sweep_lapsed(&a).await;
            }
        });
    }
    if let Some(h) = app.history.clone() {
        let a = app.clone();
        tokio::spawn(async move {
            loop {
                let (h, a2) = (h.clone(), a.clone());
                if let Err(e) =
                    tokio::task::spawn_blocking(move || h.sweep(&a2.spaces, &|s, f| a2.likely_writer(s, f))).await
                {
                    tracing::warn!("looking for changed pages: {e}");
                }
                tokio::time::sleep(history::EVERY).await;
            }
        });
    }
    let a = app.clone();
    tokio::spawn(async move {
        loop {
            web::check_shares(&a).await;
            let problems = a.problems();
            for p in &problems {
                tracing::warn!("{p}");
            }
            if let Some(hb) = &heartbeat {
                beat(hb, &problems).await;
            }
            // Its status, for `fleetlayer status`: the problems, and how much each space's history takes (kept
            // forever, so its growth is worth seeing). Reported every minute from here on, as the node expects.
            if let Some(peer) = &status_peer {
                let sizes = match a.history.clone() {
                    Some(h) => {
                        let names: Vec<String> = a.spaces.keys().cloned().collect();
                        tokio::task::spawn_blocking(move || {
                            names.into_iter().map(|n| (n.clone(), h.size(&n))).collect::<BTreeMap<String, u64>>()
                        })
                        .await
                        .unwrap_or_default()
                    }
                    None => BTreeMap::new(),
                };
                peer.notify(
                    ext::method::PLUGIN_STATUS,
                    &ext::PluginStatusReport {
                        problem: (!problems.is_empty()).then(|| problems.join("; ")),
                        detail: json!({"historyBytes": sizes}),
                    },
                );
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    match public {
        Some(l) => {
            tokio::try_join!(web::serve(app.clone(), listener), public::serve(app, l))?;
            Ok(())
        }
        None => web::serve(app, listener).await,
    }
}

#[derive(Default)]
struct Plugin {
    started: Mutex<bool>,
    app: Mutex<Option<Arc<web::App>>>,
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
                    .ok_or_else(|| RpcError::refused("fleetlayer-pages runs under a Fleetlayer node"))?;
                let cfg: Config = serde_json::from_value(node.config.clone()).map_err(RpcError::invalid_params)?;
                let built =
                    build(cfg, Path::new(&node.home), Some(peer)).map_err(|e| RpcError::refused(e.to_string()))?;
                let mut started = self.0.started.lock().await;
                if !*started {
                    *started = true;
                    *self.0.app.lock().await = Some(built.app.clone());
                    let peer = peer.clone();
                    tokio::spawn(async move {
                        if let Err(e) = run(built, Some(peer)).await {
                            // Exiting makes the node restart the plugin, with backoff, and report it.
                            tracing::error!("the web service stopped: {e}");
                            std::process::exit(1);
                        }
                    });
                }
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(
                            meta_key::PLUGIN,
                            &PluginMeta::new(Roles {
                                // `session.status` only updates a page's chat.
                                events_informational: true,
                                ..Roles::default()
                            }),
                        )),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-pages".into(),
                        title: Some("Pages".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            ext::method::EVENT_DELIVER => {
                if let Some(chat) = self.0.app.lock().await.as_ref().and_then(|a| a.chat.clone())
                    && p["event"]["channel"] == "session.status"
                {
                    chat.saw_event(&p);
                }
                Ok(json!({}))
            }
            ext::method::PAGES_CHAT => {
                let req: fleetlayer_protocol::link::PagesChatServe = params(p)?;
                let app =
                    self.0.app.lock().await.clone().ok_or_else(|| RpcError::not_here("pages isn't serving yet"))?;
                web::agent_chat(&app, req).await
            }
            ext::method::PAGES_EMAIL => {
                let req: fleetlayer_protocol::link::PagesEmailServe = params(p)?;
                let app =
                    self.0.app.lock().await.clone().ok_or_else(|| RpcError::not_here("pages isn't serving yet"))?;
                answer(
                    &tokio::task::spawn_blocking(move || email::serve(&app, req))
                        .await
                        .map_err(RpcError::internal)??,
                )
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

/// `fleetlayer-pages receive --space <space> --name <name> [--new] [--date YYYY-MM-DD] [--caller <tab@node>] [--untrusted]`: one push on stdin and
/// stdout (`receive.rs`). The node that hosts the space starts it for `link/pages_serve`, with the plugin's config as
/// JSON in `FLEETLAYER_PAGES_CONFIG`.
fn receive_main(args: &[String]) -> i32 {
    let mut space = None;
    let mut name = None;
    let mut caller = String::from("-");
    let mut untrusted = false;
    let mut new = false;
    let mut date: Option<String> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--space" => space = it.next().cloned(),
            "--name" => name = it.next().cloned(),
            "--caller" => caller = it.next().cloned().unwrap_or_default(),
            "--untrusted" => untrusted = true,
            "--date" => date = it.next().cloned(),
            "--new" => new = true,
            other => {
                eprintln!("fleetlayer-pages receive: unknown argument {other:?}");
                return 2;
            }
        }
    }
    let (Some(space), Some(name)) = (space, name) else {
        eprintln!(
            "usage: fleetlayer-pages receive --space <space> --name <name> [--new] [--date YYYY-MM-DD] [--caller <tab@node>]"
        );
        return 2;
    };
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let fail = |out: &mut dyn std::io::Write, msg: String| {
        let _ = out.write_all(format!("{}\n", json!({ "error": msg })).as_bytes());
        eprintln!("fleetlayer-pages receive: {msg}");
        1
    };
    let cfg: Config = match std::env::var("FLEETLAYER_PAGES_CONFIG")
        .map_err(|_| "FLEETLAYER_PAGES_CONFIG isn't set".to_string())
        .and_then(|c| serde_json::from_str(&c).map_err(|e| format!("the pages config: {e}")))
    {
        Ok(c) => c,
        Err(e) => return fail(&mut out, e),
    };
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let Some(mut sc) = cfg.spaces.get(&space).cloned() else {
        return fail(&mut out, format!("this pages service has no space {space:?}"));
    };
    sc.dir = expand(&home, &sc.dir);
    // The pushing machine's own date when it sent one, so a page dates from the pusher's day, else today in UTC.
    let today = match date {
        Some(d) if space::folder_date(&d) == Some(d.as_str()) => d,
        Some(d) => return fail(&mut out, format!("--date {d:?}: use YYYY-MM-DD")),
        None => space::day(
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        ),
    };
    let req = receive::Request {
        space_name: &space,
        space: &sc,
        base_url: cfg.base_url.as_deref(),
        name: &name,
        new,
        today: &today,
    };
    let stdin = std::io::stdin();
    match receive::run(&req, &mut stdin.lock(), &mut out) {
        Ok(done) => {
            // Who pushed it, for the page's chat: in the service's state folder, out of the agents' reach.
            if cfg.control.is_some() {
                let state = cfg
                    .state_dir
                    .as_ref()
                    .map_or_else(|| home.join(".local/state/fleetlayer/pages"), |d| expand(&home, d));
                let folder = done["folder"].as_str().unwrap_or_default();
                if let Err(e) = chat::record_push(&state, &space, folder, &caller, untrusted) {
                    eprintln!("fleetlayer-pages receive: recording who pushed {space}/{folder}: {e}");
                }
            }
            eprintln!(
                "fleetlayer-pages receive: {caller} pushed {space}/{} ({} written, {} kept, {} removed)",
                done["folder"].as_str().unwrap_or_default(),
                done["written"],
                done["kept"],
                done["removed"]
            );
            0
        }
        Err(e) => {
            eprintln!("fleetlayer-pages receive: {caller} → {space}/{name}: {e}");
            1
        }
    }
}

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
    match args.first().map(String::as_str) {
        Some("serve") => {
            let Some(path) = args.get(1) else {
                eprintln!("usage: fleetlayer-pages serve <config.json>");
                std::process::exit(2);
            };
            let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
            let result = async {
                let cfg: Config = serde_json::from_slice(&std::fs::read(path)?)?;
                run(build(cfg, &home, None)?, None).await
            }
            .await;
            if let Err(e) = result {
                eprintln!("fleetlayer-pages: {e}");
                std::process::exit(1);
            }
        }
        Some("receive") => std::process::exit(receive_main(&args[1..])),
        Some("demo") => {
            if let Err(e) = demo::run(&args[1..]).await {
                eprintln!("fleetlayer-pages demo: {e}");
                std::process::exit(1);
            }
        }
        Some("email-preview") => match email::preview_main(&args[1..]) {
            Ok(html) => print!("{html}"),
            Err(e) => {
                eprintln!("fleetlayer-pages email-preview: {e}");
                std::process::exit(1);
            }
        },
        Some("--version") => println!("fleetlayer-pages {}", env!("CARGO_PKG_VERSION")),
        Some(other) => {
            eprintln!(
                "fleetlayer-pages: unknown command {other:?} (run by a Fleetlayer node, `serve <config.json>`, `receive`, `demo` or `email-preview`)"
            );
            std::process::exit(2);
        }
        None => fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(Plugin::default())))).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A node that isn't linked for its first `unlinked` subscribes, then takes them; or refuses them all.
    struct Node {
        calls: AtomicUsize,
        unlinked: usize,
        refuse: bool,
    }

    #[async_trait]
    impl Handler for Node {
        async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
            assert_eq!((method, &p["channel"]), (ext::method::EVENT_SUBSCRIBE, &json!("session.status")));
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if self.refuse {
                Err(RpcError::refused("event.subscribe isn't granted to plugin pages in node.yaml"))
            } else if n < self.unlinked {
                Err(RpcError::not_here("agents isn't linked to a control plane now; try again later"))
            } else {
                Ok(json!({}))
            }
        }
    }

    fn plugin_to(node: Arc<Node>) -> Peer {
        struct Nothing;
        #[async_trait]
        impl Handler for Nothing {
            async fn request(&self, _: &Peer, method: &str, _: Value) -> Result<Value, RpcError> {
                Err(RpcError::method_not_found(method))
            }
        }
        let (a, b) = tokio::io::duplex(1 << 16);
        let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
        let (plugin, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Nothing));
        let _ = fleetlayer_plugin::connect(br, bw, node);
        plugin
    }

    #[tokio::test]
    async fn page_chats_subscribe_to_statuses_once_the_node_links() {
        let node = Arc::new(Node { calls: AtomicUsize::new(0), unlinked: 3, refuse: false });
        let ms = Duration::from_millis(1);
        assert!(follow_statuses(plugin_to(node.clone()), ms, ms * 4).await);
        assert_eq!(node.calls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn a_refused_subscribe_isnt_tried_again() {
        let node = Arc::new(Node { calls: AtomicUsize::new(0), unlinked: 0, refuse: true });
        let ms = Duration::from_millis(1);
        assert!(!follow_statuses(plugin_to(node.clone()), ms, ms).await);
        assert_eq!(node.calls.load(Ordering::SeqCst), 1);
    }

    fn cfg(public: Value, home: &Path) -> Config {
        let space = home.join("space");
        std::fs::create_dir_all(&space).unwrap();
        std::fs::write(home.join("login"), "0123456789abcdef0123456789abcdef-key").unwrap();
        serde_json::from_value(json!({
            "listen": "127.0.0.1:7670",
            "base_url": "https://pages.example",
            "spaces": { "personal": { "dir": space } },
            "login_file": home.join("login"),
            "state_dir": home.join("state"),
            "public": public,
        }))
        .unwrap()
    }

    #[test]
    fn sharing_needs_sign_in_through_fleetlayer_and_its_own_address_and_port() {
        let d = tempfile::tempdir().unwrap();
        let ok = json!({ "listen": "127.0.0.1:7671", "base_url": "https://share.example.com" });
        let e = build(cfg(ok, d.path()), d.path(), None).err().unwrap().to_string();
        assert!(e.contains("needs signin"), "{e}");
        let bad = [
            (json!({ "listen": "127.0.0.1:7671", "base_url": "http://share.example.com" }), "https://"),
            (json!({ "listen": "127.0.0.1:7671", "base_url": "https://share.example.com/x" }), "no path"),
            (json!({ "listen": "127.0.0.1:7671", "base_url": "https://pages.example" }), "its own address"),
            (json!({ "listen": "127.0.0.1:7670", "base_url": "https://share.example.com" }), "port of its own"),
        ];
        for (public, want) in bad {
            let c = cfg(public, d.path());
            // Past the sign-in requirement, to reach the other checks.
            let e = check_public(&c, d.path(), true).err().unwrap().to_string();
            assert!(e.contains(want), "{want}: {e}");
        }
        let mut c = cfg(json!({ "listen": "127.0.0.1:7671", "base_url": "https://share.example.com" }), d.path());
        c.state_dir = Some(d.path().join("space/.state"));
        let e = check_public(&c, d.path(), true).err().unwrap().to_string();
        assert!(e.contains("inside space personal"), "{e}");
    }
}
