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
//! A request stays wanted until it's answered or its window is closed. When the window doesn't open (`open` fails at
//! once, as it does with -600 when Launch Services isn't ready just after an install or a restart), it tries again
//! after 3 seconds, then 10, 30, 2 minutes and every 5 minutes. After three failed tries its health says so, and the
//! request is still on Needs you and the phone. The wanted requests are kept in
//! `~/.local/state/fleetlayer/approve-mac/requests.json` for a week, so a restart shows them again, along with the
//! requests that came while it wasn't running.
//!
//! ```yaml
//! - name: approve-mac
//!   command: fleetlayer-approve-mac
//!   grants: [event.subscribe]
//!   config:
//!     match: ["*"]                 # targets to show (`*` matches any run of characters); default every request
//!     app: "/Applications/Fleetlayer Approve.app/Contents/MacOS/fleetlayer-approve"
//! ```

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{self, NodeMeta, PluginMeta, PluginStatusReport, Roles, meta_key};
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio::time::Instant;

const DEFAULT_APP: &str = "/Applications/Fleetlayer Approve.app/Contents/MacOS/fleetlayer-approve";
/// The most requests shown at once; more wait their turn here, and are on the phone and the dashboard meanwhile.
const MAX_OPEN: usize = 5;
/// The most requests it keeps wanting; past it, the oldest are left to the phone and the dashboard.
const MAX_WANTED: usize = 100;
/// A window whose `open` ends with a failure sooner than this didn't open; one that ends later was closed.
const LAUNCH_GRACE: Duration = Duration::from_secs(10);
/// How long a request is kept, across restarts, for showing again.
const KEEP_SECS: u64 = 7 * 24 * 3600;
/// Failed tries before its health reports a request it can't show.
const TRIES_BEFORE_PROBLEM: u32 = 3;

/// How long to wait before trying again after `failures` failed tries.
fn retry_after(failures: u32) -> Duration {
    Duration::from_secs(match failures {
        0 => 0,
        1 => 3,
        2 => 10,
        3 => 30,
        4 => 120,
        _ => 300,
    })
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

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

/// A request it wants shown: kept until it's answered or its window is closed, so a window that didn't open is tried
/// again.
#[derive(Debug, Clone, PartialEq)]
struct Want {
    /// When it first wanted it (Unix seconds), kept across restarts.
    since: u64,
    failures: u32,
    next: Instant,
    error: Option<String>,
    /// Wanted again after a restart: its window may still be up from before (killing `open` doesn't quit the app).
    restored: bool,
}

/// The requests it wants shown, by ID.
#[derive(Debug, Default)]
struct Wants(BTreeMap<String, Want>);

impl Wants {
    /// Want `id`, unless it already does. Whether that changed anything.
    fn add(&mut self, id: &str, since: u64, now: Instant) -> bool {
        if self.0.contains_key(id) {
            return false;
        }
        self.0.insert(id.into(), Want { since, failures: 0, next: now, error: None, restored: false });
        while self.0.len() > MAX_WANTED {
            let Some(oldest) = self.0.iter().min_by_key(|(_, w)| w.since).map(|(i, _)| i.clone()) else { break };
            self.0.remove(&oldest);
        }
        true
    }

    fn remove(&mut self, id: &str) -> bool {
        self.0.remove(id).is_some()
    }

    /// Its window didn't open: try again later.
    fn failed(&mut self, id: &str, now: Instant, error: String) {
        if let Some(w) = self.0.get_mut(id) {
            w.failures += 1;
            w.next = now + retry_after(w.failures);
            w.error = Some(error);
        }
    }

    /// The requests to open now, oldest first: due, not open already, at most `room`.
    fn due(&self, now: Instant, open: impl Fn(&str) -> bool, room: usize) -> Vec<String> {
        let mut due: Vec<(&String, &Want)> =
            self.0.iter().filter(|(id, w)| w.next <= now && !open(id.as_str())).collect();
        due.sort_by_key(|(_, w)| w.since);
        due.into_iter().take(room).map(|(id, _)| id.clone()).collect()
    }

    /// Forget the requests older than a week. Whether that changed anything.
    fn expire(&mut self, unix: u64) -> bool {
        let before = self.0.len();
        self.0.retain(|_, w| unix.saturating_sub(w.since) < KEEP_SECS);
        self.0.len() != before
    }

    /// What its health says about requests it can't show.
    fn problem(&self) -> Option<String> {
        let stuck: Vec<(&String, &Want)> = self.0.iter().filter(|(_, w)| w.failures >= TRIES_BEFORE_PROBLEM).collect();
        let (id, w) = stuck.first()?;
        let error = w.error.as_deref().unwrap_or("no reason given");
        let others = match stuck.len() {
            1 => String::new(),
            n => format!(" ({} more like it)", n - 1),
        };
        Some(format!(
            "can't open the approval window for {id} after {} tries ({error}){others}; it's still on Needs you and the \
             phone, and approve-mac keeps trying",
            w.failures
        ))
    }

    /// What's kept across restarts: each request's ID and when it was first wanted.
    fn saved(&self) -> Value {
        Value::Object(self.0.iter().map(|(id, w)| (id.clone(), json!(w.since))).collect())
    }

    /// The requests a restart wants again, from `saved`: only plain request IDs, and none older than a week.
    fn load(saved: &Value, unix: u64, now: Instant) -> Wants {
        let mut wants = Wants::default();
        for (id, since) in saved.as_object().into_iter().flatten() {
            if let Some(since) = since.as_u64().filter(|_| valid_id(id)) {
                wants.add(id, since, now);
                if let Some(w) = wants.0.get_mut(id) {
                    w.restored = true;
                }
            }
        }
        wants.expire(unix);
        wants
    }
}

/// An open window: the `open` (or the app) running for it, and when it started.
struct Window {
    child: tokio::process::Child,
    started: Instant,
    /// Started through `open`, whose own errors come on its stderr.
    bundle: bool,
}

/// Whether a window that ended never opened: `open` itself failed (it says why on its stderr, as with
/// `GetProcessPID() returned -600`), soon after it started. Every other end is the app's own: the person closed the
/// window (1), the request was answered or isn't pending (3) or wasn't found (5), and none of them is tried again. The
/// app's own output never reaches `open`'s stderr, and a bare executable's exits are always its own.
fn launch_failed(bundle: bool, status: std::process::ExitStatus, stderr: &str, lived: Duration) -> bool {
    bundle && !status.success() && !stderr.trim().is_empty() && lived < LAUNCH_GRACE
}

struct Inner {
    open: HashMap<String, Window>,
    wants: Wants,
}

struct State {
    cfg: Config,
    /// Where the wanted requests are kept across restarts.
    file: Option<PathBuf>,
    inner: Mutex<Inner>,
    problem: Mutex<Option<String>>,
    /// Launch Services' `open` (another program in tests).
    opener: PathBuf,
    /// The Unix user whose windows count when checking for one still up after a restart.
    user: Option<String>,
}

impl State {
    fn new(cfg: Config, file: Option<PathBuf>, user: Option<String>) -> State {
        let saved = file.as_deref().and_then(read_saved).unwrap_or(Value::Null);
        let wants = Wants::load(&saved, unix_now(), Instant::now());
        if !wants.0.is_empty() {
            tracing::info!(count = wants.0.len(), "showing again the requests still wanted before the restart");
        }
        State {
            cfg,
            file,
            inner: Mutex::new(Inner { open: HashMap::new(), wants }),
            problem: Mutex::new(None),
            opener: PathBuf::from("/usr/bin/open"),
            user,
        }
    }

    async fn show(&self, id: String) {
        {
            let mut inner = self.inner.lock().await;
            if !inner.wants.add(&id, unix_now(), Instant::now()) {
                return;
            }
            self.save(&inner.wants);
        }
        self.tick().await;
    }

    async fn close(&self, id: &str) {
        let mut inner = self.inner.lock().await;
        let wanted = inner.wants.remove(id);
        if let Some(mut w) = inner.open.remove(id) {
            let _ = w.child.kill().await;
            tracing::info!(id, "closed: answered elsewhere");
        }
        if wanted {
            self.save(&inner.wants);
        }
    }

    /// Notice the windows that ended, and open the ones that are due.
    async fn tick(&self) {
        let now = Instant::now();
        let mut inner = self.inner.lock().await;
        let mut changed = inner.wants.expire(unix_now());
        let ended: Vec<String> = inner
            .open
            .iter_mut()
            .filter_map(|(id, w)| (!matches!(w.child.try_wait(), Ok(None))).then(|| id.clone()))
            .collect();
        for id in ended {
            let Some(mut w) = inner.open.remove(&id) else { continue };
            let status = w.child.try_wait().ok().flatten();
            let mut stderr = String::new();
            if let Some(pipe) = w.child.stderr.take() {
                use tokio::io::AsyncReadExt;
                let _ = pipe.take(4096).read_to_string(&mut stderr).await;
            }
            let stderr = stderr.trim();
            match status {
                Some(s) if launch_failed(w.bundle, s, stderr, now.duration_since(w.started)) => {
                    let error = format!("the window didn't open: open {s}: {stderr}");
                    tracing::warn!(id, "{error}; trying again");
                    inner.wants.failed(&id, now, error);
                }
                // Answered, closed by the person, or no longer pending: done with it.
                _ => {
                    if !stderr.is_empty() {
                        tracing::info!(id, "open: {stderr}");
                    }
                    changed |= inner.wants.remove(&id);
                }
            }
        }
        let room = MAX_OPEN.saturating_sub(inner.open.len());
        let due = inner.wants.due(now, |id| inner.open.contains_key(id), room);
        for id in due {
            let restored = inner.wants.0.get_mut(&id).is_some_and(|w| std::mem::take(&mut w.restored));
            if restored && showing(&id, self.user.as_deref()).await {
                tracing::info!(id, "already showing from before the restart");
                changed |= inner.wants.remove(&id);
                continue;
            }
            let bundle = bundle(&self.cfg.app).is_some();
            let mut cmd = launch(&self.cfg.app, &id, &self.opener);
            if bundle {
                cmd.stderr(std::process::Stdio::piped());
            }
            match cmd.kill_on_drop(true).spawn() {
                Ok(child) => {
                    tracing::info!(id, "showing a request");
                    inner.open.insert(id, Window { child, started: now, bundle });
                    *self.problem.lock().await = None;
                }
                Err(e) => {
                    let why = format!(
                        "can't start {} ({e}): is the Fleetlayer Approve app installed?",
                        self.cfg.app.display()
                    );
                    tracing::warn!("{why}");
                    inner.wants.failed(&id, now, why.clone());
                    *self.problem.lock().await = Some(why);
                }
            }
        }
        if changed {
            self.save(&inner.wants);
        }
    }

    fn save(&self, wants: &Wants) {
        let Some(file) = &self.file else { return };
        let write = || -> std::io::Result<()> {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = file.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(&wants.saved()).unwrap_or_default())?;
            std::fs::rename(&tmp, file)
        };
        if let Err(e) = write() {
            tracing::warn!("can't keep the wanted requests in {}: {e}", file.display());
        }
    }
}

/// Whether a window for `id` is up already: a copy of the app, run by `user`, started with `--approval <id>`.
async fn showing(id: &str, user: Option<&str>) -> bool {
    let mut pgrep = tokio::process::Command::new("pgrep");
    if let Some(user) = user.filter(|u| !u.is_empty()) {
        pgrep.args(["-U", user]);
    }
    let found = pgrep
        .args(["-f", "--", &format!("--approval {id}$")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await;
    found.is_ok_and(|s| s.success())
}

/// The `.app` bundle the app is in, if it's in one.
fn bundle(app: &Path) -> Option<&Path> {
    app.ancestors().find(|a| a.extension().is_some_and(|e| e == "app"))
}

fn read_saved(file: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// How the app is started for one request. An app inside a bundle goes through Launch Services (`open`), which brings
/// it to the front with its window focused, ready for a touch: since macOS 14 an app the node starts as a plain child
/// can't make itself active, so the person had to click its window before Touch ID took a finger. `-n` gives each
/// request its own copy and `-W` keeps `open` running until that copy quits, so the open windows can still be counted.
/// Killing `open` doesn't quit the app; it closes its own window within two seconds of the request being answered
/// elsewhere. A bare executable (a development build) is started directly.
fn launch(app: &Path, id: &str, opener: &Path) -> tokio::process::Command {
    match bundle(app) {
        Some(bundle) => {
            let mut c = tokio::process::Command::new(opener);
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
                let file = Some(PathBuf::from(&node.home).join(".local/state/fleetlayer/approve-mac/requests.json"));
                let state = Arc::new(State::new(cfg, file, Some(node.user.clone())));
                if self.0.lock().await.replace(state.clone()).is_none() {
                    tokio::spawn(subscribe(state.clone(), peer.clone()));
                    tokio::spawn(status(state.clone(), peer.clone()));
                    tokio::spawn(ticks(state, peer.clone()));
                }
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(
                            meta_key::PLUGIN,
                            &PluginMeta::new(Roles {
                                // Its events only show or close an approval window; the person's signature decides.
                                events_informational: true,
                                ..Roles::default()
                            }),
                        )),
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
                // The requests and answers that came while it wasn't running, oldest first.
                let missed: Result<Value, RpcError> = peer
                    .request_within(ext::method::EVENT_MISSED, &json!({"channel": "access"}), Duration::from_secs(15))
                    .await;
                match missed {
                    Ok(m) => {
                        for row in m["events"].as_array().into_iter().flatten() {
                            match act(&state.cfg, row.get("event").unwrap_or(row)) {
                                Act::Show(id) => state.show(id).await,
                                Act::Close(id) => state.close(&id).await,
                                Act::Nothing => {}
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!("can't read the requests that came while it wasn't running: {}", e.message)
                    }
                }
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

/// Every second: notice the windows that ended, and open the requests that are due.
async fn ticks(state: Arc<State>, peer: Peer) {
    while !peer.is_closed() {
        state.tick().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Every minute: whether it does its job (subscribed, the app where the config says, and every wanted request's
/// window opening).
async fn status(state: Arc<State>, peer: Peer) {
    tokio::time::sleep(Duration::from_secs(10)).await;
    while !peer.is_closed() {
        let mut problem = state.problem.lock().await.clone();
        if problem.is_none() && !state.cfg.app.exists() {
            problem = Some(format!("the Fleetlayer Approve app isn't at {}", state.cfg.app.display()));
        }
        let (open, waiting, stuck) = {
            let inner = state.inner.lock().await;
            (inner.open.len(), inner.wants.0.len().saturating_sub(inner.open.len()), inner.wants.problem())
        };
        problem = problem.or(stuck);
        peer.notify(
            ext::method::PLUGIN_STATUS,
            &PluginStatusReport { problem, detail: json!({"open": open, "waiting": waiting}) },
        );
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
            args(&launch(&default_app(), "ap_1", Path::new("/usr/bin/open"))),
            ["/usr/bin/open", "-n", "-W", "-a", "/Applications/Fleetlayer Approve.app", "--args", "--approval", "ap_1"]
        );
        assert_eq!(
            args(&launch(Path::new("/tmp/build/fleetlayer-approve"), "ap_2", Path::new("/usr/bin/open"))),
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

    #[test]
    fn a_window_that_fails_to_open_is_tried_again_with_a_backoff() {
        let t0 = Instant::now();
        let mut w = Wants::default();
        assert!(w.add("ap_1", 1_000, t0));
        assert!(!w.add("ap_1", 1_000, t0), "one entry per request");
        assert_eq!(w.due(t0, |_| false, 5), ["ap_1"]);
        assert_eq!(w.due(t0, |id| id == "ap_1", 5), Vec::<String>::new(), "an open window isn't opened twice");
        let mut at = t0;
        for (i, wait) in [3, 10, 30, 120, 300, 300].into_iter().enumerate() {
            w.failed("ap_1", at, "the window didn't open: open exit status: 1".into());
            assert!(w.due(at + Duration::from_secs(wait - 1), |_| false, 5).is_empty(), "try {}", i + 2);
            at += Duration::from_secs(wait);
            assert_eq!(w.due(at, |_| false, 5), ["ap_1"], "try {}", i + 2);
            // Its health says so from the third failed try, and keeps the request.
            assert_eq!(w.problem().is_some(), i + 1 >= 3, "after {} failures", i + 1);
        }
        let problem = w.problem().unwrap();
        assert!(problem.contains("ap_1") && problem.contains("Needs you"), "{problem}");
        assert!(w.remove("ap_1"));
        assert_eq!(w.problem(), None);
    }

    #[test]
    fn the_oldest_are_shown_first_within_the_room_left() {
        let t0 = Instant::now();
        let mut w = Wants::default();
        w.add("ap_new", 30, t0);
        w.add("ap_old", 10, t0);
        w.add("ap_mid", 20, t0);
        assert_eq!(w.due(t0, |_| false, 2), ["ap_old", "ap_mid"]);
        for i in 0..MAX_WANTED {
            w.add(&format!("ap_x{i}"), 100 + i as u64, t0);
        }
        assert_eq!(w.0.len(), MAX_WANTED);
        assert!(!w.0.contains_key("ap_old"), "past the cap the oldest go");
    }

    #[test]
    fn a_restart_wants_again_what_was_wanted_but_not_older_than_a_week() {
        let t0 = Instant::now();
        let now = 10 * KEEP_SECS;
        let mut w = Wants::default();
        w.add("ap_1", now - 60, t0);
        w.add("ap_2", now - KEEP_SECS - 1, t0);
        w.failed("ap_1", t0, "x".into());
        let mut saved = w.saved();
        saved["--evil"] = json!(now);
        saved["ap_3"] = json!("not a time");
        let again = Wants::load(&saved, now, t0);
        assert_eq!(again.0.keys().collect::<Vec<_>>(), ["ap_1"]);
        assert_eq!(again.due(t0, |_| false, 5), ["ap_1"], "shown at once after a restart");
        assert!(again.0["ap_1"].restored, "once it's checked that no window is up from before");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("approve-mac-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_a_failure_of_open_itself_is_tried_again() {
        use std::os::unix::process::ExitStatusExt;
        let exit = |code: i32| std::process::ExitStatus::from_raw(code << 8);
        let soon = Duration::from_secs(1);
        let e600 = "Unable to block on application (GetProcessPID() returned -600)";
        assert!(launch_failed(true, exit(1), e600, soon));
        assert!(!launch_failed(true, exit(1), "", soon), "a window the person closed at once");
        assert!(!launch_failed(true, exit(3), "", soon), "answered elsewhere, if open passes the app's code on");
        assert!(!launch_failed(true, exit(1), e600, LAUNCH_GRACE), "ended long after it opened");
        assert!(!launch_failed(true, exit(0), "", soon));
        for code in [1, 3, 5] {
            assert!(!launch_failed(false, exit(code), "", soon), "the app's own exit {code}");
        }
    }

    /// Writes an executable script, and waits until it can run. Another test's process started just as the file was
    /// open for writing holds a copy of it until that process execs, and running the script meanwhile fails with "Text
    /// file busy" (ETXTBSY): `open` or the app then never ran, and the test waited in vain (CI, #698). `--probe` runs
    /// nothing.
    fn script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, format!("#!/bin/sh\n[ \"$1\" = --probe ] && exit 0\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        for _ in 0..500 {
            match std::process::Command::new(path).arg("--probe").status() {
                Ok(_) => return,
                Err(e) if e.raw_os_error() == Some(26) => std::thread::sleep(std::time::Duration::from_millis(10)),
                Err(e) => panic!("can't run {}: {e}", path.display()),
            }
        }
        panic!("{} stayed busy", path.display());
    }

    /// Waits (in real time: the clock is paused, and a coverage build is slow), up to 20 seconds, until `tries` has `n`
    /// lines.
    fn ran(tries: &Path, n: usize) {
        for _ in 0..1000 {
            if std::fs::read_to_string(tries).map(|t| t.lines().count()).unwrap_or(0) >= n {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("it didn't run {n} times");
    }

    /// Waits (in real time, up to 20 seconds: a coverage build is slow) until every window's process has ended, then
    /// lets `tick` notice them. A fixed wait failed under coverage, with the failing `open` still running.
    async fn settle(state: &State) {
        for _ in 0..1000 {
            let ended = state.inner.lock().await.open.values_mut().all(|w| !matches!(w.child.try_wait(), Ok(None)));
            if ended {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        state.tick().await;
    }

    /// The first `open` fails at once with -600 (as just after an install), the next one opens; a restart with the
    /// window still up doesn't open a second, one without (a reboot) shows the request again, and an answer forgets it.
    #[tokio::test(start_paused = true)]
    async fn a_request_whose_first_window_fails_is_still_shown() {
        let dir = scratch("retry");
        let tries = dir.join("tries");
        let opener = dir.join("open");
        script(
            &opener,
            &format!(
                "echo \"$*\" >> '{t}'\nif [ \"$(wc -l < '{t}')\" -lt 2 ]; then\n  echo 'Unable to block on application \
                 (GetProcessPID() returned -600)' >&2\n  exit 1\nfi\nsleep 30 </dev/null >/dev/null 2>&1",
                t = tries.display()
            ),
        );
        let file = dir.join("requests.json");
        let cfg = Config { patterns: every(), app: dir.join("Fake.app/Contents/MacOS/fleetlayer-approve") };
        let start = |cfg: Config| {
            let mut s = State::new(cfg, Some(file.clone()), None);
            s.opener = opener.clone();
            s
        };
        let state = start(cfg.clone());
        state.show("ap_retry1".into()).await;
        ran(&tries, 1);
        settle(&state).await;
        {
            let inner = state.inner.lock().await;
            assert!(inner.open.is_empty(), "the failed window is noticed");
            let w = &inner.wants.0["ap_retry1"];
            assert_eq!(w.failures, 1, "and kept for another try");
            assert!(w.error.as_deref().is_some_and(|e| e.contains("-600")), "{:?}", w.error);
        }
        let since = state.inner.lock().await.wants.0["ap_retry1"].since;
        assert_eq!(read_saved(&file), Some(json!({"ap_retry1": since})));
        tokio::time::advance(Duration::from_secs(3)).await;
        state.tick().await;
        ran(&tries, 2);
        state.tick().await;
        assert!(state.inner.lock().await.open.contains_key("ap_retry1"), "the second try opens");
        let line = std::fs::read_to_string(&tries).unwrap();
        assert!(line.lines().last().unwrap().ends_with("Fake.app --args --approval ap_retry1"), "{line}");

        // A restart while the window is still up doesn't open a second one.
        let restarted = start(cfg.clone());
        restarted.tick().await;
        assert!(restarted.inner.lock().await.open.is_empty(), "the window from before is still up");
        assert_eq!(read_saved(&file), Some(json!({})));
        drop(restarted);

        // A restart with the window gone (a reboot) shows the request again.
        state.inner.lock().await.wants.add("ap_retry1", since, Instant::now());
        state.save(&state.inner.lock().await.wants);
        drop(state);
        for _ in 0..1000 {
            if !showing("ap_retry1", None).await {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let again = start(cfg);
        again.tick().await;
        ran(&tries, 3);
        assert!(again.inner.lock().await.open.contains_key("ap_retry1"));
        again.close("ap_retry1").await;
        assert!(again.inner.lock().await.open.is_empty());
        assert_eq!(read_saved(&file), Some(json!({})), "an answered request isn't shown again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A window closed at once, and an app that finds the request answered, are done with: never opened again.
    #[tokio::test(start_paused = true)]
    async fn the_apps_own_quick_exits_arent_tried_again() {
        let dir = scratch("own-exits");
        let tries = dir.join("tries");
        // Through `open`, closed by the person straight away: `open` says nothing.
        let opener = dir.join("open");
        script(&opener, &format!("echo \"$*\" >> '{}'\nexit 1", tries.display()));
        let bundled = Config { patterns: every(), app: dir.join("Fake.app/Contents/MacOS/fleetlayer-approve") };
        let mut state = State::new(bundled, None, None);
        state.opener = opener;
        state.show("ap_closed".into()).await;
        ran(&tries, 1);
        settle(&state).await;
        assert!(state.inner.lock().await.wants.0.is_empty(), "closed: done with it");

        // A development build started directly, which finds the request answered elsewhere (exit 3).
        let app = dir.join("fleetlayer-approve");
        script(&app, &format!("echo \"$*\" >> '{}'\nexit 3", tries.display()));
        let state = State::new(Config { patterns: every(), app }, None, None);
        state.show("ap_answered".into()).await;
        ran(&tries, 2);
        settle(&state).await;
        assert!(state.inner.lock().await.wants.0.is_empty(), "answered: done with it");
        tokio::time::advance(Duration::from_secs(600)).await;
        state.tick().await;
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(std::fs::read_to_string(&tries).unwrap().lines().count(), 2, "neither opened again");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
