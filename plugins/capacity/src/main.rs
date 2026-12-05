//! fleetlayer-capacity: how much room a machine has. It samples CPU, memory, swap, pressure (Linux PSI, macOS memory
//! pressure), local disks and power every few seconds, with the VMs, containers and Unix users' slices inside the
//! machine, decides one state (`ok`, `busy`, `strained`, `critical`) with its reasons in words, and publishes it as a
//! `capacity.host` reading keyed by the machine's name (`docs/plugins/capacity.md`). The dashboard's Capacity tab shows
//! them; leases will admit work by them.
//!
//! Run it on one node per machine. Its config section in `node.yaml` (all optional): `machine` (the name its readings
//! go by: default the node's machine name, or, on a Mac whose node.yaml names none, its LocalHostName, which doesn't
//! follow DHCP as its hostname does), `interval` (seconds between samples, default 15), `publish_every` (seconds between readings when nothing
//! changes, default 60), `boundaries` (default true), `thresholds` and `watches` (`watches.rs`: an event when a figure
//! stays past a threshold, and when it's back). Grants: `reading.publish`; with watches, `event.publish`, and
//! `reading.subscribe` for a watch with `unless_lease`.
//!
//! `fleetlayer-capacity sample [--json]` takes one look here and prints it, without a node.

mod disks;
mod history;
mod linux;
mod macos;
mod model;
mod sampler;
mod state;
mod watches;

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use clap::{Parser, Subcommand};
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{self, NodeMeta, PluginMeta, PluginStatusReport, Reading, Roles, meta_key};
use fleetlayer_protocol::rpc::RpcError;
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::sampler::Sampler;
use crate::state::Thresholds;

/// The reading a machine's figures are published as, keyed by the machine's name.
pub const KIND: &str = "capacity.host";
/// Failed looks in a row before the plugin says it can't do its job.
const FAILS_BEFORE_PROBLEM: u32 = 6;
/// It reports its status at least this often.
const STATUS_EVERY: Duration = Duration::from_secs(60);
/// How long a call to the node (an event, the newest readings) may take.
const NODE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Parser, Debug)]
#[command(name = "fleetlayer-capacity", version = fleetlayer_protocol::build::VERSION_LINE, about = "How much room a machine has, as Fleetlayer readings")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Take one look at this machine and print it.
    Sample {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    /// The name its readings go by (`capacity.host`'s key).
    machine: Option<String>,
    interval: Option<u64>,
    publish_every: Option<u64>,
    boundaries: Option<bool>,
    /// Where the hourly history for forecasts is kept (default ~/.local/state/fleetlayer/capacity).
    state_dir: Option<std::path::PathBuf>,
    #[serde(default)]
    thresholds: Thresholds,
    #[serde(default)]
    watches: Vec<watches::RawWatch>,
}

impl Config {
    fn interval(&self) -> Duration {
        Duration::from_secs(self.interval.unwrap_or(15).max(5))
    }
    fn publish_every(&self) -> Duration {
        Duration::from_secs(self.publish_every.unwrap_or(60)).max(self.interval())
    }
}

/// When to publish: the first look, a change of state, or after `every` with no change.
#[derive(Debug, Default)]
struct Publisher {
    last: Option<(Instant, String)>,
}

impl Publisher {
    fn due(&mut self, now: Instant, state: &str, every: Duration) -> bool {
        let due = match &self.last {
            None => true,
            Some((t, s)) => s != state || now.duration_since(*t) >= every,
        };
        if due {
            self.last = Some((now, state.to_string()));
        }
        due
    }
}

#[derive(Default)]
struct Plugin {
    started: Mutex<bool>,
}

struct CapacityHandler(Arc<Plugin>);

#[async_trait]
impl Handler for CapacityHandler {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-capacity runs under a Fleetlayer node"))?;
                let config: Config = match &node.config {
                    Value::Null => Config::default(),
                    c => serde_json::from_value(c.clone()).map_err(|e| {
                        RpcError::invalid_params(format!(
                            "capacity's config takes machine, interval, publish_every, boundaries, state_dir, \
                             thresholds and watches ({e})"
                        ))
                    })?,
                };
                let watches = watches::parse(config.watches.clone()).map_err(RpcError::invalid_params)?;
                let mut started = self.0.started.lock().await;
                if !*started {
                    *started = true;
                    let home = std::path::PathBuf::from(&node.home);
                    let state_dir = match config.state_dir.clone() {
                        Some(p) => match p.strip_prefix("~") {
                            Ok(rest) => home.join(rest),
                            Err(_) => p,
                        },
                        None => home.join(".local/state/fleetlayer/capacity"),
                    };
                    let machine = machine_key(
                        config.machine.as_deref(),
                        &node.machine,
                        &hostname_default(),
                        mac_local_hostname(),
                    );
                    let watches = watches::Watches::open(watches, machine.clone(), node.node.clone(), Some(&state_dir));
                    tokio::spawn(run(peer.clone(), machine, config, state_dir, watches));
                }
                let meta = PluginMeta { protocol: fleetlayer_protocol::PROTOCOL, roles: Roles::default() };
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-capacity".into(),
                        title: Some("Capacity".into()),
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

/// Sample until the node goes away, publishing readings and saying how it's doing.
/// What this machine's readings go by: the configured name; else the node's machine name when node.yaml sets one (it
/// differs from the hostname); else a Mac's LocalHostName (set by the person, unlike the hostname DHCP may hand it:
/// "Mac.home" one day, "MacBook-Pro-3" the next, each leaving a stale reading behind); else the node's machine name.
/// Lower case, as the node's is.
fn machine_key(
    configured: Option<&str>,
    node_machine: &str,
    from_hostname: &str,
    local_hostname: Option<String>,
) -> String {
    if let Some(m) = configured.map(str::trim).filter(|m| !m.is_empty()) {
        return m.to_lowercase();
    }
    if node_machine != from_hostname {
        return node_machine.to_string();
    }
    local_hostname.map(|m| m.trim().to_lowercase()).unwrap_or_else(|| node_machine.to_string())
}

/// The machine name a node takes from the hostname when node.yaml names none (its first label, lower case).
fn hostname_default() -> String {
    let h = nix::unistd::gethostname().ok().and_then(|h| h.into_string().ok()).unwrap_or_default();
    h.split('.').next().unwrap_or(&h).to_lowercase()
}

/// `scutil --get LocalHostName` on macOS; None elsewhere, or when it isn't set.
fn mac_local_hostname() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = std::process::Command::new("scutil").args(["--get", "LocalHostName"]).output().ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !name.is_empty() && name.len() <= 63).then_some(name)
}

async fn run(
    peer: Peer,
    machine: String,
    config: Config,
    state_dir: std::path::PathBuf,
    mut watches: watches::Watches,
) {
    // Let the node have our answer first.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let every = config.interval();
    let publish_every = config.publish_every();
    let mut s = Sampler::new(config.boundaries.unwrap_or(true), config.thresholds, every);
    s.history = Some(history::History::open(&state_dir));
    // CPU shares need two looks: a first one now, so the first reading a few seconds later has them.
    let _ = s.sample().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut publisher = Publisher::default();
    let health = Arc::new(std::sync::Mutex::new(Health::default()));
    // Status from a task of its own, so a look that hangs (or a loop that died) is reported, not silent.
    {
        let (peer, health) = (peer.clone(), health.clone());
        tokio::spawn(async move {
            while !peer.is_closed() {
                send_status(&peer, &health, every);
                tokio::time::sleep(STATUS_EVERY).await;
            }
        });
    }
    while !peer.is_closed() {
        let look = s.sample().await;
        match record(&health, look) {
            Ok(mut h) => {
                if !watches.watches.is_empty() {
                    let leases = if watches.need_leases() { lease_readings(&peer).await } else { vec![] };
                    watches.look(&h, &leases, Timestamp::now());
                    h.watches = watches.summary();
                    send_events(&peer, &mut watches).await;
                }
                if publisher.due(Instant::now(), &h.state, publish_every) {
                    h.publish_every = publish_every.as_secs();
                    let data = serde_json::to_value(&h).unwrap_or(Value::Null);
                    let r = Reading { kind: KIND.into(), key: machine.clone(), at: Timestamp::now(), node: None, data };
                    peer.notify(ext::method::READING_PUBLISH, &json!({"readings": [r]}));
                }
            }
            Err(now_failing) => {
                if now_failing {
                    send_status(&peer, &health, every);
                }
            }
        }
        tokio::time::sleep(every).await;
    }
}

/// The leases authorities' newest `lease.kind` readings, for watches with `unless_lease`. None reachable: none, which
/// those watches take as "in use".
async fn lease_readings(peer: &Peer) -> Vec<Value> {
    let asked = json!({"kinds": [watches::LEASE_KIND]});
    match peer.request_within::<_, Value>(ext::method::READING_SUBSCRIBE, &asked, NODE_TIMEOUT).await {
        Ok(r) => r["readings"].as_array().cloned().unwrap_or_default(),
        Err(e) => {
            tracing::info!("can't read the leases' readings, so watches waiting on a lease don't trip: {}", e.message);
            vec![]
        }
    }
}

/// The watches' events the node hasn't taken, in order; what fails is tried again at the next look.
async fn send_events(peer: &Peer, watches: &mut watches::Watches) {
    for e in watches.pending() {
        match peer.request_within::<_, Value>(ext::method::EVENT_PUBLISH, &e, NODE_TIMEOUT).await {
            Ok(_) => watches.sent(e.dedupe_key.as_deref()),
            Err(err) => {
                tracing::warn!(watch = ?e.subject, "publishing a watch's event: {} (trying again at the next look)", err.message);
                break;
            }
        }
    }
}

#[derive(Debug)]
struct Health {
    started: Instant,
    fails: u32,
    last_error: Option<String>,
    last_ok: Option<(Instant, Timestamp, String, usize)>,
}

impl Default for Health {
    fn default() -> Self {
        Health { started: Instant::now(), fails: 0, last_error: None, last_ok: None }
    }
}

/// Note a look's outcome. Answers the figures, or whether it has just started failing.
fn record(health: &std::sync::Mutex<Health>, look: Result<model::Host, String>) -> Result<model::Host, bool> {
    let mut h = health.lock().unwrap_or_else(|e| e.into_inner());
    match look {
        Ok(host) => {
            h.fails = 0;
            h.last_ok = Some((Instant::now(), Timestamp::now(), host.state.clone(), host.boundaries.len()));
            Ok(host)
        }
        Err(e) => {
            tracing::warn!("sampling: {e}");
            h.fails += 1;
            h.last_error = Some(e);
            Err(h.fails == FAILS_BEFORE_PROBLEM)
        }
    }
}

/// Whether it does its job: looks keep failing, or none has finished for three intervals (a look stuck on a file
/// system, or the loop gone).
fn problem(h: &Health, now: Instant, every: Duration) -> Option<String> {
    if h.fails >= FAILS_BEFORE_PROBLEM {
        return Some(format!(
            "can't measure this machine: {} looks in a row failed, the last with: {}",
            h.fails,
            h.last_error.clone().unwrap_or_default()
        ));
    }
    let late = every * 3 + Duration::from_secs(30);
    let since = h.last_ok.as_ref().map_or(h.started, |(t, ..)| *t);
    (now.duration_since(since) > late).then(|| {
        let what = match &h.last_ok {
            Some((_, at, ..)) => format!("since {at}"),
            None => "since it started".into(),
        };
        format!("no look at this machine has finished {what}: it may be stuck")
    })
}

fn send_status(peer: &Peer, health: &std::sync::Mutex<Health>, every: Duration) {
    let h = health.lock().unwrap_or_else(|e| e.into_inner());
    let problem = problem(&h, Instant::now(), every);
    let detail = match &h.last_ok {
        Some((_, at, state, n)) => json!({"lastSampleAt": at, "state": state, "boundaries": n, "fails": h.fails}),
        None => json!({"fails": h.fails}),
    };
    drop(h);
    peer.notify(ext::method::PLUGIN_STATUS, &PluginStatusReport { problem, detail });
}

fn logs() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
}

fn print_host(h: &model::Host) {
    use crate::state::size;
    println!("state: {}", h.state);
    for r in &h.reasons {
        println!("  {r}");
    }
    let cpu = h.cpu_pct.map(|c| format!("{c:.0}% busy")).unwrap_or_else(|| "busy unknown".into());
    println!("cpu: {} CPUs, {cpu}, load {:.2}", h.cpus, h.load1.unwrap_or(0.0));
    println!(
        "memory: {} of {} free ({}), swap {} of {} used",
        size(h.mem_available),
        size(h.mem_total),
        h.mem_limited_by,
        size(h.swap_used),
        size(h.swap_total)
    );
    if let Some(p) = h.pressure.memory {
        println!("memory pressure: some {:.1}% full {:.1}% (10 s)", p.some10, p.full10.unwrap_or(0.0));
    }
    if let Some(p) = &h.mac_pressure {
        println!("memory pressure: {p}");
    }
    for d in &h.disks {
        println!("disk {}: {} of {} free", d.mount, size(d.avail), size(d.total));
    }
    if h.power.on_battery {
        println!("on battery{}", h.power.battery_pct.map(|p| format!(", {p:.0}%")).unwrap_or_default());
    }
    for b in &h.boundaries {
        let mem = b.mem_bytes.map(size).unwrap_or_default();
        let max = b.mem_max_bytes.map(|m| format!(" of {}", size(m))).unwrap_or_default();
        let cpu = b.cpu_pct.map(|c| format!(", cpu {c:.1}%")).unwrap_or_default();
        println!("  {} {} ({}): {mem}{max}{cpu} [{}]", b.kind, b.name, b.id, b.state);
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    match args.command {
        None => {
            logs();
            fleetlayer_plugin::serve_stdio(Arc::new(CapacityHandler(Arc::new(Plugin::default())))).await;
            Ok(())
        }
        Some(Command::Sample { json }) => {
            let mut s = Sampler::new(true, Thresholds::default(), Duration::from_secs(1));
            let _ = s.sample().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            let h = s.sample().await.map_err(|e| anyhow::anyhow!(e))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&h)?);
            } else {
                print_host(&h);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_macs_readings_go_by_a_name_that_doesnt_follow_dhcp() {
        // Configured wins; then a machine name node.yaml sets; then a Mac's LocalHostName; else the node's (sc-8605).
        let mbp = || Some("Nathans-MacBook".into());
        assert_eq!(super::machine_key(Some("Studio"), "mac", "mac", mbp()), "studio");
        assert_eq!(super::machine_key(None, "mac", "mac", mbp()), "nathans-macbook", "the hostname's default");
        assert_eq!(super::machine_key(None, "nathans-mac", "mac", mbp()), "nathans-mac", "node.yaml's own name");
        assert_eq!(super::machine_key(None, "pve", "pve", None), "pve");
        assert_eq!(super::machine_key(Some(" "), "pve", "pve", None), "pve");
    }

    use super::*;

    #[test]
    fn publishes_on_change_or_after_a_while() {
        let mut p = Publisher::default();
        let t = Instant::now();
        let every = Duration::from_secs(60);
        assert!(p.due(t, "ok", every));
        assert!(!p.due(t + Duration::from_secs(15), "ok", every));
        assert!(p.due(t + Duration::from_secs(30), "strained", every));
        assert!(!p.due(t + Duration::from_secs(45), "strained", every));
        assert!(p.due(t + Duration::from_secs(91), "strained", every));
    }

    #[test]
    fn a_stuck_or_failing_sampler_is_a_problem() {
        let every = Duration::from_secs(15);
        let t = Instant::now();
        let mut h = Health { started: t, ..Default::default() };
        assert_eq!(problem(&h, t + Duration::from_secs(60), every), None);
        assert!(problem(&h, t + Duration::from_secs(80), every).unwrap().contains("since it started"));
        h.last_ok = Some((t + Duration::from_secs(70), Timestamp::now(), "ok".into(), 0));
        assert_eq!(problem(&h, t + Duration::from_secs(80), every), None);
        h.fails = FAILS_BEFORE_PROBLEM;
        h.last_error = Some("can't read /proc/meminfo".into());
        assert!(problem(&h, t + Duration::from_secs(80), every).unwrap().contains("/proc/meminfo"));
    }

    #[test]
    fn config_defaults_and_floors() {
        let c: Config = serde_json::from_value(json!({"interval": 1, "publish_every": 2})).unwrap();
        assert_eq!(c.interval(), Duration::from_secs(5));
        assert_eq!(c.publish_every(), Duration::from_secs(5));
        let d = Config::default();
        assert_eq!((d.interval(), d.publish_every()), (Duration::from_secs(15), Duration::from_secs(60)));
        assert!(serde_json::from_value::<Config>(json!({"every": 3})).is_err());
    }

    /// On the machine running the tests, a look works and reads sensibly.
    #[tokio::test]
    async fn a_real_look() {
        let mut s = Sampler::new(true, Thresholds::default(), Duration::from_secs(1));
        let h = s.sample().await.unwrap();
        assert!(h.mem_total > 0 && h.mem_available <= h.mem_total);
        assert!(h.cpus >= 1);
        assert!(!h.state.is_empty());
    }
}
