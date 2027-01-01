//! What each component is made of on the machine it leaves: its settings (one file, or its block in node.yaml), its
//! state (files and folders that must arrive intact and must not already exist at the destination), content folders
//! (pages' spaces, copied only when the destination doesn't have them, since a shared or synced folder moves with the
//! share), its address and its route on the gateway.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::archive::{self, Setting};
use crate::up;
use fleetlayer_protocol::yaml_text;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Control,
    Node,
    Gateway,
    /// A plugin of the node, by its name in node.yaml.
    Plugin(String),
}

impl Kind {
    /// `hub`, `pages`, `apps`, `sign-in`... or any plugin's name in node.yaml.
    pub fn parse(s: &str) -> Kind {
        match s {
            "control" | "control-plane" => Kind::Control,
            "node" => Kind::Node,
            "gateway" => Kind::Gateway,
            "hub" | "ai-auth-hub" => Kind::Plugin("ai-auth".into()),
            "apps" => Kind::Plugin("pages".into()),
            "sign-in" | "signin" => Kind::Plugin("signin".into()),
            other => Kind::Plugin(other.strip_prefix("plugin:").unwrap_or(other).to_string()),
        }
    }

    pub fn id(&self) -> String {
        match self {
            Kind::Control => "control".into(),
            Kind::Node => "node".into(),
            Kind::Gateway => "gateway".into(),
            Kind::Plugin(n) => format!("plugin:{n}"),
        }
    }

    pub fn from_id(s: &str) -> anyhow::Result<Kind> {
        Ok(match s {
            "control" => Kind::Control,
            "node" => Kind::Node,
            "gateway" => Kind::Gateway,
            _ => Kind::Plugin(
                s.strip_prefix("plugin:").ok_or_else(|| anyhow::anyhow!("unknown component {s:?}"))?.to_string(),
            ),
        })
    }

    pub fn describe(&self) -> String {
        match self {
            Kind::Control => "the control plane".into(),
            Kind::Node => "the node".into(),
            Kind::Gateway => "the gateway".into(),
            Kind::Plugin(n) if n == "ai-auth" => "the AI auth hub (plugin ai-auth)".into(),
            Kind::Plugin(n) if n == "pages" => "pages, with its apps (plugin pages)".into(),
            Kind::Plugin(n) if n == "signin" => "sign-in (plugin signin)".into(),
            Kind::Plugin(n) => format!("plugin {n}"),
        }
    }
}

/// A route on the gateway for a plugin's web service.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub name: String,
    pub health: Option<String>,
    pub hosts: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Inspected {
    /// Files and folders that make up its state, under the home folder.
    pub state: Vec<PathBuf>,
    /// Folders copied only when the destination hasn't got them.
    pub content: Vec<PathBuf>,
    /// Its settings file and that file's text (control.yaml, gateway.yaml, node.yaml).
    pub settings_file: Option<(PathBuf, String)>,
    /// Its block in node.yaml (a plugin).
    pub plugin_block: Option<String>,
    /// The port it listens on now, when it has a fixed one.
    pub port: Option<u16>,
    /// Where it listens now, as its settings say (`listen:`), when it has a fixed port.
    pub listen: Option<String>,
    /// Whether it serves anything over the network (a plugin with a `listen:`).
    pub listens: bool,
    pub route: Option<Route>,
    pub notes: Vec<String>,
}

pub struct Here {
    pub home: PathBuf,
    pub layout: up::Layout,
}

impl Here {
    pub fn new() -> Here {
        Here { home: home(), layout: up::Layout { config: up::config_dir(), state: up::state_dir() } }
    }

    pub fn node_yaml_text(&self) -> Option<String> {
        std::fs::read_to_string(self.layout.node_yaml()).ok()
    }

    fn expand(&self, s: &str) -> PathBuf {
        match s.strip_prefix("~/") {
            Some(rest) => self.home.join(rest),
            None => PathBuf::from(s),
        }
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn yaml(text: &str) -> anyhow::Result<Value> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    Ok(yaml_serde::from_str(text)?)
}

fn port_of(listen: &str) -> Option<u16> {
    listen.rsplit_once(':').and_then(|(_, p)| p.trim_matches('"').parse().ok()).filter(|p| *p != 0)
}

/// Keys whose value names a program, not state.
const PROGRAM_KEYS: &[&str] = &["command", "program", "claude", "codex", "herdr", "rex", "socket", "node_socket"];

/// Every existing path under the home folder that a plugin's config names: its state, unless it's a program.
fn paths_in(here: &Here, v: &Value, key: &str, out: &mut Vec<(String, PathBuf)>) {
    match v {
        Value::String(s) if (s.starts_with('/') || s.starts_with("~/")) && !PROGRAM_KEYS.contains(&key) => {
            let p = here.expand(s);
            if p.starts_with(&here.home) && p != here.home && std::fs::symlink_metadata(&p).is_ok() {
                out.push((key.to_string(), p));
            }
        }
        Value::Array(a) => a.iter().for_each(|x| paths_in(here, x, key, out)),
        Value::Object(o) => o.iter().for_each(|(k, x)| paths_in(here, x, k, out)),
        _ => {}
    }
}

fn is_program(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// A plugin's own state, as each plugin declares it: the folders and files it owns (moved, then deleted here once the
/// move is done) and content folders (copied when the other machine hasn't got them, never deleted). Anything else its
/// settings name is reported, never moved: a path in a plugin's settings may well be the person's own folder
/// (`~/Downloads` for shared folders, Claude Code's transcripts), and inferring state from it would delete it.
#[derive(Debug, Default)]
struct Declared {
    dirs: Vec<String>,
    files: Vec<String>,
    content: Vec<String>,
}

fn strs(v: &Value) -> Vec<String> {
    v.as_str().map(|s| vec![s.to_string()]).unwrap_or_default()
}

fn declared(command: &str, config: &Value) -> Declared {
    let bin = Path::new(command).file_name().and_then(|n| n.to_str()).unwrap_or(command);
    let mut d = Declared::default();
    let or = |v: &Value, default: &str| v.as_str().unwrap_or(default).to_string();
    match bin {
        "fleetlayer-ai-auth" if config["role"] == "hub" => {
            d.dirs.push(or(&config["hub"]["dir"], "~/.local/state/fleetlayer/ai-auth-hub"));
            d.files.extend(strs(&config["hub"]["login_file"]));
            d.files.extend(strs(&config["hub"]["signin"]["secret_file"]));
            d.files.extend(strs(&config["tokens_file"]));
            // A hub without a `hub:` folder keeps its bundle signing key beside its tokens file; the key is what its
            // targets trust, so it must move with it.
            if config["hub"].is_null() {
                d.files.extend(strs(&config["tokens_file"]).into_iter().map(|f| format!("{f}.signing-key")));
            }
        }
        "fleetlayer-pages" => {
            d.files.extend(strs(&config["login_file"]));
            d.files.extend(strs(&config["signin"]["secret_file"]));
            // Every page's history, page chats (their history and the delegate token they speak with) and shared
            // pages' links.
            d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/pages"));
            d.files.extend(strs(&config["control"]["token_file"]));
            for s in config["spaces"].as_object().into_iter().flat_map(|o| o.values()) {
                d.content.extend(strs(&s["dir"]));
                d.content.extend(strs(&s["apps"]));
            }
        }
        "fleetlayer-signin" => {
            d.dirs.extend(strs(&config["dir"]));
            d.files.extend(strs(&config["token_file"]));
            for c in config["clients"].as_array().into_iter().flatten() {
                d.files.extend(strs(&c["secret_file"]));
            }
            for u in config["upstreams"].as_array().into_iter().flatten() {
                d.files.extend(strs(&u["client_secret_file"]));
                d.files.extend(strs(&u["service_account_file"]));
            }
        }
        "fleetlayer-scheduler" => {
            let settings = or(&config["settings"], "~/.config/fleetlayer/scheduler.yaml");
            // Its drop-in folder beside the settings file (`scheduler.d` for `scheduler.yaml`): entries agents added.
            let stem = settings.rsplit_once('.').map_or(settings.as_str(), |(stem, _)| stem);
            d.dirs.push(format!("{stem}.d"));
            d.files.push(settings);
            d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/scheduler"));
        }
        "fleetlayer-leases" => {
            d.files.push(or(&config["settings"], "~/.config/fleetlayer/leases.yaml"));
            d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/leases"));
        }
        // Its settings and when each account was last read; the credentials files are the 1Password plugin's to
        // deliver again.
        "fleetlayer-spend" => {
            d.files.push(or(&config["settings"], "~/.config/fleetlayer/spend.yaml"));
            d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/spend"));
        }
        // Only the hourly history its forecasts come from.
        "fleetlayer-capacity" => d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/capacity")),
        "fleetlayer-presence" => {
            d.files.push(or(&config["settings"], "~/.config/fleetlayer/presence.yaml"));
            d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/presence"));
        }
        // Its questions and the answers still to send.
        "fleetlayer-questions" => d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/questions")),
        "fleetlayer-summaries" => {
            d.dirs.push(or(&config["dir"], "~/.local/share/fleetlayer/summaries"));
            d.dirs.push("~/.local/state/fleetlayer/summaries".into());
        }
        "fleetlayer-cookies" => d.dirs.push("~/.local/state/fleetlayer/cookies".into()),
        "fleetlayer-matrix" => {
            // Its signed-in device and encryption keys: a new device would lose every room key it holds.
            d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/matrix"));
            d.files.extend(strs(&config["password_file"]));
        }
        "fleetlayer-slack" => {
            // Its queues and position: what's waiting to reach Fleetlayer, and where to read back from after a gap.
            d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/slack"));
            d.files.extend(strs(&config["bot_token_file"]));
            d.files.extend(strs(&config["app_token_file"]));
        }
        "fleetlayer-1password" => {
            d.dirs.push("~/.local/state/fleetlayer/1password".into());
            for f in config["source"]["token_files"].as_array().into_iter().flatten() {
                d.files.extend(strs(f));
            }
        }
        "fleetlayer-egress" => {
            d.files.push(or(&config["settings"], "~/.config/fleetlayer/egress.yaml"));
            d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/egress"));
        }
        "fleetlayer-dashboard" => {
            d.files.extend(strs(&config["login_file"]));
            d.files.extend(strs(&config["control"]["token_file"]));
            d.files.extend(strs(&config["signin"]["secret_file"]));
            // Who's signed in, so a move signs nobody out.
            d.dirs.push(or(&config["state_dir"], "~/.local/state/fleetlayer/dashboard"));
        }
        // No state of their own: shared-folders and file-sync serve folders that stay where they are, herdr-fleet's
        // folder holds only a socket and a link it makes again, summaries and the session managers keep theirs above
        // or in their harness's own files.
        _ => {}
    }
    d
}

/// A folder may be a component's own state only if it isn't the home folder, nor holds Fleetlayer's settings or the
/// state of every component: deleting it after the move must remove that component and nothing else.
fn check_own_folder(here: &Here, p: &Path, what: &str) -> anyhow::Result<()> {
    let holds_others = [here.layout.config.as_path(), here.layout.state.as_path(), here.home.as_path()]
        .iter()
        .any(|shared| shared.starts_with(p));
    anyhow::ensure!(
        !holds_others && p.starts_with(&here.home),
        "{what} is {}, which holds more than its own state: give it a folder of its own (under ~/.local/state/fleetlayer/) before moving it, so nothing else is copied or deleted",
        p.display()
    );
    Ok(())
}

/// The route a plugin's service had, when the node can't say (it isn't running).
fn default_route(plugin: &str, config: &Value) -> Option<Route> {
    let name = match plugin {
        "ai-auth" => config["hub"]["service"].as_str().unwrap_or("ai-auth-hub").to_string(),
        "pages" | "signin" => plugin.to_string(),
        _ => return None,
    };
    let hosts = match (plugin, config["apps_domain"].as_str()) {
        ("pages", Some(d)) => d.strip_suffix(".localhost").map(|a| vec![format!("*--*.{a}")]).unwrap_or_default(),
        _ => vec![],
    };
    Some(Route { name, health: Some("/healthz".into()), hosts })
}

/// URL settings that point at this machine's loopback (`listen:` aside: that's rewritten).
fn loopback_urls(v: &Value, key: &str, out: &mut Vec<(String, String)>) {
    match v {
        Value::String(s) if s.contains("://127.0.0.1") || s.contains("://localhost") || s.contains("://[::1]") => {
            out.push((key.to_string(), s.clone()))
        }
        Value::Array(a) => a.iter().for_each(|x| loopback_urls(x, key, out)),
        Value::Object(o) => o.iter().for_each(|(k, x)| loopback_urls(x, k, out)),
        _ => {}
    }
}

pub fn default_port(plugin: &str) -> Option<u16> {
    match plugin {
        "signin" => Some(7650),
        "ai-auth" => Some(7660),
        "pages" => Some(7670),
        _ => None,
    }
}

fn plugin_config(node_yaml: &Value, name: &str) -> Option<Value> {
    node_yaml["plugins"].as_array()?.iter().find(|p| p["name"] == name).cloned()
}

pub fn inspect_plugin(here: &Here, name: &str, announced: &[Value]) -> anyhow::Result<Inspected> {
    let text = here
        .node_yaml_text()
        .ok_or_else(|| anyhow::anyhow!("there's no node.yaml here ({})", here.layout.node_yaml().display()))?;
    let v = yaml(&text)?;
    let plugin = plugin_config(&v, name).ok_or_else(|| {
        anyhow::anyhow!(
            "no plugin called {name} in {} (and it isn't control, node or gateway)",
            here.layout.node_yaml().display()
        )
    })?;
    let block = yaml_text::plugin_text(&text, name).ok_or_else(|| {
        anyhow::anyhow!(
            "the {name} plugin is in {} but not as a `- name: {name}` item under `plugins:`; move it by hand",
            here.layout.node_yaml().display()
        )
    })?;
    let config = plugin["config"].clone();
    let mut i = Inspected { plugin_block: Some(block.clone()), ..Default::default() };
    let d = declared(plugin["command"].as_str().unwrap_or(""), &config);
    for dir in &d.dirs {
        let p = here.expand(dir);
        if p.exists() {
            check_own_folder(here, &p, &format!("The {name} plugin's state folder"))?;
            i.state.push(p);
        }
    }
    for f in &d.files {
        let p = here.expand(f);
        if p.is_file() && !i.state.iter().any(|s| p.starts_with(s)) {
            i.state.push(p);
        }
    }
    for c in &d.content {
        let p = here.expand(c);
        if p.exists() {
            i.content.push(p);
        }
    }
    i.state.sort();
    i.state.dedup();
    let mut named = vec![];
    paths_in(here, &config, "", &mut named);
    for (key, p) in named {
        let ours = i.state.iter().chain(&i.content).any(|s| p.starts_with(s));
        if !ours && !is_program(&p) {
            i.notes.push(format!(
                "Its setting {key} names {}: not moved (a move carries only a plugin's own state); make sure it's there on the new machine.",
                p.display()
            ));
        }
    }
    i.listens = block.lines().any(|l| l.trim_start().starts_with("listen:"));
    let listen =
        own_listen(&config).and_then(|path| path.iter().fold(&config, |v, k| &v[*k]).as_str()).map(String::from);
    i.port = listen.as_deref().and_then(port_of);
    i.listen = listen.filter(|_| i.port.is_some());
    let mine: Vec<&Value> = announced.iter().filter(|s| s["plugin"] == name).collect();
    i.route = match mine.first() {
        Some(s) => Some(Route {
            name: s["name"].as_str().unwrap_or(name).to_string(),
            health: s["health"].as_str().map(String::from),
            hosts: s["hosts"].as_array().into_iter().flatten().filter_map(|h| h.as_str().map(String::from)).collect(),
        }),
        None => default_route(name, &config),
    };
    let mut loopback = vec![];
    loopback_urls(&config, "", &mut loopback);
    for (key, url) in loopback {
        i.notes.push(format!(
            "Its setting {key} is {url}, this machine's loopback: on the new machine that's the new machine itself. Change it there to an address it can reach, unless that service moves too."
        ));
    }
    if name == "pages" {
        i.notes.push(
            "Agents here write pages into the space folders; once pages runs elsewhere they use `fleetlayer pages push`, or the folders are shared with the new machine."
                .into(),
        );
        if block.contains("public:") {
            i.notes.push(
                "Shared pages' links keep working, but the public listener (public.listen) is left as it is: set it for the new machine and point your tunnel or proxy at it."
                    .into(),
            );
        }
    }
    if name == "signin" {
        i.notes.push(
            "Passkeys belong to its passkey domain (by default the issuer's parent domain), so they keep working on the new machine and at any address under that domain; a new issuer address still means repointing every service that signs in through it (docs/sso.md, \"Moving it\")."
                .into(),
        );
    }
    Ok(i)
}

pub fn inspect(here: &Here, kind: &Kind, announced: &[Value]) -> anyhow::Result<Inspected> {
    match kind {
        Kind::Plugin(name) => inspect_plugin(here, name, announced),
        Kind::Control => {
            let file = here.layout.control_yaml();
            let text = std::fs::read_to_string(&file).map_err(|_| {
                anyhow::anyhow!(
                    "no control plane settings at {} (`fleetlayer up` writes them: run it once on this machine first)",
                    file.display()
                )
            })?;
            let v = yaml(&text)?;
            let db = v["db"]
                .as_str()
                .map(|s| here.expand(s))
                .ok_or_else(|| anyhow::anyhow!("{} names no db", file.display()))?;
            anyhow::ensure!(db.exists(), "the control plane's database {} isn't there", db.display());
            let dir = db.parent().expect("a database file has a folder").to_path_buf();
            check_own_folder(here, &dir, "The control plane's database folder")?;
            let mut i = Inspected { settings_file: Some((file, text.clone())), listens: true, ..Default::default() };
            i.state.push(dir.clone());
            for key in ["admin_token_file", "audit_key_file"] {
                if let Some(p) = v[key].as_str().map(|s| here.expand(s))
                    && !p.starts_with(&dir)
                    && p.is_file()
                {
                    i.state.push(p);
                }
            }
            // Kept elsewhere on purpose (another disk, a git checkout): reported, never moved.
            if let Some(p) = v["audit_anchor_dir"].as_str().map(|s| here.expand(s)) {
                i.notes.push(format!(
                    "Its audit anchors ({}) aren't moved: they're kept outside the control plane on purpose. Set audit_anchor_dir to a folder on the new machine.",
                    p.display()
                ));
            }
            for p in v["policy_files"].as_array().into_iter().flatten().filter_map(|p| p.as_str()) {
                let path = p.split_once('=').filter(|(t, _)| !t.contains('/')).map_or(p, |(_, path)| path);
                i.notes.push(format!(
                    "Its policy file {path} isn't moved (it may be a git checkout): make sure it's at that path on the new machine, or change policy_files there."
                ));
            }
            i.port = v["listen"].as_str().and_then(port_of);
            i.listen = v["listen"].as_str().filter(|_| i.port.is_some()).map(String::from);
            i.route = Some(Route { name: "control".into(), health: Some("/healthz".into()), hosts: vec![] });
            Ok(i)
        }
        Kind::Gateway => {
            let file = here.layout.gateway_yaml();
            let text = std::fs::read_to_string(&file)
                .map_err(|_| anyhow::anyhow!("no gateway here ({} isn't there)", file.display()))?;
            let v = yaml(&text)?;
            let state = v["state_dir"]
                .as_str()
                .map(|s| here.expand(s))
                .unwrap_or_else(|| here.home.join(".local/state/fleetlayer/gateway"));
            let mut i = Inspected { settings_file: Some((file, text)), listens: true, ..Default::default() };
            if state.exists() {
                check_own_folder(here, &state, "The gateway's state folder")?;
                i.state.push(state);
            }
            i.port = v["listen"].as_str().and_then(port_of).or(Some(7680));
            i.listen =
                Some(v["listen"].as_str().filter(|l| port_of(l).is_some()).unwrap_or("127.0.0.1:7680").to_string());
            for (name, s) in v["services"].as_object().into_iter().flatten() {
                if s["url"].as_str().is_some_and(|u| u.contains("://127.0.0.1") || u.contains("://localhost")) {
                    i.notes.push(format!(
                        "gateway.yaml routes {name} to this machine's loopback ({}); there it would reach the new machine's own: change it to an address the new machine can reach.",
                        s["url"].as_str().unwrap_or("")
                    ));
                }
            }
            Ok(i)
        }
        Kind::Node => {
            let file = here.layout.node_yaml();
            let text = std::fs::read_to_string(&file)
                .map_err(|_| anyhow::anyhow!("no node here ({} isn't there)", file.display()))?;
            let v = yaml(&text)?;
            let mut i = Inspected { settings_file: Some((file, text)), ..Default::default() };
            let key = here.layout.config.join("node-key");
            anyhow::ensure!(key.exists(), "this node has no key yet ({}); start it once first", key.display());
            i.state.push(key);
            // Its post-quantum key moves with it too: a node makes one when it starts.
            let pq = here.layout.config.join("node-pq-key");
            anyhow::ensure!(
                pq.exists(),
                "this node has no post-quantum key yet ({}); start it once first",
                pq.display()
            );
            i.state.push(pq);
            // And its sign key (its workload identity and its audit statements), which the control plane pins.
            let sign = here.layout.config.join("node-sign-key");
            if sign.exists() {
                i.state.push(sign);
            }
            if let Some(t) = v["control"]["token_file"].as_str().map(|s| here.expand(s)).filter(|p| p.exists()) {
                i.state.push(t);
            }
            let st = here.home.join(".local/state/fleetlayer");
            // `audit`: its last seq, the audit log's pinned key and its receipts.
            for f in ["known-keys.json", "applied.json", "tools", "audit"] {
                if st.join(f).exists() {
                    i.state.push(st.join(f));
                }
            }
            for p in v["plugins"].as_array().into_iter().flatten() {
                let Some(name) = p["name"].as_str() else { continue };
                if p["enabled"] == false {
                    continue;
                }
                if let Ok(pi) = inspect_plugin(here, name, announced) {
                    i.state.extend(pi.state);
                    i.content.extend(pi.content);
                }
            }
            i.state.sort();
            i.state.dedup();
            if let Some(url) = v["control"]["url"].as_str()
                && (url.contains("://127.0.0.1") || url.contains("://localhost") || url.contains("://[::1]"))
            {
                i.notes.push(format!(
                    "This node links to a control plane on this machine's loopback ({url}): move the control plane first (`fleetlayer move control …`), or set control.url on the new machine."
                ));
            }
            for p in v["plugins"].as_array().into_iter().flatten() {
                for key in ["program", "claude"] {
                    if let Some(prog) = p["config"][key].as_str() {
                        i.notes.push(format!(
                            "Plugin {} runs {prog}: it must be at that path on the new machine too.",
                            p["name"].as_str().unwrap_or("?")
                        ));
                    }
                }
            }
            Ok(i)
        }
    }
}

/// Every file under the given files and folders (folders walked; symbolic links, sockets and the like left out, each
/// with a note).
pub fn files_under(paths: &[PathBuf], notes: &mut Vec<String>) -> anyhow::Result<Vec<PathBuf>> {
    let mut out = vec![];
    for p in paths {
        walk(p, &mut out, notes)?;
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn walk(p: &Path, out: &mut Vec<PathBuf>, notes: &mut Vec<String>) -> anyhow::Result<()> {
    // Something still running can remove a file between listing and reading it (a temporary file renamed into
    // place): it's simply not there.
    let meta = match std::fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if meta.is_symlink() {
        notes.push(format!("Left out {} (a symbolic link).", p.display()));
    } else if meta.is_dir() {
        let Ok(entries) = std::fs::read_dir(p) else { return Ok(()) };
        for e in entries {
            walk(&e?.path(), out, notes)?;
        }
    } else if meta.is_file() {
        // The control plane's moved-to stays behind; temporary files from an atomic write aren't state.
        if name != super::settings_moved_to() && !(name.starts_with('.') && name.ends_with(".tmp")) {
            out.push(p.to_path_buf());
        }
    } else {
        notes.push(format!("Left out {} (not a regular file).", p.display()));
    }
    Ok(())
}

/// A path under `from` as it will be under `to`, as text: settings name absolute paths.
pub fn rehome(text: &str, from: &Path, to: &Path) -> String {
    let (f, t) = (format!("{}/", from.display()), format!("{}/", to.display()));
    if f == t { text.to_string() } else { text.replace(&f, &t) }
}

/// Paths relative to the home folder.
pub fn rel(home: &Path, p: &Path) -> anyhow::Result<String> {
    Ok(p.strip_prefix(home)
        .map_err(|_| {
            anyhow::anyhow!(
                "{} isn't under the home folder {}, so it can't be placed on the other machine",
                p.display(),
                home.display()
            )
        })?
        .display()
        .to_string())
}

/// The settings the destination writes, rewritten for its home and its address.
pub fn settings_for(
    kind: &Kind,
    i: &Inspected,
    here: &Here,
    dest_home: &Path,
    listen: Option<&str>,
    node_name: Option<&str>,
) -> anyhow::Result<Vec<Setting>> {
    let mut out = vec![];
    if let Some((file, text)) = &i.settings_file {
        let mut text = rehome(text, &here.home, dest_home);
        match kind {
            Kind::Control => {
                let l = listen.expect("the control plane listens");
                text = yaml_text::set_top(&text, "listen", l);
                if let Some((host, port)) = l.rsplit_once(':')
                    && let Ok(port) = port.parse::<u16>()
                {
                    text = yaml_text::set_top(&text, "hooks_listen", &format!("{host}:{}", port.saturating_add(1)));
                }
            }
            Kind::Gateway => text = yaml_text::set_top(&text, "listen", listen.expect("the gateway listens")),
            Kind::Node => {
                if let Some(n) = node_name {
                    text = yaml_text::set_top(&text, "name", n);
                }
            }
            Kind::Plugin(_) => {}
        }
        out.push(Setting::File { path: rel(&here.home, file)?, text });
    }
    if let (Kind::Plugin(name), Some(block)) = (kind, &i.plugin_block) {
        let mut text = rehome(block, &here.home, dest_home);
        if let Some(l) = listen {
            text = set_listen(&text, l);
        }
        out.push(Setting::Plugin { name: name.clone(), text });
    }
    Ok(out)
}

/// Where a plugin's own listener is in its config: `listen` at the top, or the AI auth hub's `hub: listen:`. Any
/// other nested `listen` (pages' `public: listen:`) is another listener, and a move leaves it as it is (sc-12908).
fn own_listen(config: &Value) -> Option<&'static [&'static str]> {
    [&["listen"][..], &["hub", "listen"]].into_iter().find(|path| path.iter().fold(config, |v, k| &v[*k]).is_string())
}

/// The block's own `listen:` ([`own_listen`]) set to `listen`; a block with none is left as it is.
pub fn set_listen(block: &str, listen: &str) -> String {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let lines: Vec<&str> = block.lines().collect();
    // The line under `parent` that holds `key`, at the indent of parent's first key.
    let child = |parent: usize, key: &str| {
        let top = indent(lines[parent]);
        let body: Vec<usize> = (parent + 1..lines.len())
            .filter(|&i| !lines[i].trim().is_empty() && !lines[i].trim_start().starts_with('#'))
            .take_while(|&i| indent(lines[i]) > top)
            .collect();
        let at = indent(lines[*body.first()?]);
        body.into_iter().find(|&i| indent(lines[i]) == at && lines[i].trim_start().starts_with(&format!("{key}:")))
    };
    let config = lines.iter().position(|l| l.trim() == "config:");
    let target = config.and_then(|c| child(c, "listen").or_else(|| child(child(c, "hub")?, "listen")));
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if Some(i) == target {
                format!("{}listen: {}\n", &l[..indent(l)], yaml_text::quote(listen))
            } else {
                format!("{l}\n")
            }
        })
        .collect()
}

/// Manifest entries for every file.
pub fn entries(home: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<archive::FileEntry>> {
    files.iter().map(|f| archive::entry(home, f)).collect()
}

/// Entries for the files still there: for looking before it stops, while it may still change its files.
pub fn entries_now(home: &Path, files: &[PathBuf]) -> Vec<archive::FileEntry> {
    files.iter().filter_map(|f| archive::entry(home, f).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here_with(node_yaml: &str) -> (tempfile::TempDir, Here) {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_path_buf();
        let cfg = home.join(".config/fleetlayer");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("node.yaml"), node_yaml.replace("$H", &home.display().to_string())).unwrap();
        let here = Here {
            home: home.clone(),
            layout: up::Layout { config: cfg, state: home.join(".local/state/fleetlayer") },
        };
        (d, here)
    }

    #[test]
    fn folders_a_plugin_only_names_are_reported_never_moved() {
        let (_d, here) = here_with(
            "plugins:\n  - name: shared-folders\n    command: fleetlayer-shared-folders\n    config:\n      folders: [{ name: downloads, path: $H/Downloads }]\n      transcripts: $H/.claude/projects\n",
        );
        for f in ["Downloads/a.pdf", ".claude/projects/x.jsonl"] {
            let p = here.home.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "mine").unwrap();
        }
        let i = inspect_plugin(&here, "shared-folders", &[]).unwrap();
        assert!(i.state.is_empty() && i.content.is_empty(), "{:?} {:?}", i.state, i.content);
        assert!(i.notes.iter().any(|n| n.contains("Downloads") && n.contains("not moved")), "{:?}", i.notes);
    }

    /// The scheduler's drop-in folder (entries agents added) moves with its settings file (sc-8648).
    #[test]
    fn the_schedulers_drop_ins_move_with_it() {
        let (_d, here) = here_with("plugins:\n  - name: scheduler\n    command: fleetlayer-scheduler\n");
        let config = here.home.join(".config/fleetlayer");
        std::fs::create_dir_all(config.join("scheduler.d")).unwrap();
        std::fs::write(config.join("scheduler.yaml"), "entries: []\n").unwrap();
        std::fs::write(config.join("scheduler.d/nudge.yaml"), "name: nudge\n").unwrap();
        let i = inspect_plugin(&here, "scheduler", &[]).unwrap();
        assert!(i.state.contains(&config.join("scheduler.d")), "{:?}", i.state);
        assert!(i.state.contains(&config.join("scheduler.yaml")), "{:?}", i.state);
    }

    #[test]
    fn a_state_folder_that_holds_everything_is_refused() {
        let (_d, here) = here_with(
            "plugins:\n  - name: scheduler\n    command: fleetlayer-scheduler\n    config: { state_dir: $H/.local/state/fleetlayer }\n",
        );
        std::fs::create_dir_all(here.home.join(".local/state/fleetlayer")).unwrap();
        let err = inspect_plugin(&here, "scheduler", &[]).unwrap_err().to_string();
        assert!(err.contains("a folder of its own"), "{err}");
        let (_d, here) = here_with("name: a\n");
        std::fs::write(here.layout.config.join("control.yaml"), format!("db: {}/control.db\n", here.home.display()))
            .unwrap();
        std::fs::write(here.home.join("control.db"), "").unwrap();
        let err = inspect(&here, &Kind::Control, &[]).unwrap_err().to_string();
        assert!(err.contains("a folder of its own"), "{err}");
    }

    #[test]
    fn the_control_planes_policy_files_and_anchors_are_reported_not_moved() {
        let (_d, here) = here_with("name: a\n");
        let h = here.home.display().to_string();
        std::fs::create_dir_all(here.home.join(".local/state/fleetlayer/control")).unwrap();
        std::fs::write(here.home.join(".local/state/fleetlayer/control/control.db"), "").unwrap();
        std::fs::create_dir_all(here.home.join("fleet")).unwrap();
        std::fs::write(here.home.join("fleet/policy.yaml"), "version: 2\n").unwrap();
        std::fs::create_dir_all(here.home.join("anchors")).unwrap();
        std::fs::write(
            here.layout.config.join("control.yaml"),
            format!("db: {h}/.local/state/fleetlayer/control/control.db\npolicy_files: [{h}/fleet/policy.yaml]\naudit_anchor_dir: {h}/anchors\n"),
        )
        .unwrap();
        let i = inspect(&here, &Kind::Control, &[]).unwrap();
        assert_eq!(i.state, vec![here.home.join(".local/state/fleetlayer/control")]);
        assert!(i.notes.iter().any(|n| n.contains("policy.yaml")), "{:?}", i.notes);
        assert!(i.notes.iter().any(|n| n.contains("anchors")), "{:?}", i.notes);
    }

    #[test]
    fn names_people_use_find_the_component() {
        assert_eq!(Kind::parse("hub"), Kind::Plugin("ai-auth".into()));
        assert_eq!(Kind::parse("apps"), Kind::Plugin("pages".into()));
        assert_eq!(Kind::parse("sign-in"), Kind::Plugin("signin".into()));
        assert_eq!(Kind::parse("control"), Kind::Control);
        assert_eq!(Kind::parse("plugin:scheduler"), Kind::Plugin("scheduler".into()));
        for k in [Kind::Control, Kind::Node, Kind::Gateway, Kind::Plugin("pages".into())] {
            assert_eq!(Kind::from_id(&k.id()).unwrap(), k);
        }
    }

    #[test]
    fn settings_are_rehomed_and_readdressed() {
        let t =
            rehome("dir: /Users/a/.local/state/x\nother: /Users/ab/y\n", Path::new("/Users/a"), Path::new("/home/a"));
        assert_eq!(t, "dir: /home/a/.local/state/x\nother: /Users/ab/y\n");
        let b = set_listen("  - name: pages\n    config:\n      listen: 127.0.0.1:0\n      x: 1\n", "10.0.0.5:7670");
        assert_eq!(b, "  - name: pages\n    config:\n      listen: \"10.0.0.5:7670\"\n      x: 1\n");
        // sc-12908: pages' public listener comes first in its block, but the plugin's own is the top-level one.
        let pages =
            "  - name: pages\n    config:\n      public:\n        listen: 0.0.0.0:7681\n      listen: 127.0.0.1:7670\n";
        assert_eq!(
            set_listen(pages, "10.0.0.5:7670"),
            "  - name: pages\n    config:\n      public:\n        listen: 0.0.0.0:7681\n      listen: \"10.0.0.5:7670\"\n"
        );
        assert_eq!(
            set_listen("  - name: x\n    config:\n      a: 1\n", "h:1"),
            "  - name: x\n    config:\n      a: 1\n"
        );
        let hub = "  - name: ai-auth\n    config:\n      role: hub\n      hub:\n        listen: 127.0.0.1:7690\n";
        assert!(set_listen(hub, "10.0.0.5:7690").ends_with("      hub:\n        listen: \"10.0.0.5:7690\"\n"));
        let own = |y: &str| own_listen(&yaml(y).unwrap());
        assert_eq!(own("public: {listen: 0.0.0.0:1}\nlisten: 127.0.0.1:2"), Some(&["listen"][..]));
        assert_eq!(own("public: {listen: 0.0.0.0:1}"), None);
        assert_eq!(port_of("127.0.0.1:7600"), Some(7600));
        assert_eq!(port_of("127.0.0.1:0"), None);
    }

    #[test]
    fn a_plugins_state_is_what_its_config_names_but_not_its_programs() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let cfg = home.join(".config/fleetlayer");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(home.join(".local/state/fleetlayer/ai-auth-hub")).unwrap();
        std::fs::write(home.join(".local/state/fleetlayer/ai-auth-hub/store.json"), "{}").unwrap();
        std::fs::write(home.join(".local/state/fleetlayer/ai-auth-hub-login"), "k").unwrap();
        std::fs::create_dir_all(home.join("Fleetlayer/personal/pages")).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(home.join("bin/claude"), "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home.join("bin/claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let h = home.display();
        std::fs::write(
            cfg.join("node.yaml"),
            format!("name: laptop\nplugins:\n  - name: ai-auth\n    command: fleetlayer-ai-auth\n    config:\n      role: hub\n      hub:\n        claude: {h}/bin/claude\n        listen: 127.0.0.1:0\n        login_file: {h}/.local/state/fleetlayer/ai-auth-hub-login\n  - name: pages\n    command: fleetlayer-pages\n    config:\n      listen: 127.0.0.1:0\n      apps_domain: apps.localhost\n      spaces:\n        personal: {{ dir: {h}/Fleetlayer/personal/pages }}\n"),
        )
        .unwrap();
        let here = Here {
            home: home.to_path_buf(),
            layout: up::Layout { config: cfg.clone(), state: home.join(".local/state/fleetlayer") },
        };
        let hub = inspect_plugin(&here, "ai-auth", &[]).unwrap();
        assert_eq!(
            hub.state,
            vec![
                home.join(".local/state/fleetlayer/ai-auth-hub"),
                home.join(".local/state/fleetlayer/ai-auth-hub-login")
            ]
        );
        assert!(hub.listens);
        assert_eq!(hub.route.as_ref().unwrap().name, "ai-auth-hub");
        let pages = inspect_plugin(&here, "pages", &[]).unwrap();
        assert!(pages.state.is_empty(), "nothing kept yet");
        std::fs::create_dir_all(home.join(".local/state/fleetlayer/pages/history")).unwrap();
        let pages = inspect_plugin(&here, "pages", &[]).unwrap();
        assert_eq!(pages.state, vec![home.join(".local/state/fleetlayer/pages")], "pages' history moves with it");
        assert_eq!(pages.content, vec![home.join("Fleetlayer/personal/pages")]);
        assert_eq!(pages.route.unwrap().hosts, vec!["*--*.apps"]);
        assert!(inspect_plugin(&here, "nope", &[]).is_err());
    }

    #[test]
    fn matrix_1password_egress_and_the_dashboard_carry_their_state() {
        let cfg = |v: &str| serde_json::from_str::<Value>(v).unwrap();
        let d = declared("fleetlayer-matrix", &cfg(r#"{"password_file": "~/.config/fleetlayer/matrix-password"}"#));
        assert_eq!(
            (d.dirs, d.files),
            (
                vec!["~/.local/state/fleetlayer/matrix".to_string()],
                vec!["~/.config/fleetlayer/matrix-password".to_string()]
            )
        );
        let d = declared("/usr/local/bin/fleetlayer-matrix", &cfg(r#"{"state_dir": "~/m"}"#));
        assert_eq!(d.dirs, ["~/m"]);
        let d = declared(
            "fleetlayer-slack",
            &cfg(
                r#"{"bot_token_file": "~/.config/fleetlayer/slack-bot-token", "app_token_file": "~/.config/fleetlayer/slack-app-token"}"#,
            ),
        );
        assert_eq!(
            (d.dirs, d.files),
            (
                vec!["~/.local/state/fleetlayer/slack".to_string()],
                vec![
                    "~/.config/fleetlayer/slack-bot-token".to_string(),
                    "~/.config/fleetlayer/slack-app-token".to_string()
                ]
            )
        );
        let d = declared("fleetlayer-1password", &cfg(r#"{"source": {"token_files": ["~/a", "~/b"]}}"#));
        assert_eq!(
            (d.dirs, d.files),
            (vec!["~/.local/state/fleetlayer/1password".to_string()], vec!["~/a".to_string(), "~/b".to_string()])
        );
        let d = declared("fleetlayer-1password", &cfg(r#"{"receive": {}}"#));
        assert!(d.files.is_empty(), "a target holds no token");
        let d = declared("fleetlayer-egress", &cfg("{}"));
        assert_eq!(
            (d.dirs, d.files),
            (
                vec!["~/.local/state/fleetlayer/egress".to_string()],
                vec!["~/.config/fleetlayer/egress.yaml".to_string()]
            )
        );
        let d = declared(
            "fleetlayer-dashboard",
            &cfg(r#"{"control": {"token_file": "~/t"}, "signin": {"secret_file": "~/s"}}"#),
        );
        assert_eq!(d.files, ["~/t", "~/s"]);
        assert_eq!(d.dirs, ["~/.local/state/fleetlayer/dashboard"]);
    }
}
