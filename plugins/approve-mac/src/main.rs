//! fleetlayer-approve-mac: put each approval request in front of the person on their Mac, to decide with Touch ID
//! (`docs/approvals.md`).
//!
//! It subscribes its node to the `access` channel. For each `access.ask` whose target matches its config, it starts
//! the Fleetlayer Approve app with nothing but the request's ID. The app fetches the request from the control plane
//! itself, shows all of it, and signs the person's decision with a key in the Secure Enclave that only works after a
//! fingerprint, so nothing this plugin (or anything else running as the person) passes it can change what's shown or
//! signed. The app is opened through Launch Services, so its window comes up focused and takes a touch at once. When
//! the request is answered anywhere else (the first answer wins, here, on the phone or in the dashboard), the app sees
//! it within two seconds and closes its window.
//!
//! ```yaml
//! - name: approve-mac
//!   command: fleetlayer-approve-mac
//!   grants: [event.subscribe]
//!   config:
//!     match: ["*"]                 # targets to show (`*` matches any run of characters); default every request
//!     app: "/Applications/Fleetlayer Approve.app/Contents/MacOS/fleetlayer-approve"
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{self, NodeMeta, PluginMeta, PluginStatusReport, Roles, meta_key};
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

const DEFAULT_APP: &str = "/Applications/Fleetlayer Approve.app/Contents/MacOS/fleetlayer-approve";
/// The most requests shown at once; more wait for the phone or the dashboard.
const MAX_OPEN: usize = 5;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default = "every", rename = "match")]
    patterns: Vec<String>,
    #[serde(default = "default_app")]
    app: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Config { patterns: every(), app: default_app() }
    }
}

fn every() -> Vec<String> {
    vec!["*".into()]
}
fn default_app() -> PathBuf {
    PathBuf::from(DEFAULT_APP)
}

/// Whether `text` matches `pattern`, where `*` stands for any run of characters.
fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || !text[first.len()..].ends_with(last) || text.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for p in &parts[1..parts.len() - 1] {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

/// An approval request's ID: `ap_` and letters, digits, `-` or `_`. Anything else is never passed to the app.
fn valid_id(id: &str) -> bool {
    id.starts_with("ap_")
        && id.len() <= 64
        && id[3..].chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && id.len() > 3
}

/// What to do with one event: show request `id`, close it, or nothing.
#[derive(Debug, PartialEq, Eq)]
enum Act {
    Show(String),
    Close(String),
    Nothing,
}

fn act(cfg: &Config, event: &Value) -> Act {
    let body = &event["body"];
    let Some(id) = body["id"].as_str().filter(|i| valid_id(i)) else { return Act::Nothing };
    match event["kind"].as_str() {
        Some("access.ask") => {
            let to = body["to"].as_str().unwrap_or_default();
            if cfg.patterns.iter().any(|p| glob(p, to)) { Act::Show(id.into()) } else { Act::Nothing }
        }
        Some("access.decided") => Act::Close(id.into()),
        _ => Act::Nothing,
    }
}

struct State {
    cfg: Config,
    open: Mutex<HashMap<String, tokio::process::Child>>,
    problem: Mutex<Option<String>>,
}

impl State {
    async fn show(&self, id: String) {
        let mut open = self.open.lock().await;
        // Forget the windows that closed by themselves.
        open.retain(|_, c| matches!(c.try_wait(), Ok(None)));
        if open.contains_key(&id) || open.len() >= MAX_OPEN {
            return;
        }
        match launch(&self.cfg.app, &id).kill_on_drop(true).spawn() {
            Ok(child) => {
                tracing::info!(id, "showing a request");
                open.insert(id, child);
                *self.problem.lock().await = None;
            }
            Err(e) => {
                let why =
                    format!("can't start {} ({e}): is the Fleetlayer Approve app installed?", self.cfg.app.display());
                tracing::warn!("{why}");
                *self.problem.lock().await = Some(why);
            }
        }
    }

    async fn close(&self, id: &str) {
        if let Some(mut c) = self.open.lock().await.remove(id) {
            let _ = c.kill().await;
            tracing::info!(id, "closed: answered elsewhere");
        }
    }
}

/// How the app is started for one request. An app inside a bundle goes through Launch Services (`open`), which brings
/// it to the front with its window focused, ready for a touch: since macOS 14 an app the node starts as a plain child
/// can't make itself active, so the person had to click its window before Touch ID took a finger. `-n` gives each
/// request its own copy and `-W` keeps `open` running until that copy quits, so the open windows can still be counted.
/// Killing `open` doesn't quit the app; it closes its own window within two seconds of the request being answered
/// elsewhere. A bare executable (a development build) is started directly.
fn launch(app: &std::path::Path, id: &str) -> tokio::process::Command {
    match app.ancestors().find(|a| a.extension().is_some_and(|e| e == "app")) {
        Some(bundle) => {
            let mut c = tokio::process::Command::new("/usr/bin/open");
            c.arg("-n").arg("-W").arg("-a").arg(bundle).args(["--args", "--approval", id]);
            c
        }
        None => {
            let mut c = tokio::process::Command::new(app);
            c.args(["--approval", id]);
            c
        }
    }
}

struct Plugin(Mutex<Option<Arc<State>>>);

#[async_trait]
impl Handler for Plugin {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-approve-mac runs under a Fleetlayer node"))?;
                let cfg: Config = if node.config.is_null() {
                    Config::default()
                } else {
                    serde_json::from_value(node.config.clone())
                        .map_err(|e| RpcError::refused(format!("fleetlayer-approve-mac config: {e}")))?
                };
                let state = Arc::new(State { cfg, open: Mutex::new(HashMap::new()), problem: Mutex::new(None) });
                if self.0.lock().await.replace(state.clone()).is_none() {
                    tokio::spawn(subscribe(state.clone(), peer.clone()));
                    tokio::spawn(status(state, peer.clone()));
                }
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &PluginMeta::new(Roles {
                            // Its events only show or close an approval window; the person's signature decides.
                            events_informational: true,
                            ..Roles::default()
                        }))),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-approve-mac".into(),
                        title: Some("Approve on this Mac".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            ext::method::EVENT_DELIVER => {
                if let Some(state) = self.0.lock().await.clone() {
                    match act(&state.cfg, &p["event"]) {
                        Act::Show(id) => state.show(id).await,
                        Act::Close(id) => state.close(&id).await,
                        Act::Nothing => {}
                    }
                }
                Ok(json!({}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

/// Subscribe to the `access` channel, trying again while the node isn't linked.
async fn subscribe(state: Arc<State>, peer: Peer) {
    let mut wait = Duration::from_secs(5);
    while !peer.is_closed() {
        let r = peer
            .request_within::<_, Value>(
                ext::method::EVENT_SUBSCRIBE,
                &json!({"channel": "access"}),
                Duration::from_secs(15),
            )
            .await;
        match r {
            Ok(_) => {
                tracing::info!("hearing approval requests");
                *state.problem.lock().await = None;
                return;
            }
            Err(e) => {
                let why = format!("can't hear approval requests (subscribing to the access channel: {})", e.message);
                tracing::warn!("{why}");
                *state.problem.lock().await = Some(why);
            }
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(300));
    }
}

/// Every minute: whether it does its job (subscribed, and the app is where the config says).
async fn status(state: Arc<State>, peer: Peer) {
    tokio::time::sleep(Duration::from_secs(10)).await;
    while !peer.is_closed() {
        let mut problem = state.problem.lock().await.clone();
        if problem.is_none() && !state.cfg.app.exists() {
            problem = Some(format!("the Fleetlayer Approve app isn't at {}", state.cfg.app.display()));
        }
        let open = state.open.lock().await.len();
        peer.notify(ext::method::PLUGIN_STATUS, &PluginStatusReport { problem, detail: json!({"open": open}) });
        tokio::time::sleep(Duration::from_secs(60)).await;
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
    fleetlayer_plugin::serve_stdio(Arc::new(Plugin(Mutex::new(None)))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob("*", "tool:1password/reveal/ab@secrets#x"));
        assert!(glob("tool:1password/*", "tool:1password/reveal/ab@secrets"));
        assert!(!glob("tool:1password/*", "command:deploy@laptop"));
        assert!(glob("command:*@laptop", "command:deploy@laptop"));
        assert!(glob("a*b*c", "aXbYc") && !glob("a*b*c", "acb"));
        assert!(glob("exact", "exact") && !glob("exact", "exactly"));
        assert!(!glob("ab*ba", "aba"), "the ends can't overlap");
    }

    #[test]
    fn a_bundled_app_opens_through_launch_services_so_it_comes_up_focused() {
        let args = |c: &tokio::process::Command| {
            let c = c.as_std();
            let mut v = vec![c.get_program().to_string_lossy().into_owned()];
            v.extend(c.get_args().map(|a| a.to_string_lossy().into_owned()));
            v
        };
        assert_eq!(
            args(&launch(&default_app(), "ap_1")),
            ["/usr/bin/open", "-n", "-W", "-a", "/Applications/Fleetlayer Approve.app", "--args", "--approval", "ap_1"]
        );
        assert_eq!(
            args(&launch(std::path::Path::new("/tmp/build/fleetlayer-approve"), "ap_2")),
            ["/tmp/build/fleetlayer-approve", "--approval", "ap_2"]
        );
    }

    #[test]
    fn only_requests_it_matches_open_and_any_answer_closes() {
        let cfg = Config { patterns: vec!["tool:1password/*".into()], app: default_app() };
        let ask = |to: &str, id: &str| json!({"kind": "access.ask", "body": {"id": id, "to": to}});
        assert_eq!(act(&cfg, &ask("tool:1password/reveal/ab@s", "ap_1")), Act::Show("ap_1".into()));
        assert_eq!(act(&cfg, &ask("command:x@laptop", "ap_2")), Act::Nothing);
        assert_eq!(act(&cfg, &json!({"kind": "access.decided", "body": {"id": "ap_1"}})), Act::Close("ap_1".into()));
        // Nothing but a plain request ID ever reaches the app's arguments.
        assert_eq!(act(&cfg, &ask("tool:1password/x", "--server=evil")), Act::Nothing);
        assert_eq!(act(&cfg, &ask("tool:1password/x", "ap_")), Act::Nothing);
        assert_eq!(act(&cfg, &json!({"kind": "other", "body": {"id": "ap_3"}})), Act::Nothing);
    }
}
