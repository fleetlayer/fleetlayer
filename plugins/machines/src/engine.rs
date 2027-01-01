//! The provisioner: every machine's record, the steps that make, pause, resume and destroy it, the limits on what it
//! may spend, and a round every 30 seconds that applies lifetimes, reconciles with the provider every five minutes,
//! and publishes readings, events and the plugin's status.
//!
//! The plugin decides nothing on its own but the limits. Each create and resume arrives through the shared tool,
//! after the control plane allowed the call (and asked the person where the policy says so), with the call's ID,
//! which the plugin cites to get the machine's node (`link/node_provision`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_protocol::ext::{Event, Reading};
use fleetlayer_protocol::link::{NodeProvision, NodeProvisioned};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast};

use crate::boxes;
use crate::provider::{self, ErrorKind, ImageStatus, Provider, ServerSpec, ServerStatus};
use crate::settings::{self, AtLimit, Install, PauseMode, Profile, Settings};
use crate::store::{self, Kept, Machine, State, Store};
use crate::transport::{BoxAddr, Transport};

/// The events' channel.
pub const CHANNEL: &str = "machines";
pub const ROUND: Duration = Duration::from_secs(30);
const RECONCILE_EVERY: SignedDuration = SignedDuration::from_mins(5);
/// How long a box may take to come up, be reachable, link, and pass its ready checks.
const BOOT_WAIT: Duration = Duration::from_secs(600);
const LINK_WAIT: Duration = Duration::from_secs(600);
const READY_WAIT: Duration = Duration::from_secs(900);
const POLL: Duration = Duration::from_secs(5);
/// A box with no linked node this long after it was ready is orphaned; paused after as long again.
const ORPHAN_AFTER: SignedDuration = SignedDuration::from_mins(15);
/// A Ready machine whose node has been unlinked this long counts as idle (it can't say so itself).
const UNLINKED_IDLE: SignedDuration = SignedDuration::from_mins(30);
/// A failed machine is put right (paused back or destroyed) this long after it failed, unless someone acts first.
const FAILED_GRACE: SignedDuration = SignedDuration::from_hours(1);
/// The caller is told this long before a machine's lifetime ends.
const LIFETIME_WARNING: SignedDuration = SignedDuration::from_hours(1);

/// What the plugin asks of its node.
#[async_trait]
pub trait Node: Send + Sync {
    async fn provision(&self, req: &NodeProvision) -> Result<NodeProvisioned, String>;
    async fn suspend(&self, name: &str) -> Result<(), String>;
    async fn deprovision(&self, name: &str) -> Result<(), String>;
    /// Drain `name`'s node (its sessions asked to move or close), waiting up to `wait_secs`; or with `undo`, open it to
    /// sessions again. The report: `{sessions: [{tab, outcome: "moved to …" | "closed" | "still there"}]}`.
    async fn drain(&self, name: &str, undo: bool, wait_secs: u64, why: &str) -> Result<Value, String>;
    async fn fleet(&self) -> Result<Value, String>;
    /// Mark a lease kind down (with why) or up (`down: None`), at the leases authority `at` (or the one this node may
    /// use).
    async fn lease_kind(&self, at: Option<&str>, kind: &str, down: Option<&str>) -> Result<(), String>;
    /// How many leases of a kind are held now.
    async fn lease_held(&self, at: Option<&str>, kind: &str) -> Result<usize, String>;
    /// Start a machine for a lease kind's queue through this provisioner's own tool, as its node, so the control plane
    /// checks and audits the call like anyone's: resume `name` if it's paused, else make machine `kind`'s.
    async fn wake(&self, profile: &str, name: Option<&str>, kind: &str, reason: &str) -> Result<(), String>;
    /// The leases authority a profile's `lease.at` means, as `<tool>@<node>`: the one this node may use when it's
    /// left out.
    async fn lease_authority(&self, at: Option<&str>) -> Result<String, String>;
    /// The newest readings of `kinds`.
    async fn latest(&self, kinds: &[&str]) -> Result<Vec<Value>, String>;
    async fn publish(&self, event: Event) -> Result<(), String>;
    /// A message to a session; `untrusted` when it carries anything the box said (its output can't be trusted).
    async fn send(&self, to: &str, text: &str, untrusted: bool) -> Result<(), String>;
    fn readings(&self, readings: Vec<Reading>);
    fn status(&self, problem: Option<String>, detail: Value);
}

pub struct Paths {
    pub settings: PathBuf,
    pub state_dir: PathBuf,
    pub home: PathBuf,
}

/// How the plugin reaches providers and boxes: real ones, or a test's.
pub trait World: Send + Sync {
    fn provider(&self, account: &settings::Account) -> Result<Arc<dyn Provider>, String>;
    fn transport(&self, account: &settings::Account) -> Arc<dyn Transport>;
    /// What holds a box's end of a tunnel (`reach: tunnel`).
    fn hold(&self, account: &settings::Account) -> Arc<dyn crate::tunnel::Hold>;
}

/// The real world: Hetzner over HTTPS with the account's token, local folders, SSH.
pub struct RealWorld {
    pub ssh_key: PathBuf,
}

impl World for RealWorld {
    fn provider(&self, a: &settings::Account) -> Result<Arc<dyn Provider>, String> {
        match a.provider {
            settings::ProviderKind::Hetzner => {
                let file = a.token_file.as_ref().ok_or("no token_file")?;
                Ok(Arc::new(crate::hetzner::Hetzner::new(read_token(file)?)))
            }
            settings::ProviderKind::Local => {
                Ok(Arc::new(crate::local::LocalProvider::new(a.root.clone().ok_or("no root")?)))
            }
        }
    }

    fn transport(&self, a: &settings::Account) -> Arc<dyn Transport> {
        match a.provider {
            settings::ProviderKind::Local => Arc::new(crate::transport::Local),
            _ => Arc::new(crate::transport::Ssh { key: self.ssh_key.clone(), admin: crate::transport::ADMIN.into() }),
        }
    }

    fn hold(&self, a: &settings::Account) -> Arc<dyn crate::tunnel::Hold> {
        match a.provider {
            settings::ProviderKind::Local => Arc::new(crate::tunnel::LocalHold),
            _ => Arc::new(crate::tunnel::SshHold(crate::transport::Ssh {
                key: self.ssh_key.clone(),
                admin: crate::transport::ADMIN.into(),
            })),
        }
    }
}

/// The token in a token file: the file's only line, or the value of `HCLOUD_TOKEN=`. Refuses a file others can read.
pub fn read_token(file: &std::path::Path) -> Result<String, String> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(file).map_err(|e| format!("the token file {}: {e}", file.display()))?;
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(format!("the token file {} can be read by others: chmod 600 it", file.display()));
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("the token file {}: {e}", file.display()))?;
    let token = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.strip_prefix("export ").unwrap_or(l))
        .map(|l| l.strip_prefix("HCLOUD_TOKEN=").unwrap_or(l).trim_matches('"').trim_matches('\''))
        .next()
        .unwrap_or("")
        .to_string();
    if token.is_empty() || token.contains(char::is_whitespace) {
        return Err(format!("the token file {} holds no token", file.display()));
    }
    Ok(token)
}

/// A step that didn't work: whether to try it again, and why, in words.
#[derive(Debug)]
pub struct Fail {
    pub retry: bool,
    pub why: String,
}

impl Fail {
    fn stop(why: impl Into<String>) -> Fail {
        Fail { retry: false, why: why.into() }
    }

    fn again(why: impl Into<String>) -> Fail {
        Fail { retry: true, why: why.into() }
    }
}

impl From<provider::ProviderError> for Fail {
    fn from(e: provider::ProviderError) -> Fail {
        Fail { retry: matches!(e.kind, ErrorKind::RateLimited | ErrorKind::Transient), why: e.message }
    }
}

#[derive(Default)]
struct Health {
    provider_failing_since: Option<Timestamp>,
    provider_error: Option<String>,
    token_refused: Option<String>,
    last_reconcile: Option<Timestamp>,
    reconcile_started: Option<Timestamp>,
    settings_error: Option<String>,
    sessions_here: bool,
    /// Machines whose tunnel couldn't be opened, and why.
    tunnel_errors: BTreeMap<String, String>,
    /// Why the plugin can't hear `node.idle` events, if it can't.
    events_problem: Option<String>,
    unknown: Vec<String>,
    /// Servers with this fleet's label that no machine owns, with what each bills an hour, from the last reconcile.
    unknown_servers: Vec<Stray>,
    leftovers: Vec<Value>,
}

/// A server carrying this fleet's label that no machine owns: counted against the limits all the same.
#[derive(Debug, Clone)]
struct Stray {
    account: String,
    id: String,
    text: String,
    hourly: f64,
}

pub struct Authority {
    paths: Paths,
    me: String,
    node_name: String,
    node: Arc<dyn Node>,
    world: Arc<dyn World>,
    store: Store,
    machines: Mutex<BTreeMap<String, Machine>>,
    busy: std::sync::Mutex<HashSet<String>>,
    admit: Mutex<()>,
    /// The first wait before a step is tried again (doubling each time): `POLL`, shorter in tests.
    pub(crate) retry_ms: std::sync::atomic::AtomicU64,
    health: Mutex<Health>,
    /// Progress lines, by machine name, for callers waiting on one.
    progress: broadcast::Sender<(String, String)>,
    /// The provisioner's own key for sealing machines' node keys, and its SSH public key.
    seal: age::x25519::Identity,
    ssh_public: String,
    pub last_round: Mutex<Option<Timestamp>>,
    /// Open tunnels (`reach: tunnel`), by machine ID.
    tunnels: std::sync::Mutex<std::collections::HashMap<String, Tunnel>>,
    /// Lease kinds people are waiting for (`wake: { on: lease.queue }`), by kind.
    wakes: std::sync::Mutex<HashMap<String, Waiting>>,
    /// Leases authorities found, by the `lease.at` that names them.
    authorities: std::sync::Mutex<HashMap<Option<String>, String>>,
    /// The month the limit counts in, set by tests so they don't depend on how much of the real month is left.
    #[cfg(test)]
    pub(crate) month_is: std::sync::Mutex<Option<(Timestamp, Timestamp)>>,
}

/// The source the control plane gives its own capacity events (`node.idle`): no node or plugin can publish under it.
pub const PLANE_CAPACITY: &str = "fleetlayer capacity";

/// A lease kind whose queue has tripped: since when someone has waited, and the starts tried for it.
#[derive(Debug, Clone)]
struct Waiting {
    since: Timestamp,
    attempts: u32,
    next_try: Option<Timestamp>,
    last_error: Option<String>,
}

/// A forced pause (a lifetime, the month's limit, pause-force) whose steps on the box have failed this often goes on
/// without them: a box that breaks its own pause (or its user's files) can't keep itself running and billed.
const MUST_PAUSE_TRIES: u32 = 2;

/// Whether a failed forced pause should skip the box's own steps (drain, scan, clean, wipe) when it's tried again.
fn skips_the_box(m: &Machine) -> bool {
    m.told.contains_key("pause-force")
        && m.pause_failures >= MUST_PAUSE_TRIES
        && matches!(m.step.as_str(), "drain" | "scan" | "clean" | "wipe")
}

/// A machine whose pause was forced isn't woken for leases again for this long after it.
const WAKE_AFTER_FORCED: SignedDuration = SignedDuration::from_hours(1);

/// A start that failed is tried again after this, doubling each time, at most [`WAKE_BACKOFF_MAX`].
const WAKE_BACKOFF: SignedDuration = SignedDuration::from_mins(10);
const WAKE_BACKOFF_MAX: SignedDuration = SignedDuration::from_hours(4);

fn wake_backoff(attempts: u32) -> SignedDuration {
    let mins = WAKE_BACKOFF.as_mins().saturating_mul(1 << attempts.saturating_sub(1).min(8));
    SignedDuration::from_mins(mins).min(WAKE_BACKOFF_MAX)
}

/// One machine's tunnel: the listener on this machine's loopback, and the task holding the box's end open.
struct Tunnel {
    local: u16,
    box_port: u16,
    listener: tokio::task::JoinHandle<()>,
    holder: tokio::task::JoinHandle<()>,
    /// Since when it's been down (none while it's up).
    down_since: Arc<std::sync::Mutex<Option<Timestamp>>>,
    last_error: Arc<std::sync::Mutex<String>>,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.listener.abort();
        self.holder.abort();
    }
}

/// When a machine idle since `since` is paused: `IDLE_MARGIN` before the next hour its server is billed for (counted
/// from `run_from`, when it started), or at once when it isn't billed by the hour.
pub(crate) fn idle_due(since: Timestamp, run_from: Option<Timestamp>, now: Timestamp) -> Timestamp {
    let Some(from) = run_from else { return since };
    let elapsed = now.duration_since(from).max(SignedDuration::ZERO);
    let next = from + SignedDuration::from_secs((elapsed.as_secs() / 3600 + 1) * 3600);
    (next - IDLE_MARGIN).max(since)
}

/// How long before a server's next billed hour an idle machine's pause starts: time to drain, snapshot and delete.
const IDLE_MARGIN: SignedDuration = SignedDuration::from_mins(10);

/// How long a tunnel may be down while its box runs before the plugin's status shows a problem.
const TUNNEL_DOWN: SignedDuration = SignedDuration::from_mins(5);

/// One answer to a request on the socket.
pub type Answer = Result<Value, String>;

impl Authority {
    pub fn open(
        paths: Paths,
        me: String,
        node_name: String,
        node: Arc<dyn Node>,
        world: Arc<dyn World>,
        ssh_public: String,
    ) -> anyhow::Result<Arc<Authority>> {
        std::fs::create_dir_all(&paths.state_dir)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&paths.state_dir, std::fs::Permissions::from_mode(0o700))?;
        let store = Store::open(&paths.state_dir)?;
        let machines = store.load()?;
        let seal = load_or_make_seal(&paths.state_dir.join("seal-key"))?;
        let (progress, _) = broadcast::channel(256);
        Ok(Arc::new(Authority {
            paths,
            me,
            node_name,
            node,
            world,
            store,
            machines: Mutex::new(machines),
            busy: Default::default(),
            admit: Mutex::new(()),
            retry_ms: std::sync::atomic::AtomicU64::new(POLL.as_millis() as u64),
            health: Default::default(),
            progress,
            seal,
            ssh_public,
            last_round: Mutex::new(None),
            tunnels: Default::default(),
            wakes: Default::default(),
            authorities: Default::default(),
            #[cfg(test)]
            month_is: Default::default(),
        }))
    }

    pub fn settings(&self) -> Result<Settings, String> {
        let text = std::fs::read_to_string(&self.paths.settings)
            .map_err(|e| format!("the settings file {}: {e}", self.paths.settings.display()))?;
        settings::parse(&text, &self.paths.home).map_err(|e| format!("{}:\n{e}", self.paths.settings.display()))
    }

    /// Whether a profile's boxes are reached through a tunnel: `reach: tunnel`, or `auto` with a control plane at an
    /// address a rented box can't reach (loopback, private, a LAN name).
    fn tunnelled(p: &Profile) -> Result<bool, String> {
        match p.reach {
            settings::Reach::Tunnel => Ok(true),
            settings::Reach::Direct => Ok(false),
            settings::Reach::Auto => Ok(Self::upstream(p)?.private()),
        }
    }

    /// The control plane, from the profile's node template.
    fn upstream(p: &Profile) -> Result<crate::tunnel::Upstream, String> {
        let template = std::fs::read_to_string(&p.node.template)
            .map_err(|e| format!("the node template {}: {e}", p.node.template.display()))?;
        let (_, url, _) = boxes::node_yaml(&template, "machine", None)?;
        crate::tunnel::Upstream::parse(&url)
    }

    /// Whether a machine's tunnel should be open: from the box being reachable over SSH until its node stops for a
    /// pause.
    fn wants_tunnel(m: &Machine) -> bool {
        m.server_id.is_some()
            && m.address.is_some()
            && match m.state {
                State::Creating | State::Resuming => {
                    matches!(m.step.as_str(), "install" | "keys" | "join" | "linked" | "setup" | "ready")
                }
                State::Ready => true,
                State::Pausing => matches!(m.step.as_str(), "drain" | "scan" | "clean"),
                _ => false,
            }
    }

    /// Open a machine's tunnel if it should have one and hasn't, or close it if it shouldn't: the port its node links
    /// to on the box, when it has one.
    async fn sync_tunnel(&self, m: &Machine, p: &Profile, account: &settings::Account) -> Result<Option<u16>, String> {
        if !(Self::wants_tunnel(m) && Self::tunnelled(p)?) {
            self.tunnels.lock().unwrap_or_else(|e| e.into_inner()).remove(&m.id);
            return Ok(None);
        }
        if let Some(t) = self.tunnels.lock().unwrap_or_else(|e| e.into_inner()).get(&m.id) {
            return Ok(Some(t.box_port));
        }
        let up = Self::upstream(p)?;
        let (local, listener) = crate::tunnel::listen(m.tunnel_port.unwrap_or(0), up)
            .await
            .map_err(|e| format!("the tunnel's listener: {e}"))?;
        if m.tunnel_port != Some(local) {
            self.update(&m.name, |m| m.tunnel_port = Some(local)).await;
        }
        let hold = self.world.hold(account);
        let box_port = hold.box_port(local);
        let to = self.addr(m, p).map_err(|e| e.why)?;
        let down_since = Arc::new(std::sync::Mutex::new(Some(Timestamp::now())));
        let last_error = Arc::new(std::sync::Mutex::new(String::new()));
        let (down, last, name) = (down_since.clone(), last_error.clone(), m.name.clone());
        let holder = tokio::spawn(async move {
            let mut wait = Duration::from_secs(1);
            loop {
                let held = hold.hold(&to, local);
                tokio::pin!(held);
                // Up once it has held for 10 seconds: ssh exits at once when the forward can't be made.
                let (why, was_up) = tokio::select! {
                    why = &mut held => (why, false),
                    _ = tokio::time::sleep(Duration::from_secs(10)) => {
                        *down.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        (held.await, true)
                    }
                };
                if was_up {
                    wait = Duration::from_secs(1);
                }
                down.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Timestamp::now);
                tracing::info!(machine = %name, "tunnel down: {why}");
                *last.lock().unwrap_or_else(|e| e.into_inner()) = why;
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_secs(60));
            }
        });
        let t = Tunnel { local, box_port, listener, holder, down_since, last_error };
        // Two steps racing to open it: the first one stays.
        let mut all = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Some(all.entry(m.id.clone()).or_insert(t).box_port))
    }

    /// Open and close tunnels to match the machines: after a restart, a pause, a destroy.
    async fn sync_tunnels(&self, s: &Settings) {
        let all: Vec<Machine> = self.machines.lock().await.values().cloned().collect();
        let ids: HashSet<String> = all.iter().map(|m| m.id.clone()).collect();
        self.tunnels.lock().unwrap_or_else(|e| e.into_inner()).retain(|id, _| ids.contains(id));
        for m in &all {
            let (Some(p), Some(a)) = (s.profiles.get(&m.profile), s.accounts.get(&m.account)) else { continue };
            let r = self.sync_tunnel(m, p, a).await;
            if let Err(e) = &r {
                tracing::warn!(machine = %m.name, "its tunnel: {e}");
            }
            self.tunnel_error(&m.name, r.err()).await;
        }
    }

    /// Why a machine's tunnel couldn't be opened, kept for the plugin's status; none once it could.
    async fn tunnel_error(&self, name: &str, why: Option<String>) {
        let mut h = self.health.lock().await;
        match why {
            Some(w) => {
                h.tunnel_errors.insert(name.to_string(), w);
            }
            None => {
                h.tunnel_errors.remove(name);
            }
        }
    }

    /// Tunnels down for over five minutes while their boxes run.
    fn tunnels_down(&self, now: Timestamp) -> Vec<(String, String)> {
        let all = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (id, t) in all.iter() {
            let since = *t.down_since.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(since) = since.filter(|s| now.duration_since(*s) >= TUNNEL_DOWN) {
                let why = t.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone();
                out.push((id.clone(), format!("down since {since} (listener port {}): {why}", t.local)));
            }
        }
        out
    }

    /// The label its servers carry: `fleet:` in the settings, else the one this state directory was first given (the
    /// node's name then), kept in `fleet` beside the records so a move to a node of another name keeps finding them.
    fn fleet_name(&self, s: &Settings) -> String {
        if let Some(f) = &s.fleet {
            return f.clone();
        }
        let file = self.paths.state_dir.join("fleet");
        if let Ok(f) = std::fs::read_to_string(&file)
            && !f.trim().is_empty()
        {
            return f.trim().to_string();
        }
        let _ = store::write_atomic(&file, format!("{}\n", self.node_name).as_bytes());
        self.node_name.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<(String, String)> {
        self.progress.subscribe()
    }

    fn say(&self, name: &str, line: impl Into<String>) {
        let _ = self.progress.send((name.to_string(), line.into()));
    }

    /// Take a machine for one operation; None when another is under way on it.
    fn claim(self: &Arc<Self>, name: &str) -> Option<Claim> {
        let mut b = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        b.insert(name.to_string()).then(|| Claim { a: self.clone(), name: name.to_string() })
    }

    fn is_busy(&self, name: &str) -> bool {
        self.busy.lock().unwrap_or_else(|e| e.into_inner()).contains(name)
    }

    async fn get(&self, name: &str) -> Option<Machine> {
        self.machines.lock().await.get(name).cloned()
    }

    /// Change a machine's record and save it.
    async fn update(&self, name: &str, f: impl FnOnce(&mut Machine)) -> Option<Machine> {
        let mut all = self.machines.lock().await;
        let m = all.get_mut(name)?;
        f(m);
        if let Err(e) = self.store.save(m) {
            tracing::error!(machine = %name, "saving its record: {e}");
        }
        Some(m.clone())
    }

    async fn publish(&self, kind: &str, m: &Machine, summary: String, extra: Value) {
        let mut body = json!({"name": m.name, "id": m.id, "profile": m.profile, "state": m.state.word(),
            "requestedBy": m.requested_by});
        if let (Some(b), Some(e)) = (body.as_object_mut(), extra.as_object()) {
            b.extend(e.clone());
        }
        let event = Event {
            channel: CHANNEL.into(),
            kind: kind.into(),
            subject: Some(m.name.clone()),
            at: Timestamp::now(),
            dedupe_key: None,
            summary,
            body,
        };
        if let Err(e) = self.node.publish(event).await {
            tracing::warn!(machine = %m.name, "publishing {kind}: {e}");
        }
    }

    async fn tell(&self, m: &Machine, text: &str, untrusted: bool) {
        let Some(to) = m.requested_by.as_deref().filter(|c| !c.starts_with("-@")) else { return };
        if let Err(e) = self.node.send(to, text, untrusted).await {
            tracing::info!(machine = %m.name, to, "telling the caller: {e}");
        }
    }

    // ------------------------------------------------------------------ limits and spend

    /// This month's spend so far, and what it comes to if every running machine runs to the end of its lifetime.
    /// This month's spend so far, and what it comes to if every running machine runs to the end of its lifetime: one
    /// account's, or with `None` every account's (the limit covers them all). A machine being made or resumed counts
    /// at its planned price until its server's run starts.
    async fn spend(&self, account: Option<&str>, now: Timestamp) -> (f64, f64) {
        let (start, end) = self.month(now);
        let all = self.machines.lock().await;
        let mut ended = self.store.ended_since(start);
        let ours = |m: &Machine| account.is_none_or(|a| m.account == a);
        ended.retain(|m| ours(m));
        let mut spent = 0.0;
        let mut projected = 0.0;
        for m in all.values().filter(|m| ours(m)).chain(ended.iter()) {
            spent += m.cost_between(start, now);
            projected += m.cost_between(start, now);
            let until = m.lifetime_ends_at.min(end).max(now);
            if m.runs.last().is_some_and(|r| r.to.is_none()) {
                projected += m.hourly() * store::started_hours(until.duration_since(now));
            } else if matches!(m.state, State::Reserving | State::Creating | State::Resuming)
                && let Some(h) = m.planned_hourly
            {
                projected += h * store::started_hours(until.duration_since(now));
            }
            if let Some(k) = m.snapshots.last().filter(|k| k.to.is_none()) {
                projected += (end.as_second() - now.as_second()) as f64 / (30.0 * 86_400.0) * k.gb * k.gb_month;
            }
        }
        drop(all);
        // What no machine owns still bills: servers until the month ends, snapshots by the GB-month.
        let h = self.health.lock().await;
        for sv in h.unknown_servers.iter().filter(|sv| account.is_none_or(|a| sv.account == a)) {
            projected += sv.hourly * store::started_hours(end.duration_since(now));
        }
        for l in h.leftovers.iter().filter(|l| l["kind"] == "snapshot") {
            if account.is_some_and(|a| l["account"].as_str() != Some(a)) {
                continue;
            }
            let (gb, gb_month) = (l["gb"].as_f64().unwrap_or(0.0), l["gbMonth"].as_f64().unwrap_or(0.0));
            projected += (end.as_second() - now.as_second()) as f64 / (30.0 * 86_400.0) * gb * gb_month;
        }
        (spent, projected)
    }

    /// The month `now` is in (`store::month`), or in tests the one they set.
    fn month(&self, now: Timestamp) -> (Timestamp, Timestamp) {
        #[cfg(test)]
        if let Some(m) = *self.month_is.lock().unwrap() {
            return m;
        }
        store::month(now)
    }

    /// Whether one more machine at `hourly` for `lifetime` keeps the month under its limit; the refusal in words
    /// otherwise.
    async fn check_spend(&self, s: &Settings, hourly: f64, lifetime: SignedDuration) -> Result<(), String> {
        let now = Timestamp::now();
        let (spent, projected) = self.spend(None, now).await;
        let (_, end) = self.month(now);
        let hours = store::started_hours(lifetime.min(end.duration_since(now)));
        let would = projected + hourly * hours;
        let l = &s.limits.month;
        if would > l.limit {
            return Err(format!(
                "that would take this month's machines past their limit: {:.2} spent so far, {:.2} if everything \
                 running runs out its lifetime, and this machine would add up to {:.2} ({hours} hours at {:.4}); the \
                 limit is {:.2} {} (limits.month in machines.yaml)",
                spent,
                projected,
                hourly * hours,
                hourly,
                l.limit,
                l.currency
            ));
        }
        Ok(())
    }

    // ------------------------------------------------------------------ requests

    pub async fn profiles(&self) -> Answer {
        let s = self.settings()?;
        let all = self.machines.lock().await;
        let list: Vec<Value> = s
            .profiles
            .values()
            .map(|p| {
                let used = all.values().filter(|m| m.profile == p.name).count();
                json!({"name": p.name, "description": p.description, "type": p.server_type, "locations": p.locations,
                    "max": p.max, "used": used, "lifetime": settings::words(p.lifetime),
                    "maxLifetime": settings::words(p.max_lifetime)})
            })
            .collect();
        Ok(json!({"profiles": list, "machines": {"max": s.limits.machines, "used": all.len()},
            "month": {"limit": s.limits.month.limit, "currency": s.limits.month.currency}}))
    }

    /// `create <profile>`: checks, the node reserved (citing `call`), the record written; the rest runs on. Answers
    /// the machine's name and state at once.
    pub async fn create(
        self: &Arc<Self>,
        profile: &str,
        caller: Option<&str>,
        call: Option<&str>,
        reason: &str,
        lifetime: Option<&str>,
    ) -> Answer {
        self.create_as(profile, None, caller, call, reason, lifetime).await
    }

    /// [`create`](Self::create), as machine `number` of the profile when it's given (a wake for that machine's lease
    /// kind), else the lowest free one.
    async fn create_as(
        self: &Arc<Self>,
        profile: &str,
        number: Option<u32>,
        caller: Option<&str>,
        call: Option<&str>,
        reason: &str,
        lifetime: Option<&str>,
    ) -> Answer {
        let s = self.settings()?;
        let p = s.profiles.get(profile).ok_or_else(|| {
            format!(
                "no profile {profile}: the profiles are {}",
                s.profiles.keys().cloned().collect::<Vec<_>>().join(", ")
            )
        })?;
        let call = call.ok_or(
            "a machine is made only for a call the control plane allowed: call this through the machines tool \
             (fleetlayer machines create)",
        )?;
        if reason.trim().is_empty() {
            return Err("say what it's for: --reason".into());
        }
        let lifetime = match lifetime {
            Some(l) => settings::parse_duration(l)?.min(p.max_lifetime),
            None => p.lifetime,
        };
        let account = s.accounts.get(&p.account).ok_or("the profile's account is missing")?;
        let prov = self.world.provider(account)?;
        // One create or resume at a time from here until its record is written, so each counts the ones before it
        // against the profile's max and the month's limit.
        let admit = self.admit.lock().await;
        let (name, id) = {
            let all = self.machines.lock().await;
            let of_profile = all.values().filter(|m| m.profile == p.name).count() as u32;
            if of_profile >= p.max {
                return Err(format!(
                    "profile {} has its most machines ({}, running or paused): pause or destroy one first ({})",
                    p.name,
                    p.max,
                    all.values()
                        .filter(|m| m.profile == p.name)
                        .map(|m| m.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            let strays = self.health.try_lock().map_or(0, |h| h.unknown_servers.len());
            if (all.len() + strays) as u32 >= s.limits.machines {
                return Err(format!(
                    "this provisioner has its most machines ({}, limits.machines{})",
                    s.limits.machines,
                    if strays > 0 {
                        format!(", counting {strays} server(s) with its label that no machine owns")
                    } else {
                        String::new()
                    }
                ));
            }
            let n = match number {
                Some(n) if all.contains_key(&p.node_name(n)) => {
                    return Err(format!("{} exists already", p.node_name(n)));
                }
                Some(n) => n,
                None => (1..).find(|n| !all.contains_key(&p.node_name(*n))).unwrap_or(1),
            };
            (p.node_name(n), new_id())
        };
        let info = prov.server_type(&p.server_type).await.map_err(|e| e.message)?;
        let location = p.locations.iter().find(|l| info.available.contains(l)).cloned().ok_or_else(|| {
            format!(
                "{} can't be ordered in {} now (it can in: {}): add a location to the profile or pick another type",
                p.server_type,
                p.locations.join(", "),
                if info.available.is_empty() { "nowhere".into() } else { info.available.join(", ") }
            )
        })?;
        let hourly = info.hourly.get(&location).copied().unwrap_or(0.0) + if p.ipv4 { info.ipv4_hourly } else { 0.0 };
        self.check_spend(&s, hourly, lifetime).await?;
        let now = Timestamp::now();
        let m = Machine {
            id,
            name: name.clone(),
            profile: p.name.clone(),
            account: p.account.clone(),
            state: State::Reserving,
            step: String::new(),
            server_id: None,
            address: None,
            image_id: None,
            pending_image: None,
            server_type: p.server_type.clone(),
            location,
            public_key: None,
            requested_by: caller.map(str::to_string),
            reason: reason.chars().take(300).collect(),
            currency: info.currency.clone(),
            created_at: now,
            started_at: now,
            lifetime_ends_at: now + lifetime,
            ready_at: None,
            paused_at: None,
            problem: None,
            runs: vec![],
            snapshots: vec![],
            snapshot_secs: None,
            failed_from: None,
            failed_at: None,
            planned_hourly: Some(hourly),
            tunnel_port: None,
            idle_since: None,
            pause_failures: 0,
            told: Default::default(),
            steps: vec![],
        };
        // The record before anything is made, under a claim so the round leaves it alone.
        let Some(claim) = self.claim(&name) else { return Err(format!("{name} is busy")) };
        {
            let mut all = self.machines.lock().await;
            self.store.save(&m).map_err(|e| format!("saving the record: {e}"))?;
            all.insert(name.clone(), m.clone());
        }
        drop(admit);
        let reserved = self
            .node
            .provision(&NodeProvision {
                name: name.clone(),
                profile: Some(p.name.clone()),
                call: Some(call.to_string()),
                join_token: false,
                public_key: None,
            })
            .await;
        let reserved = match reserved {
            Ok(r) => r,
            Err(e) => {
                let mut all = self.machines.lock().await;
                if let Some(m) = all.remove(&name) {
                    let _ = self.store.end(&m);
                }
                return Err(format!("the control plane refused the machine's node: {e}"));
            }
        };
        let m = self
            .update(&name, |m| {
                m.state = State::Creating;
                m.step = "server".into();
                m.requested_by = reserved.requested_by.clone();
                m.note(format!("node {name} reserved, owned by {}", reserved.owner));
            })
            .await
            .ok_or("the record vanished")?;
        self.publish(
            "machine.created",
            &m,
            format!(
                "{name} ({}, {}) is being made for {}",
                p.name,
                p.server_type,
                m.requested_by.as_deref().unwrap_or("the provisioner")
            ),
            json!({"reason": m.reason, "hourly": hourly, "currency": m.currency}),
        )
        .await;
        let a = self.clone();
        tokio::spawn(async move {
            a.drive(claim).await;
        });
        Ok(self.show_one(&m, &s))
    }

    /// Run a machine's steps from where its record says, until it's ready, paused or failed.
    async fn drive(self: Arc<Self>, claim: Claim) {
        let name = claim.name.clone();
        loop {
            let Some(m) = self.get(&name).await else { return };
            if !matches!(m.state, State::Creating | State::Resuming | State::Pausing | State::Destroying) {
                return;
            }
            let mut tries = 0;
            let result = loop {
                let r = self.step(&m).await;
                match r {
                    Err(f) if f.retry && tries < 5 => {
                        tries += 1;
                        self.say(&name, format!("{}: {} (trying again)", m.step, f.why));
                        let base = Duration::from_millis(self.retry_ms.load(std::sync::atomic::Ordering::Relaxed));
                        tokio::time::sleep(base * (1 << tries)).await;
                    }
                    other => break other,
                }
            };
            match result {
                Ok(next) => {
                    let m = self.update(&name, |m| next(m)).await;
                    if m.is_none() {
                        return;
                    }
                }
                Err(f) => {
                    self.failed(&m, &f.why).await;
                    return;
                }
            }
        }
    }

    /// Mark a running machine's lease kind up again, saying so if it can't be.
    async fn lease_kind_up(&self, m: &Machine) {
        let Ok(s) = self.settings() else { return };
        let Some(p) = s.profiles.get(&m.profile) else { return };
        if let Some(kind) = p.lease_kind(&m.name)
            && let Err(e) = self.node.lease_kind(p.lease.as_ref().and_then(|l| l.at.as_deref()), kind, None).await
        {
            self.say(&m.name, format!("couldn't mark its lease kind {kind} up again: {e}"));
        }
    }

    async fn failed(&self, m: &Machine, why: &str) {
        let at = m.step.clone();
        let failed_state = match m.state {
            // A pause that stopped before anything changed on the box (leftover secrets found) leaves it running.
            State::Pausing if m.step == "scan" || m.step == "drain" => State::Ready,
            State::Pausing | State::Destroying | State::Resuming | State::Creating => State::Failed,
            s => s,
        };
        let from = m.state;
        let Some(m) = self
            .update(&m.name, |x| {
                if from == State::Pausing && failed_state == State::Failed {
                    x.pause_failures += 1;
                }
                x.state = failed_state;
                x.problem = Some(format!("{} at {at}: {why}", from.word()));
                if failed_state == State::Failed {
                    x.failed_from = Some(from);
                    x.failed_at = Some(Timestamp::now());
                }
                x.note(format!("failed at {at}: {why}"));
            })
            .await
        else {
            return;
        };
        self.say(&m.name, format!("failed at {at}: {why}"));
        if m.state == State::Ready {
            // A pause that stopped before anything changed: its lease kind takes leases again.
            self.lease_kind_up(&m).await;
        }
        self.publish(
            "machine.failed",
            &m,
            format!("{} failed at {at}: {why}", m.name),
            json!({"step": at, "why": why}),
        )
        .await;
        let after = match (m.state, self.recovery(&m)) {
            (State::Failed, Some(r)) => format!(
                " Unless someone acts first, in {} it's {}.",
                settings::words(FAILED_GRACE),
                match r {
                    Recovery::Paused => "paused again from its snapshot",
                    Recovery::Retry(_) => "tried again from that step",
                    Recovery::Destroy { .. } => "destroyed",
                }
            ),
            _ => String::new(),
        };
        self.tell(
            &m,
            &format!(
                "Machine {} failed at {at}: {why}. `fleetlayer machines show {}` has its steps.{after}",
                m.name, m.name
            ),
            // Its why can be the box's own output (a script's errors, the scan's findings).
            true,
        )
        .await;
    }

    /// What putting a failed machine right does, by what it was doing. Never anything that loses a disk that was in
    /// use: a pause is tried again from the step it failed at (its disk, or its snapshot, is still there), a resume goes
    /// back to its snapshot, a destroy is tried again, and only a create (nothing on it yet) or a machine whose server
    /// is gone is destroyed. A record from before failures were recorded is left alone (and reported).
    fn recovery(&self, m: &Machine) -> Option<Recovery> {
        match m.failed_from? {
            State::Pausing => Some(Recovery::Retry(State::Pausing)),
            State::Destroying => Some(Recovery::Retry(State::Destroying)),
            State::Resuming if m.image_id.is_some() => Some(Recovery::Paused),
            State::Creating => Some(Recovery::Destroy { keep: false }),
            State::Ready if !m.has_server() => Some(Recovery::Destroy { keep: m.image_id.is_some() }),
            _ => None,
        }
    }

    /// Put a failed machine right, so it never keeps a server running and billed with nothing watching it. Takes the
    /// machine first and reads its record again, so a pause or destroy someone started meanwhile wins.
    async fn recover(self: &Arc<Self>, name: &str, why: &str) {
        let Some(claim) = self.claim(name) else { return };
        let Some(m) = self.get(name).await.filter(|m| m.state == State::Failed) else { return };
        let Some(r) = self.recovery(&m) else { return };
        let why = why.to_string();
        match r {
            Recovery::Retry(state) => {
                let Some(m) = self
                    .update(name, |m| {
                        m.state = state;
                        if state == State::Pausing && skips_the_box(m) {
                            m.step = "suspend".into();
                            m.told.insert("keys-in-snapshot".into(), Timestamp::now());
                            m.note(format!(
                                "the box's own steps failed {} times: going on without them (its node suspended, \
                                 then powered off and snapshotted, so the snapshot may hold its keys and token)",
                                m.pause_failures
                            ));
                        }
                        m.note(format!("trying again from {}: {why}", m.step));
                    })
                    .await
                else {
                    return;
                };
                self.publish(
                    "machine.recovered",
                    &m,
                    format!("{} failed while {}: trying again from {}", m.name, state.word(), m.step),
                    json!({"action": "retry", "step": m.step}),
                )
                .await;
                let a = self.clone();
                tokio::spawn(async move { a.drive(claim).await });
            }
            Recovery::Destroy { keep } => {
                let Some(m) = self
                    .update(name, |m| {
                        m.state = State::Destroying;
                        m.step = if keep { "keep".into() } else { "all".into() };
                        m.note(format!("destroying: {why}"));
                    })
                    .await
                else {
                    return;
                };
                self.publish(
                    "machine.recovered",
                    &m,
                    format!("{} failed and wasn't put right: destroying it", m.name),
                    json!({"action": "destroy", "keepSnapshot": keep}),
                )
                .await;
                let a = self.clone();
                tokio::spawn(async move { a.drive(claim).await });
            }
            Recovery::Paused => {
                let Ok(s) = self.settings() else { return };
                let Some(account) = s.accounts.get(&m.account) else { return };
                let Ok(prov) = self.world.provider(account) else { return };
                // Its node may have joined before the resume failed: its token stops again, its key stays.
                if let Err(e) = self.node.suspend(&m.name).await {
                    tracing::warn!(machine = %m.name, "suspending its node to put it right: {e}");
                    return;
                }
                let labels = provider::machine_labels(&self.fleet_name(&s), &m.id, &m.profile);
                let mut servers: Vec<String> = match prov.servers(&labels).await {
                    Ok(v) => v.into_iter().map(|sv| sv.id).collect(),
                    Err(e) => {
                        tracing::warn!(machine = %m.name, "listing its servers to put it right: {e}");
                        return;
                    }
                };
                servers.extend(m.server_id.clone());
                servers.sort();
                servers.dedup();
                for id in &servers {
                    if let Err(e) = prov.delete(id).await {
                        tracing::warn!(machine = %m.name, "deleting server {id} to put it right: {e}");
                        return;
                    }
                }
                if let Some(m) = self
                    .update(name, move |m| {
                        let now = Timestamp::now();
                        m.end_run(now);
                        m.server_id = None;
                        m.address = None;
                        m.state = State::Paused;
                        m.step = String::new();
                        m.paused_at = Some(now);
                        m.ready_at = None;
                        m.failed_from = None;
                        m.failed_at = None;
                        m.note(format!("paused again from its snapshot: {why}"));
                    })
                    .await
                {
                    self.publish(
                        "machine.recovered",
                        &m,
                        format!(
                            "{} failed and was paused again from its snapshot ({})",
                            m.name,
                            m.problem.as_deref().unwrap_or("")
                        ),
                        json!({"action": "paused"}),
                    )
                    .await;
                }
                drop(claim);
            }
        }
    }

    /// One step: what to change in the record when it's done.
    async fn step(&self, m: &Machine) -> Result<Box<dyn FnOnce(&mut Machine) + Send>, Fail> {
        let s = self.settings().map_err(Fail::again)?;
        let p = s
            .profiles
            .get(&m.profile)
            .cloned()
            .ok_or_else(|| Fail::stop(format!("profile {} is gone from the settings", m.profile)))?;
        let account = s.accounts.get(&m.account).ok_or_else(|| Fail::stop("its account is gone from the settings"))?;
        let prov = self.world.provider(account).map_err(Fail::stop)?;
        let tr = self.world.transport(account);
        let fleet = self.fleet_name(&s);
        let resuming = m.state == State::Resuming;
        self.say(&m.name, format!("{}: {}", m.state.word(), m.step));
        let tunnel_port = match self.sync_tunnel(m, &p, account).await {
            Ok(port) => {
                self.tunnel_error(&m.name, None).await;
                port
            }
            // A pause or destroy goes on without it (its drain may find the node unreachable); nothing that stops a
            // machine costing money waits for a tunnel.
            Err(e) if matches!(m.state, State::Pausing | State::Destroying) => {
                self.tunnel_error(&m.name, Some(e)).await;
                None
            }
            Err(e) => {
                self.tunnel_error(&m.name, Some(e.clone())).await;
                return Err(Fail::again(format!("its tunnel: {e}")));
            }
        };
        match (m.state, m.step.as_str()) {
            (State::Creating | State::Resuming, "server") => {
                self.make_server(m, &p, &fleet, prov.as_ref(), resuming).await
            }
            (State::Creating | State::Resuming, "boot") => {
                let id = m.server_id.clone().ok_or_else(|| Fail::stop("no server"))?;
                let deadline = tokio::time::Instant::now() + BOOT_WAIT;
                loop {
                    match prov.get(&id).await? {
                        Some(sv) if sv.status == ServerStatus::Running && sv.address().is_some() => {
                            let addr = sv.address().unwrap_or_default().to_string();
                            return Ok(Box::new(move |m: &mut Machine| {
                                m.address = Some(addr.clone());
                                m.step = "ssh".into();
                                m.note(format!("server running at {addr}"));
                            }));
                        }
                        Some(_) => {}
                        None => return Err(Fail::stop("the server is gone")),
                    }
                    if tokio::time::Instant::now() > deadline {
                        return Err(Fail::stop("the server didn't start within 10 minutes"));
                    }
                    tokio::time::sleep(POLL).await;
                }
            }
            (State::Creating | State::Resuming, "ssh") => {
                let to = self.addr(m, &p)?;
                let deadline = tokio::time::Instant::now() + BOOT_WAIT;
                loop {
                    match tr.run(&to, boxes::WAIT_BOOT, b"", Duration::from_secs(600)).await {
                        Ok(o) if o.ok() => break,
                        Ok(o) => {
                            return Err(Fail::stop(format!("the box didn't finish setting itself up: {}", o.why())));
                        }
                        Err(e) if tokio::time::Instant::now() > deadline => {
                            return Err(Fail::stop(format!("couldn't reach the box over SSH within 10 minutes: {e}")));
                        }
                        Err(_) => tokio::time::sleep(POLL).await,
                    }
                }
                if resuming {
                    // Its own host key came back with its snapshot (cloud-init told not to make new ones), and is
                    // pinned already.
                    return Ok(next_step("keys", "reachable over SSH"));
                }
                // The box makes its own host key; the one in the provider's copy of the user data stops mattering.
                // Both are pinned while it's swapped in, so a retry after a dropped connection gets through either way.
                let o = tr.run(&to, boxes::NEW_HOST_KEY, b"", Duration::from_secs(60)).await.map_err(Fail::again)?;
                if !o.ok() {
                    return Err(Fail::stop(format!("making the box's own host key: {}", o.why())));
                }
                let key = o.stdout.lines().next().unwrap_or("").trim().to_string();
                if key != "local" {
                    if !key.starts_with("ssh-ed25519 ") {
                        return Err(Fail::stop("the box's new host key wasn't readable"));
                    }
                    let host = m.address.clone().unwrap_or_default();
                    let old = std::fs::read_to_string(&to.known_hosts).unwrap_or_default();
                    let mut both: Vec<String> =
                        old.lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect();
                    let line = format!("{host} {key}");
                    if !both.contains(&line) {
                        both.push(line.clone());
                    }
                    store::write_atomic(&to.known_hosts, format!("{}\n", both.join("\n")).as_bytes())
                        .map_err(|e| Fail::stop(e.to_string()))?;
                    let o =
                        tr.run(&to, boxes::SWAP_HOST_KEY, b"", Duration::from_secs(60)).await.map_err(Fail::again)?;
                    if !o.ok() {
                        return Err(Fail::stop(format!("putting the box's own host key in place: {}", o.why())));
                    }
                    store::write_atomic(&to.known_hosts, format!("{line}\n").as_bytes())
                        .map_err(|e| Fail::stop(e.to_string()))?;
                }
                Ok(next_step("install", "reachable over SSH, with a host key of its own"))
            }
            (State::Creating, "install") => {
                let to = self.addr(m, &p)?;
                let info = prov.server_type(&m.server_type).await?;
                let tarball =
                    release_tarball(&p.install, &info.architecture, &self.paths.home).await.map_err(Fail::stop)?;
                let o = tr.run(&to, boxes::INSTALL, &tarball, Duration::from_secs(600)).await.map_err(Fail::again)?;
                if !o.ok() {
                    return Err(Fail::stop(format!("installing Fleetlayer on the box: {}", o.why())));
                }
                let version = o.stdout.lines().last().unwrap_or("").trim().to_string();
                let template = std::fs::read_to_string(&p.node.template)
                    .map_err(|e| Fail::stop(format!("the node template {}: {e}", p.node.template.display())))?;
                let link = tunnel_port.map(crate::tunnel::box_url);
                let (yaml, _, _) = boxes::node_yaml(&template, &m.name, link.as_deref()).map_err(Fail::stop)?;
                let o = tr
                    .run(
                        &to,
                        &boxes::write_file("~/.config/fleetlayer/node.yaml"),
                        yaml.as_bytes(),
                        Duration::from_secs(60),
                    )
                    .await
                    .map_err(Fail::again)?;
                if !o.ok() {
                    return Err(Fail::stop(format!("writing node.yaml: {}", o.why())));
                }
                Ok(next_step("keys", format!("Fleetlayer {version} installed")))
            }
            (State::Creating | State::Resuming, "keys") => {
                let to = self.addr(m, &p)?;
                let (key_file, public) = self
                    .node_key(m, resuming && p.pause.keep_key, resuming && m.told.contains_key("rotate-key"))
                    .map_err(Fail::stop)?;
                let o = tr
                    .run(
                        &to,
                        &boxes::write_file("~/.config/fleetlayer/node-key"),
                        key_file.as_bytes(),
                        Duration::from_secs(60),
                    )
                    .await
                    .map_err(Fail::again)?;
                if !o.ok() {
                    return Err(Fail::stop(format!("placing the node's key: {}", o.why())));
                }
                // The keys the node made itself (post-quantum and sign, sc-10329), each put back as kept.
                for (what, file) in boxes::NODE_MADE_KEYS {
                    if let Some(text) = self.unseal(&m.id, what).map_err(Fail::stop)? {
                        let o = tr
                            .run(
                                &to,
                                &boxes::write_file(&format!("~/.config/fleetlayer/{file}")),
                                text.as_bytes(),
                                Duration::from_secs(60),
                            )
                            .await
                            .map_err(Fail::again)?;
                        if !o.ok() {
                            return Err(Fail::stop(format!("placing the node's {file}: {}", o.why())));
                        }
                    } else {
                        // None kept (a new machine, keep_key: false, or a new key after a snapshot that may hold the
                        // old one): whatever the disk holds goes, so the node makes a new one when it starts
                        // (sc-9362), and its join re-pins it.
                        let o = tr
                            .run(&to, &boxes::forget_key(file), b"", Duration::from_secs(60))
                            .await
                            .map_err(Fail::again)?;
                        if !o.ok() {
                            return Err(Fail::stop(format!("removing an old {file}: {}", o.why())));
                        }
                    }
                }
                Ok(Box::new(move |m: &mut Machine| {
                    if m.public_key.as_ref().is_some_and(|k| *k != public) {
                        m.note("a new node key: the old one counts as exposed or wasn't kept");
                    }
                    m.told.remove("rotate-key");
                    m.public_key = Some(public.clone());
                    m.step = "join".into();
                    m.note("the node's key placed");
                }))
            }
            (State::Creating | State::Resuming, "join") => {
                let to = self.addr(m, &p)?;
                let public = m.public_key.clone().ok_or_else(|| Fail::stop("no node key"))?;
                let template = std::fs::read_to_string(&p.node.template)
                    .map_err(|e| Fail::stop(format!("the node template {}: {e}", p.node.template.display())))?;
                let (_, _, token_rel) = boxes::node_yaml(&template, &m.name, None).map_err(Fail::stop)?;
                // A resume cites the call that asked for it; a first join needs none.
                let call = if resuming { self.pending_call(&m.name).await } else { None };
                let got = self
                    .node
                    .provision(&NodeProvision {
                        name: m.name.clone(),
                        profile: None,
                        call,
                        join_token: true,
                        public_key: Some(public),
                    })
                    .await
                    .map_err(|e| Fail::stop(format!("the control plane refused a join token: {e}")))?;
                // The call is spent now; the token is placed and the node started here, with retries of their own,
                // since a retry of the whole step would need another call.
                if resuming {
                    self.call_used(&m.name);
                }
                let token = got.join_token.ok_or_else(|| Fail::stop("the control plane sent no join token"))?;
                let mut tries = 0;
                loop {
                    let placed = async {
                        let o = tr
                            .run(
                                &to,
                                &boxes::write_file(&token_rel),
                                format!("{token}\n").as_bytes(),
                                Duration::from_secs(60),
                            )
                            .await?;
                        if !o.ok() {
                            return Err(format!("placing the join token: {}", o.why()));
                        }
                        let o = tr.run(&to, boxes::START_NODE, b"", Duration::from_secs(120)).await?;
                        if !o.ok() {
                            return Err(format!("starting the node: {}", o.why()));
                        }
                        Ok(())
                    }
                    .await;
                    match placed {
                        Ok(()) => break,
                        Err(e) if tries < 4 => {
                            tries += 1;
                            self.say(&m.name, format!("join: {e} (trying again)"));
                            tokio::time::sleep(POLL * tries).await;
                        }
                        Err(e) => return Err(Fail::stop(e)),
                    }
                }
                drop(token);
                Ok(next_step("linked", "join token placed, node started"))
            }
            (State::Creating | State::Resuming, "linked") => {
                let deadline = tokio::time::Instant::now() + LINK_WAIT;
                loop {
                    if self.online(&m.name).await.unwrap_or(false) {
                        return Ok(next_step("setup", "its node linked to the control plane"));
                    }
                    if tokio::time::Instant::now() > deadline {
                        return Err(Fail::stop(
                            "its node didn't link within 10 minutes: check that the box can reach the control plane's \
                             address in the node template (or use reach: tunnel)",
                        ));
                    }
                    tokio::time::sleep(POLL).await;
                }
            }
            (State::Creating | State::Resuming, "setup") => {
                let to = self.addr(m, &p)?;
                for script in &p.setup {
                    let text = std::fs::read(script)
                        .map_err(|e| Fail::stop(format!("the setup script {}: {e}", script.display())))?;
                    self.say(&m.name, format!("setup: {}", script.display()));
                    let o =
                        tr.run(&to, "$FL_AS bash -s", &text, Duration::from_secs(3600)).await.map_err(Fail::again)?;
                    if !o.ok() {
                        return Err(Fail::stop(format!("the setup script {}: {}", script.display(), o.why())));
                    }
                }
                Ok(next_step("ready", format!("{} setup scripts ran", p.setup.len())))
            }
            (State::Creating | State::Resuming, "ready") => {
                let deadline = tokio::time::Instant::now() + READY_WAIT;
                loop {
                    let waiting = self.not_ready(&m.name, &p.ready).await;
                    if waiting.is_empty() {
                        break;
                    }
                    if tokio::time::Instant::now() > deadline {
                        return Err(Fail::stop(format!(
                            "its ready checks didn't pass in 15 minutes: {}",
                            waiting.join("; ")
                        )));
                    }
                    tokio::time::sleep(POLL * 2).await;
                }
                if resuming {
                    // Drained before its pause: open to sessions again.
                    if let Err(e) = self.node.drain(&m.name, true, 0, "resumed").await {
                        tracing::info!(machine = %m.name, "undoing its drain: {e}");
                    }
                }
                if let Some(kind) = p.lease_kind(&m.name) {
                    let at = p.lease.as_ref().and_then(|l| l.at.as_deref());
                    self.node
                        .lease_kind(at, kind, None)
                        .await
                        .map_err(|e| Fail::again(format!("marking its lease kind {kind} up: {e}")))?;
                }
                let old_image = if resuming { m.image_id.clone() } else { None };
                if let Some(img) = &old_image {
                    // The snapshot it came from has done its job.
                    if let Err(e) = prov.delete_image(img).await {
                        tracing::warn!(machine = %m.name, "deleting its old snapshot {img}: {e} (the reconcile tries again)");
                    }
                }
                Ok(Box::new(move |m: &mut Machine| {
                    let now = Timestamp::now();
                    m.state = State::Ready;
                    m.step = String::new();
                    m.ready_at = Some(now);
                    m.problem = None;
                    if old_image.is_some() {
                        m.image_id = None;
                        if let Some(k) = m.snapshots.last_mut().filter(|k| k.to.is_none()) {
                            k.to = Some(now);
                        }
                    }
                    m.note("ready");
                }))
            }
            (State::Pausing, _) => self.pause_step(m, &p, prov.as_ref(), tr.as_ref()).await,
            (State::Destroying, _) => self.destroy_step(m, prov.as_ref()).await,
            (state, step) => Err(Fail::stop(format!("nothing to do at {} {step}", state.word()))),
        }
    }

    fn addr(&self, m: &Machine, p: &Profile) -> Result<BoxAddr, Fail> {
        Ok(BoxAddr {
            host: m.address.clone().ok_or_else(|| Fail::stop("no address"))?,
            known_hosts: self.store.known_hosts(&m.id),
            user: p.user.clone(),
        })
    }

    async fn make_server(
        &self,
        m: &Machine,
        p: &Profile,
        fleet: &str,
        prov: &dyn Provider,
        resuming: bool,
    ) -> Result<Box<dyn FnOnce(&mut Machine) + Send>, Fail> {
        let labels = provider::machine_labels(fleet, &m.id, &p.name);
        // One made before a crash, recorded or not: adopted by its label.
        if let Some(sv) = prov.servers(&labels).await?.into_iter().next() {
            let id = sv.id.clone();
            return Ok(Box::new(move |m: &mut Machine| {
                m.server_id = Some(id.clone());
                m.step = "boot".into();
                m.note(format!("server {id} found by its label"));
            }));
        }
        let fleet_labels = provider::fleet_labels(fleet);
        let ssh_key = prov.ensure_ssh_key(&format!("fleetlayer-{fleet}"), &self.ssh_public, &fleet_labels).await?;
        let firewall = prov.ensure_firewall(&format!("fleetlayer-{fleet}"), &fleet_labels).await?;
        let (image, user_data) = if resuming {
            let img = m.image_id.clone().ok_or_else(|| Fail::stop("a paused machine with no snapshot"))?;
            // Only ever restored as the machine it came from: it carries that machine's host key.
            let image = prov.image(&img).await?.ok_or_else(|| Fail::stop(format!("its snapshot {img} is gone")))?;
            if image.labels.get(provider::MACHINE_LABEL) != Some(&m.id)
                || image.labels.get(provider::FLEET_LABEL).map(String::as_str) != Some(fleet)
            {
                return Err(Fail::stop(format!("snapshot {img} isn't this machine's (its labels don't match)")));
            }
            (img, None)
        } else {
            let (host_private, host_public) =
                boxes::ssh_keypair(&m.name).await.map_err(|e| Fail::stop(e.to_string()))?;
            let tunnel = Self::tunnelled(p).map_err(Fail::stop)?;
            let ud = boxes::cloud_init(&p.user, &self.ssh_public, &host_private, &host_public, tunnel);
            (p.image.clone(), Some((ud, host_public)))
        };
        let info = prov.server_type(&m.server_type).await?;
        let mut locations: Vec<String> = std::iter::once(m.location.clone())
            .chain(p.locations.iter().cloned())
            .filter(|l| info.available.contains(l))
            .collect();
        locations.dedup();
        if resuming {
            // A snapshot lives in one location's network zone; stay where it was.
            locations.retain(|l| *l == m.location);
        }
        if locations.is_empty() {
            return Err(Fail::stop(format!("{} can't be ordered in {} now", m.server_type, p.locations.join(", "))));
        }
        let mut last = String::new();
        for loc in locations {
            let spec = ServerSpec {
                name: m.name.clone(),
                server_type: m.server_type.clone(),
                location: loc.clone(),
                image: image.clone(),
                labels: labels.clone(),
                user_data: user_data.as_ref().map(|(u, _)| u.clone()),
                ssh_key: Some(ssh_key.clone()),
                firewall: Some(firewall.clone()),
                ipv4: p.ipv4,
                ipv6: p.ipv6 || !p.ipv4,
            };
            match prov.create(&spec).await {
                Ok(sv) => {
                    let hourly =
                        info.hourly.get(&loc).copied().unwrap_or(0.0) + if p.ipv4 { info.ipv4_hourly } else { 0.0 };
                    let host_public = user_data.as_ref().map(|(_, h)| h.clone());
                    let kh = self.store.known_hosts(&m.id);
                    let addr = sv.address().map(str::to_string);
                    if let (Some(h), Some(a)) = (&host_public, &addr) {
                        store::write_atomic(&kh, format!("{a} {h}\n").as_bytes())
                            .map_err(|e| Fail::stop(e.to_string()))?;
                    }
                    if let (None, Some(a)) = (&host_public, &addr) {
                        // A resume: the same host key, at a new address.
                        if let Ok(old) = std::fs::read_to_string(&kh)
                            && let Some(key) = old.split_once(' ').map(|(_, k)| k.trim().to_string())
                        {
                            store::write_atomic(&kh, format!("{a} {key}\n").as_bytes())
                                .map_err(|e| Fail::stop(e.to_string()))?;
                        }
                    }
                    let id = sv.id.clone();
                    return Ok(Box::new(move |m: &mut Machine| {
                        let now = Timestamp::now();
                        m.server_id = Some(id.clone());
                        m.location = loc.clone();
                        m.start_run(hourly, now);
                        m.step = "boot".into();
                        m.note(format!("server {id} made in {loc}"));
                    }));
                }
                Err(e) if e.kind == ErrorKind::Unavailable => {
                    last = e.message;
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(Fail::stop(format!("no location had room for {}: {last}", m.server_type)))
    }

    /// The node's key file for a machine, and its public key: made and sealed on its first create, unsealed on a
    /// resume.
    /// The node's key: the one kept sealed here, else a fresh one (sealed here), unless it must be the same node's
    /// (`same`: a resume that keeps its key).
    /// `fresh`: a new key whatever is kept (the old one counts as exposed), and no post-quantum key kept either.
    fn node_key(&self, m: &Machine, same: bool, fresh: bool) -> Result<(String, String), String> {
        use age::secrecy::ExposeSecret;
        if fresh {
            for (what, _) in boxes::NODE_MADE_KEYS {
                let _ = std::fs::remove_file(self.sealed_path(&m.id, what));
            }
        }
        if !fresh && let Some(text) = self.unseal(&m.id, "key")? {
            let line = text.lines().find(|l| l.starts_with("AGE-SECRET-KEY-")).unwrap_or_default();
            let id: age::x25519::Identity = line.trim().parse().map_err(|_| "its sealed node key is unreadable")?;
            return Ok((text, id.to_public().to_string()));
        }
        if same && !fresh {
            return Err("its node key wasn't kept: it can't be resumed as the same node".into());
        }
        #[allow(
            deprecated,
            reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: a new machine's node key, as nodes have"
        )]
        let id = age::x25519::Identity::generate();
        let public = id.to_public().to_string();
        let text =
            format!("# fleetlayer node key (age X25519). Public: {public}\n{}\n", id.to_string().expose_secret());
        self.seal_to_disk(&m.id, "key", &text)?;
        Ok((text, public))
    }

    fn sealed_path(&self, id: &str, what: &str) -> PathBuf {
        self.paths.state_dir.join("keys").join(format!("{id}.{what}.age"))
    }

    fn seal_to_disk(&self, id: &str, what: &str, text: &str) -> Result<(), String> {
        use std::io::Write;
        let mut out = vec![];
        let r = self.seal.to_public();
        let enc =
            age::Encryptor::with_recipients(std::iter::once(&r as &dyn age::Recipient)).map_err(|e| e.to_string())?;
        let mut w = enc.wrap_output(&mut out).map_err(|e| e.to_string())?;
        w.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        w.finish().map_err(|e| e.to_string())?;
        let path = self.sealed_path(id, what);
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        store::write_atomic(&path, &out).map_err(|e| e.to_string())
    }

    fn unseal(&self, id: &str, what: &str) -> Result<Option<String>, String> {
        use std::io::Read;
        let Ok(bytes) = std::fs::read(self.sealed_path(id, what)) else { return Ok(None) };
        let dec = age::Decryptor::new(&bytes[..]).map_err(|e| e.to_string())?;
        let mut r = dec.decrypt(std::iter::once(&self.seal as &dyn age::Identity)).map_err(|e| e.to_string())?;
        let mut s = String::new();
        r.read_to_string(&mut s).map_err(|e| e.to_string())?;
        Ok(Some(s))
    }

    fn forget_keys(&self, id: &str) {
        for what in ["key", "pq", "sign"] {
            let _ = std::fs::remove_file(self.sealed_path(id, what));
        }
    }

    /// Whether `name`'s node is linked now.
    async fn online(&self, name: &str) -> Result<bool, String> {
        let f = self.node.fleet().await?;
        Ok(f["nodes"].as_array().into_iter().flatten().any(|n| n["name"] == name && n["online"] == true))
    }

    /// Sessions running on `name`'s node.
    async fn sessions_on(&self, name: &str) -> Result<Vec<String>, String> {
        let f = self.node.fleet().await?;
        Ok(f["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["node"] == name && s["ended"].is_null() && s["meta"]["running"].as_bool().unwrap_or(true))
            .map(|s| s["meta"]["tab"].as_str().unwrap_or("?").to_string())
            .collect())
    }

    /// The profile's ready checks that don't pass yet on `name`'s node, in words.
    async fn not_ready(&self, name: &str, checks: &[String]) -> Vec<String> {
        if checks.is_empty() {
            return vec![];
        }
        let readings = match self.node.latest(&["node.status"]).await {
            Ok(r) => r,
            Err(e) => return vec![format!("couldn't read its status: {e}")],
        };
        let Some(r) = readings.iter().find(|r| r["key"] == name) else {
            return vec!["its node hasn't reported its status yet".into()];
        };
        checks
            .iter()
            .filter_map(|c| {
                let p = r["data"]["plugins"].as_array().into_iter().flatten().find(|p| p["name"] == c.as_str());
                match p {
                    None => Some(format!("{c}: not on the node")),
                    Some(p) if p["state"] != "running" => Some(format!("{c}: {}", p["state"].as_str().unwrap_or("?"))),
                    Some(p) if !p["problem"].is_null() => {
                        Some(format!("{c}: {}", p["problem"].as_str().unwrap_or("?")))
                    }
                    Some(_) => None,
                }
            })
            .collect()
    }

    // ------------------------------------------------------------------ pause, resume, extend, destroy

    /// The call cited for a machine's resume, kept until the control plane has taken it for the resume's join token.
    async fn pending_call(&self, name: &str) -> Option<String> {
        let c = std::fs::read_to_string(self.paths.state_dir.join("calls").join(name)).ok();
        c.map(|c| c.trim().to_string())
    }

    fn call_used(&self, name: &str) {
        let _ = std::fs::remove_file(self.paths.state_dir.join("calls").join(name));
    }

    pub async fn pause(self: &Arc<Self>, name: &str, force: bool, accept_leftovers: bool, why: &str) -> Answer {
        let m = self.get(name).await.ok_or_else(|| format!("no machine called {name}"))?;
        if m.state != State::Ready && !(m.state == State::Failed && m.has_server()) {
            return Err(format!("{name} is {}: only a running machine pauses", m.state.word()));
        }
        let s = self.settings()?;
        let p = s.profiles.get(&m.profile).ok_or("its profile is gone")?;
        if p.pause.mode == PauseMode::Destroy {
            return self.destroy(name, false, force).await;
        }
        // Never under work: the first step drains it, which asks each session there to push its work and move to a
        // node with room, or close. Without force, a session still there afterwards stops the pause.
        let Some(claim) = self.claim(name) else { return Err(format!("{name} is busy")) };
        let m = self
            .update(name, |m| {
                m.state = State::Pausing;
                m.step = "drain".into();
                m.told.remove("pause-force");
                m.told.remove("pause-accept-leftovers");
                let now = Timestamp::now();
                if force {
                    m.told.insert("pause-force".into(), now);
                }
                if accept_leftovers {
                    m.told.insert("pause-accept-leftovers".into(), now);
                }
                m.note(format!("pausing: {why}"));
            })
            .await
            .ok_or("the record vanished")?;
        let a = self.clone();
        tokio::spawn(async move { a.drive(claim).await });
        Ok(self.show_one(&m, &s))
    }

    async fn pause_step(
        &self,
        m: &Machine,
        p: &Profile,
        prov: &dyn Provider,
        tr: &dyn Transport,
    ) -> Result<Box<dyn FnOnce(&mut Machine) + Send>, Fail> {
        let template = std::fs::read_to_string(&p.node.template).unwrap_or_default();
        let token_rel = boxes::node_yaml(&template, &m.name, None)
            .map(|(_, _, t)| t)
            .unwrap_or("~/.config/fleetlayer/node-token".into());
        match m.step.as_str() {
            "drain" => {
                let force = m.told.contains_key("pause-force");
                let next = if m.told.contains_key("pause-accept-leftovers") { "clean" } else { "scan" };
                // Its lease kind first: marked down so no new lease starts on it, then never paused under a lease.
                if let Some(kind) = p.lease_kind(&m.name) {
                    let at = p.lease.as_ref().and_then(|l| l.at.as_deref());
                    let down = self.node.lease_kind(at, kind, Some(&format!("{} is pausing", m.name))).await;
                    match (down, force) {
                        (Ok(()), _) => {}
                        (Err(e), true) => self
                            .say(&m.name, format!("drain: couldn't mark {kind} down ({e}): pausing anyway, as forced")),
                        (Err(e), false) => return Err(Fail::again(format!("marking its lease kind {kind} down: {e}"))),
                    }
                    if !force {
                        match self.node.lease_held(at, kind).await {
                            Ok(0) => {}
                            Ok(n) => {
                                return Err(Fail::stop(format!(
                                    "{n} lease(s) of {kind} are held: a machine is never paused under a lease (wait \
                                     for them, or pause with force)"
                                )));
                            }
                            Err(e) => return Err(Fail::again(format!("asking about {kind}'s leases: {e}"))),
                        }
                    }
                }
                let why = format!("{} is pausing", m.name);
                let wait = p.drain_timeout.as_secs().max(0) as u64;
                self.say(
                    &m.name,
                    format!("drain: asking its sessions to move or close (up to {})", settings::words(p.drain_timeout)),
                );
                let still: Vec<String> = match self.node.drain(&m.name, false, wait, &why).await {
                    Ok(r) => r["sessions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|x| x["outcome"] == "still there")
                        .map(|x| x["tab"].as_str().unwrap_or("?").to_string())
                        .collect(),
                    Err(e) if force => {
                        return Ok(next_step(next, format!("couldn't drain it ({e}): pausing anyway, as forced")));
                    }
                    Err(e) => return Err(Fail::stop(format!("draining it: {e}"))),
                };
                if still.is_empty() {
                    return Ok(next_step(next, "drained: no sessions left on it"));
                }
                if force {
                    return Ok(next_step(
                        next,
                        format!("sessions still on it ({}): pausing anyway, as forced", still.join(", ")),
                    ));
                }
                Err(Fail::stop(format!(
                    "sessions are still on it after {} ({}): close them, or pause with force",
                    settings::words(p.drain_timeout),
                    still.join(", ")
                )))
            }
            "scan" => {
                let to = self.addr(m, p)?;
                let o = tr.run(&to, boxes::SCAN, b"", Duration::from_secs(600)).await.map_err(Fail::again)?;
                if o.status == 1 {
                    // Never the values: the scan names files and references.
                    let what: String = o.stdout.lines().chain(o.stderr.lines()).take(20).collect::<Vec<_>>().join("\n");
                    return Err(Fail::stop(format!(
                        "delivered secrets are left in files on the box, so its snapshot would keep them:\n{what}\nRemove \
                         them and pause again, or pause with --accept-leftover-secrets"
                    )));
                }
                if !o.ok() {
                    return Err(Fail::stop(format!("scanning for leftover secrets: {}", o.why())));
                }
                Ok(next_step("clean", "no delivered secrets left in files"))
            }
            "clean" => {
                let to = self.addr(m, p)?;
                let o = tr.run(&to, boxes::STOP_NODE, b"", Duration::from_secs(120)).await.map_err(Fail::again)?;
                if !o.ok() {
                    return Err(Fail::stop(format!("stopping the node: {}", o.why())));
                }
                // The keys the node made on the box (post-quantum and sign, sc-10329) are sealed here before they're
                // wiped (the classical one is kept sealed since the machine was made). Read and wiped in steps of
                // their own, so a retry never finds them wiped and unsealed.
                for (what, file) in boxes::NODE_MADE_KEYS {
                    let o =
                        tr.run(&to, &boxes::read_key(file), b"", Duration::from_secs(60)).await.map_err(Fail::again)?;
                    if !o.ok() {
                        return Err(Fail::stop(format!("reading the node's {file}: {}", o.why())));
                    }
                    let got = o.stdout.lines().next().unwrap_or("").trim().to_string();
                    if got.is_empty() {
                        // None on the box: an older copy here mustn't be put back at the resume.
                        let _ = std::fs::remove_file(self.sealed_path(&m.id, what));
                    } else {
                        use base64::Engine as _;
                        let text = base64::engine::general_purpose::STANDARD
                            .decode(&got)
                            .map_err(|_| Fail::stop(format!("the node's {file} came back unreadable")))?;
                        self.seal_to_disk(&m.id, what, &String::from_utf8_lossy(&text)).map_err(Fail::stop)?;
                    }
                }
                Ok(next_step("wipe", "node stopped, its keys kept here"))
            }
            "wipe" => {
                let to = self.addr(m, p)?;
                let o = tr
                    .run(&to, &boxes::wipe_keys(&token_rel), b"", Duration::from_secs(300))
                    .await
                    .map_err(Fail::again)?;
                if !o.ok() {
                    return Err(Fail::stop(format!("wiping the node's keys and token: {}", o.why())));
                }
                if !p.pause.keep_key {
                    // A fresh key at the resume: none kept here either, once the box has none.
                    for what in ["key", "pq", "sign"] {
                        match std::fs::remove_file(self.sealed_path(&m.id, what)) {
                            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                                return Err(Fail::stop(format!("deleting its kept node key: {e}")));
                            }
                            _ => {}
                        }
                    }
                    return Ok(next_step("suspend", "keys and token off the box and not kept, disk trimmed"));
                }
                Ok(next_step("suspend", "keys and token off the box, disk trimmed"))
            }
            "suspend" => {
                self.node.suspend(&m.name).await.map_err(|e| Fail::again(format!("suspending its node: {e}")))?;
                let id = m.server_id.clone().ok_or_else(|| Fail::stop("no server"))?;
                prov.power_off(&id).await?;
                Ok(next_step("snapshot", "its node suspended, the server powered off"))
            }
            "snapshot" => {
                let id = m.server_id.clone().ok_or_else(|| Fail::stop("no server"))?;
                let s = self.settings().map_err(Fail::again)?;
                let labels = provider::machine_labels(&self.fleet_name(&s), &m.id, &m.profile);
                let img = match &m.pending_image {
                    Some(i) => i.clone(),
                    None => {
                        let image = prov.snapshot(&id, &format!("fleetlayer machine {}", m.name), &labels).await?;
                        let i = image.id.clone();
                        self.update(&m.name, |m| m.pending_image = Some(i.clone())).await;
                        i
                    }
                };
                let started = Timestamp::now();
                let limit = Duration::from_secs((m.snapshot_secs.unwrap_or(300) as u64 * 2).max(600));
                let deadline = tokio::time::Instant::now() + limit;
                let info = prov.server_type(&m.server_type).await.ok();
                loop {
                    match prov.image(&img).await? {
                        Some(i) if i.status == ImageStatus::Available => {
                            let gb = i.size_gb.unwrap_or(0.0);
                            let secs = Timestamp::now().duration_since(started).as_secs();
                            let gb_month = info.map_or(0.0, |i| i.snapshot_gb_month);
                            return Ok(Box::new(move |m: &mut Machine| {
                                m.image_id = Some(img.clone());
                                m.pending_image = None;
                                m.snapshot_secs = Some(secs);
                                m.snapshots.push(Kept { from: Timestamp::now(), to: None, gb, gb_month });
                                m.step = "delete".into();
                                m.note(format!("snapshot {img} ({gb:.1} GB) in {secs}s"));
                            }));
                        }
                        Some(i) if i.status == ImageStatus::Creating => {}
                        _ => {
                            // A snapshot that failed is deleted and forgotten, so the pause's next try makes a new one
                            // and nothing is left billing that no record tracks.
                            if let Err(e) = prov.delete_image(&img).await {
                                tracing::warn!(machine = %m.name, "deleting its failed snapshot {img}: {e}");
                            } else {
                                self.update(&m.name, |m| m.pending_image = None).await;
                            }
                            return Err(Fail::stop(format!(
                                "snapshot {img} failed: the server stays, powered off (and billed), and the pause is \
                                 tried again"
                            )));
                        }
                    }
                    if tokio::time::Instant::now() > deadline {
                        return Err(Fail::stop(format!(
                            "snapshot {img} didn't finish within {}s: the server stays, powered off (and billed)",
                            limit.as_secs()
                        )));
                    }
                    tokio::time::sleep(POLL * 2).await;
                }
            }
            "delete" => {
                if let Some(id) = &m.server_id {
                    prov.delete(id).await?;
                }
                if m.told.contains_key("keys-in-snapshot") {
                    // The box that blocked its pause is the one to distrust: its keys count as exposed, so none are
                    // kept and the resume makes new ones.
                    for what in ["key", "pq", "sign"] {
                        let _ = std::fs::remove_file(self.sealed_path(&m.id, what));
                    }
                }
                Ok(Box::new(|m: &mut Machine| {
                    let now = Timestamp::now();
                    m.end_run(now);
                    m.server_id = None;
                    m.address = None;
                    m.state = State::Paused;
                    m.step = String::new();
                    m.paused_at = Some(now);
                    m.ready_at = None;
                    m.pause_failures = 0;
                    m.note(if m.told.contains_key("keys-in-snapshot") {
                        "paused: a snapshot (which may hold its node's keys and token: its box's own steps failed), no \
                         server"
                    } else {
                        "paused: a snapshot, no server"
                    });
                }))
            }
            other => Err(Fail::stop(format!("no pause step {other}"))),
        }
    }

    pub async fn resume(
        self: &Arc<Self>,
        name: &str,
        caller: Option<&str>,
        call: Option<&str>,
        reason: &str,
        lifetime: Option<&str>,
    ) -> Answer {
        let m = self.get(name).await.ok_or_else(|| format!("no machine called {name}"))?;
        if m.state != State::Paused {
            return Err(format!("{name} is {}: only a paused machine resumes", m.state.word()));
        }
        let call = call.ok_or("a machine resumes only for a call the control plane allowed: use the machines tool")?;
        let s = self.settings()?;
        let p = s.profiles.get(&m.profile).ok_or("its profile is gone")?;
        let lifetime = match lifetime {
            Some(l) => settings::parse_duration(l)?.min(p.max_lifetime),
            None => p.lifetime,
        };
        let account = s.accounts.get(&m.account).ok_or("its account is gone")?;
        let prov = self.world.provider(account)?;
        let info = prov.server_type(&m.server_type).await.map_err(|e| e.message)?;
        let hourly = info.hourly.get(&m.location).copied().unwrap_or(0.0) + if p.ipv4 { info.ipv4_hourly } else { 0.0 };
        let admit = self.admit.lock().await;
        self.check_spend(&s, hourly, lifetime).await?;
        let Some(claim) = self.claim(name) else { return Err(format!("{name} is busy")) };
        let calls = self.paths.state_dir.join("calls");
        std::fs::create_dir_all(&calls).map_err(|e| e.to_string())?;
        store::write_atomic(&calls.join(name), call.as_bytes()).map_err(|e| e.to_string())?;
        // The provisioner's own resume (a wake) asks for no one: whoever asked before still hears.
        let own = format!("-@{}", self.node_name);
        let caller = caller.filter(|c| *c != own).map(str::to_string);
        let reason = reason.to_string();
        let m = self
            .update(name, move |m| {
                let now = Timestamp::now();
                m.state = State::Resuming;
                m.step = "server".into();
                m.idle_since = None;
                for k in ["idle-pause", "unlinked", "orphaned"] {
                    m.told.remove(k);
                }
                m.started_at = now;
                m.lifetime_ends_at = now + lifetime;
                m.planned_hourly = Some(hourly);
                let rotate = m.told.contains_key("keys-in-snapshot") || m.told.contains_key("rotate-key");
                m.told.clear();
                if rotate {
                    m.told.insert("rotate-key".into(), now);
                }
                m.pause_failures = 0;
                if caller.is_some() {
                    m.requested_by = caller;
                }
                m.note(format!("resuming: {reason}"));
            })
            .await
            .ok_or("the record vanished")?;
        drop(admit);
        self.publish("machine.resumed", &m, format!("{name} is resuming"), json!({})).await;
        let a = self.clone();
        tokio::spawn(async move { a.drive(claim).await });
        Ok(self.show_one(&m, &s))
    }

    pub async fn extend(&self, name: &str, by: &str) -> Answer {
        let by = settings::parse_duration(by)?;
        let s = self.settings()?;
        let m = self.get(name).await.ok_or_else(|| format!("no machine called {name}"))?;
        if m.state != State::Ready || self.is_busy(name) {
            return Err(format!("{name} is {}: only a running machine is extended", m.state.word()));
        }
        let p = s.profiles.get(&m.profile).ok_or("its profile is gone")?;
        let most = m.started_at + p.max_lifetime;
        let want = m.lifetime_ends_at.max(Timestamp::now()) + by;
        let until = want.min(most);
        if until <= m.lifetime_ends_at {
            return Err(format!(
                "{name} already runs to its most ({} from its start, max_lifetime): pause and resume it to start again",
                settings::words(p.max_lifetime)
            ));
        }
        // The added hours count against the month's limit like a new machine's.
        let admit = self.admit.lock().await;
        self.check_spend(&s, m.hourly(), until.duration_since(m.lifetime_ends_at.max(Timestamp::now()))).await?;
        let m = self
            .update(name, |m| {
                m.lifetime_ends_at = until;
                m.told.remove("lifetime-warning");
                m.note(format!("lifetime extended to {until}"));
            })
            .await
            .ok_or("the record vanished")?;
        drop(admit);
        Ok(json!({"name": name, "lifetimeEndsAt": m.lifetime_ends_at, "capped": want > most}))
    }

    pub async fn destroy(self: &Arc<Self>, name: &str, keep_snapshot: bool, force: bool) -> Answer {
        let m = self.get(name).await.ok_or_else(|| format!("no machine called {name}"))?;
        if !force && m.has_server() {
            let sessions = self.sessions_on(name).await.unwrap_or_default();
            if !sessions.is_empty() {
                return Err(format!(
                    "{name} has sessions running ({}): close them first, or destroy with --force",
                    sessions.join(", ")
                ));
            }
        }
        let Some(claim) = self.claim(name) else { return Err(format!("{name} is busy")) };
        let m = self
            .update(name, |m| {
                m.state = State::Destroying;
                m.step = if keep_snapshot { "keep".into() } else { "all".into() };
                m.note("destroying");
            })
            .await
            .ok_or("the record vanished")?;
        let a = self.clone();
        tokio::spawn(async move { a.drive(claim).await });
        Ok(json!({"name": m.name, "state": "destroying"}))
    }

    async fn destroy_step(
        &self,
        m: &Machine,
        prov: &dyn Provider,
    ) -> Result<Box<dyn FnOnce(&mut Machine) + Send>, Fail> {
        // Everything carrying its machine label, recorded or not: a server made just before a failure or a crash may
        // never have reached the record.
        let s = self.settings().map_err(Fail::again)?;
        if let Some(p) = s.profiles.get(&m.profile)
            && let Some(kind) = p.lease_kind(&m.name)
            && let Err(e) = self
                .node
                .lease_kind(p.lease.as_ref().and_then(|l| l.at.as_deref()), kind, Some("its machine is destroyed"))
                .await
        {
            tracing::warn!(machine = %m.name, "marking its lease kind {kind} down: {e}");
        }
        let labels = provider::machine_labels(&self.fleet_name(&s), &m.id, &m.profile);
        let mut servers: Vec<String> = prov.servers(&labels).await?.into_iter().map(|sv| sv.id).collect();
        servers.extend(m.server_id.clone());
        servers.sort();
        servers.dedup();
        for id in &servers {
            prov.delete(id).await?;
        }
        if !servers.is_empty() || m.runs.last().is_some_and(|r| r.to.is_none()) {
            // No server, no cost: the run ends now, even if a later step fails.
            self.update(&m.name, |m| {
                m.end_run(Timestamp::now());
                m.server_id = None;
                m.address = None;
            })
            .await;
        }
        // The record as it is now, with its run ended when the server went.
        let fresh = self.get(&m.name).await.unwrap_or_else(|| m.clone());
        let m = &fresh;
        if m.step != "keep" {
            let mut images: Vec<String> = prov.images(&labels).await?.into_iter().map(|i| i.id).collect();
            images.extend(m.image_id.iter().chain(m.pending_image.iter()).cloned());
            images.sort();
            images.dedup();
            for img in &images {
                prov.delete_image(img).await?;
            }
        }
        self.node.deprovision(&m.name).await.map_err(|e| Fail::again(format!("removing its node: {e}")))?;
        self.forget_keys(&m.id);
        let mut ended = m.clone();
        let now = Timestamp::now();
        ended.end_run(now);
        if let Some(k) = ended.snapshots.last_mut().filter(|k| k.to.is_none())
            && m.step != "keep"
        {
            k.to = Some(now);
        }
        ended.note("destroyed");
        {
            let mut all = self.machines.lock().await;
            all.remove(&m.name);
            if let Err(e) = self.store.end(&ended) {
                tracing::warn!(machine = %m.name, "moving its record to ended/: {e}");
            }
        }
        self.publish(
            "machine.destroyed",
            &ended,
            format!("{} destroyed", m.name),
            json!({"keptSnapshot": m.step == "keep"}),
        )
        .await;
        self.say(&m.name, "destroyed");
        // The record is gone: `drive` stops when it can't find it.
        Ok(Box::new(|_| {}))
    }

    // ------------------------------------------------------------------ list and show

    fn show_one(&self, m: &Machine, s: &Settings) -> Value {
        let now = Timestamp::now();
        let (start, _) = self.month(now);
        let p = s.profiles.get(&m.profile);
        json!({
            "name": m.name, "id": m.id, "profile": m.profile, "state": m.state.word(), "step": m.step,
            "node": m.name, "type": m.server_type, "location": m.location, "address": m.address,
            "requestedBy": m.requested_by, "reason": m.reason,
            "createdAt": m.created_at, "startedAt": m.started_at, "readyAt": m.ready_at, "pausedAt": m.paused_at,
            "lifetimeEndsAt": m.lifetime_ends_at,
            "maxLifetimeAt": p.map(|p| m.started_at + p.max_lifetime),
            "hourly": m.hourly(), "currency": m.currency,
            "costSoFar": store::cents(m.cost_between(m.created_at, now)),
            "costThisMonth": store::cents(m.cost_between(start, now)),
            "snapshotGb": m.snapshots.last().filter(|k| k.to.is_none()).map(|k| k.gb),
            "problem": m.problem, "busy": self.is_busy(&m.name),
            "keysInSnapshot": m.told.contains_key("keys-in-snapshot"),
        })
    }

    pub async fn list(&self) -> Answer {
        let s = self.settings()?;
        let all: Vec<Machine> = self.machines.lock().await.values().cloned().collect();
        let now = Timestamp::now();
        let mut months = vec![];
        for a in s.accounts.keys() {
            let (spent, projected) = self.spend(Some(a), now).await;
            months.push(json!({"account": a, "spent": store::cents(spent), "projected": store::cents(projected)}));
        }
        let h = self.health.lock().await;
        Ok(json!({
            "machines": all.iter().map(|m| self.show_one(m, &s)).collect::<Vec<_>>(),
            "month": {"limit": s.limits.month.limit, "currency": s.limits.month.currency, "accounts": months},
            "unknown": h.unknown, "leftovers": h.leftovers,
        }))
    }

    pub async fn show(&self, name: &str) -> Answer {
        let s = self.settings()?;
        let m = self.get(name).await.ok_or_else(|| format!("no machine called {name}"))?;
        let mut v = self.show_one(&m, &s);
        v["steps"] = json!(m.steps);
        Ok(v)
    }

    pub async fn status(&self) -> Answer {
        let h = self.health.lock().await;
        let s = self.settings();
        Ok(json!({
            "node": self.node_name, "me": self.me,
            "fleet": s.as_ref().ok().map(|s| self.fleet_name(s)),
            "settings": self.paths.settings, "settingsProblem": s.as_ref().err(),
            "accounts": s.as_ref().map(|s| s.accounts.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
            "providerProblem": h.provider_error, "tokenRefused": h.token_refused,
            "lastReconcile": h.last_reconcile,
            "sessionsOnThisNode": h.sessions_here,
            "warning": "The provider's token is root on every machine this provisioner makes: whoever reads it can rent \
                servers on the account, read any machine's disk, or delete them all. Keep it on this Unix user alone.",
        }))
    }

    // ------------------------------------------------------------------ the round

    pub async fn round(self: &Arc<Self>) {
        let now = Timestamp::now();
        *self.last_round.lock().await = Some(now);
        let s = match self.settings() {
            Ok(s) => {
                self.health.lock().await.settings_error = None;
                s
            }
            Err(e) => {
                self.health.lock().await.settings_error = Some(e);
                self.report().await;
                return;
            }
        };
        // Records left mid-step by a restart carry on.
        let names: Vec<(String, State)> =
            self.machines.lock().await.values().map(|m| (m.name.clone(), m.state)).collect();
        for (name, state) in &names {
            if matches!(state, State::Creating | State::Resuming | State::Pausing | State::Destroying)
                && let Some(claim) = self.claim(name)
            {
                let a = self.clone();
                tokio::spawn(async move { a.drive(claim).await });
            }
            if *state == State::Reserving && !self.is_busy(name) {
                // A crash between the record and the reservation: nothing was made at the provider yet, but the node
                // may have been reserved, which would block the name and count against max for good: given back to
                // the control plane first (nothing to give back is fine), and the record kept until that works.
                if let Err(e) = self.node.deprovision(name).await {
                    tracing::warn!(machine = %name, "giving back a reservation a crash left: {e}");
                    continue;
                }
                let mut all = self.machines.lock().await;
                if let Some(m) = all.remove(name) {
                    let _ = self.store.end(&m);
                }
            }
        }
        self.sync_tunnels(&s).await;
        self.lifetimes(&s, now).await;
        self.wakes(&s, now).await;
        self.limit(&s, now).await;
        let due = self.health.lock().await.last_reconcile.is_none_or(|t| now.duration_since(t) >= RECONCILE_EVERY);
        if due {
            self.reconcile(&s).await;
        }
        self.publish_readings(&s, now).await;
        self.report().await;
    }

    /// When an idle machine is paused: a few minutes before its server's next billed hour (the hour is paid for
    /// anyway, and work may still come), at once where the provider doesn't bill by the hour. None when it isn't idle
    /// or its profile doesn't pause idle machines.
    fn idle_pause_at(&self, s: &Settings, m: &Machine, now: Timestamp) -> Option<Timestamp> {
        let p = s.profiles.get(&m.profile)?;
        p.idle.as_ref()?;
        let since = m.idle_since?;
        let hourly = s.accounts.get(&m.account).is_some_and(|a| a.provider == settings::ProviderKind::Hetzner);
        let run = m.runs.last().filter(|r| r.to.is_none()).map(|r| r.from);
        Some(idle_due(since, if hourly { run } else { None }, now))
    }

    /// Tests: move a mark back in time, as if it had been set `by` earlier.
    /// Leave a machine's record as a crash between the record and its reservation would.
    #[cfg(test)]
    pub async fn leave_reserving(&self, name: &str) {
        self.update(name, |m| m.state = State::Reserving).await;
    }

    /// Put a failed machine right now, as the round would once its hour is up.
    #[cfg(test)]
    pub async fn force_recover(self: &Arc<Self>, name: &str) {
        self.recover(name, "the test").await;
    }

    #[cfg(test)]
    pub async fn age_mark(&self, name: &str, key: &str, by: SignedDuration) {
        self.update(name, |m| {
            if let Some(t) = m.told.get_mut(key) {
                *t -= by;
            }
        })
        .await;
    }

    pub async fn set_events_problem(&self, why: Option<String>) {
        self.health.lock().await.events_problem = why;
    }

    /// A `node.idle` event from the control plane (the `capacity` channel): marks the machine whose node it is idle,
    /// or busy again. Only for profiles with `idle: { pause_after: node.idle }`.
    /// Whether a lease event came from the leases authority a profile names: `<plugin> on <node>`, which only that
    /// node's plugin can publish under (any node may publish on the capacity channel).
    async fn published_by_leases(&self, p: &settings::Profile, source: &str) -> bool {
        let at = p.lease.as_ref().and_then(|l| l.at.clone());
        let known = self.authorities.lock().unwrap().get(&at).cloned();
        let authority = match known {
            Some(a) => a,
            None => match self.node.lease_authority(at.as_deref()).await {
                Ok(a) => {
                    self.authorities.lock().unwrap().insert(at, a.clone());
                    a
                }
                Err(e) => {
                    tracing::warn!("finding the leases authority: {e}");
                    return false;
                }
            },
        };
        let Some((tool, node)) = authority.rsplit_once('@') else { return false };
        source == format!("{tool} on {node}")
    }

    /// A capacity event, with who published it (the delivery's source, never the event's own say): `node.idle` only
    /// from the control plane, `lease.*` only from the profile's leases authority. Any node can publish on the
    /// channel, a rented box included, so anything else is dropped.
    pub async fn on_event(&self, e: &Event, source: &str) {
        if e.channel != "capacity" {
            return;
        }
        if e.kind == "node.idle" && source != PLANE_CAPACITY {
            tracing::warn!(source, "dropped a node.idle that the control plane didn't publish");
            return;
        }
        if e.kind == "lease.queue" {
            self.on_queue(e, source).await;
            return;
        }
        let (signal, idle) = match (e.kind.as_str(), e.body["state"].as_str()) {
            ("node.idle", Some("idle")) => (settings::IdleSignal::NodeIdle, true),
            ("node.idle", Some("busy")) => (settings::IdleSignal::NodeIdle, false),
            ("lease.idle", Some("tripped")) => (settings::IdleSignal::LeaseIdle, true),
            ("lease.idle", Some("cleared")) => (settings::IdleSignal::LeaseIdle, false),
            _ => return,
        };
        let Some(subject) = e.body["node"].as_str().or(e.body["kind"].as_str()).or(e.subject.as_deref()) else {
            return;
        };
        let Ok(s) = self.settings() else { return };
        if signal == settings::IdleSignal::LeaseIdle {
            let Some(p) = s.profiles.values().find(|p| p.number_for_kind(subject).is_some()) else { return };
            if !self.published_by_leases(p, source).await {
                tracing::warn!(source, kind = subject, "dropped a lease.idle its leases authority didn't publish");
                return;
            }
        }
        let since = e.body["since"].as_str().and_then(|t| t.parse::<Timestamp>().ok()).unwrap_or(e.at);
        let mut all = self.machines.lock().await;
        // A node.idle names the machine's node (its name); a lease.idle names its lease kind.
        let Some(m) = all.values_mut().find(|m| {
            let Some(p) = s.profiles.get(&m.profile) else { return false };
            p.idle.as_ref().is_some_and(|i| i.pause_after == signal)
                && match signal {
                    settings::IdleSignal::NodeIdle => m.name == subject,
                    settings::IdleSignal::LeaseIdle => p.lease_kind(&m.name) == Some(subject),
                }
        }) else {
            return;
        };
        if matches!(m.state, State::Paused | State::Destroying) {
            return;
        }
        if idle {
            m.idle_since = Some(since);
            m.note(format!("idle since {since} ({})", e.kind));
        } else if m.idle_since.take().is_some() {
            m.told.remove("idle-pause");
            m.note(format!("busy again ({})", e.kind));
        } else {
            return;
        }
        let _ = self.store.save(m);
    }

    /// A lease kind's `lease.queue`: noted while it's tripped (since when the oldest request has waited), forgotten
    /// once it clears. Only kinds of a profile with `wake:` count.
    async fn on_queue(&self, e: &Event, source: &str) {
        let Some(kind) = e.body["kind"].as_str().or(e.subject.as_deref()) else { return };
        let Ok(s) = self.settings() else { return };
        let Some(p) = s.profiles.values().find(|p| p.wake.is_some() && p.number_for_kind(kind).is_some()) else {
            return;
        };
        if !self.published_by_leases(p, source).await {
            tracing::warn!(source, kind, "dropped a lease.queue its leases authority didn't publish");
            return;
        }
        let mut wakes = self.wakes.lock().unwrap();
        match e.body["state"].as_str() {
            Some("tripped") => {
                let waited = e.body["oldestWaitSecs"].as_i64().unwrap_or(0).max(0);
                let since = e.at - SignedDuration::from_secs(waited);
                let w = wakes.entry(kind.to_string()).or_insert(Waiting {
                    since,
                    attempts: 0,
                    next_try: None,
                    last_error: None,
                });
                w.since = w.since.min(since);
            }
            Some("cleared") => {
                wakes.remove(kind);
            }
            _ => {}
        }
    }

    /// Start a machine for each lease kind someone has waited for long enough (`wake.after`), within the profile's
    /// caps (its max, the month's limit, which create and resume check), each start announced on the capacity channel
    /// with why, and a start that fails tried again only after a back-off.
    async fn wakes(self: &Arc<Self>, s: &Settings, now: Timestamp) {
        let waiting: Vec<(String, Waiting)> =
            self.wakes.lock().unwrap().iter().map(|(k, w)| (k.clone(), w.clone())).collect();
        for (kind, w) in waiting {
            let Some((p, n)) = s
                .profiles
                .values()
                .find_map(|p| Some((p, p.number_for_kind(&kind)?)).filter(|(p, _)| p.wake.is_some()))
            else {
                continue;
            };
            let Some(wake) = &p.wake else { continue };
            if now.duration_since(w.since) < wake.after || w.next_try.is_some_and(|t| now < t) {
                continue;
            }
            let name = p.node_name(n);
            let machine = self.machines.lock().await.get(&name).cloned();
            // Only a paused machine or none: one on its way, running or failed needs no start (a failed one is put
            // right by the round).
            let resume = match machine.as_ref().map(|m| m.state) {
                None => false,
                Some(State::Paused) => true,
                Some(_) => continue,
            };
            // A machine whose pause was forced (its lifetime, the month's limit, pause-force) isn't woken again for an
            // hour, so a queue can't keep a box running past its lifetime; one whose box blocked its own pause is
            // never woken by itself: someone resumes it by hand.
            if let Some(m) = &machine {
                let held = if m.told.contains_key("keys-in-snapshot") {
                    Some("its box blocked its last pause: resume it by hand once you've looked".to_string())
                } else if m.told.contains_key("pause-force")
                    && m.paused_at.is_some_and(|t| now.duration_since(t) < WAKE_AFTER_FORCED)
                {
                    Some(format!(
                        "its pause was forced {} ago",
                        settings::words(now.duration_since(m.paused_at.unwrap_or(now)))
                    ))
                } else {
                    None
                };
                if let Some(why) = held {
                    if let Some(x) = self.wakes.lock().unwrap().get_mut(&kind) {
                        x.last_error = Some(format!("{name} isn't started: {why}"));
                    }
                    continue;
                }
            }
            let waited = settings::words(now.duration_since(w.since));
            let why = format!("leases of {kind} have waited {waited}");
            let doing = if resume { format!("resuming {name}") } else { format!("making {name}") };
            let attempts = w.attempts + 1;
            let next = now + wake_backoff(attempts);
            {
                let mut wakes = self.wakes.lock().unwrap();
                if let Some(x) = wakes.get_mut(&kind) {
                    x.attempts = attempts;
                    x.next_try = Some(next);
                }
            }
            let result = self.node.wake(&p.name, resume.then_some(name.as_str()), &kind, &why).await;
            let (summary, error) = match &result {
                Ok(()) => (format!("{doing} (profile {}): {why}", p.name), None),
                Err(e) => (
                    format!("couldn't start {name} (profile {}): {e}; tried again after {next}", p.name),
                    Some(e.clone()),
                ),
            };
            tracing::info!(kind = %kind, "{summary}");
            if let Some(x) = self.wakes.lock().unwrap().get_mut(&kind) {
                x.last_error = error.clone();
            }
            let event = Event {
                channel: "capacity".into(),
                kind: "machine.wake".into(),
                subject: Some(kind.clone()),
                at: now,
                dedupe_key: None,
                summary,
                body: json!({"kind": kind, "machine": name, "profile": p.name, "resume": resume,
                    "waitedSecs": now.duration_since(w.since).as_secs(), "attempt": attempts,
                    "ok": result.is_ok(), "error": error, "nextTry": result.is_err().then(|| next.to_string())}),
            };
            if let Err(e) = self.node.publish(event).await {
                tracing::warn!("announcing a wake: {e}");
            }
        }
    }

    /// Machines whose lifetime ended are paused (their caller told an hour before); orphaned boxes are reported and
    /// paused.
    async fn lifetimes(self: &Arc<Self>, s: &Settings, now: Timestamp) {
        let all: Vec<Machine> = self.machines.lock().await.values().cloned().collect();
        for m in all.iter().filter(|m| m.state == State::Ready && !self.is_busy(&m.name)) {
            // Past its max_lifetime (a lifetime pause kept refusing over leftover secrets): paused regardless.
            if let Some(p) = s.profiles.get(&m.profile)
                && now >= m.started_at + p.max_lifetime
            {
                let _ = self.pause(&m.name, true, true, "its max_lifetime ended").await;
                continue;
            }
            if now >= m.lifetime_ends_at {
                // Once an hour at most: a pause refused for leftover secrets leaves it running, and its caller told.
                if m.told.get("lifetime-pause").is_none_or(|t| now.duration_since(*t) >= SignedDuration::from_hours(1))
                {
                    self.update(&m.name, |m| {
                        m.told.insert("lifetime-pause".into(), now);
                    })
                    .await;
                    let _ = self.pause(&m.name, true, false, "its lifetime ended").await;
                }
                continue;
            }
            if m.lifetime_ends_at.duration_since(now) <= LIFETIME_WARNING && !m.told.contains_key("lifetime-warning") {
                self.tell(m, &format!(
                    "Machine {} pauses at {} (its lifetime ends). `fleetlayer machines extend {} --for 2h` keeps it longer.",
                    m.name, m.lifetime_ends_at, m.name
                ), false)
                .await;
                self.update(&m.name, |m| {
                    m.told.insert("lifetime-warning".into(), now);
                })
                .await;
            }
            // Idle (its node said so, and nothing has started since): paused just before its next billed hour, once
            // an hour at most if the pause is refused.
            if let Some(due) = self.idle_pause_at(s, m, now)
                && now >= due
                && m.told.get("idle-pause").is_none_or(|t| now.duration_since(*t) >= SignedDuration::from_hours(1))
            {
                let since = m.idle_since.unwrap_or(now);
                self.update(&m.name, |m| {
                    m.told.insert("idle-pause".into(), now);
                })
                .await;
                let _ = self.pause(&m.name, false, false, &format!("its node has been idle since {since}")).await;
                continue;
            }
            // A box whose node isn't linked (it crashed, lost its network, hung) costs money and nobody can use it,
            // and never says it's idle: after `ORPHAN_AFTER` it's reported, and once it has been unlinked for
            // `UNLINKED_IDLE` it counts as idle and is paused on the same billed-hour timing as an idle machine.
            match self.online(&m.name).await {
                Ok(false) => {
                    let since = *m.told.get("unlinked").unwrap_or(&now);
                    if !m.told.contains_key("unlinked") {
                        self.update(&m.name, |m| {
                            m.told.insert("unlinked".into(), now);
                        })
                        .await;
                    }
                    if now.duration_since(since) >= ORPHAN_AFTER && !m.told.contains_key("orphaned") {
                        self.publish(
                            "machine.orphaned",
                            m,
                            format!(
                                "{}'s node hasn't been linked since {since}: it costs money and nobody can use it",
                                m.name
                            ),
                            json!({"since": since}),
                        )
                        .await;
                        self.update(&m.name, |m| {
                            m.told.insert("orphaned".into(), now);
                        })
                        .await;
                    }
                    let hourly =
                        s.accounts.get(&m.account).is_some_and(|a| a.provider == settings::ProviderKind::Hetzner);
                    let run = m.runs.last().filter(|r| r.to.is_none()).map(|r| r.from);
                    if now.duration_since(since) >= UNLINKED_IDLE
                        && now >= idle_due(since + UNLINKED_IDLE, if hourly { run } else { None }, now)
                    {
                        let _ = self
                            .pause(&m.name, true, true, &format!("its node hasn't been linked since {since}"))
                            .await;
                    }
                }
                Ok(true) if m.told.contains_key("unlinked") || m.told.contains_key("orphaned") => {
                    self.update(&m.name, |m| {
                        m.told.remove("unlinked");
                        m.told.remove("orphaned");
                    })
                    .await;
                }
                // Linked, or the fleet can't be asked now: nothing to go on.
                _ => {}
            }
        }
        // Failed machines, put right once their grace period is over (or their lifetime has ended).
        for m in all.iter().filter(|m| m.state == State::Failed && !self.is_busy(&m.name)) {
            let Some(failed) = m.failed_at else { continue };
            if now.duration_since(failed) >= FAILED_GRACE || now >= m.lifetime_ends_at {
                self.recover(&m.name, "it failed and nobody put it right").await;
            }
        }
        // Paused machines whose snapshots have been kept as long as the profile allows.
        for m in all.iter().filter(|m| m.state == State::Paused && !self.is_busy(&m.name)) {
            if let (Some(p), Some(at)) = (s.profiles.get(&m.profile), m.paused_at)
                && let Some(after) = p.destroy_after
                && now.duration_since(at) >= after
            {
                let _ = self.destroy(&m.name, false, true).await;
            }
        }
    }

    /// The month's limit reached: `pause` pauses every running machine; both modes refuse new ones (in `create`).
    async fn limit(self: &Arc<Self>, s: &Settings, now: Timestamp) {
        // One limit for every account together.
        let (spent, _) = self.spend(None, now).await;
        if spent < s.limits.month.limit {
            return;
        }
        let running: Vec<Machine> = self
            .machines
            .lock()
            .await
            .values()
            .filter(|m| m.state == State::Ready || (m.state == State::Failed && m.has_server()))
            .cloned()
            .collect();
        for m in running {
            if !m.told.contains_key("limit") {
                self.publish(
                    "machine.limit",
                    &m,
                    format!(
                        "this month's machines reached their limit ({:.2} {})",
                        s.limits.month.limit, s.limits.month.currency
                    ),
                    json!({"spent": store::cents(spent)}),
                )
                .await;
                self.update(&m.name, |m| {
                    m.told.insert("limit".into(), now);
                })
                .await;
            }
            if s.limits.month.at_limit == AtLimit::Pause && !self.is_busy(&m.name) {
                if m.state == State::Failed {
                    self.recover(&m.name, "the month's limit was reached").await;
                } else {
                    let _ = self.pause(&m.name, true, true, "the month's limit was reached").await;
                }
            }
        }
    }

    /// Compare records with what the provider has: adopt, alert, list leftovers.
    pub async fn reconcile(self: &Arc<Self>, s: &Settings) {
        let fleet = self.fleet_name(s);
        let labels = provider::fleet_labels(&fleet);
        self.health.lock().await.reconcile_started = Some(Timestamp::now());
        let mut unknown = vec![];
        let mut strays: Vec<Stray> = vec![];
        let mut leftovers = vec![];
        let mut failure: Option<provider::ProviderError> = None;
        for (name, account) in &s.accounts {
            let prov = match self.world.provider(account) {
                Ok(p) => p,
                Err(e) => {
                    failure = Some(provider::ProviderError::new(ErrorKind::Auth, e));
                    continue;
                }
            };
            let servers = match prov.servers(&labels).await {
                Ok(v) => v,
                Err(e) => {
                    failure = Some(e);
                    continue;
                }
            };
            let records: Vec<Machine> =
                self.machines.lock().await.values().filter(|m| &m.account == name).cloned().collect();
            for sv in &servers {
                let mid = sv.labels.get(provider::MACHINE_LABEL).cloned().unwrap_or_default();
                match records.iter().find(|m| m.id == mid) {
                    Some(m) if m.server_id.as_deref() == Some(&sv.id) => {
                        // Traffic past 80% of what's included.
                        if let (Some(out), Some(inc)) = (sv.outgoing_traffic, sv.included_traffic)
                            && inc > 0
                            && out * 10 >= inc * 8
                            && !m.told.contains_key("traffic")
                        {
                            self.publish(
                                "machine.traffic",
                                m,
                                format!("{} has sent {}% of its included traffic", m.name, out * 100 / inc),
                                json!({"outgoing": out, "included": inc}),
                            )
                            .await;
                            let now = Timestamp::now();
                            self.update(&m.name, |m| {
                                m.told.insert("traffic".into(), now);
                            })
                            .await;
                        }
                    }
                    Some(m)
                        if m.server_id.is_none()
                            && matches!(m.state, State::Creating | State::Resuming | State::Failed)
                            && !self.is_busy(&m.name) =>
                    {
                        // Made just before a crash or a failure: the record says so by its ID. Never into a paused
                        // record, where no lifetime or run would follow it.
                        let id = sv.id.clone();
                        self.update(&m.name, |m| {
                            m.server_id = Some(id.clone());
                            m.note(format!("server {id} adopted by its label"));
                        })
                        .await;
                    }
                    Some(_) => {}
                    None => {
                        let text = format!(
                            "{} ({}, {})",
                            sv.name,
                            sv.id,
                            if mid.is_empty() { "no machine label".into() } else { mid }
                        );
                        let hourly = match prov.server_type(&sv.server_type).await {
                            Ok(i) => i.hourly.get(&sv.location).copied().unwrap_or(0.0) + i.ipv4_hourly,
                            Err(_) => 0.0,
                        };
                        unknown.push(text.clone());
                        strays.push(Stray { account: name.clone(), id: sv.id.clone(), text, hourly });
                    }
                }
            }
            // A machine whose server is gone behind our back.
            for m in records.iter().filter(|m| m.state == State::Ready && !self.is_busy(&m.name)) {
                if let Some(id) = &m.server_id
                    && !servers.iter().any(|sv| &sv.id == id)
                    // Missing from a list filtered by labels isn't gone: someone may have changed its labels.
                    && matches!(prov.get(id).await, Ok(None))
                {
                    let id = id.clone();
                    self.update(&m.name, |m| {
                        let now = Timestamp::now();
                        m.end_run(now);
                        m.server_id = None;
                        m.state = State::Failed;
                        m.failed_from = Some(State::Ready);
                        m.failed_at = Some(now);
                        m.problem = Some(format!("its server {id} is gone (deleted outside Fleetlayer)"));
                    })
                    .await;
                    if let Some(m) = self.get(&m.name).await {
                        self.publish(
                            "machine.failed",
                            &m,
                            format!("{}'s server is gone, deleted outside Fleetlayer", m.name),
                            json!({}),
                        )
                        .await;
                    }
                }
            }
            // Snapshots, keys, firewalls and addresses that no machine uses.
            // What a snapshot costs here, from a type the account's profiles use.
            let gb_month = match s.profiles.values().find(|p| &p.account == name) {
                Some(p) => prov.server_type(&p.server_type).await.map_or(0.0, |i| i.snapshot_gb_month),
                None => 0.0,
            };
            if let Ok(images) = prov.images(&labels).await {
                for i in images {
                    let used = records
                        .iter()
                        .any(|m| m.image_id.as_deref() == Some(&i.id) || m.pending_image.as_deref() == Some(&i.id));
                    if !used {
                        leftovers.push(json!({"kind": "snapshot", "id": i.id, "account": name, "gb": i.size_gb,
                            "gbMonth": gb_month, "machine": i.labels.get(provider::MACHINE_LABEL)}));
                    }
                }
            }
            if let Ok(res) = prov.resources(&labels).await {
                let machines_running = !servers.is_empty();
                for r in res {
                    let unused = match r.kind {
                        "primary ip" => !r.attached,
                        "ssh key" | "firewall" => !machines_running && records.is_empty(),
                        _ => false,
                    };
                    if unused {
                        leftovers.push(json!({"kind": r.kind, "id": r.id, "name": r.name, "account": name}));
                    }
                }
            }
        }
        let mut h = self.health.lock().await;
        let now = Timestamp::now();
        match failure {
            Some(e) => {
                if e.kind == ErrorKind::Auth {
                    h.token_refused = Some(e.message.clone());
                }
                h.provider_failing_since.get_or_insert(now);
                h.provider_error = Some(e.message);
            }
            None => {
                h.provider_failing_since = None;
                h.provider_error = None;
                h.token_refused = None;
                h.last_reconcile = Some(now);
            }
        }
        let new_unknown: Vec<String> = unknown.iter().filter(|u| !h.unknown.contains(u)).cloned().collect();
        // Found by two reconciles in a row: what `unknown: delete` may delete (never one first seen just now).
        let seen_before: Vec<Stray> = strays.iter().filter(|sv| h.unknown.contains(&sv.text)).cloned().collect();
        let old_snapshots: Vec<Value> = leftovers
            .iter()
            .filter(|l| l["kind"] == "snapshot" && h.leftovers.iter().any(|o| o["id"] == l["id"]))
            .cloned()
            .collect();
        h.unknown = unknown;
        h.unknown_servers = strays;
        h.leftovers = leftovers;
        drop(h);
        if s.unknown == settings::Unknown::Delete {
            self.delete_strays(s, &seen_before, &old_snapshots).await;
        }
        for u in new_unknown {
            let event = Event {
                channel: CHANNEL.into(),
                kind: "machine.unknown".into(),
                subject: None,
                at: now,
                dedupe_key: Some(format!("unknown/{u}")),
                summary: format!(
                    "a server labelled as this fleet's has no record here: {u}. Nothing was done to it: decide whether to delete it at the provider"
                ),
                body: json!({"server": u}),
            };
            let _ = self.node.publish(event).await;
        }
    }

    /// `unknown: delete`: delete servers and snapshots with this fleet's label that no machine owns, each found by two
    /// reconciles in a row, saying so on the machines channel.
    async fn delete_strays(&self, s: &Settings, servers: &[Stray], snapshots: &[Value]) {
        let mut gone = vec![];
        for sv in servers {
            let Some(account) = s.accounts.get(&sv.account) else { continue };
            let Ok(prov) = self.world.provider(account) else { continue };
            match prov.delete(&sv.id).await {
                Ok(()) => gone.push(format!("server {}", sv.text)),
                Err(e) => tracing::warn!("deleting {}: {}", sv.text, e.message),
            }
        }
        for l in snapshots {
            let Some(account) = l["account"].as_str().and_then(|a| s.accounts.get(a)) else { continue };
            let Ok(prov) = self.world.provider(account) else { continue };
            let id = l["id"].as_str().unwrap_or_default();
            match prov.delete_image(id).await {
                Ok(()) => gone.push(format!("snapshot {id}")),
                Err(e) => tracing::warn!("deleting snapshot {id}: {}", e.message),
            }
        }
        if gone.is_empty() {
            return;
        }
        {
            let mut h = self.health.lock().await;
            h.unknown_servers.retain(|sv| !servers.iter().any(|x| x.id == sv.id));
            h.unknown.retain(|u| !servers.iter().any(|x| &x.text == u));
            h.leftovers.retain(|l| !snapshots.iter().any(|x| x["id"] == l["id"]));
        }
        let event = Event {
            channel: CHANNEL.into(),
            kind: "machine.unknown_deleted".into(),
            subject: None,
            at: Timestamp::now(),
            dedupe_key: None,
            summary: format!("deleted what no machine owned (unknown: delete): {}", gone.join(", ")),
            body: json!({"deleted": gone}),
        };
        let _ = self.node.publish(event).await;
    }

    /// Remove leftovers: primary IPs, keys and firewalls; snapshots only when named.
    pub async fn cleanup(&self, snapshots: &[String]) -> Answer {
        let s = self.settings()?;
        let leftovers = self.health.lock().await.leftovers.clone();
        let mut removed = vec![];
        for l in &leftovers {
            let Some(account) = l["account"].as_str().and_then(|a| s.accounts.get(a)) else { continue };
            let prov = self.world.provider(account)?;
            let id = l["id"].as_str().unwrap_or("").to_string();
            let r = match l["kind"].as_str() {
                Some("snapshot") if snapshots.contains(&id) => prov.delete_image(&id).await,
                Some("snapshot") => continue,
                Some(kind) => {
                    let kind: &'static str = match kind {
                        "primary ip" => "primary ip",
                        "ssh key" => "ssh key",
                        _ => "firewall",
                    };
                    prov.delete_resource(&provider::Resource {
                        kind,
                        id: id.clone(),
                        name: String::new(),
                        labels: Default::default(),
                        attached: false,
                    })
                    .await
                }
                None => continue,
            };
            r.map_err(|e| e.message)?;
            removed.push(l.clone());
        }
        Ok(json!({"removed": removed}))
    }

    async fn publish_readings(&self, s: &Settings, now: Timestamp) {
        let all: Vec<Machine> = self.machines.lock().await.values().cloned().collect();
        let mut readings: Vec<Reading> = all
            .iter()
            .map(|m| Reading {
                kind: "machine.status".into(),
                key: m.name.clone(),
                at: now,
                node: None,
                data: self.show_one(m, s),
            })
            .collect();
        let (first, next) = self.month(now);
        for a in s.accounts.keys() {
            let (spent, projected) = self.spend(Some(a), now).await;
            readings.push(Reading {
                kind: "spend.month".into(),
                key: format!("machines/{a}"),
                at: now,
                node: None,
                data: json!({"provider": "machines", "account": a, "label": format!("Machines ({a})"),
                    "category": "machines", "tags": ["machines"], "currency": s.limits.month.currency,
                    "spent": store::cents(spent), "forecast": store::cents(projected), "source": "estimate",
                    "periodStart": first, "periodEnd": next, "every": ROUND.as_secs(), "budget": s.limits.month.limit}),
            });
        }
        self.node.readings(readings);
    }

    /// The plugin's status: a problem when the provider has failed for 10 minutes, the token is refused, the
    /// settings don't load, a reconcile hasn't completed in 15 minutes, or this node hosts sessions.
    pub async fn report(&self) {
        let now = Timestamp::now();
        let sessions_here = self.sessions_on(&self.node_name).await.map(|s| !s.is_empty()).unwrap_or(false);
        let mut h = self.health.lock().await;
        h.sessions_here = sessions_here;
        let problem = if let Some(e) = &h.settings_error {
            Some(e.lines().take(3).collect::<Vec<_>>().join(" "))
        } else if h.sessions_here {
            Some(format!(
                "{} hosts agent sessions: a provisioner runs as a Unix user of its own, since any agent beside it could \
                 read the provider's token",
                self.node_name
            ))
        } else if let Some(t) = &h.token_refused {
            Some(t.clone())
        } else if let Some(since) =
            h.provider_failing_since.filter(|t| now.duration_since(*t) >= SignedDuration::from_mins(10))
        {
            Some(format!("the provider has failed since {since}: {}", h.provider_error.clone().unwrap_or_default()))
        } else if h.last_reconcile.is_some_and(|t| now.duration_since(t) >= SignedDuration::from_mins(15))
            || (h.last_reconcile.is_none()
                && h.reconcile_started.is_some_and(|t| now.duration_since(t) >= SignedDuration::from_mins(15)))
        {
            Some("no reconcile has completed in 15 minutes".into())
        } else {
            None
        };
        let all = self.machines.lock().await;
        // A failed machine still holding a server, long after it failed: its putting right isn't working.
        let stuck: Vec<String> = all
            .values()
            .filter(|m| m.state == State::Failed && m.has_server())
            .filter(|m| m.failed_at.is_none_or(|t| now.duration_since(t) >= FAILED_GRACE * 2))
            .map(|m| m.name.clone())
            .collect();
        let problem = problem.or_else(|| {
            (!stuck.is_empty()).then(|| {
                format!(
                    "failed machines still have servers running and billed: {} (fleetlayer-machines show, then pause or \
                     destroy)",
                    stuck.join(", ")
                )
            })
        });
        let problem = problem.or_else(|| {
            let down: Vec<String> = self
                .tunnels_down(now)
                .into_iter()
                .map(|(id, why)| {
                    let name = all.values().find(|m| m.id == id).map_or(id.clone(), |m| m.name.clone());
                    format!("{name}'s tunnel is {why}")
                })
                .collect();
            let errors = h.tunnel_errors.iter().map(|(name, why)| format!("{name}'s tunnel can't be opened: {why}"));
            let down: Vec<String> = down.into_iter().chain(errors).collect();
            (!down.is_empty()).then(|| down.join("; "))
        });
        let problem = problem.or_else(|| {
            let orphaned: Vec<String> = all
                .values()
                .filter(|m| m.state == State::Ready && m.told.contains_key("orphaned"))
                .map(|m| format!("{} (since {})", m.name, m.told.get("unlinked").copied().unwrap_or(now)))
                .collect();
            (!orphaned.is_empty()).then(|| {
                format!(
                    "machines whose nodes aren't linked, running and billed until they're paused: {}",
                    orphaned.join(", ")
                )
            })
        });
        let problem = problem.or_else(|| {
            let failing: Vec<String> = self
                .wakes
                .lock()
                .unwrap()
                .iter()
                .filter_map(|(k, w)| Some(format!("{k}: {}", w.last_error.as_ref()?)))
                .collect();
            (!failing.is_empty())
                .then(|| format!("machines for waiting leases can't be started: {}", failing.join("; ")))
        });
        let problem = problem.or_else(|| {
            let snaps: Vec<String> = h
                .leftovers
                .iter()
                .filter(|l| l["kind"] == "snapshot")
                .map(|l| format!("snapshot {}", l["id"].as_str().unwrap_or("?")))
                .collect();
            let all: Vec<String> = h.unknown.iter().map(|u| format!("server {u}")).chain(snaps).collect();
            (!all.is_empty()).then(|| {
                format!(
                    "billed but owned by no machine, and counted against the limits: {} (delete them at the provider or \
                     with fleetlayer-machines cleanup, or set unknown: delete)",
                    all.join(", ")
                )
            })
        });
        // Only a problem when a profile pauses idle machines.
        let idle_used = self.settings().is_ok_and(|s| s.profiles.values().any(|p| p.idle.is_some()));
        let problem = problem.or_else(|| h.events_problem.clone().filter(|_| idle_used));
        let count = |st: State| all.values().filter(|m| m.state == st).count();
        let detail = json!({"ready": count(State::Ready), "paused": count(State::Paused), "failed": count(State::Failed),
            "lastReconcile": h.last_reconcile, "unknown": h.unknown.len(), "leftovers": h.leftovers.len()});
        self.node.status(problem, detail);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recovery {
    Paused,
    Retry(State),
    Destroy { keep: bool },
}

/// An operation's hold on one machine, given back when it ends.
pub struct Claim {
    a: Arc<Authority>,
    name: String,
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.a.busy.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.name);
    }
}

fn next_step(step: &'static str, note: impl Into<String>) -> Box<dyn FnOnce(&mut Machine) + Send> {
    let note = note.into();
    Box::new(move |m: &mut Machine| {
        m.step = step.into();
        m.note(note);
    })
}

fn new_id() -> String {
    let mut b = [0u8; 6];
    let seed = format!("{}{}", Timestamp::now().as_nanosecond(), std::process::id());
    use sha2::Digest;
    let h = sha2::Sha256::digest(seed.as_bytes());
    b.copy_from_slice(&h[..6]);
    format!("m-{}", hex::encode(b))
}

fn load_or_make_seal(path: &std::path::Path) -> anyhow::Result<age::x25519::Identity> {
    use age::secrecy::ExposeSecret;
    if let Ok(text) = std::fs::read_to_string(path) {
        let line = text.lines().find(|l| l.starts_with("AGE-SECRET-KEY-")).unwrap_or_default();
        return line.trim().parse().map_err(|e| anyhow::anyhow!("{}: {e}", path.display()));
    }
    #[allow(
        deprecated,
        reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: the plugin's own key, as nodes have"
    )]
    let id = age::x25519::Identity::generate();
    store::write_atomic(path, format!("{}\n", id.to_string().expose_secret()).as_bytes())?;
    Ok(id)
}

/// The release tarball a box gets: this provisioner's own installed release (`install: self`, when the box's
/// platform is this one's), or a tarball the profile names, checked against its SHA-256.
pub async fn release_tarball(install: &Install, architecture: &str, home: &std::path::Path) -> Result<Vec<u8>, String> {
    match install {
        Install::Tarball { tarball, sha256 } => {
            let bytes = std::fs::read(tarball).map_err(|e| format!("the tarball {}: {e}", tarball.display()))?;
            use sha2::Digest;
            let got = hex::encode(sha2::Sha256::digest(&bytes));
            if !got.eq_ignore_ascii_case(sha256) {
                return Err(format!(
                    "the tarball {} doesn't match its sha256 in the profile (it's {got})",
                    tarball.display()
                ));
            }
            Ok(bytes)
        }
        Install::Word(_) => {
            let want = if architecture == "arm" { "aarch64" } else { "x86_64" };
            if std::env::consts::OS != "linux" || std::env::consts::ARCH != want {
                return Err(format!(
                    "install: self copies this machine's own Fleetlayer, but it's {} {} and the box is linux {want}: \
                     give the profile install: {{tarball, sha256}}, the release tarball for linux {want}",
                    std::env::consts::OS,
                    std::env::consts::ARCH
                ));
            }
            let lib = home.join(".local/lib/fleetlayer");
            let version = std::fs::read_to_string(lib.join("VERSION")).map_err(|_| {
                "install: self needs Fleetlayer installed by install.sh here (~/.local/lib/fleetlayer/VERSION)"
                    .to_string()
            })?;
            let version = version.trim();
            let dir = lib.join("versions").join(version);
            if !dir.join("fleetlayer-node").is_file() {
                return Err(format!("{} has no fleetlayer-node", dir.display()));
            }
            let out = tokio::process::Command::new("tar")
                .arg("-czf")
                .arg("-")
                .arg("-C")
                .arg(lib.join("versions"))
                .arg(version)
                .output()
                .await
                .map_err(|e| format!("packing the release: {e}"))?;
            if !out.status.success() {
                return Err(format!("packing the release: {}", String::from_utf8_lossy(&out.stderr)));
            }
            Ok(out.stdout)
        }
    }
}

// ---------------------------------------------------------------------- the socket

impl Authority {
    pub fn socket(&self) -> PathBuf {
        self.paths.state_dir.join("machines.sock")
    }

    pub async fn serve(self: Arc<Self>, listener: tokio::net::UnixListener) {
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let me = self.clone();
            tokio::spawn(async move { me.connection(stream).await });
        }
    }

    async fn connection(self: Arc<Self>, stream: tokio::net::UnixStream) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (r, mut w) = stream.into_split();
        let mut r = BufReader::new(r);
        let mut line = String::new();
        if r.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let me = self.clone();
        let work = tokio::spawn(async move { me.handle(&line, tx).await });
        tokio::pin!(work);
        let answer = loop {
            tokio::select! {
                Some(p) = rx.recv() => {
                    let _ = w.write_all((json!({"progress": p}).to_string() + "\n").as_bytes()).await;
                }
                res = &mut work => break res.unwrap_or_else(|e| Err(format!("internal error: {e}"))),
            }
        };
        let l = match answer {
            Ok(v) => json!({"result": v}),
            Err(e) => json!({"error": e}),
        };
        let _ = w.write_all((l.to_string() + "\n").as_bytes()).await;
    }

    /// One request: `{op, caller?, call?, args}`. The shim sets `caller` from the control plane's record of the
    /// connection and `call` from the allowed call's ID; the admin commands on this machine set neither.
    pub async fn handle(self: Arc<Self>, line: &str, progress: tokio::sync::mpsc::UnboundedSender<String>) -> Answer {
        #[derive(serde::Deserialize)]
        struct Req {
            op: String,
            caller: Option<String>,
            call: Option<String>,
            #[serde(default)]
            args: Value,
        }
        let req: Req = serde_json::from_str(line).map_err(|e| format!("unreadable request: {e}"))?;
        let a = &req.args;
        let s = |k: &str| a[k].as_str().map(str::to_string);
        let name = || s("name").ok_or_else(|| "give the machine's name".to_string());
        let wait = a["wait"].as_bool().unwrap_or(false);
        let reason = s("reason").unwrap_or_default();
        match req.op.as_str() {
            "profiles" => self.profiles().await,
            "list" => self.list().await,
            "show" => self.show(&name()?).await,
            "status" => self.status().await,
            "create" => {
                let profile = s("profile").ok_or("give the profile")?;
                let rx = self.subscribe();
                let v = self
                    .create(&profile, req.caller.as_deref(), req.call.as_deref(), &reason, s("lifetime").as_deref())
                    .await?;
                if !wait {
                    return Ok(v);
                }
                let n = v["name"].as_str().unwrap_or("").to_string();
                self.wait_for(&n, rx, &progress, &[State::Ready, State::Failed]).await
            }
            // The provisioner's own call (its `wake`), so the control plane checks and audits it as
            // `tool:machines/wake/<profile>`: anyone else is refused.
            "wake" => {
                if req.caller.as_deref() != Some(format!("-@{}", self.node_name).as_str()) {
                    return Err("wake is the provisioner's own call, made when leases wait for a machine".into());
                }
                let profile = s("profile").ok_or("give the profile")?;
                let kind = s("kind").ok_or("give the lease kind")?;
                let settings = self.settings()?;
                let p = settings.profiles.get(&profile).ok_or_else(|| format!("no profile {profile}"))?;
                if p.wake.is_none() {
                    return Err(format!(
                        "profile {profile} has no wake: machines are started for leases only where it asks"
                    ));
                }
                let n = p
                    .number_for_kind(&kind)
                    .ok_or_else(|| format!("{kind} isn't one of profile {profile}'s lease kinds"))?;
                self.create_as(&profile, Some(n), None, req.call.as_deref(), &reason, None).await
            }
            "resume" => {
                let n = name()?;
                let rx = self.subscribe();
                let v = self
                    .resume(&n, req.caller.as_deref(), req.call.as_deref(), &reason, s("lifetime").as_deref())
                    .await?;
                if !wait {
                    return Ok(v);
                }
                self.wait_for(&n, rx, &progress, &[State::Ready, State::Failed]).await
            }
            // `pause-force` is a tool of its own so the policy can ask for it apart: only it, or the admin here,
            // pauses over sessions or leftover secrets.
            "pause" | "pause-force" => {
                let n = name()?;
                let rx = self.subscribe();
                let forced = req.op == "pause-force" || req.caller.is_none();
                let force = forced && (req.op == "pause-force" || a["force"].as_bool().unwrap_or(false));
                let leftovers = forced && a["acceptLeftoverSecrets"].as_bool().unwrap_or(false);
                let why = if reason.is_empty() {
                    format!("asked by {}", req.caller.as_deref().unwrap_or("its admin"))
                } else {
                    reason
                };
                let v = self.pause(&n, force, leftovers, &why).await?;
                if !wait {
                    return Ok(v);
                }
                self.wait_for(&n, rx, &progress, &[State::Paused, State::Failed, State::Ready]).await
            }
            "extend" => self.extend(&name()?, &s("for").ok_or("give how long: for")?).await,
            "destroy" => {
                let n = name()?;
                let rx = self.subscribe();
                let v = self
                    .destroy(&n, a["keepSnapshot"].as_bool().unwrap_or(false), a["force"].as_bool().unwrap_or(false))
                    .await?;
                if !wait {
                    return Ok(v);
                }
                self.wait_for(&n, rx, &progress, &[State::Failed]).await
            }
            "cleanup" => {
                if req.caller.is_some() {
                    return Err("cleanup is for the provisioner's admin, on its machine".into());
                }
                let snaps: Vec<String> = a["snapshots"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect();
                self.cleanup(&snaps).await
            }
            "reconcile" => {
                let st = self.settings()?;
                self.reconcile(&st).await;
                self.list().await
            }
            other => Err(format!("no operation {other}")),
        }
    }

    /// Pass on a machine's progress lines until it reaches one of `until` (or is gone: destroyed). Its record, or
    /// `{name, state: destroyed}`.
    async fn wait_for(
        &self,
        name: &str,
        mut rx: broadcast::Receiver<(String, String)>,
        progress: &tokio::sync::mpsc::UnboundedSender<String>,
        until: &[State],
    ) -> Answer {
        let s = self.settings()?;
        loop {
            match self.get(name).await {
                None => return Ok(json!({"name": name, "state": "destroyed"})),
                Some(m) if until.contains(&m.state) && !self.is_busy(name) => {
                    let v = self.show_one(&m, &s);
                    return if m.state == State::Failed {
                        Err(m.problem.unwrap_or_else(|| format!("{name} failed")))
                    } else {
                        Ok(v)
                    };
                }
                Some(_) => {}
            }
            match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                Ok(Ok((n, line))) if n == name => {
                    if progress.send(line).is_err() {
                        // The caller went away; the machine carries on.
                        return Ok(json!({"name": name}));
                    }
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => return Err("the provisioner is stopping".into()),
                _ => {}
            }
        }
    }
}
