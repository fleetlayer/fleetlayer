//! fleetlayer-node: the daemon on each machine (or each Unix user on a shared machine). It runs the plugins its config
//! enables, keeps a registry of the sessions they report, delivers messages into sessions, and serves the `fleetlayer`
//! CLI on a local socket. Linking to the control plane comes next.

mod accounts;
mod acp_host;
mod act;
mod anchoring;
mod audit;
mod browser_bridge;
mod browser_guard;
mod browser_redact;
mod browser_view;
mod browser_view_live;
mod capabilities;
mod chain_invite;
mod child_last;
mod ci_check;
mod close_check;
mod codex_panel;
mod commands;
mod config;
mod deliver;
mod drain;
mod fds;
mod folder_trust;
mod forms;
mod gate;
mod handoffs;
mod heartbeat;
mod hold;
mod hosted;
mod inbox;
mod index;
mod input;
mod instructions;
mod interview_end;
mod join;
mod keeper;
mod kept_model;
mod key_log;
mod keys;
mod last_tabs;
mod lazy;
mod link;
mod local;
mod mcp_http;
mod mcp_server;
mod mcp_skills;
mod me;
mod named_says;
mod openbao;
mod own_files;
mod pages;
mod parsers;
mod person_calls;
mod person_devices;
mod placement;
mod plane;
mod plane_limits;
mod plugins;
mod pq;
mod pr_check;
mod projects;
mod readings;
mod release_sig;
mod replies;
mod restart;
mod restart_needed;
mod say_record;
mod says;
mod scratch_dir;
mod seal_devices;
mod sealed;
mod sealed_directory;
mod sealed_names;
mod sealed_say;
mod sealed_transcripts;
mod secret_put;
mod secrets;
mod service;
mod session_rules;
mod sessions;
mod skills;
mod socket;
mod start;
mod start_model;
mod start_screen;
mod state_format;
mod switch;
mod sync;
mod terminals;
#[cfg(test)]
mod test_watchdog;
mod tls;
mod tools;
mod transcript_readers;
mod transcripts;
mod update;
mod update_source;
mod update_trial;
mod window;

use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, Subcommand};

use crate::config::NodeConfig;
use crate::plugins::PluginHandle;

#[derive(Parser)]
#[command(name = "fleetlayer-node", version = fleetlayer_protocol::build::VERSION_LINE, about = "Fleetlayer's node daemon")]
struct Cli {
    /// The config file. Default: ~/.config/fleetlayer/node.yaml, or $FLEETLAYER_CONFIG.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon (the default).
    Run,
    /// Print the config as the node reads it, defaults filled in.
    Config,
    /// Run the node as a service: a launchd agent on macOS, a systemd user service on Linux. Run it again after
    /// moving the binary or changing PATH.
    Install {
        /// Write the service file without starting it.
        #[arg(long)]
        no_start: bool,
    },
    /// Stop the service and remove its file.
    Uninstall,
    /// Let the self-update take again every build this node held after a failed trial (held.json): after fixing
    /// what made them fail. The next update check takes the newest one.
    RetryUpdates,
    /// The tool keeper: runs the shared tools' servers the node keeps for their callers, so a node restart doesn't end
    /// them. Started as a user service by `install` and by the node when a tool keeps its servers.
    #[command(hide = true)]
    Keeper,
    /// Run by Fleetlayer's Chrome opener for a shared browser: opens Playwright MCP's connect page and stays between
    /// its extension and Playwright (`browser_bridge.rs`).
    #[command(hide = true)]
    BrowserBridge {
        /// What Playwright MCP passes to the browser: its arguments, then the connect page's address. With none,
        /// they're read from standard input, one a line.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

/// Everything the node's tasks share.
pub struct Node {
    pub name: String,
    /// node.yaml's path, for the one thing the node writes there: a moved control plane's address.
    pub config_path: PathBuf,
    pub machine: String,
    pub user: String,
    pub home: PathBuf,
    pub plugins: Vec<Arc<PluginHandle>>,
    pub registry: sessions::Registry,
    pub deliveries: deliver::Deliveries,
    pub link: link::Link,
    pub typing_fallback: bool,
    /// Each harness's arguments for sessions started here (`harnesses:` in node.yaml).
    pub harnesses: std::collections::BTreeMap<String, config::HarnessConfig>,
    /// Named ways to start a session here (`presets:` in node.yaml).
    pub presets: Vec<config::PresetConfig>,
    /// `blocked_messages:` in node.yaml: refuse (default) or queue a message to a session waiting on its person.
    pub blocked_messages: config::BlockedMessages,
    /// `capacity:` in node.yaml: when this node is full (`fleetlayer_protocol::room`).
    pub capacity: fleetlayer_protocol::room::Limits,
    /// The node's own socket, for what it hands a session it starts (Codex's MCP server, which its daemon starts).
    pub socket: std::path::PathBuf,
    /// Sessions started here get Fleetlayer's own MCP tools (`mcp_server:` in node.yaml).
    pub mcp_server: bool,
    /// `role:` in node.yaml: an interviewer node runs only interviews (`crate::start::interviewer`).
    pub role: Option<config::NodeRole>,
    pub has_control: bool,
    /// The gateway's address, checked as part of the node's health.
    pub gateway: Option<String>,
    /// node.yaml's `placement:` (`crate::placement`).
    pub placement: placement::PlacementConfig,
    /// The control plane link's settings (token path expanded), for tool streams.
    pub control: Option<config::ControlConfig>,
    pub tools: Vec<tools::ToolConfig>,
    /// Commands this node runs for sessions elsewhere (`commands:` in node.yaml, `crate::commands`).
    pub commands: Vec<commands::CommandConfig>,
    /// Their runs since the node started, for the `command.runs` readings.
    pub command_runs: commands::Runs,
    /// This node's age public key (`age1…`).
    pub public_key: String,
    pub identity: age::x25519::Identity,
    /// Its post-quantum key (`age1pq1…`) and identity: secrets sealed to it carry both layers (`crate::sync`).
    pub pq_public_key: String,
    pub pq_identity: age::pq::Identity,
    pub sync: sync::Sync,
    pub opt_ins: tools::OptIns,
    /// The latest checks of the remote MCP servers this node shares.
    pub gate: gate::Health,
    /// Live connections to the tools this node shares: closed cleanly when the node stops.
    pub tool_connections: Arc<tools::Connections>,
    /// The browser connections this node serves now, for a person's phone to see (sc-9817).
    pub browser_views: Arc<browser_view::Targets>,
    pub readings: readings::Readings,
    /// Every secret delivered to this node, redacted from what leaves it (`secrets.rs`).
    pub secrets: secrets::Secrets,
    /// What installing the release's skills did at start (`fleetlayer status`).
    pub skills: skills::Report,
    /// Role windows: hooks from `windows:` in node.yaml, and the open windows (`crate::window`).
    pub windows: window::Windows,
    /// What says left in input boxes, and how says have gone (`says.rs`).
    pub says: says::Says,
    /// Sessions paused for usage and the messages held for them (`hold.rs`).
    pub holds: hold::Holds,
    /// The addresses of the tenant's outside agents (`kiwi@muse`), as the plane last sent them (sc-12802).
    pub outside_agents: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Switches under way, kept through a restart (`switch.rs`).
    pub switches: switch::Switches,
    /// The full-text index of this node's transcripts (`index.rs`).
    pub transcript_index: Arc<index::TranscriptIndex>,
    /// `instructions:` in node.yaml: write the fleet's instructions here (`instructions.rs`).
    pub instructions: bool,
    /// `identity:` and `openbao:` in node.yaml (`openbao.rs`).
    pub workload_identity: Option<config::IdentityConfig>,
    /// `summaries: {same_owner: …}` in node.yaml: seal summaries and session names only to nodes with this node's owner
    /// (`sealed::same_owner`, sc-10322): always, never, or (unset) once the sign-in service shows another owner.
    pub same_owner: Option<bool>,
    /// The person's own instruction files this node may change (`own_instructions:` in node.yaml, `own_files.rs`).
    pub own_instructions: Vec<config::OwnInstructionsConfig>,
    pub openbao: Option<config::OpenBaoConfig>,
    /// Its sign key and the receipts of the statements it put in the audit log (`audit.rs`).
    pub audit: audit::NodeAudit,
}

#[cfg(test)]
impl Node {
    /// A node for tests: no plugins and no control plane, its files under `home`.
    pub fn for_test(home: &std::path::Path) -> Arc<Node> {
        Self::for_test_with(home, vec![])
    }

    /// The same with these plugins (`PluginHandle::running_for_test`).
    pub fn for_test_with(home: &std::path::Path, plugins: Vec<Arc<PluginHandle>>) -> Arc<Node> {
        Self::for_test_tools(home, plugins, vec![])
    }

    /// The same, sharing these tools.
    pub fn for_test_tools(
        home: &std::path::Path,
        plugins: Vec<Arc<PluginHandle>>,
        tools: Vec<tools::ToolConfig>,
    ) -> Arc<Node> {
        crate::test_watchdog::watch();
        #[allow(
            deprecated,
            reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: a test node's key, as real nodes have"
        )]
        let key = age::x25519::Identity::generate();
        let pq = age::pq::Identity::generate();
        Arc::new(Node {
            name: "n".into(),
            machine: "m".into(),
            user: "u".into(),
            home: home.into(),
            config_path: home.join("node.yaml"),
            plugins,
            registry: Default::default(),
            deliveries: Default::default(),
            link: Default::default(),
            typing_fallback: false,
            harnesses: Default::default(),
            presets: Default::default(),
            blocked_messages: Default::default(),
            capacity: Default::default(),
            socket: home.join("node.sock"),
            mcp_server: false,
            role: None,
            has_control: false,
            gateway: None,
            placement: Default::default(),
            control: None,
            tools,
            commands: vec![],
            command_runs: Default::default(),
            public_key: key.to_public().to_string(),
            identity: key,
            pq_public_key: pq.to_public().to_string(),
            pq_identity: pq,
            sync: Default::default(),
            opt_ins: Default::default(),
            gate: Default::default(),
            tool_connections: Arc::default(),
            browser_views: Arc::default(),
            readings: Default::default(),
            secrets: secrets::Secrets::new(home.into()),
            skills: Default::default(),
            windows: window::Windows::new(vec![]),
            says: says::Says::new(home.join(".local/state/fleetlayer")),
            holds: hold::Holds::new(home.join(".local/state/fleetlayer")),
            outside_agents: Default::default(),
            switches: switch::Switches::new(home.join(".local/state/fleetlayer")),
            transcript_index: Arc::new(index::TranscriptIndex::open(
                &home.join(".local/state/fleetlayer"),
                index::IndexConfig { enabled: false, ..Default::default() },
            )),
            instructions: true,
            workload_identity: None,
            same_owner: None,
            own_instructions: vec![],
            openbao: None,
            // No key: commands run without a control plane to record them in (`audit.rs` tests give one).
            audit: audit::NodeAudit::new(None, audit::dir(home), None),
        })
    }
}

impl Node {
    pub fn plugin(&self, name: &str) -> Option<&Arc<PluginHandle>> {
        self.plugins.iter().find(|p| p.name() == name)
    }

    /// Whether this node holds a plane signer: a plugin granted `plane.sign` by name. Such a node serves the control
    /// plane only the signer's requests (`link::FromControl`).
    pub fn signs_for_plane(&self) -> bool {
        self.plugins.iter().any(|p| p.config.grants.iter().any(|g| g == "plane.sign"))
    }

    /// Ask the running observer plugins (summaries) until one answers `method`.
    pub async fn ask_observer(
        &self,
        method: &str,
        params: &serde_json::Value,
        timeout: std::time::Duration,
    ) -> Result<serde_json::Value, fleetlayer_protocol::rpc::RpcError> {
        for p in &self.plugins {
            if p.roles().await.observer.is_none() {
                continue;
            }
            if let Some(peer) = p.peer().await {
                match peer.request_within(method, params, timeout).await {
                    Err(e) if e.code == fleetlayer_protocol::rpc::code::METHOD_NOT_FOUND => continue,
                    other => return other,
                }
            }
        }
        Err(fleetlayer_protocol::rpc::RpcError::not_here(format!("no summaries plugin runs on {}", self.name)))
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("FLEETLAYER_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let cli = Cli::parse();
    // The bridge reads no config: it's started for one browser connection, by the opener.
    let command = match cli.command.unwrap_or(Command::Run) {
        Command::Keeper => {
            return keeper::run(&config::home()).await;
        }
        Command::BrowserBridge { args } => {
            // The opener passes them on standard input, one a line.
            let args = if args.is_empty() { browser_bridge::args_from_stdin() } else { args };
            return browser_bridge::run(args, browser_bridge::Settings::from_env()).await;
        }
        other => other,
    };
    // A build on trial that keeps failing goes back to the one before it, counted before anything that can fail (its
    // node.yaml read, its sockets), so a build that can't even start is rolled back too.
    if matches!(command, Command::Run) {
        update::trial_at_start(&config::home());
    }
    // Room for every plugin, tool and session it serves; a leak shows in its health long before it runs out.
    fds::raise_limit();
    let path = cli.config.unwrap_or_else(config::default_path);
    let cfg = match NodeConfig::load(&path) {
        Ok(cfg) => cfg,
        Err(e) => {
            // A build on trial that can't read node.yaml says why when it's rolled back (sc-13294).
            if matches!(command, Command::Run) {
                update::config_failed_at_start(&config::home(), &path, &e);
            }
            return Err(e);
        }
    };
    match command {
        Command::BrowserBridge { .. } | Command::Keeper => unreachable!("handled above"),
        Command::Config => {
            println!("# {}", path.display());
            println!(
                "name: {}\nmachine: {}\nuser: {}\nsocket: {}",
                cfg.name(),
                cfg.machine(),
                cfg.user(),
                cfg.socket().display()
            );
            println!("{}", yaml_serde::to_string(&serde_json::json!({"plugins": cfg.plugins}))?);
            Ok(())
        }
        Command::Run => {
            let ran = run(cfg, path).await;
            if let Err(e) = &ran {
                update::start_failed(&config::home(), e);
            }
            ran
        }
        Command::Install { no_start } => {
            service::install(&config::home(), &path, !no_start)?;
            if !no_start && let Err(e) = keeper::reconcile(&config::home(), &cfg) {
                println!("Couldn't set up the tool keeper's service: {e}");
            }
            if !no_start && let Err(e) = acp_host::reconcile(&config::home(), &cfg) {
                println!("Couldn't set up the agent host's service: {e}");
            }
            Ok(())
        }
        Command::Uninstall => service::uninstall(&config::home()),
        Command::RetryUpdates => {
            let cleared = update_trial::clear(&update::lib_dir(&config::home()))?;
            match cleared.len() {
                0 => println!("No build is held here."),
                n => println!(
                    "Cleared {n} held build(s): {}. The next update check takes the newest.",
                    cleared.join(", ")
                ),
            }
            Ok(())
        }
    }
}

async fn run(cfg: NodeConfig, config_path: PathBuf) -> anyhow::Result<()> {
    // Before any tool connection: bridge markers older than this are a previous run's (`tools::sweep_markers`).
    tools::note_start();
    let mut names = std::collections::HashSet::new();
    for p in &cfg.plugins {
        anyhow::ensure!(names.insert(p.name.clone()), "two plugins are called {} in node.yaml", p.name);
    }
    // The tool keeper as a service, matching this config (set up when a tool keeps its servers, removed without).
    {
        let cfg = cfg.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = keeper::reconcile(&config::home(), &cfg) {
                tracing::warn!("the tool keeper's service: {e}");
            }
            // The agent host as a service, likewise (set up for the acp plugin, removed without it).
            if let Err(e) = acp_host::reconcile(&config::home(), &cfg) {
                tracing::warn!("the agent host's service: {e}");
            }
        });
    }
    // The sockets first: a second node on the same account stops here, before its plugins start.
    let socket = cfg.socket();
    let tools_socket = socket.with_extension("tools.sock");
    let (local_listener, _socket_file) = socket::claim(&socket, socket::WAIT)?;
    // This is the only node on the account now: finish an update a stopped node left half done, before any plugin
    // starts from a mixed install (it exits for a restart when it finished one).
    update::recover_at_start(&config::home());
    state_format::check(&config::home().join(".local/state/fleetlayer"))?;
    let (tools_listener, _tools_socket_file) = socket::claim(&tools_socket, socket::WAIT)?;
    let key = keys::load_or_create(&config::config_dir().join("node-key"))?;
    let pq = keys::load_or_create_pq(&config::config_dir().join("node-pq-key"))?;
    // The sign key (shared with the workload identity, `openbao::key_path`): made on every node, for its audit
    // statements. A key file that's there but unreadable leaves the node running without them (a health problem).
    let sign_key =
        fleetlayer_secrets::workload::NodeKey::load_or_create(&config::home().join(".config/fleetlayer/node-sign-key"))
            .map_err(|e| {
                tracing::error!("the node's sign key: {e}");
                format!("the node's sign key can't be used ({e}), so its audit statements aren't sent")
            });
    let node = Arc::new(Node {
        name: cfg.name(),
        config_path,
        machine: cfg.machine(),
        user: cfg.user(),
        home: config::home(),
        plugins: cfg.plugins.iter().cloned().map(PluginHandle::new).collect(),
        registry: {
            let r = sessions::Registry::default();
            r.configure(cfg.session_commands.clone(), cfg.mcp_server);
            r.configure_harnesses(cfg.harnesses.keys().cloned().collect());
            r.set_projects(projects::Projects::new(
                &cfg.projects,
                &config::home(),
                Some(&config::home().join(".local/state/fleetlayer")),
            ));
            r
        },
        deliveries: deliver::Deliveries::new(config::home().join(".local/state/fleetlayer")),
        link: link::Link::default(),
        typing_fallback: cfg.typing_fallback,
        harnesses: cfg.harnesses.clone(),
        presets: cfg.presets.clone(),
        blocked_messages: cfg.blocked_messages,
        // Checked when node.yaml was read.
        capacity: cfg.capacity.limits().unwrap_or_default(),
        socket: cfg.socket(),
        mcp_server: cfg.mcp_server,
        role: cfg.role,
        has_control: cfg.control.is_some(),
        gateway: cfg.gateway.clone(),
        placement: cfg.placement.clone(),
        control: cfg.control.clone().map(|mut c| {
            if let Ok(rest) = c.token_file.strip_prefix("~") {
                c.token_file = config::home().join(rest);
            }
            c
        }),
        tools: cfg.tools.clone(),
        commands: cfg.commands.clone(),
        command_runs: Default::default(),
        public_key: key.to_public().to_string(),
        identity: key,
        pq_public_key: pq.to_public().to_string(),
        pq_identity: pq,
        sync: sync::Sync::default(),
        opt_ins: tools::OptIns::default(),
        gate: gate::Health::default(),
        tool_connections: Arc::default(),
        browser_views: Arc::default(),
        readings: readings::Readings::default(),
        secrets: secrets::Secrets::new(config::home()),
        skills: skills::at_start(cfg.skills, &config::home(), env!("CARGO_PKG_VERSION")),
        windows: window::Windows::new(cfg.windows.clone()),
        says: says::Says::new(config::home().join(".local/state/fleetlayer")),
        holds: hold::Holds::new(config::home().join(".local/state/fleetlayer")),
        outside_agents: Default::default(),
        switches: switch::Switches::new(config::home().join(".local/state/fleetlayer")),
        transcript_index: Arc::new(index::TranscriptIndex::open(
            &config::home().join(".local/state/fleetlayer"),
            cfg.transcript_index.clone(),
        )),
        instructions: cfg.instructions,
        workload_identity: cfg.identity.clone(),
        same_owner: cfg.summaries.same_owner,
        own_instructions: cfg.own_instructions.clone(),
        openbao: {
            if cfg.openbao.is_some() {
                openbao::harden();
            }
            cfg.openbao.clone()
        },
        audit: {
            let (key, problem) = match sign_key {
                Ok(k) => (Some(k), None),
                Err(p) => (None, Some(p)),
            };
            // Checked when node.yaml was read.
            let witnesses = cfg.audit.as_ref().and_then(|a| a.witnesses().ok().flatten());
            audit::NodeAudit::new(key, audit::dir(&config::home()), problem).with_witnesses(witnesses)
        },
    });
    // Checked when node.yaml was read.
    let key_log_witnesses = match cfg.key_log.as_ref() {
        Some(k) => k.witnesses_in("key_log").map_err(|e| anyhow::anyhow!("node.yaml: {e}"))?,
        None => None,
    };
    key_log::configure(key_log_witnesses, hosted::untrusted(&node));
    key_log::load(&node);
    tracing::info!(node = %node.name, machine = %node.machine, plugins = node.plugins.len(), "fleetlayer-node starting");
    // Before any plugin runs, so no summary goes out readable first.
    if cfg.summaries.sealed {
        sealed::seal_by_config(&node);
    }
    plane_limits::set_catchups_per_hour(cfg.summaries.catchups_per_hour);
    sealed::note_same_owner_off(&node);
    // Before it links, so its first session report already goes without names. Always under a control plane it
    // doesn't trust, whatever node.yaml says of transcripts: that plane gets no page in the clear (sc-10787).
    if cfg.transcripts.sealed || hosted::untrusted(&node) {
        crate::sealed_transcripts::seal_by_config();
    }
    if cfg.names.sealed {
        crate::sealed_names::seal_by_config(&node);
    }
    if cfg.says.sealed {
        crate::sealed_say::seal_by_config();
    }
    restart_needed::at_start(&node);
    node.registry.expect_plugins(node.plugins.iter().filter(|p| p.config.enabled).map(|p| p.name().to_string()));
    for p in &node.plugins {
        tokio::spawn(plugins::supervise(node.clone(), p.clone()));
    }
    match node.control.clone() {
        Some(control) => {
            tokio::spawn(link::run(node.clone(), control));
            tokio::spawn(pr_check::run(node.clone()));
            tokio::spawn(heartbeat::report_status(node.clone()));
            tokio::spawn(audit::run(node.clone()));
            tokio::spawn(audit::flusher(node.clone()));
            tokio::spawn(chain_invite::run(node.clone()));
        }
        None => tracing::info!("no control: section in node.yaml, so this node works on its own"),
    }
    if let Some(h) = cfg.heartbeat.clone() {
        tokio::spawn(heartbeat::run(node.clone(), h, cfg.control.is_some()));
    }
    tokio::spawn(sync::retry(node.clone()));
    tokio::spawn(switch::finish_pending(node.clone()));
    tokio::spawn(projects::push(node.clone()));
    tokio::spawn(last_tabs::keep(node.clone()));
    tokio::spawn(openbao::keep_binding(node.clone()));
    tokio::spawn(anchoring::run(node.clone()));
    tokio::spawn(tools::report(node.clone()));
    // The shared tools' servers the keeper kept through a restart, back for their callers; and the keeper watched
    // while the node runs (a keeper that wasn't up yet is taken up as soon as it answers, never given up on).
    tokio::spawn(tools::adopt(node.clone()));
    {
        let n = node.clone();
        tokio::spawn(keeper::watch(node.home.clone(), std::time::Duration::from_secs(30), move || {
            tools::adopt(n.clone())
        }));
    }
    // Run folders a node that stopped mid-run left behind, before any new run.
    commands::sweep(&node.home);
    for c in &node.commands {
        for w in c.warnings() {
            tracing::warn!("{w}");
        }
    }
    tokio::spawn(commands::report(node.clone()));
    tokio::spawn(secrets::run(node.clone()));
    // Windows saved as open: closed now if they ended while the node was stopped, otherwise timed to close.
    tokio::spawn(window::at_start(node.clone()));
    tokio::spawn(inbox::keep_clean(node.home.clone()));
    tokio::spawn(gate::watch(node.clone()));
    tokio::spawn(act::fill_menus(node.clone()));
    tokio::spawn(act::screen_prompts(node.clone()));
    tokio::spawn(act::release_drafts(node.clone()));
    tokio::spawn(input::run(node.clone()));
    tokio::spawn(index::run(node.clone()));
    let update = cfg.update.clone().unwrap_or(update::UpdateConfig { every_hours: 6, ..Default::default() });
    tokio::spawn(update::run(node.clone(), update));
    {
        let node = node.clone();
        tokio::spawn(async move {
            if let Err(e) = tools::listen(node, tools_listener).await {
                tracing::error!("the tools socket stopped: {e}");
            }
        });
    }
    tokio::select! {
        // Leaving drops the socket files, which removes them if they are still this node's.
        r = local::serve(node.clone(), local_listener, &socket) => r,
        _ = shutdown() => {
            tracing::info!("stopping");
            // Let each tool connection clean up (close a session's browser tabs) before its server is killed with the
            // node: a server killed mid-session leaves what it opened behind.
            // Shared commands running now stop with the node, their whole process groups.
            node.command_runs.stop_all();
            let left = node.tool_connections.close_all(tools::STOP_CLEANUP).await;
            if left > 0 {
                tracing::warn!(connections = left, "stopped before every tool connection had cleaned up");
            }
            Ok(())
        }
    }
}

async fn shutdown() {
    use tokio::signal::unix::{SignalKind, signal};
    let Ok(mut term) = signal(SignalKind::terminate()) else { return std::future::pending().await };
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
