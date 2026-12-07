//! fleetlayer-slack: Slack as part of a Fleetlayer fleet (`docs/plugins/slack.md`).
//!
//! Run with no arguments, it's a node plugin: it holds a Socket Mode connection as the workspace's bot, publishes the
//! messages of the channels its config names as events (an alerts channel), and sends a mention of the bot, or a
//! direct message to it, to the session its config names, as outside data that says who wrote it. `fleetlayer-slack
//! mcp` is the MCP server a node shares as a tool, through which agents answer in the thread and read channels.
//! `fleetlayer-slack check` checks the tokens and what the bot can reach; `fleetlayer-slack manifest` prints the app
//! manifest and the link that creates the app from it.

mod api;
mod bot;
mod config;
#[cfg(test)]
mod fake_slack;
mod mcp;
mod people;
mod render;
mod route;
mod socket;
mod store;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use clap::{Parser, Subcommand};
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{self, MessageSend, NodeMeta, PluginMeta, PluginStatusReport, Roles, meta_key};
use fleetlayer_protocol::link::{AccessCheck, AccessDecision};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::bot::Shared;
use crate::config::Config;

/// How long the node gets to pass an event or a message on.
const NODE_TIMEOUT: Duration = Duration::from_secs(30);
const STATUS_EVERY: Duration = Duration::from_secs(30);
/// The app manifest Fleetlayer ships (`plugins/slack/manifest.json`).
pub const MANIFEST: &str = include_str!("../manifest.json");

#[derive(Parser, Debug)]
#[command(name = "fleetlayer-slack", version = fleetlayer_protocol::build::VERSION_LINE, about = "Slack channels, mentions and DMs for a Fleetlayer fleet")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Serve MCP on stdio for one agent: answer in threads, read channels (a node's `tools:` entry).
    Mcp {
        /// The plugin's state directory (default ~/.local/state/fleetlayer/slack).
        #[arg(long)]
        state_dir: Option<PathBuf>,
    },
    /// Check the tokens and say which channels the bot reaches. Safe while the plugin runs.
    Check {
        /// The node's config (default $FLEETLAYER_CONFIG or ~/.config/fleetlayer/node.yaml).
        #[arg(long)]
        node_config: Option<PathBuf>,
        /// The plugin entry's name there (default: the one whose command is fleetlayer-slack).
        #[arg(long)]
        plugin: Option<String>,
    },
    /// Print the Slack app manifest, and the link that creates the app from it in one click.
    Manifest {
        /// The app's and the bot's name in Slack (default Fleetlayer).
        #[arg(long)]
        name: Option<String>,
        /// Print only the manifest's JSON.
        #[arg(long)]
        json: bool,
    },
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// The manifest, with the app's name changed when one is given.
pub fn manifest(name: Option<&str>) -> anyhow::Result<Value> {
    let mut m: Value = serde_json::from_str(MANIFEST)?;
    if let Some(n) = name {
        let n = n.trim();
        anyhow::ensure!(!n.is_empty() && n.chars().count() <= 35, "the name must be 1 to 35 characters");
        m["display_information"]["name"] = json!(n);
        // Slack takes only a-z, 0-9, - _ and . in a bot's display name.
        let display: String = n
            .to_lowercase()
            .chars()
            .map(|c| if c.is_whitespace() { '-' } else { c })
            .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.".contains(*c))
            .collect();
        anyhow::ensure!(!display.is_empty(), "the name needs a letter or digit");
        m["features"]["bot_user"]["display_name"] = json!(display);
    }
    Ok(m)
}

/// The link that opens Slack's "create an app" page with the manifest filled in.
pub fn create_link(m: &Value) -> String {
    let mut url = reqwest::Url::parse("https://api.slack.com/apps").expect("a URL");
    url.query_pairs_mut().append_pair("new_app", "1").append_pair("manifest_json", &m.to_string());
    url.to_string()
}

#[derive(Default)]
struct Plugin {
    started: Mutex<bool>,
    /// Set once started, when `tell_people: true`: what telling people of mentions and shares needs.
    people: Mutex<Option<(Arc<Shared>, Peer)>>,
}

struct Shim(Arc<Plugin>);

/// The node, as the sends loop sees it.
struct ViaNode(Peer);

#[async_trait]
impl bot::Node for ViaNode {
    async fn may(&self, tenant: &str, person: &str, route: &str) -> Result<bot::May, RpcError> {
        let req = AccessCheck {
            tenant: tenant.to_string(),
            who: format!("person:{person}"),
            can: "message".into(),
            to: format!("service:slack/{route}"),
            why: Some("a Slack message for an agent session".into()),
            peek: false,
        };
        let d: AccessDecision = self.0.request_within(ext::method::ACCESS_CHECK, &req, NODE_TIMEOUT).await?;
        Ok(match (d.allowed, &d.pending) {
            (true, _) => bot::May::Yes,
            (false, Some(_)) => bot::May::Asked,
            (false, None) => bot::May::No(d.reason),
        })
    }

    async fn send(&self, to: &str, text: &str) -> Result<(), RpcError> {
        let m = MessageSend {
            to: to.to_string(),
            text: text.to_string(),
            untrusted: true,
            subkind: None,
            refuse_if_blocked: false,
            repeat_key: None,
            delivery_id: None,
        };
        self.0.request_within::<_, Value>(ext::method::MESSAGE_SEND, &m, NODE_TIMEOUT).await.map(|_| ())
    }
}

async fn status_loop(shared: Arc<Shared>, peer: Peer) {
    while !peer.is_closed() {
        let (problem, detail) = shared.status().await;
        peer.notify(ext::method::PLUGIN_STATUS, &PluginStatusReport { problem, detail });
        tokio::time::sleep(STATUS_EVERY).await;
    }
}

fn start(cfg: Config, node: &NodeMeta, peer: Peer) -> Result<Arc<Shared>, RpcError> {
    let convs = cfg.check().map_err(|e| RpcError::invalid_params(format!("the slack plugin's config: {e}")))?;
    let tool = cfg.tool.as_ref().map(|t| format!("{t}@{}", node.node));
    let shared = Arc::new(Shared::new(cfg, convs, PathBuf::from(&node.home), tool));
    tokio::spawn(bot::run(shared.clone()));
    {
        let shared = shared.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = socket::serve(shared.clone()).await {
                    tracing::error!(error = %e, "the post socket stopped: starting it again in 30s");
                }
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
    }
    {
        let (shared, peer) = (shared.clone(), peer.clone());
        tokio::spawn(bot::publish_loop(shared, move |e| {
            let peer = peer.clone();
            async move { peer.request_within::<_, Value>(ext::method::EVENT_PUBLISH, &e, NODE_TIMEOUT).await }
        }));
    }
    tokio::spawn(bot::send_loop(shared.clone(), Arc::new(ViaNode(peer.clone()))));
    if shared.cfg.tell_people {
        tokio::spawn(people::subscribe(peer.clone()));
    }
    tokio::spawn(status_loop(shared.clone(), peer));
    Ok(shared)
}

#[async_trait]
impl Handler for Shim {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-slack runs under a Fleetlayer node"))?;
                let cfg: Config = serde_json::from_value(node.config.clone())
                    .map_err(|e| RpcError::invalid_params(format!("the slack plugin's config: {e}")))?;
                let mut started = self.0.started.lock().await;
                if !*started {
                    let shared = start(cfg, &node, peer.clone())?;
                    if shared.cfg.tell_people {
                        *self.0.people.lock().await = Some((shared, peer.clone()));
                    }
                    *started = true;
                }
                // Its `people` events post to the person's team as the bot.
                let roles =
                    Roles { event_source: Some(json!({"source": "slack"})), acts_on_events: true, ..Default::default() };
                let meta = PluginMeta::new(roles);
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-slack".into(),
                        title: Some("Slack".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            // Answered at once (the node waits 5 seconds); the message goes in the background, and how it went is
            // published (`people.delivered`).
            ext::method::EVENT_DELIVER => {
                // Only the control plane's own: nothing else publishes on `people`, and nothing else is taken.
                if p["event"]["kind"].as_str().is_some_and(|k| people::KINDS.contains(&k))
                    && p["event"]["channel"] == people::CHANNEL
                    && p["source"] == people::SOURCE
                    && let Some((shared, peer)) = self.0.people.lock().await.clone()
                {
                    let event = p["event"].clone();
                    let id = p["id"].as_i64().unwrap_or_default();
                    tokio::spawn(async move { people::deliver(&shared, &peer, id, &event).await });
                }
                Ok(json!({}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

/// The plugin's config from the node's config file.
fn node_plugin_config(path: &Path, name: Option<&str>) -> anyhow::Result<Config> {
    let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    let v: Value = yaml_serde::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    let entry = v["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| match name {
            Some(n) => p["name"] == n,
            None => p["command"].as_str().is_some_and(|c| c.ends_with("fleetlayer-slack")),
        })
        .ok_or_else(|| anyhow::anyhow!("{} has no fleetlayer-slack plugin entry", path.display()))?;
    Ok(serde_json::from_value(entry["config"].clone())?)
}

/// `fleetlayer-slack check`: the tokens, who the bot is, and each channel.
async fn check(cfg: &Config, home: &Path) -> anyhow::Result<()> {
    let convs = cfg.check().map_err(|e| anyhow::anyhow!("the config: {e}"))?;
    let bot =
        config::read_token_file(&config::expand(home, &cfg.bot_token_file), "xoxb-").map_err(anyhow::Error::msg)?;
    let app =
        config::read_token_file(&config::expand(home, &cfg.app_token_file), "xapp-").map_err(anyhow::Error::msg)?;
    let api = api::Api::new(cfg.api_url());
    let me = api.auth_test(&bot).await.map_err(|e| anyhow::anyhow!("the bot token: {e}"))?;
    println!(
        "Bot token: OK, @{} ({}) in {} ({})",
        me["user"].as_str().unwrap_or("?"),
        me["user_id"].as_str().unwrap_or("?"),
        me["team"].as_str().unwrap_or("?"),
        me["url"].as_str().unwrap_or("?")
    );
    api.connections_open(&app).await.map_err(|e| anyhow::anyhow!("the app-level token: {e}"))?;
    println!("App-level token: OK, Socket Mode opens a connection");
    let mut missing = 0;
    for c in &convs {
        let what = match (&c.channel, &c.session) {
            (Some(ch), Some(s)) => format!("events on {ch}, mentions to {s}"),
            (Some(ch), None) => format!("events on {ch}"),
            (None, Some(s)) => format!("mentions to {s}"),
            (None, None) => String::new(),
        };
        match api.conversation_info(&bot, &c.id).await {
            Ok(v) => {
                let ch = &v["channel"];
                let member = ch["is_member"].as_bool() != Some(false);
                if !member {
                    missing += 1;
                }
                println!(
                    "  #{} ({}): {}, {what}",
                    ch["name"].as_str().unwrap_or("?"),
                    c.id,
                    if member { "the bot is in it" } else { "the bot ISN'T in it: /invite it" }
                );
            }
            Err(e) => {
                missing += 1;
                println!("  {}: {e}", c.id);
            }
        }
    }
    if let Some(d) = &cfg.dms {
        println!("  Direct messages to the bot: to {}", d.session);
    }
    anyhow::ensure!(missing == 0, "{missing} channel(s) the bot can't read yet");
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let home = home();
    match args.command {
        None => {
            fleetlayer_plugin::serve_stdio(Arc::new(Shim(Arc::new(Plugin::default())))).await;
            Ok(())
        }
        Some(Command::Mcp { state_dir }) => {
            let dir = state_dir.unwrap_or_else(|| config::default_state_dir(&home));
            mcp::serve(&dir).await
        }
        Some(Command::Check { node_config, plugin }) => {
            let path = node_config
                .or_else(|| std::env::var_os("FLEETLAYER_CONFIG").map(PathBuf::from))
                .unwrap_or_else(|| home.join(".config/fleetlayer/node.yaml"));
            let cfg = node_plugin_config(&path, plugin.as_deref())?;
            check(&cfg, &home).await
        }
        Some(Command::Manifest { name, json }) => {
            let m = manifest(name.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&m)?);
            } else {
                println!("Create the Slack app from Fleetlayer's manifest (open while signed in to the workspace):\n");
                println!("{}\n", create_link(&m));
                println!(
                    "Then: Basic Information > App-Level Tokens > Generate, with the connections:write scope (the"
                );
                println!(
                    "xapp- token), and Install App > Install to Workspace (the xoxb- bot token). Put each in its file,"
                );
                println!("mode 600: docs/plugins/slack.md.");
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_asks_only_for_what_the_plugin_uses() {
        let m = manifest(None).unwrap();
        assert_eq!(m["settings"]["socket_mode_enabled"], true, "no public URL");
        assert_eq!(m["settings"]["token_rotation_enabled"], false, "tokens that don't expire under the plugin");
        assert!(m["features"].get("agent_view").is_none() && m["features"].get("assistant_view").is_none());
        let scopes: Vec<&str> =
            m["oauth_config"]["scopes"]["bot"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect();
        // im:write and users:read.email tell a person of a mention or a share in a direct message (`people.rs`).
        for s in [
            "app_mentions:read",
            "chat:write",
            "channels:history",
            "im:history",
            "users:read",
            "im:write",
            "users:read.email",
        ] {
            assert!(scopes.contains(&s), "{s}");
        }
        for s in ["files:read", "search:read.public", "channels:manage", "chat:write.public"] {
            assert!(!scopes.contains(&s), "{s} isn't used");
        }
        let named = manifest(Some("Acme Agents")).unwrap();
        assert_eq!(named["display_information"]["name"], "Acme Agents");
        assert_eq!(named["features"]["bot_user"]["display_name"], "acme-agents");
        assert!(manifest(Some("")).is_err());
    }

    #[test]
    fn the_create_link_carries_the_manifest() {
        let m = manifest(None).unwrap();
        let link = create_link(&m);
        assert!(link.starts_with("https://api.slack.com/apps?new_app=1&manifest_json=%7B"), "{link}");
        let url = reqwest::Url::parse(&link).unwrap();
        let (_, back) = url.query_pairs().find(|(k, _)| k == "manifest_json").unwrap();
        assert_eq!(serde_json::from_str::<Value>(&back).unwrap(), m);
    }

    #[test]
    fn check_finds_its_entry_in_node_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("node.yaml");
        std::fs::write(
            &p,
            "plugins:\n  - name: herdr\n    command: fleetlayer-herdr\n  - name: slack\n    command: /usr/local/bin/fleetlayer-slack\n    config:\n      bot_token_file: ~/b\n      app_token_file: ~/a\n      channels: [{id: C0123ABCDEF, channel: alerts}]\n",
        )
        .unwrap();
        let cfg = node_plugin_config(&p, None).unwrap();
        assert_eq!(cfg.channels[0].id, "C0123ABCDEF");
        assert!(node_plugin_config(&p, Some("nope")).is_err());
    }
}
