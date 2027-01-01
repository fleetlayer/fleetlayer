//! fleetlayer-scheduler: sends a message to an agent session on a schedule (every few hours, on a cron expression,
//! or once at a moment), as itself through the node, so the access policy decides who it may reach
//! (`docs/plugins/scheduler.md`).
//!
//! Run with no arguments, it's a node plugin. Its config section in `node.yaml` (all optional):
//! - `settings`: the settings file with the entries (default `~/.config/fleetlayer/scheduler.yaml`).
//! - `state_dir`: where it keeps what fired when (default `~/.local/state/fleetlayer/scheduler`).
//! - `tz`: the time zone for cron entries without one (default the machine's).
//!
//! Commands: `list` (each entry, its next fire and its last result), `fire <name>` (send one now, to test it),
//! `check [file]` (read a settings file and its drop-ins and say what they would do), and `add` / `remove` (an entry
//! of its own in the drop-in folder, `scheduler.d/`, which config management that owns scheduler.yaml leaves alone).

mod engine;
mod runner;
mod schedule;
mod settings;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use clap::{Parser, Subcommand};
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{self, MessageSend, NodeMeta, PluginMeta, PluginStatusReport, Roles, meta_key};
use fleetlayer_protocol::rpc::RpcError;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::engine::{State, round};
use crate::runner::{FireRequest, Paths, Runner};

/// How long a send may take before its outcome is "no answer".
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Parser, Debug)]
#[command(name = "fleetlayer-scheduler", version = fleetlayer_protocol::build::VERSION_LINE, about = "Send messages to agent sessions on a schedule")]
struct Args {
    /// The scheduler's state directory (default ~/.local/state/fleetlayer/scheduler).
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Each entry: where it sends, when it fires next, and how its last fire went.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Send an entry's message now, to test it. Its schedule doesn't change.
    Fire { name: String },
    /// Read a settings file (default: the plugin's, ~/.config/fleetlayer/scheduler.yaml) and its drop-ins, and
    /// print each entry's next fires.
    Check { file: Option<PathBuf> },
    /// Add an entry in a file of its own in the drop-in folder (scheduler.d/ beside the settings file). A one-off
    /// (--at) removes its file once it has fired.
    Add {
        /// Unique across every file; the message names it.
        #[arg(long)]
        name: String,
        /// The session: <tab>@<node>.
        #[arg(long)]
        to: String,
        /// The message (- reads it from stdin).
        #[arg(long)]
        text: String,
        /// An interval: 90m, 3h, 1d.
        #[arg(long, conflicts_with_all = ["cron", "at"])]
        every: Option<String>,
        /// Five cron fields, read in --tz.
        #[arg(long, conflicts_with = "at")]
        cron: Option<String>,
        /// One moment: 2026-11-28T15:00:00Z, or 2026-11-28 15:00 with --tz.
        #[arg(long)]
        at: Option<String>,
        /// The time zone for --cron or a civil --at (Europe/London).
        #[arg(long)]
        tz: Option<String>,
        /// Drop a fire while the session waits on a person, instead of trying every minute.
        #[arg(long)]
        skip_if_busy: bool,
        /// Send nothing for fires missed while the machine was off.
        #[arg(long)]
        no_catch_up: bool,
        /// Write the entry even when no scheduler plugin is running for this user on this node (it fires once one
        /// starts).
        #[arg(long)]
        force: bool,
    },
    /// Remove an entry added with `add` (its drop-in file). Entries in scheduler.yaml are changed there.
    Remove { name: String },
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    settings: Option<PathBuf>,
    state_dir: Option<PathBuf>,
    tz: Option<String>,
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
    home.join(".config/fleetlayer/scheduler.yaml")
}

fn default_state_dir(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/scheduler")
}

#[derive(Default)]
struct Plugin {
    started: Mutex<bool>,
}

struct Shared(Arc<Plugin>);

struct ToNode(Peer);

#[async_trait]
impl runner::Node for ToNode {
    async fn send(&self, name: &str, to: &str, text: &str) -> Result<Value, RpcError> {
        let m = MessageSend {
            to: to.to_string(),
            text: text.to_string(),
            untrusted: false,
            subkind: Some("scheduled".into()),
            // A session waiting on its person doesn't get a fire: it's logged as missed, and the next one tries again.
            refuse_if_blocked: true,
            repeat_key: Some(format!("scheduler:{name}")),
            delivery_id: None,
        };
        self.0.request_within(ext::method::MESSAGE_SEND, &m, SEND_TIMEOUT).await
    }

    fn status(&self, problem: Option<String>, detail: Value) {
        self.0.notify(ext::method::PLUGIN_STATUS, &PluginStatusReport { problem, detail });
    }
}

#[async_trait]
impl Handler for Shared {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-scheduler runs under a Fleetlayer node"))?;
                let home = PathBuf::from(&node.home);
                let config: Config = serde_json::from_value(node.config.clone()).map_err(RpcError::invalid_params)?;
                let tz = match &config.tz {
                    Some(name) => TimeZone::get(name).map_err(|_| RpcError::invalid_params(format!("tz: '{name}'")))?,
                    None => TimeZone::system(),
                };
                let paths = Paths {
                    settings: config.settings.map_or_else(|| default_settings(&home), |p| expand(&home, p)),
                    state_dir: config.state_dir.map_or_else(|| default_state_dir(&home), |p| expand(&home, p)),
                };
                let runner = Runner::open(paths, tz).map_err(RpcError::internal)?;
                let mut started = self.0.started.lock().await;
                if !*started {
                    *started = true;
                    let peer2 = peer.clone();
                    tokio::spawn(async move {
                        // Start once the node has had our answer.
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        let closed = peer2.clone();
                        runner::run(Arc::new(runner), Arc::new(ToNode(peer2)), move || closed.is_closed()).await;
                    });
                }
                let meta = PluginMeta::new(Roles::default());
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-scheduler".into(),
                        title: Some("Scheduler".into()),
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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let home = home();
    let state_dir = args.state_dir.clone().map_or_else(|| default_state_dir(&home), |p| expand(&home, p));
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
        Some(Command::List { json }) => list(&state_dir, &home, json),
        Some(Command::Fire { name }) => fire(&state_dir, &name).await,
        Some(Command::Check { file }) => check(&file.unwrap_or_else(|| settings_file(&state_dir, &home))),
        Some(Command::Add { name, to, text, every, cron, at, tz, skip_if_busy, no_catch_up, force }) => {
            let text = if text == "-" { std::io::read_to_string(std::io::stdin())? } else { text };
            let mut entry = serde_json::Map::new();
            entry.insert("name".into(), json!(name));
            entry.insert("to".into(), json!(to));
            for (k, v) in [("every", every), ("cron", cron), ("at", at), ("tz", tz)] {
                if let Some(v) = v {
                    entry.insert(k.into(), json!(v));
                }
            }
            if skip_if_busy {
                entry.insert("if_busy".into(), json!("skip"));
            }
            if no_catch_up {
                entry.insert("catch_up".into(), json!(false));
            }
            if let Some(who) = caller_address() {
                entry.insert("added_by".into(), json!(who));
            }
            entry.insert("text".into(), json!(text));
            let not_running = if force {
                None
            } else {
                not_running(&state_dir, Timestamp::now()).map(|why| format!("{why}{}", elsewhere(&fleet_readings())))
            };
            add(&settings_file(&state_dir, &home), &Value::Object(entry), not_running)
        }
        Some(Command::Remove { name }) => remove(&settings_file(&state_dir, &home), &state_dir, &name),
    }
}

/// The settings file the plugin reads (it records it in its state), else the default.
fn settings_file(state_dir: &Path, home: &Path) -> PathBuf {
    read_state(state_dir).ok().and_then(|s| s.settings_file).map_or_else(|| default_settings(home), PathBuf::from)
}

/// Every entry of the settings file and its drop-ins, as the plugin merges them, with the problems it would report.
fn read_all(file: &Path, tz: &TimeZone) -> (settings::Settings, Vec<String>) {
    let mut problems = vec![];
    let main = match std::fs::read_to_string(file) {
        Ok(t) => settings::parse(&t, tz).unwrap_or_else(|e| {
            problems.push(format!("{}:\n{e}", file.display()));
            settings::Settings::default()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => settings::Settings::default(),
        Err(e) => {
            problems.push(format!("{}: {e}", file.display()));
            settings::Settings::default()
        }
    };
    let mut dropins = std::collections::BTreeMap::new();
    for (path, text) in settings::read_dropins(&settings::dropin_dir(file)) {
        match text.and_then(|t| settings::parse_dropin(&t, &path, tz)) {
            Ok(list) => {
                dropins.insert(path, list);
            }
            Err(e) => problems.push(format!("{}:\n{e}", path.display())),
        }
    }
    let (merged, clashes) = settings::merge(&main, &dropins);
    problems.extend(clashes);
    (merged, problems)
}

/// Who runs `add`: the session's `<tab>@<node>` as `fleetlayer me` knows it (from the caller's environment), or
/// `<user>@<host>` for a shell outside any session.
fn caller_address() -> Option<String> {
    let out =
        std::process::Command::new("fleetlayer").args(["me", "--json"]).stderr(std::process::Stdio::null()).output();
    let me: Option<Value> =
        out.ok().filter(|o| o.status.success()).and_then(|o| serde_json::from_slice(&o.stdout).ok());
    if let Some(a) = me.as_ref().and_then(|m| m["address"].as_str()).filter(|a| !a.is_empty()) {
        return Some(a.to_string());
    }
    let user = std::env::var("USER").ok()?;
    let host = std::fs::read_to_string("/etc/hostname").ok().map(|h| h.trim().to_string()).filter(|h| !h.is_empty());
    Some(format!("{user}@{}", host.unwrap_or_else(|| "this machine".into())))
}

/// A file name for an entry: its name in lower case, letters and digits, hyphens between.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').chars().take(60).collect::<String>();
    if out.is_empty() { "entry".into() } else { out }
}

/// How to turn the plugin on, for a refusal or a list with nothing reading its entries.
const ENABLE: &str = "enable it in node.yaml's plugins (`name: scheduler`, `command: fleetlayer-scheduler`, `grants: \
                      [message.send]`; see the fleetlayer-scheduler skill)";

/// A scheduler plugin saves its state every few seconds: this long without a save, it isn't running.
const STALE_SECS: i64 = 120;

/// Why no scheduler plugin will read new entries for this user here (none ever ran, or it stopped saving its state),
/// or None when one is running.
fn not_running(state_dir: &Path, now: Timestamp) -> Option<String> {
    match read_state(state_dir) {
        Err(_) => Some(format!(
            "no scheduler plugin has run on this node as this user yet (no {})",
            state_dir.join("state.json").display()
        )),
        Ok(s) => match s.updated_at {
            Some(at) if now.duration_since(at).as_secs() <= STALE_SECS => None,
            Some(at) => Some(format!("the scheduler plugin last saved its state at {}: it isn't running", round(at))),
            None => Some("the scheduler plugin hasn't saved its state yet".into()),
        },
    }
}

/// Every node's `node.status` reading this node may read, from `fleetlayer readings`: Null when that fails.
fn fleet_readings() -> Value {
    let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("fleetlayer")));
    let bin = beside.filter(|p| p.exists()).unwrap_or_else(|| PathBuf::from("fleetlayer"));
    std::process::Command::new(bin)
        .args(["readings", "node.status", "--json"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or(Value::Null)
}

/// For a refusal: the nodes whose scheduler plugin is running, from their `node.status` readings, and that an entry
/// there reaches sessions anywhere. Empty when none is known.
fn elsewhere(readings: &Value) -> String {
    let nodes: Vec<&str> =
        readings
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| {
                r["data"]["plugins"].as_array().into_iter().flatten().any(|p| {
                    p["name"] == "scheduler" && p["enabled"].as_bool() != Some(false) && p["state"] == "running"
                })
            })
            .filter_map(|r| r["key"].as_str())
            .collect();
    if nodes.is_empty() {
        return String::new();
    }
    let (s, verb) = if nodes.len() == 1 { ("", "runs") } else { ("s", "run") };
    format!(
        ". A scheduler plugin {verb} on node{s} {}: add the entry there (from a session on {}), and it still messages \
         sessions on any node",
        nodes.join(", "),
        if nodes.len() == 1 { "it" } else { "one of them" }
    )
}

/// Write `entry` in a drop-in of its own. Refused when `not_running` says why nothing would read it (None after
/// `--force`, or with the plugin running).
fn add(file: &Path, entry: &Value, not_running: Option<String>) -> anyhow::Result<()> {
    let tz = TimeZone::system();
    let yaml = yaml_serde::to_string(entry)?;
    let dir = settings::dropin_dir(file);
    let name = entry["name"].as_str().unwrap_or_default().trim().to_string();
    let mut path = dir.join(format!("{}.yaml", slug(&name)));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{}-{n}.yaml", slug(&name)));
        n += 1;
    }
    let parsed = settings::parse_dropin(&yaml, &path, &tz).map_err(|e| anyhow::anyhow!("{e}"))?;
    let (all, _) = read_all(file, &tz);
    if let Some(other) = all.entries.iter().find(|e| e.name == name) {
        let at = other.file.as_deref().unwrap_or(file);
        anyhow::bail!("an entry named '{name}' is already in {}: choose another name", at.display());
    }
    let now = Timestamp::now();
    if parsed.iter().any(|e| e.schedule.next_after(now, now).is_none()) {
        anyhow::bail!("--at is already past: it would never fire");
    }
    if let Some(why) = not_running {
        anyhow::bail!(
            "{why}, so nothing would send '{name}'. To run it, {ENABLE}; or add --force to write the entry anyway"
        );
    }
    std::fs::create_dir_all(&dir)?;
    runner::write_atomic(&path, yaml.as_bytes())?;
    println!("Added '{name}' in {}: the scheduler reads it within a few seconds.", path.display());
    for e in &parsed {
        println!("  when:  {}", e.schedule.describe());
        if let Some(t) = e.schedule.next_after(now, now) {
            println!("  next:  {}", round(t));
        }
    }
    Ok(())
}

fn remove(file: &Path, state_dir: &Path, name: &str) -> anyhow::Result<()> {
    let (all, _) = read_all(file, &TimeZone::system());
    let Some(e) = all.entries.iter().find(|e| e.name == name) else {
        let names: Vec<&str> = all.entries.iter().map(|e| e.name.as_str()).collect();
        anyhow::bail!("no entry is named '{name}' (entries: {names:?})");
    };
    let Some(path) = &e.file else {
        anyhow::bail!(
            "'{name}' is in {}, not a drop-in: change it there (or ask whoever manages that file)",
            file.display()
        );
    };
    let text = std::fs::read_to_string(path)?;
    let others = settings::parse_dropin(&text, path, &TimeZone::system()).map(|l| l.len()).unwrap_or(1);
    if others > 1 {
        anyhow::bail!("{} holds {others} entries: remove '{name}' from it by hand", path.display());
    }
    std::fs::remove_file(path)?;
    // Its state goes too, so the same name added again starts clean (sc-13364). The plugin takes the request on its
    // next round; with no plugin running there's no state to keep.
    if state_dir.join("state.json").exists() {
        let id = format!("{}-{}", Timestamp::now().as_nanosecond(), std::process::id());
        let dir = state_dir.join("fire");
        std::fs::create_dir_all(&dir)?;
        let req = serde_json::to_vec(&FireRequest { id: id.clone(), name: name.to_string(), forget: true })?;
        runner::write_atomic(&dir.join(format!("{id}.json")), &req)?;
    }
    println!("Removed '{name}' ({}).", path.display());
    Ok(())
}

fn read_state(state_dir: &Path) -> anyhow::Result<State> {
    let path = state_dir.join("state.json");
    let bytes = std::fs::read(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => anyhow::anyhow!(
            "no scheduler plugin has run on this node as this user yet (no {}): {ENABLE}",
            path.display()
        ),
        _ => anyhow::anyhow!("{}: {e}", path.display()),
    })?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn list(state_dir: &Path, home: &Path, as_json: bool) -> anyhow::Result<()> {
    let now = Timestamp::now();
    let Ok(state) = read_state(state_dir) else {
        if as_json {
            read_state(state_dir)?;
        }
        // Nothing has run: say so, and what's waiting in the settings file and drop-ins.
        let file = settings_file(state_dir, home);
        let (all, _) = read_all(&file, &TimeZone::system());
        println!("{}.", not_running(state_dir, now).unwrap_or_default());
        print_unread(&all, &|_| true);
        if !all.entries.is_empty() {
            println!("\nTo run them, {ENABLE}.");
        }
        return Ok(());
    };
    if as_json {
        println!("{}", serde_json::to_string_pretty(&state)?);
        return Ok(());
    }
    if let Some(why) = not_running(state_dir, now) {
        println!("{why}.");
        let file = state.settings_file.as_deref().map_or_else(|| default_settings(home), PathBuf::from);
        let (all, _) = read_all(&file, &TimeZone::system());
        print_unread(&all, &|name| !state.entries.contains_key(name));
        println!();
    }
    if let Some(f) = &state.settings_file {
        println!("Settings: {f}");
    }
    if let Some(p) = &state.problem {
        println!("Problem: {p}");
    }
    if state.entries.is_empty() {
        println!("No entries.");
    }
    for (name, st) in &state.entries {
        println!();
        println!("{name}{}", if st.enabled { "" } else { " (off)" });
        println!("  to:    {}", st.to.as_deref().unwrap_or("?"));
        println!("  when:  {}", st.schedule.as_deref().unwrap_or("?"));
        match st.next_fire {
            Some(t) if st.pending.is_some() => println!("  next:  {} (trying again: the session was busy)", round(t)),
            Some(t) => println!("  next:  {}", round(t)),
            None => println!("  next:  none"),
        }
        if let Some(f) = &st.last_fire {
            let err = f.error.as_deref().map(|e| format!(": {e}")).unwrap_or_default();
            println!("  last:  {} {}{err}", round(f.at), f.result.words());
        }
        if st.failures > 0 {
            println!("  failed fires in a row: {}", st.failures);
        }
        if st.missed > 0 {
            println!("  fires never sent (scheduler off): {}", st.missed);
        }
    }
    Ok(())
}

/// The entries in the settings file and its drop-ins that `unread` picks: what no running scheduler has read.
fn print_unread(all: &settings::Settings, unread: &dyn Fn(&str) -> bool) {
    let waiting: Vec<_> = all.entries.iter().filter(|e| unread(&e.name)).collect();
    if waiting.is_empty() {
        return;
    }
    println!("Entries nothing has picked up (they don't fire):");
    for e in waiting {
        let file = e.file.as_deref().map(|f| format!(" ({})", f.display())).unwrap_or_default();
        println!("  {}: to {}, {}{file}", e.name, e.to, e.schedule.describe());
    }
}

async fn fire(state_dir: &Path, name: &str) -> anyhow::Result<()> {
    let state = read_state(state_dir)?;
    if !state.entries.contains_key(name) {
        let names: Vec<&String> = state.entries.keys().collect();
        anyhow::bail!("no entry is named '{name}' (entries: {names:?})");
    }
    let id = format!("{}-{}", Timestamp::now().as_nanosecond(), std::process::id());
    let dir = state_dir.join("fire");
    std::fs::create_dir_all(&dir)?;
    let req = serde_json::to_vec(&FireRequest { id: id.clone(), name: name.to_string(), forget: false })?;
    runner::write_atomic(&dir.join(format!("{id}.json")), &req)?;
    // The plugin takes requests every five seconds; a send takes up to 30.
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let Ok(state) = read_state(state_dir) else { continue };
        if let Some(r) = state.manual.iter().find(|r| r.id == id) {
            let err = r.error.as_deref().map(|e| format!(": {e}")).unwrap_or_default();
            println!("{name}: {}{err}", r.result.words());
            if matches!(r.result, engine::Outcome::Sent | engine::Outcome::Held) {
                return Ok(());
            }
            std::process::exit(1);
        }
    }
    let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
    anyhow::bail!("the scheduler didn't take the request within 40 seconds: is its plugin running on this node?")
}

fn check(file: &Path) -> anyhow::Result<()> {
    let (s, problems) = read_all(file, &TimeZone::system());
    if !problems.is_empty() {
        anyhow::bail!("{}", problems.join("\n"));
    }
    let dropins = s.entries.iter().filter(|e| e.file.is_some()).count();
    println!(
        "{}: {} entries ({dropins} from {}), alert after {} failed fires in a row",
        file.display(),
        s.entries.len(),
        settings::dropin_dir(file).display(),
        s.alert_after
    );
    let now = Timestamp::now();
    println!("{}: {} entries, alert after {} failed fires in a row", file.display(), s.entries.len(), s.alert_after);
    for e in &s.entries {
        let mut next = vec![];
        let mut t = now;
        while next.len() < 3 {
            match e.schedule.next_after(t, now) {
                Some(n) => {
                    next.push(round(n).to_string());
                    t = n;
                }
                None => break,
            }
        }
        println!();
        println!("{}{}", e.name, if e.enabled { "" } else { " (off)" });
        println!("  to:    {}", e.to);
        if let Some(f) = &e.file {
            println!("  file:  {}", f.display());
        }
        println!("  when:  {}", e.schedule.describe());
        println!("  next:  {}", if next.is_empty() { "never (in the past)".into() } else { next.join(", ") });
    }
    Ok(())
}
