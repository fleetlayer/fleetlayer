//! fleetlayer-machines: machines for agents, rented on demand. A profile names a server type, where it may run, the
//! node it becomes and how long it may live; an agent asks for one through the machines tool and gets a box with a
//! Fleetlayer node on it, linked to the control plane, owned by the profile's team and shared with the agent. Pausing
//! snapshots it and deletes the server, so a paused machine costs only its snapshot (`docs/plugins/machines.md`).
//!
//! It runs as a plugin on a provisioner node: a node on a Unix user of its own, with no agent sessions and no harness,
//! named in the policy's `provisioners:`. It holds the provider's token (root on every box it makes), so nothing else
//! may run beside it. Agents reach it through a tool the node shares, `fleetlayer-machines serve --caller {caller}`,
//! so every call goes through the control plane's access policy, its approvals and its audit log.
//!
//! Its config section in `node.yaml` (all optional):
//! - `settings`: profiles, accounts and limits (default `~/.config/fleetlayer/machines.yaml`).
//! - `state_dir`: its state (default `~/.local/state/fleetlayer/machines`).
//! - `name`: its name in node.yaml (default `machines`).
//! - `ssh_key`: the provisioner's SSH key for its boxes (default `ssh-key` in the state directory, made when missing,
//!   so it moves with the rest of the state).

mod boxes;
mod engine;
mod hetzner;
mod local;
mod provider;
mod serve;
mod settings;
mod smoke;
mod store;
#[cfg(test)]
mod tests;
mod transport;
mod tunnel;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use clap::{Parser, Subcommand};
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{
    self, Event, EventDelivery, MessageSend, NodeMeta, PluginMeta, PluginStatusReport, Reading, Roles, meta_key,
};
use fleetlayer_protocol::link::{NodeProvision, NodeProvisionEnd, NodeProvisioned};
use fleetlayer_protocol::rpc::RpcError;
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::engine::{Authority, Paths, RealWorld};

#[derive(Parser, Debug)]
#[command(name = "fleetlayer-machines", version = fleetlayer_protocol::build::VERSION_LINE, about = "Machines for agents, rented on demand")]
struct Args {
    /// The provisioner's state directory (default ~/.local/state/fleetlayer/machines).
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// The MCP server the provisioner's node shares as a tool: `args: [serve, --caller, "{caller}"]`.
    Serve {
        /// `<tab>@<node>` of the caller, as the control plane recorded it (`-@<node>` for a script).
        #[arg(long, allow_hyphen_values = true)]
        caller: String,
    },
    /// Every machine, what it costs, and anything at the provider with no record here.
    List {
        #[arg(long)]
        json: bool,
    },
    /// One machine and its steps.
    Show { name: String },
    /// Pause a machine (the provisioner's admin): drained first, then snapshotted.
    Pause {
        name: String,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        accept_leftover_secrets: bool,
    },
    /// Destroy a machine, its server and its snapshot (the provisioner's admin).
    Destroy {
        name: String,
        #[arg(long)]
        keep_snapshot: bool,
        #[arg(long)]
        force: bool,
    },
    /// Compare with the provider now, and list what it has that no machine uses.
    Reconcile,
    /// Remove the leftovers the last reconcile found: unused addresses, keys and firewalls, and the snapshots named.
    Cleanup {
        #[arg(long = "snapshot")]
        snapshots: Vec<String>,
    },
    /// The provisioner's health: settings, the provider, the last reconcile.
    Status,
    /// Read a settings file (default ~/.config/fleetlayer/machines.yaml) and print its profiles.
    Check { file: Option<PathBuf> },
    /// One real round trip at the provider, with no control plane or node: for each size, a server made as a create
    /// makes it, its disk filled, snapshotted and deleted, then made again from the snapshot and checked over SSH
    /// against the host key pinned before (a resume). Prints each step's time; deletes everything it made.
    Smoke {
        /// The provider's API token, in a file only this user can read.
        #[arg(long)]
        token_file: PathBuf,
        #[arg(long = "type", default_value = "cx33")]
        server_type: String,
        #[arg(long, default_value = "fsn1")]
        location: String,
        #[arg(long, default_value = "debian-13")]
        image: String,
        /// GB of random data to write before each snapshot, one round per size.
        #[arg(long, value_delimiter = ',', default_value = "5,20,60")]
        sizes: Vec<u64>,
    },
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    settings: Option<PathBuf>,
    state_dir: Option<PathBuf>,
    name: Option<String>,
    ssh_key: Option<PathBuf>,
}

fn expand(home: &Path, p: PathBuf) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p,
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn default_settings(home: &Path) -> PathBuf {
    home.join(".config/fleetlayer/machines.yaml")
}

pub fn default_state_dir(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/machines")
}

/// The node, and its name (for calls to its own tool).
struct ToNode(Peer, String);

/// Run the `fleetlayer` CLI (beside this binary, else on PATH) as this node's plugin, for what only a shared tool does
/// (the leases authority), with a minute to answer.
async fn fleetlayer_cli(args: &[String]) -> Result<String, String> {
    let beside =
        std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("fleetlayer"))).filter(|p| p.exists());
    let exe = beside.unwrap_or_else(|| PathBuf::from("fleetlayer"));
    let run =
        tokio::process::Command::new(&exe).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true).output();
    let out = tokio::time::timeout(Duration::from_secs(60), run)
        .await
        .map_err(|_| format!("fleetlayer {} took over a minute", args.join(" ")))?
        .map_err(|e| format!("can't run {}: {e}", exe.display()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.trim().lines().last().unwrap_or("it failed").to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

const NODE_TIMEOUT: Duration = Duration::from_secs(30);

fn words(e: RpcError) -> String {
    e.message
}

#[async_trait]
impl engine::Node for ToNode {
    async fn provision(&self, req: &NodeProvision) -> Result<NodeProvisioned, String> {
        self.0.request_within(ext::method::NODE_PROVISION, req, NODE_TIMEOUT).await.map_err(words)
    }

    async fn suspend(&self, name: &str) -> Result<(), String> {
        let req = NodeProvisionEnd { name: name.into() };
        self.0
            .request_within::<_, Value>(ext::method::NODE_SUSPEND, &req, NODE_TIMEOUT)
            .await
            .map(|_| ())
            .map_err(words)
    }

    async fn deprovision(&self, name: &str) -> Result<(), String> {
        let req = NodeProvisionEnd { name: name.into() };
        self.0
            .request_within::<_, Value>(ext::method::NODE_DEPROVISION, &req, NODE_TIMEOUT)
            .await
            .map(|_| ())
            .map_err(words)
    }

    async fn drain(&self, name: &str, undo: bool, wait_secs: u64, why: &str) -> Result<Value, String> {
        let req = json!({"node": name, "undo": undo, "why": why, "waitSecs": wait_secs});
        let timeout = Duration::from_secs(wait_secs + 120);
        self.0.request_within(ext::method::NODE_DRAIN, &req, timeout).await.map_err(words)
    }

    async fn fleet(&self) -> Result<Value, String> {
        self.0.request_within(ext::method::FLEET_QUERY, &json!({}), NODE_TIMEOUT).await.map_err(words)
    }

    async fn lease_kind(&self, at: Option<&str>, kind: &str, down: Option<&str>) -> Result<(), String> {
        let mut args = vec!["lease".to_string(), "kind".into()];
        match down {
            Some(why) => args.extend(["down".into(), kind.into(), "--reason".into(), why.into()]),
            None => args.extend(["up".into(), kind.into()]),
        }
        args.extend(at.into_iter().flat_map(|a| ["--at".to_string(), a.to_string()]));
        fleetlayer_cli(&args).await.map(|_| ())
    }

    async fn wake(&self, profile: &str, name: Option<&str>, kind: &str, reason: &str) -> Result<(), String> {
        let at = format!("machines@{}", self.1);
        let args: Vec<String> = match name {
            Some(n) => ["machines", "resume", n, "--reason", reason, "--at", &at].map(String::from).to_vec(),
            None => ["machines", "wake", profile, "--kind", kind, "--reason", reason, "--at", &at]
                .map(String::from)
                .to_vec(),
        };
        fleetlayer_cli(&args).await.map(|_| ())
    }

    async fn lease_authority(&self, at: Option<&str>) -> Result<String, String> {
        match at {
            Some(a) if a.contains('@') => return Ok(a.to_string()),
            Some(node) => return Ok(format!("leases@{node}")),
            None => {}
        }
        let out = fleetlayer_cli(&["--json".to_string(), "me".into()]).await?;
        let v: Value = serde_json::from_str(&out).map_err(|e| format!("fleetlayer me answered oddly: {e}"))?;
        let found: Vec<String> = v["me"]["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["name"].as_str())
            .filter(|n| n.starts_with("leases@"))
            .map(str::to_string)
            .collect();
        match &found[..] {
            [one] => Ok(one.clone()),
            [] => Err("this node may use no leases tool: share one with it, or name it in lease.at".into()),
            many => Err(format!("several leases tools ({}): name one in lease.at", many.join(", "))),
        }
    }

    async fn lease_held(&self, at: Option<&str>, kind: &str) -> Result<usize, String> {
        let mut args = vec!["--json".to_string(), "lease".into(), "list".into(), "--kind".into(), kind.into()];
        args.extend(at.into_iter().flat_map(|a| ["--at".to_string(), a.to_string()]));
        let out = fleetlayer_cli(&args).await?;
        let v: Value = serde_json::from_str(&out).map_err(|e| format!("fleetlayer lease list answered oddly: {e}"))?;
        let k = v["kinds"].as_array().and_then(|ks| ks.iter().find(|k| k["name"] == kind));
        let k = k.ok_or_else(|| format!("the leases authority has no kind called {kind}"))?;
        Ok(k["held"].as_array().map_or(0, Vec::len))
    }

    async fn latest(&self, kinds: &[&str]) -> Result<Vec<Value>, String> {
        let r: Value = self
            .0
            .request_within(ext::method::READING_SUBSCRIBE, &json!({"kinds": kinds}), NODE_TIMEOUT)
            .await
            .map_err(words)?;
        Ok(r["readings"].as_array().cloned().unwrap_or_default())
    }

    async fn publish(&self, event: Event) -> Result<(), String> {
        self.0
            .request_within::<_, Value>(ext::method::EVENT_PUBLISH, &event, NODE_TIMEOUT)
            .await
            .map(|_| ())
            .map_err(words)
    }

    async fn send(&self, to: &str, text: &str, untrusted: bool) -> Result<(), String> {
        let m = MessageSend {
            to: to.into(),
            text: text.into(),
            untrusted,
            subkind: Some("machines".into()),
            refuse_if_blocked: false,
            repeat_key: None,
            delivery_id: None,
        };
        self.0.request_within::<_, Value>(ext::method::MESSAGE_SEND, &m, NODE_TIMEOUT).await.map(|_| ()).map_err(words)
    }

    fn readings(&self, readings: Vec<Reading>) {
        if !readings.is_empty() {
            self.0.notify(ext::method::READING_PUBLISH, &json!({"readings": readings}));
        }
    }

    fn status(&self, problem: Option<String>, detail: Value) {
        self.0.notify(ext::method::PLUGIN_STATUS, &PluginStatusReport { problem, detail });
    }
}

#[derive(Default)]
struct Plugin {
    started: Mutex<bool>,
    authority: std::sync::OnceLock<Arc<Authority>>,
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
                    .ok_or_else(|| RpcError::refused("fleetlayer-machines runs under a Fleetlayer node"))?;
                let home = PathBuf::from(&node.home);
                let config: Config = match &node.config {
                    Value::Null => Config::default(),
                    c => serde_json::from_value(c.clone()).map_err(RpcError::invalid_params)?,
                };
                let paths = Paths {
                    settings: config.settings.map_or_else(|| default_settings(&home), |p| expand(&home, p)),
                    state_dir: config.state_dir.map_or_else(|| default_state_dir(&home), |p| expand(&home, p)),
                    home: home.clone(),
                };
                let ssh_key = config.ssh_key.map_or_else(|| paths.state_dir.join("ssh-key"), |p| expand(&home, p));
                let me = format!("plugin:{}@{}", config.name.as_deref().unwrap_or("machines"), node.node);
                let mut started = self.0.started.lock().await;
                if !*started {
                    let ssh_public = ensure_ssh_key(&ssh_key).await.map_err(RpcError::internal)?;
                    let world = Arc::new(RealWorld { ssh_key });
                    let authority = Authority::open(
                        paths,
                        me,
                        node.node.clone(),
                        Arc::new(ToNode(peer.clone(), node.node.clone())),
                        world,
                        ssh_public,
                    )
                    .map_err(RpcError::internal)?;
                    let listener = bind(&authority.socket()).map_err(RpcError::internal)?;
                    *started = true;
                    let _ = self.0.authority.set(authority.clone());
                    start(authority, listener, peer.clone());
                }
                // Its events wake and pause rented boxes: money.
                let meta = PluginMeta::new(Roles { acts_on_events: true, ..Roles::default() });
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-machines".into(),
                        title: Some("Machines".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            ext::method::EVENT_DELIVER => {
                let d: EventDelivery = params(p)?;
                if let Some(a) = self.0.authority.get() {
                    a.on_event(&d.event, &d.source).await;
                }
                Ok(json!({}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

/// The provisioner's SSH key for its boxes, made when missing: its public half.
async fn ensure_ssh_key(path: &Path) -> anyhow::Result<String> {
    let public = path.with_extension("pub");
    if !path.exists() {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let out = tokio::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "fleetlayer-machines", "-f"])
            .arg(path)
            .output()
            .await?;
        anyhow::ensure!(out.status.success(), "ssh-keygen: {}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(std::fs::read_to_string(&public)?.trim().to_string())
}

/// The socket the shim and the admin commands use: only this Unix user may connect.
fn bind(path: &Path) -> anyhow::Result<tokio::net::UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    if std::os::unix::net::UnixStream::connect(path).is_ok() {
        anyhow::bail!(
            "{} is in use: is another fleetlayer-machines running with this state directory?",
            path.display()
        );
    }
    let _ = std::fs::remove_file(path);
    let listener = tokio::net::UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn start(authority: Arc<Authority>, listener: tokio::net::UnixListener, peer: Peer) {
    tokio::spawn(authority.clone().serve(listener));
    tokio::spawn(hear_idle(authority.clone(), peer.clone()));
    let a = authority.clone();
    let closed = peer.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        while !closed.is_closed() {
            // In a task of its own, so a panic in one round is logged and the next round still runs.
            let r = a.clone();
            if let Err(e) = tokio::spawn(async move { r.round().await }).await {
                tracing::error!("a round failed: {e}");
            }
            tokio::time::sleep(engine::ROUND).await;
        }
    });
    // A round that never finishes (a provider call that hangs) is reported from here.
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if peer.is_closed() {
                return;
            }
            let last = *authority.last_round.lock().await;
            if let Some(t) = last
                && Timestamp::now().duration_since(t).as_secs() > 300
            {
                peer.notify(
                    ext::method::PLUGIN_STATUS,
                    &PluginStatusReport {
                        problem: Some(format!("no round has finished since {t}")),
                        detail: json!({}),
                    },
                );
            }
        }
    });
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let home = home();
    let state_dir = args.state_dir.clone().map_or_else(|| default_state_dir(&home), |p| expand(&home, p));
    let socket = state_dir.join("machines.sock");
    let ask = |op: &'static str, a: Value| {
        let socket = socket.clone();
        async move { serve::ask(&socket, op, None, None, a, |p| eprintln!("{p}")).await }
    };
    let print = |v: &Value| println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
    match args.command {
        None => {
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
                )
                .init();
            fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(Plugin::default())))).await;
            Ok(())
        }
        Some(Command::Serve { caller }) => serve::run(socket, caller).await,
        Some(Command::List { json }) => {
            let v = ask("list", json!({})).await?;
            if json {
                print(&v);
            } else {
                print!("{}", serve::list_text(&v));
            }
            Ok(())
        }
        Some(Command::Show { name }) => {
            print(&ask("show", json!({"name": name})).await?);
            Ok(())
        }
        Some(Command::Pause { name, force, accept_leftover_secrets }) => {
            let a =
                json!({"name": name, "force": force, "acceptLeftoverSecrets": accept_leftover_secrets, "wait": true});
            print(&ask("pause", a).await?);
            Ok(())
        }
        Some(Command::Destroy { name, keep_snapshot, force }) => {
            print(
                &ask("destroy", json!({"name": name, "keepSnapshot": keep_snapshot, "force": force, "wait": true}))
                    .await?,
            );
            Ok(())
        }
        Some(Command::Reconcile) => {
            print!("{}", serve::list_text(&ask("reconcile", json!({})).await?));
            Ok(())
        }
        Some(Command::Cleanup { snapshots }) => {
            print(&ask("cleanup", json!({"snapshots": snapshots})).await?);
            Ok(())
        }
        Some(Command::Status) => {
            print(&ask("status", json!({})).await?);
            Ok(())
        }
        Some(Command::Check { file }) => check(&file.unwrap_or_else(|| default_settings(&home)), &home),
        Some(Command::Smoke { token_file, server_type, location, image, sizes }) => {
            let token_file = expand(&home, token_file);
            smoke::run(smoke::Options { token_file, server_type, location, image, sizes_gb: sizes }).await
        }
    }
}

fn check(file: &Path, home: &Path) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(file).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
    let s = settings::parse(&text, home).map_err(|e| anyhow::anyhow!("{}:\n{e}", file.display()))?;
    println!(
        "{}: {} profiles, at most {} machines, {:.2} {} a month",
        file.display(),
        s.profiles.len(),
        s.limits.machines,
        s.limits.month.limit,
        s.limits.month.currency
    );
    for p in s.profiles.values() {
        println!(
            "  {}: {} in {}, nodes {}, team {}, at most {}, lifetime {} (at most {})",
            p.name,
            p.server_type,
            p.locations.join("/"),
            p.node.name,
            p.node.team,
            p.max,
            settings::words(p.lifetime),
            settings::words(p.max_lifetime)
        );
    }
    for (name, a) in &s.accounts {
        if let Some(f) = &a.token_file
            && let Err(e) = engine::read_token(f)
        {
            println!("  account {name}: {e}");
        }
    }
    Ok(())
}

/// Hear the control plane's `node.idle` events (the `capacity` channel) for idle pauses: subscribe, trying again while
/// the node isn't linked, then take the ones missed while the plugin wasn't running, oldest first.
async fn hear_idle(authority: Arc<Authority>, peer: Peer) {
    let mut wait = Duration::from_secs(2);
    while !peer.is_closed() {
        let r = peer
            .request_within::<_, Value>(ext::method::EVENT_SUBSCRIBE, &json!({"channel": "capacity"}), NODE_TIMEOUT)
            .await;
        match r {
            Ok(_) => {
                authority.set_events_problem(None).await;
                let missed: Result<Value, RpcError> =
                    peer.request_within(ext::method::EVENT_MISSED, &json!({"channel": "capacity"}), NODE_TIMEOUT).await;
                if let Ok(m) = missed {
                    for row in m["events"].as_array().into_iter().flatten() {
                        // Who published it is the row's source, set by the control plane, as in a delivery.
                        let source = row["source"].as_str().unwrap_or("").to_string();
                        let e = row.get("event").unwrap_or(row);
                        if let Ok(e) = serde_json::from_value::<Event>(e.clone()) {
                            authority.on_event(&e, &source).await;
                        }
                    }
                }
                return;
            }
            Err(e) => {
                authority
                    .set_events_problem(Some(format!(
                        "can't hear idle nodes (subscribing to the capacity channel: {}); add event.subscribe to the \
                         plugin's grants",
                        e.message
                    )))
                    .await;
            }
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(60));
    }
}
