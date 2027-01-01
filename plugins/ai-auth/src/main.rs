//! fleetlayer-ai-auth: one person's Claude setup tokens (`claude setup-token`: a year long, inference
//! only) on every machine they run agents on, so every parallel agent uses the person's own accounts. The tokens
//! travel sealed to each node's key; the control plane relays them and can't read them (`docs/protocol.md` section 8).
//! Design notes: `docs/plugins/ai-auth.md`.
//!
//! Two roles, set by `role:` in its config (`hub`, `node`, or `both` on the hub's own machine):
//! - **hub** (one per person, on a machine they control): publishes the tokens bundle from `tokens_file` (a 0600
//!   JSON list of `{slot, accountUuid, email, expiresAt, token}`) to `targets` whenever the file changes. With a
//!   `hub:` section it also runs the sign-in hub (`hub.rs`).
//! - **node**: applies the bundle: writes each account's slot (`slot_dir`, default `~/.claude/accounts/{slot}`, the
//!   rotator's), marks the slots it manages, and removes managed slots that left the bundle. Account 1 is Claude
//!   Code's default sign-in (`~/.claude`). The hub manages every slot: a sign-in made by hand is replaced (it would
//!   expire; a setup token lasts a year). `default_slot: false` leaves `~/.claude` alone. On macOS the tokens go into the login keychain, where Claude Code keeps them there (`store.rs`).
//!   It also checks that each managed slot's token works (`health.rs`), as the `claude.token_health` reading.

mod chatgpt;
mod claude;
mod codex;
mod coordinator;
mod health;
mod hub;
mod overflow;
mod slots;
mod store;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{
    self, NodeMeta, PluginMeta, Roles, SyncApply, SyncItem, SyncPublish, SyncRole, SyncTarget, meta_key,
};
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

pub const BUNDLE: &str = "ai-auth/tokens";

/// Why the hub's web page isn't running, when it couldn't start: part of every status this plugin reports.
static HUB_PROBLEM: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Role {
    #[default]
    Node,
    Hub,
    Both,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    role: Role,
    /// Where account N's slot is (N of 2 and up), with `{slot}`: the directory the rotator puts in
    /// CLAUDE_SECURESTORAGE_CONFIG_DIR. Default `~/.claude/accounts/{slot}`, the rotator's.
    slot_dir: Option<String>,
    /// Write account 1 into Claude Code's default sign-in slot (`~/.claude`), replacing whatever sign-in is there.
    /// Default true; false leaves `~/.claude` alone.
    #[serde(default = "yes")]
    default_slot: bool,
    /// Node: the Claude Code binary for the token checks. Default: `claude` on PATH, then the usual install places
    /// (a LaunchAgent's PATH has none of them).
    claude: Option<String>,
    /// Node: the hub's node, the only one whose tokens bundle is applied. Default: the first node that sent one
    /// (remembered), since any node can run a plugin of this name and publish a bundle of the same name.
    from: Option<String>,
    /// Node: the hub's bundle signing key (`ed25519:…`, which `fleetlayer secrets keys <its file>` prints on the hub):
    /// the key trusted for its bundles from the start (sc-7968). Without it, a signed bundle from a hub this machine
    /// hasn't trusted before is refused, since whoever sends first would otherwise decide the key for good.
    key: Option<String>,
    /// Hub: the tokens file.
    tokens_file: Option<PathBuf>,
    /// Hub: the nodes to send them to.
    #[serde(default)]
    targets: Vec<String>,
    /// Hub: which Codex accounts each target may be signed in with, by node name (`server: [1, 2]`). A target not
    /// named may have account 1 only. The node's own `codex_account` picks among these; one it may not have gets none.
    #[serde(default)]
    codex_accounts: std::collections::BTreeMap<String, Vec<u32>>,
    /// Hub: run the sign-in hub (its web page, usage polling and the tokens file) here.
    hub: Option<HubSection>,
    /// Node: let the hub sign this machine's Codex in (`codex.rs`), replacing a sign-in made by hand. Default false: a
    /// hub never takes over a machine's own Codex sign-in unless the machine says so.
    #[serde(default)]
    codex: bool,
    /// Node: the hub's Codex account number this machine uses. Default 1.
    codex_account: Option<u32>,
    /// Node, and a hub with ChatGPT sign-ins: the Codex binary. Default: `codex` on PATH, then the usual install
    /// places.
    codex_bin: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HubSection {
    /// Its private folder (0700): sign-ins, setup tokens, state. Default `~/.local/state/fleetlayer/ai-auth-hub`.
    dir: Option<String>,
    /// Where the web page listens, e.g. `192.168.1.20:7660`. Put it behind a private HTTPS proxy, never on the internet.
    listen: std::net::SocketAddr,
    /// A file holding the page's login value (at least 32 characters), 0600. Leave it out to sign in only with
    /// Fleetlayer (`signin`).
    #[serde(default)]
    login_file: Option<String>,
    /// "Sign in with Fleetlayer" (`docs/plugins/signin.md`): who may open the hub is the policy's `sign_in` on
    /// `service:hub`, by default the tenant's admins.
    #[serde(default)]
    signin: Option<SigninSection>,
    /// Proxies whose `X-Forwarded-For` is believed, for the per-address login lockout.
    #[serde(default)]
    trusted_proxies: Vec<std::net::IpAddr>,
    heartbeat: Option<hub::Heartbeat>,
    /// Shown under the login box: where this deployment keeps the login key ("1Password: vault/item"). Never the key.
    login_hint: Option<String>,
    /// The name it announces to the node's gateway (`ai-auth-hub.localhost`). Default `ai-auth-hub`.
    service: Option<String>,
    /// Where people open the page when your own proxy routes it, not a Fleetlayer gateway (`https://hub.example.com`):
    /// the dashboard's Services page links it. Default: `signin`'s `base_url`.
    #[serde(default)]
    address: Option<String>,
}

impl HubSection {
    /// The address the Services page links: `address`, else sign-in's `base_url`.
    fn address(&self) -> Option<String> {
        self.address.clone().or_else(|| self.signin.as_ref().map(|s| s.base_url.clone()))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SigninSection {
    /// The sign-in service (`https://signin.example.com`).
    issuer: String,
    /// The hub's client ID there. Default `hub`.
    #[serde(default)]
    client: Option<String>,
    /// The client secret, shared with the sign-in service's settings for this client.
    secret_file: String,
    /// The hub's own address (`https://hub.example.com`); register `<it>/_/auth/callback` and `<it>/_/signed-out`.
    base_url: String,
}

struct Plugin {
    layout: Mutex<Option<slots::Layout>>,
    store: Mutex<Option<Arc<dyn store::Store>>>,
    /// Bumps after each bundle is applied: the token checks and the coordinator's accounts follow it.
    applied: tokio::sync::watch::Sender<u64>,
    /// The coordinator serving the rotator's API, once it holds the lock.
    coordinator: coordinator::Slot,
    /// This node's name.
    node: Mutex<String>,
    /// Where the last applied bundle is kept, in the same store as the slots.
    kept: Mutex<Option<String>>,
    /// The node user's home, for the secrets registry.
    home: Mutex<Option<PathBuf>>,
    /// The hub's node, when the config names it.
    from: Mutex<Option<String>>,
    key: Mutex<Option<String>>,
    /// This node's Codex settings, when it applies bundles.
    codex: Mutex<Option<codex::NodeCfg>>,
    /// Bumps after the Codex bundle is applied: the Codex checks follow it.
    codex_applied: tokio::sync::watch::Sender<u64>,
    /// The hub, when it runs here: it hears the machines' Codex readings.
    hub: Mutex<Option<Arc<hub::Hub>>>,
}

impl Default for Plugin {
    fn default() -> Self {
        Plugin {
            layout: Mutex::default(),
            store: Mutex::default(),
            applied: tokio::sync::watch::channel(0).0,
            coordinator: coordinator::Slot::default(),
            node: Mutex::default(),
            kept: Mutex::default(),
            home: Mutex::default(),
            from: Mutex::default(),
            key: Mutex::default(),
            codex: Mutex::default(),
            codex_applied: tokio::sync::watch::channel(0).0,
            hub: Mutex::default(),
        }
    }
}

/// The reading kinds this plugin subscribes to: claude.usage and claude.overflow for the node half's coordinator, the machines' Codex
/// readings for the hub. The node keeps one subscription per plugin, so both halves ask for all of them.
fn subscribed(applies: bool, hub: bool) -> Vec<String> {
    let mut kinds = vec![];
    if applies {
        kinds.extend([coordinator::USAGE_KIND.to_string(), overflow::KIND.to_string()]);
    }
    if hub {
        kinds.extend([codex::ACCOUNT_KIND.to_string(), codex::HEALTH_KIND.to_string()]);
    }
    kinds
}

const CODEX_SOURCE: &str = "ai-auth-codex";

/// Keep redacting only the Codex credential the hub still claims a sign-in with here (by its digest): none once it's
/// signed out or found to be someone else's; the live one while a sign-out failed or whose it is can't be told; and
/// after a rotation, the new one once it's signed in (the old one until then).
fn unregister_codex_if_released(home: &Path, cfg: &codex::NodeCfg) {
    let managed = codex::managed(cfg).map(|m| m.fingerprint);
    let keep: Vec<fleetlayer_secrets::Secret> = fleetlayer_secrets::registry::read(home, CODEX_SOURCE)
        .into_iter()
        .filter(|s| managed.as_deref() == Some(codex::fingerprint(&s.value).as_str()))
        .take(1)
        .collect();
    if let Err(e) = fleetlayer_secrets::registry::register(home, CODEX_SOURCE, &keep) {
        tracing::warn!("listing the Codex credential in the secrets registry: {e}");
    }
}

/// Add a delivered Codex credential to the ones redacted, beside the one signed in now, before signing in with it.
fn register_incoming_codex(home: &Path, incoming: &codex::Delivered) {
    let mut secrets = fleetlayer_secrets::registry::read(home, CODEX_SOURCE);
    secrets.retain(|s| s.value != incoming.secret);
    secrets.push(fleetlayer_secrets::Secret {
        reference: format!("codex://account/{}", incoming.number),
        value: incoming.secret.clone(),
    });
    if let Err(e) = fleetlayer_secrets::registry::register(home, CODEX_SOURCE, &secrets) {
        tracing::warn!("listing the Codex credential in the secrets registry: {e}");
    }
}

/// An address to reach a listener on: `0.0.0.0:p` and `[::]:p` are reached on loopback.
fn loopback_if_any(a: std::net::SocketAddr) -> std::net::SocketAddr {
    if a.ip().is_unspecified() { std::net::SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), a.port()) } else { a }
}

fn yes() -> bool {
    true
}

/// The store key the last applied bundle is kept under: a directory of the plugin's own beside its state (on macOS
/// the keychain item named from it, on Linux `.credentials.json` in it, 0600), never a slot Claude Code reads.
fn kept_key(home: &Path) -> String {
    home.join(".local/state/fleetlayer/ai-auth/last-bundle").display().to_string()
}

/// List the setup tokens in the node's secrets registry as `claude://account/<slot>`, so the node redacts them from
/// what it sends and `fleetlayer secrets forget` knows them.
fn register(home: &Path, accounts: &[slots::Account]) {
    let secrets: Vec<fleetlayer_secrets::Secret> = accounts
        .iter()
        .map(|a| fleetlayer_secrets::Secret {
            reference: format!("claude://account/{}", a.slot),
            value: a.token.clone(),
        })
        .collect();
    if let Err(e) = fleetlayer_secrets::registry::register(home, "ai-auth", &secrets) {
        tracing::warn!("listing the tokens in the secrets registry: {e}");
    }
}

fn keep(store: &dyn store::Store, key: &str, accounts_json: &str) {
    use std::os::unix::fs::DirBuilderExt;
    let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(key);
    if let Err(e) = store.write(key, accounts_json) {
        tracing::warn!("keeping the applied tokens for the next start: {e}");
    }
}

/// Claude Code: the configured path, else `claude` on PATH, else where its installers put it.
fn find_claude(home: &Path, configured: Option<&str>) -> String {
    if let Some(c) = configured {
        return expand(home, c);
    }
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| d.join("claude")).find(|f| f.is_file()))
        .unwrap_or_default();
    let known = [
        home.join(".local/bin/claude"),
        home.join(".claude/local/claude"),
        "/opt/homebrew/bin/claude".into(),
        "/usr/local/bin/claude".into(),
    ];
    on_path
        .or_else(|| known.into_iter().find(|f| f.is_file()))
        .map_or_else(|| "claude".into(), |f| f.display().to_string())
}

fn expand(home: &Path, p: &str) -> String {
    match p.strip_prefix("~/") {
        Some(rest) => home.join(rest).display().to_string(),
        None => p.to_string(),
    }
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
                    .ok_or_else(|| RpcError::refused("fleetlayer-ai-auth runs under a Fleetlayer node"))?;
                let home = PathBuf::from(&node.home);
                let config: Config = serde_json::from_value(node.config.clone()).map_err(RpcError::invalid_params)?;
                let applies = matches!(config.role, Role::Node | Role::Both);
                let publishes = matches!(config.role, Role::Hub | Role::Both);
                if applies {
                    let dir = config.slot_dir.as_deref().unwrap_or("~/.claude/accounts/{slot}");
                    if !dir.contains("{slot}") {
                        return Err(RpcError::refused("slot_dir must contain {slot}"));
                    }
                    let layout = slots::Layout {
                        pattern: expand(&home, dir),
                        default_dir: home.join(".claude"),
                        default_slot: config.default_slot,
                    };
                    let store: Arc<dyn store::Store> = store::native(&node.home, Some(&node.user)).into();
                    *self.0.layout.lock().await = Some(layout.clone());
                    *self.0.store.lock().await = Some(store.clone());
                    // The last bundle again, on the layout as it is now: a changed slot_dir, default_slot or managed
                    // set takes effect on restart, without waiting for the hub's next version.
                    let kept = kept_key(&home);
                    if let Ok(Some(text)) = store.read(&kept)
                        && let Ok(accounts) = serde_json::from_str::<Vec<slots::Account>>(&text)
                    {
                        register(&home, &accounts);
                        match slots::apply(&layout, store.as_ref(), &accounts) {
                            Ok(r) => tracing::info!(
                                written = r.written,
                                removed = r.removed,
                                skipped = r.skipped.len(),
                                "applied the kept tokens on start"
                            ),
                            Err(e) => tracing::warn!("applying the kept tokens on start: {e}"),
                        }
                    }
                    *self.0.kept.lock().await = Some(kept);
                    *self.0.home.lock().await = Some(home.clone());
                    *self.0.from.lock().await = config.from.clone();
                    *self.0.key.lock().await = config.key.clone();
                    let configured = config.claude.clone();
                    let find = {
                        let home = home.clone();
                        move || find_claude(&home, configured.as_deref())
                    };
                    *self.0.node.lock().await = node.node.clone();
                    let env = coordinator::NodeEnv {
                        rotator_dir: coordinator::rotator_dir(&home),
                        home: home.clone(),
                        claude: PathBuf::from(find()),
                        node: node.node.clone(),
                        also: subscribed(false, config.hub.is_some()),
                    };
                    tokio::spawn(coordinator::run_node(
                        peer.clone(),
                        env,
                        layout.clone(),
                        self.0.applied.subscribe(),
                        self.0.coordinator.clone(),
                    ));
                    tokio::spawn(health_loop(
                        peer.clone(),
                        layout,
                        store,
                        find,
                        self.0.applied.subscribe(),
                        self.0.coordinator.clone(),
                    ));
                    let codex_cfg = codex::NodeCfg {
                        enabled: config.codex,
                        account: config.codex_account.unwrap_or(1),
                        bin: codex::find_codex(&home, config.codex_bin.as_deref()),
                        state: home.join(".local/state/fleetlayer/ai-auth"),
                        signal: codex::signal_file(&home),
                        codex_home: std::env::var_os("CODEX_HOME")
                            .filter(|v| !v.is_empty())
                            .map_or_else(|| home.join(".codex"), PathBuf::from),
                    };
                    *self.0.codex.lock().await = Some(codex_cfg.clone());
                    tokio::spawn(codex_loop(
                        peer.clone(),
                        codex_cfg,
                        node.node.clone(),
                        home.clone(),
                        self.0.codex_applied.subscribe(),
                    ));
                }
                if config.hub.is_some() && !publishes {
                    return Err(RpcError::refused("hub: needs role: hub"));
                }
                let mut tokens_file = config.tokens_file.clone();
                let mut codex_hub: Option<Arc<hub::Hub>> = None;
                let mut signing_key: Option<PathBuf> = None;
                if let Some(h) = &config.hub {
                    let dir = expand(&home, h.dir.as_deref().unwrap_or("~/.local/state/fleetlayer/ai-auth-hub"));
                    // In the hub's own folder, so it moves with the hub and its targets keep trusting it.
                    signing_key = Some(PathBuf::from(&dir).join("signing-key"));
                    let hub = hub::Hub::open(hub::HubConfig {
                        dir: dir.into(),
                        claude: find_claude(&home, config.claude.as_deref()).into(),
                        listen: h.listen,
                        login_file: h.login_file.as_deref().map(|f| expand(&home, f).into()),
                        signin: match &h.signin {
                            Some(s) => Some(hub::Signin {
                                issuer: s.issuer.clone(),
                                client: s.client.clone().unwrap_or_else(|| "hub".into()),
                                secret: std::fs::read_to_string(expand(&home, &s.secret_file))
                                    .map_err(|e| RpcError::refused(format!("the hub's signin secret_file: {e}")))?
                                    .trim()
                                    .to_string(),
                                base_url: s.base_url.clone(),
                            }),
                            None => None,
                        },
                        trusted_proxies: h.trusted_proxies.clone(),
                        heartbeat: h.heartbeat.clone(),
                        login_hint: h.login_hint.clone(),
                        targets: config.targets.clone(),
                        codex_accounts: config.codex_accounts.clone(),
                        codex: codex::find_codex(&home, config.codex_bin.as_deref()),
                    })
                    .map_err(|e| RpcError::refused(format!("the hub: {e}")))?;
                    tokens_file.get_or_insert_with(|| hub.tokens_file());
                    codex_hub = Some(hub.clone());
                    *self.0.hub.lock().await = Some(hub.clone());
                    tokio::spawn(hub_subscribe(peer.clone(), hub.clone(), subscribed(applies, true)));
                    {
                        let hub = hub.clone();
                        let (peer, name) = (peer.clone(), h.service.clone().unwrap_or_else(|| "ai-auth-hub".into()));
                        let address = h.address();
                        let status_peer = peer.clone();
                        tokio::spawn(async move {
                            let announce = move |bound: std::net::SocketAddr| {
                                peer.notify(
                                    ext::method::SERVICE_LISTENING,
                                    &ext::ServiceListening {
                                        name,
                                        url: format!("http://{}", loopback_if_any(bound)),
                                        health: Some("/healthz".into()),
                                        hosts: vec![],
                                        address,
                                    },
                                );
                            };
                            if let Err(e) = hub::serve(hub, announce).await {
                                tracing::error!("the hub's web page: {e}");
                                // Said in the plugin's status at once, and with every status after: "hasn't
                                // announced its web service" alone doesn't say why.
                                let problem = format!("the hub's web page can't start: {e}");
                                *HUB_PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = Some(problem.clone());
                                status_peer.notify(
                                    ext::method::PLUGIN_STATUS,
                                    &ext::PluginStatusReport { problem: Some(problem), detail: json!({}) },
                                );
                            }
                        });
                    }
                    tokio::spawn(hub_poll_loop(peer.clone(), hub));
                }
                if publishes {
                    let file =
                        tokens_file.ok_or_else(|| RpcError::refused("tokens_file (or hub:) is needed on the hub"))?;
                    let file = PathBuf::from(expand(&home, &file.display().to_string()));
                    let key_path = signing_key.unwrap_or_else(|| signing_key_beside(&file));
                    let key = fleetlayer_secrets::sign::BundleKey::load_or_create(&key_path)
                        .map_err(|e| RpcError::refused(format!("the hub's bundle signing key: {e}")))?;
                    tracing::info!(key = %key.id(), file = %key_path.display(), "signing the tokens bundle (each target's `key:`)");
                    let _ = KEY_FILE.set(key_path.clone());
                    // This machine applies its own hub's bundles too (role: both): the key it just loaded is the
                    // hub's, unless the config names another.
                    if applies && config.key.is_none() {
                        *self.0.key.lock().await = Some(key.id());
                    }
                    // The key every target's `key:` names, for the fleet to see: the control plane compares each
                    // target's pin with it (sc-8849). During a rotation's overlap, the key it's moving from is still
                    // a right pin for a target that hasn't had a bundle since.
                    let rotating_from =
                        fleetlayer_secrets::sign::rotation_for(&key_path, jiff::Timestamp::now().as_millisecond())
                            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                            .and_then(|v| v["old"].as_str().map(str::to_string));
                    let signs: Vec<&str> = if codex_hub.is_some() { vec![BUNDLE, codex::BUNDLE] } else { vec![BUNDLE] };
                    peer.notify(
                        ext::method::READING_PUBLISH,
                        &ext::Readings {
                            readings: vec![ext::Reading {
                                kind: "bundle.signing_key".into(),
                                key: BUNDLE.into(),
                                at: jiff::Timestamp::now(),
                                node: None,
                                data: json!({"key": key.id(), "file": key_path.display().to_string(),
                                    "rotatingFrom": rotating_from, "bundles": signs}),
                            }],
                        },
                    );
                    if let Some(hub) = codex_hub {
                        // The same key, from the same file: a node takes the Codex bundle only from the key it
                        // trusts for the tokens.
                        let codex_key = fleetlayer_secrets::sign::BundleKey::load_or_create(&key_path)
                            .map_err(|e| RpcError::refused(format!("the hub's bundle signing key: {e}")))?;
                        tokio::spawn(chatgpt_loop(peer.clone(), hub.clone()));
                        tokio::spawn(codex_publish_loop(peer.clone(), hub, codex_key));
                    }
                    tokio::spawn(publish_loop(peer.clone(), Bundle::Tokens, file, config.targets.clone(), key));
                }
                let bundles = || vec![BUNDLE.into(), codex::BUNDLE.into()];
                let roles = Roles {
                    sync_target: applies.then(|| SyncRole { bundles: bundles() }),
                    sync_source: publishes.then(|| SyncRole { bundles: bundles() }),
                    // The node half's coordinator knows each account's usage: it chooses the account a Claude session
                    // starts on (sc-9546).
                    accounts: applies.then(|| ext::AccountsRole { harnesses: vec!["claude".into()] }),
                    ..Default::default()
                };
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &PluginMeta::new(roles))),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-ai-auth".into(),
                        title: Some("Claude auth manager".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            ext::method::HARNESS_ACCOUNT => {
                let ask: ext::AccountPick = params(p)?;
                answer(&self.pick_account(&ask).await)
            }
            ext::method::SYNC_APPLY => {
                let a: SyncApply = params(p)?;
                if a.bundle == codex::BUNDLE {
                    return self.apply_codex(&a).await;
                }
                if a.bundle != BUNDLE {
                    return Err(RpcError::not_here(format!("this plugin applies only {BUNDLE} and {}", codex::BUNDLE)));
                }
                let layout = self.0.layout.lock().await.clone().ok_or_else(|| RpcError::refused("not a node"))?;
                let store = self.0.store.lock().await.clone().ok_or_else(|| RpcError::refused("not a node"))?;
                let pins = match pins_file(self.0.home.lock().await.clone()) {
                    Ok(p) => p,
                    Err(e) => return Ok(json!({"applied": false, "error": e})),
                };
                let from = self.0.from.lock().await.clone();
                let key = self.0.key.lock().await.clone();
                let pin_change = match check_tokens_source(&pins, &a, from.as_deref(), key.as_deref()) {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::error!("{e}");
                        return Ok(json!({"applied": false, "error": e}));
                    }
                };
                // A `key:` naming a key this machine moved away from is ignored: said, so the config gets fixed.
                if let Some(k) = key.as_deref()
                    && let Ok(Some(w)) = fleetlayer_secrets::pin::retired_key(&pins, BUNDLE, k)
                {
                    tracing::warn!("{w}");
                }
                let item = a
                    .items
                    .iter()
                    .find(|i| i.name == "accounts.json")
                    .ok_or_else(|| RpcError::invalid_params("no accounts.json"))?;
                let accounts: Vec<slots::Account> =
                    serde_json::from_str(&item.content).map_err(RpcError::invalid_params)?;
                if let Some(home) = self.0.home.lock().await.clone() {
                    register(&home, &accounts);
                }
                let mut answer = match slots::apply(&layout, store.as_ref(), &accounts) {
                    Ok(r) => {
                        if let Some(kept) = self.0.kept.lock().await.clone() {
                            keep(store.as_ref(), &kept, &item.content);
                        }
                        self.0.applied.send_modify(|v| *v += 1);
                        tracing::info!(
                            version = a.version,
                            written = r.written,
                            removed = r.removed,
                            skipped = r.skipped.len(),
                            "applied the tokens"
                        );
                        json!({"applied": true, "written": r.written, "removed": r.removed, "skipped": r.skipped})
                    }
                    Err(e) => json!({"applied": false, "error": e.to_string()}),
                };
                // The source changed even if applying failed: the node still hears it.
                if let Some(c) = &pin_change {
                    answer["pinChanged"] = c.to_json();
                }
                Ok(answer)
            }
            ext::method::SYNC_FORGET => {
                // A role's window ended: every managed slot goes, as an empty bundle would remove them.
                let layout = self.0.layout.lock().await.clone().ok_or_else(|| RpcError::refused("not a node"))?;
                let store = self.0.store.lock().await.clone().ok_or_else(|| RpcError::refused("not a node"))?;
                if let Some(home) = self.0.home.lock().await.clone() {
                    register(&home, &[]);
                }
                if let Some(kept) = self.0.kept.lock().await.clone() {
                    keep(store.as_ref(), &kept, "[]");
                }
                // The Codex sign-in the hub made, and only that one.
                if let Some(cfg) = self.0.codex.lock().await.clone() {
                    match codex::forget(&cfg).await {
                        Ok(left) => tracing::warn!(?left, "let go of the Codex sign-in the hub made"),
                        Err(e) => tracing::error!("signing Codex out: {e}"),
                    }
                    if let Some(home) = self.0.home.lock().await.clone() {
                        unregister_codex_if_released(&home, &cfg);
                    }
                    self.0.codex_applied.send_modify(|v| *v += 1);
                }
                match slots::apply(&layout, store.as_ref(), &[]) {
                    Ok(r) => {
                        self.0.applied.send_modify(|v| *v += 1);
                        tracing::warn!(removed = r.removed, "forgot every token delivered to this node");
                        Ok(json!({"forgotten": true}))
                    }
                    Err(e) => Ok(json!({"forgotten": false, "error": e.to_string()})),
                }
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    async fn notification(&self, _peer: &Peer, method: &str, p: Value) {
        if method != ext::method::READING_UPDATE {
            return;
        }
        let Ok(update) = serde_json::from_value::<ext::Readings>(p) else {
            tracing::warn!("a reading update that isn't readings");
            return;
        };
        if let Some(c) = coordinator::current(&self.0.coordinator) {
            let node = self.0.node.lock().await.clone();
            coordinator::take_readings(&c, &node, &update.readings);
        }
        if let Some(hub) = self.0.hub.lock().await.clone() {
            for r in &update.readings {
                hub.take_codex_reading(r).await;
            }
        }
    }
}

impl Shared {
    /// `_fleetlayer.dev/harness/account`: the account a Claude session starts, resumes or moves on, as the variables
    /// that put it there. Empty with `why` when there's nothing to choose: the session then starts as it would have.
    async fn pick_account(&self, ask: &ext::AccountPick) -> ext::AccountPicked {
        let none = |why: String| ext::AccountPicked { why: Some(why), ..Default::default() };
        if ask.harness != "claude" {
            return none(format!("this plugin chooses Claude accounts, not {}'s", ask.harness));
        }
        let Some(c) = coordinator::current(&self.0.coordinator) else {
            return none("the account coordinator isn't running here".into());
        };
        let limit = ask.limited.then(|| coordinator::model::Menu {
            shown_at: ask.limit_shown_at.map(|t| t.as_millisecond()),
            resets_at: ask.limit_resets_at.map(|t| t.as_millisecond()),
        });
        match c.pick(ask.session_id.as_deref(), limit).await {
            Ok(p) => {
                tracing::info!(session = ?ask.session_id, limited = ask.limited, account = %p.label, "chose an account");
                ext::AccountPicked {
                    env: claude::session_env(&p.slot).into_iter().collect(),
                    account: Some(p.label),
                    current: p.current,
                    same: p.same,
                    why: None,
                }
            }
            Err(why) => {
                tracing::warn!(session = ?ask.session_id, limited = ask.limited, "{why}");
                none(why)
            }
        }
    }

    /// The Codex bundle, on a node: from the hub's pinned key only, then applied when this machine opted in.
    async fn apply_codex(&self, a: &SyncApply) -> Result<Value, RpcError> {
        let cfg = self.0.codex.lock().await.clone().ok_or_else(|| RpcError::refused("not a node"))?;
        let home = self.0.home.lock().await.clone().ok_or_else(|| RpcError::refused("not a node"))?;
        // Not opted in: nothing from the bundle is looked at or kept, and no source is pinned for it. A sign-in the
        // hub made before the machine opted out goes.
        // Answered as applied (there's nothing to apply), so the hub's node doesn't send it again and again.
        if !cfg.enabled {
            if let Err(e) = codex::opted_out(&cfg).await {
                tracing::error!("signing Codex out after codex: true was turned off: {e}");
            }
            unregister_codex_if_released(&home, &cfg);
            return Ok(json!({"applied": true, "codex": "not opted in (codex: true): nothing applied"}));
        }
        let pins = home.join(".local/state/fleetlayer/ai-auth/sources.json");
        let from = self.0.from.lock().await.clone();
        let key = self.0.key.lock().await.clone();
        let pin_change = match check_codex_source(&pins, a, from.as_deref(), key.as_deref()) {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("{e}");
                return Ok(json!({"applied": false, "error": e}));
            }
        };
        let item = a
            .items
            .iter()
            .find(|i| i.name == codex::ITEM)
            .ok_or_else(|| RpcError::invalid_params(format!("no {}", codex::ITEM)))?;
        let delivered: Vec<codex::Delivered> = serde_json::from_str(&item.content).map_err(RpcError::invalid_params)?;
        // The new credential is redacted from before it's used; the old one only once the hub has let go of it.
        if let Some(mine) = delivered.iter().find(|d| d.number == cfg.account) {
            register_incoming_codex(&home, mine);
        }
        let mut answer = match codex::apply(&cfg, &delivered).await {
            Ok(done) => {
                tracing::info!(version = a.version, outcome = ?done, "applied the Codex bundle");
                unregister_codex_if_released(&home, &cfg);
                self.0.codex_applied.send_modify(|v| *v += 1);
                let left = |l: &codex::Left| match l {
                    codex::Left::Nothing => "nothing to let go",
                    codex::Left::SignedOut => "signed out",
                    codex::Left::Theirs => "Codex had another sign-in by then: left as it is",
                    codex::Left::Undecided => "can't tell whose sign-in Codex has: kept",
                };
                let outcome = match &done {
                    codex::Applied::NotOptedIn(l) => format!("not opted in (codex: true): {}", left(l)),
                    codex::Applied::SignedIn(n) => format!("signed in with account {n}"),
                    codex::Applied::Unchanged(n) => format!("already signed in with account {n}"),
                    codex::Applied::Released(l) => left(l).to_string(),
                    codex::Applied::Missing => format!("no account {} in the bundle", cfg.account),
                };
                json!({"applied": true, "codex": outcome})
            }
            Err(e) => {
                tracing::error!("signing Codex in: {e}");
                // Still redacted: whatever the hub's sign-in here is now (the old one, if the new one was refused).
                unregister_codex_if_released(&home, &cfg);
                json!({"applied": false, "error": e})
            }
        };
        if let Some(c) = &pin_change {
            answer["pinChanged"] = c.to_json();
        }
        Ok(answer)
    }
}

/// Whether a Codex bundle may be applied: signed, by the very key this node already trusts for the hub's tokens
/// bundle. It's never pinned on first sight on its own: any node can run a plugin of this name and publish a bundle of
/// the same name, and a Codex sign-in from the wrong source would run this machine's Codex on someone else's account.
/// Then the usual check, for its version (a stale copy sent again is refused).
/// Where this machine's bundle pins are kept. Never applied unchecked: without its home, the plugin can't read them,
/// so a bundle is refused.
fn pins_file(home: Option<PathBuf>) -> Result<PathBuf, String> {
    home.map(|h| h.join(".local/state/fleetlayer/ai-auth/sources.json"))
        .ok_or_else(|| "this plugin isn't set up yet (no home): refused".to_string())
}

/// Whether a tokens bundle may be applied: always signed (the hub always signs, so an unsigned one serves no real
/// setup and could only be forged: with `from:` and no key pinned, a control plane naming the hub as sender could
/// otherwise write its own accounts into every slot, or empty them), then the usual check.
fn check_tokens_source(
    pins: &std::path::Path,
    a: &SyncApply,
    configured: Option<&str>,
    key: Option<&str>,
) -> Result<Option<fleetlayer_secrets::pin::PinChange>, String> {
    if signer_of(a)?.is_none() {
        return Err(format!(
            "{BUNDLE} arrived unsigned: refused (the hub signs every one). If this machine has no key for its hub yet, \
             set `key:` in this plugin's config to the key `fleetlayer secrets keys <the hub's folder>/signing-key` \
             prints on the hub's machine"
        ));
    }
    check_source(pins, a, configured, key)
}

fn check_codex_source(
    pins: &std::path::Path,
    a: &SyncApply,
    configured: Option<&str>,
    key: Option<&str>,
) -> Result<Option<fleetlayer_secrets::pin::PinChange>, String> {
    signer_of(a)?.ok_or_else(|| format!("{} arrived unsigned: refused", codex::BUNDLE))?;
    // The key this machine's config names is the hub's; without one, the tokens bundle's pinned key vouches for it,
    // read under the same lock as this check (a rotation can't slip between).
    let vouched = key.is_none().then_some(BUNDLE);
    check_source_with(pins, a, configured, key, vouched)
}

/// How a publish went for one target.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Sent {
    /// It has it.
    Applied,
    /// The node sends it again by itself: the target is offline, or waits for the person's approval.
    Owed,
    /// Access control refused it: not tried again for an hour.
    Refused,
    /// Anything else: tried again next round.
    Failed,
}

/// Read a publish's answer for `target`.
fn sent(answer: &Value, target: &str) -> Sent {
    let Some(x) = answer["results"].as_array().into_iter().flatten().find(|x| x["target"].as_str() == Some(target))
    else {
        return Sent::Failed;
    };
    if x["ok"] == true {
        return Sent::Applied;
    }
    let e = x["error"].as_str().unwrap_or_default();
    if e.contains("is offline") || e.contains("waiting for the person to approve request") {
        Sent::Owed
    } else if e.contains("may not") || e.contains("refused request") || e.contains("only with a reason") {
        Sent::Refused
    } else {
        Sent::Failed
    }
}

/// The targets a round of Codex bundles goes to: the hub's targets, then those it sent a bundle before that have left
/// them (`true`: they get an empty one). Together they're the bundle's whole set.
fn codex_round(current: &[String], known: &std::collections::BTreeSet<String>) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = current.iter().map(|t| (t.clone(), false)).collect();
    out.extend(known.iter().filter(|t| !current.contains(t)).map(|t| (t.clone(), true)));
    out
}

/// How often a target that left the hub's targets is sent its empty bundle again until it has it.
const LEAVING_EVERY: Duration = Duration::from_secs(1800);
/// How long a target refused by access control waits before the next try.
const REFUSED_WAIT: Duration = Duration::from_secs(3600);
/// How long a leaving target is tried while access control refuses it, before the hub gives up on it.
const LEAVING_GIVE_UP: Duration = Duration::from_secs(24 * 3600);

/// The hub's Codex bundles: one per target, sealed to it and holding only its own account (none when it didn't opt
/// in), sent when what that target should hold changes. A target that hasn't said whether it opted in gets nothing.
///
/// A target that leaves the hub's targets is sent an empty bundle, so the hub's sign-in comes off it, every half hour
/// until it has applied it; the hub remembers which targets it sent a Codex bundle (`codex-targets.json` in its
/// folder), so that holds across restarts. Every publication names the whole set (the targets and those still
/// leaving), so the node forgets the bundle for anyone else.
async fn codex_publish_loop(peer: Peer, hub: Arc<hub::Hub>, key: fleetlayer_secrets::sign::BundleKey) {
    // target -> (what it was last sent, when it may be tried again even if that's unchanged)
    let mut last: std::collections::HashMap<String, (String, Option<std::time::Instant>)> = Default::default();
    // Leaving targets access control refuses, since when.
    let mut refused_since: std::collections::HashMap<String, std::time::Instant> = Default::default();
    let known_file = hub.codex_targets_file();
    let mut known: std::collections::BTreeSet<String> =
        std::fs::read(&known_file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    tokio::time::sleep(Duration::from_secs(5)).await;
    while !peer.is_closed() {
        let round = codex_round(hub.targets(), &known);
        let all: Vec<String> = round.iter().map(|(t, _)| t.clone()).collect();
        let before = known.clone();
        for (target, gone) in &round {
            let gone = *gone;
            let items = if gone {
                vec![]
            } else {
                match hub.codex_for(target).await {
                    Some(items) => items,
                    None => continue,
                }
            };
            let json = serde_json::to_string(&items).unwrap_or_default();
            let digest = hex::encode(Sha256::digest(json.as_bytes()));
            if let Some((d, again)) = last.get(target)
                && *d == digest
                && again.is_none_or(|t| std::time::Instant::now() < t)
            {
                continue;
            }
            let version = jiff::Timestamp::now().as_millisecond() as u64;
            let p = SyncPublish {
                bundle: codex::BUNDLE.into(),
                version,
                secret: true,
                targets: vec![SyncTarget { node: target.clone() }],
                items: signed_items(&key, Bundle::Codex, version, json),
                all_targets: Some(all.clone()),
            };
            match peer.request_within::<_, Value>(ext::method::SYNC_PUBLISH, &p, Duration::from_secs(90)).await {
                Ok(r) => {
                    let how = sent(&r, target);
                    tracing::info!(target = %target, accounts = items.len(), leaving = gone, version, outcome = ?how, "published the Codex bundle");
                    let now = std::time::Instant::now();
                    match (how, gone) {
                        // A leaving target has its empty bundle: it's done with.
                        (Sent::Applied, true) => {
                            known.remove(target);
                            last.remove(target);
                        }
                        (Sent::Owed, true) => {
                            last.insert(target.clone(), (digest, Some(now + LEAVING_EVERY)));
                        }
                        (Sent::Applied | Sent::Owed, false) => {
                            known.insert(target.clone());
                            last.insert(target.clone(), (digest, None));
                        }
                        // A leaving target refused for a day: given up, and said (it keeps the hub's sign-in until it's
                        // signed out there by hand).
                        (Sent::Refused, true)
                            if refused_since.entry(target.clone()).or_insert(now).elapsed() >= LEAVING_GIVE_UP =>
                        {
                            tracing::warn!(target = %target, "gave up sending an empty Codex bundle to a target that left: access control refuses it");
                            hub.codex_gave_up(target).await;
                            known.remove(target);
                            last.remove(target);
                            refused_since.remove(target);
                        }
                        (Sent::Refused, _) => {
                            last.insert(target.clone(), (digest, Some(now + REFUSED_WAIT)));
                        }
                        (Sent::Failed, _) => {}
                    }
                }
                Err(e) => tracing::warn!("publishing the Codex bundle to {target}: {e}"),
            }
        }
        if known != before
            && let Err(e) = std::fs::write(&known_file, serde_json::to_vec(&known).unwrap_or_default())
        {
            tracing::warn!("remembering the Codex bundle's targets: {e}");
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

/// The hub's ChatGPT sign-ins renewed when due (`chatgpt::due`), and each one's Codex usage read and published, every ten
/// minutes. A renewal that fails or doesn't run shows in the heartbeat once the token is near its end
/// (`codex::problems`).
async fn chatgpt_loop(peer: Peer, hub: Arc<hub::Hub>) {
    tokio::time::sleep(Duration::from_secs(20)).await;
    while !peer.is_closed() {
        hub.renew_chatgpt().await;
        let readings = hub.chatgpt_usage().await;
        if !readings.is_empty() {
            peer.notify(ext::method::READING_PUBLISH, &ext::Readings { readings });
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

/// The node's Codex rounds: a `codex.account` reading after each bundle and every half hour, and a
/// `codex.token_health` check when the hub's sign-in is new, a day after the last, and an hour after a failed one.
async fn codex_loop(
    peer: Peer,
    cfg: codex::NodeCfg,
    node: String,
    home: PathBuf,
    mut applied: tokio::sync::watch::Receiver<u64>,
) {
    // `codex: true` turned off since the hub signed this machine in: that sign-in goes now, not at the next bundle.
    match codex::opted_out(&cfg).await {
        Ok(codex::Left::Nothing) => {}
        Ok(left) => tracing::warn!(?left, "codex: true is off: let go of the Codex sign-in the hub made"),
        Err(e) => tracing::error!("signing Codex out after codex: true was turned off: {e}"),
    }
    unregister_codex_if_released(&home, &cfg);
    tokio::time::sleep(Duration::from_secs(25)).await;
    let mut last_check: Option<(jiff::Timestamp, bool, String)> = None;
    let mut last_account: Option<std::time::Instant> = None;
    let mut changed = true;
    while !peer.is_closed() {
        let mut readings = vec![];
        if changed || last_account.is_none_or(|t| t.elapsed() >= Duration::from_secs(1800)) {
            readings.push(codex::account_reading(&cfg, &node).await);
            last_account = Some(std::time::Instant::now());
        }
        let fp = codex::managed(&cfg).map(|m| m.fingerprint);
        if codex::check_due(last_check.clone(), fp.as_deref(), jiff::Timestamp::now())
            && let Some(r) = codex::check(&cfg, &node).await
        {
            let ok = r["data"]["ok"] == true;
            if !ok {
                tracing::warn!("Codex doesn't work with the hub's sign-in: {}", r["data"]["error"]);
            }
            last_check = Some((jiff::Timestamp::now(), ok, fp.unwrap_or_default()));
            readings.push(r);
        }
        let readings: Vec<ext::Reading> = readings.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect();
        if !readings.is_empty() {
            peer.notify(ext::method::READING_PUBLISH, &ext::Readings { readings });
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(240)) => changed = false,
            _ = applied.changed() => changed = true,
        }
    }
}

/// The hub's subscription to the machines' Codex readings (with claude.usage when the node half runs here too): the
/// latest of each now, then updates (`notification`).
async fn hub_subscribe(peer: Peer, hub: Arc<hub::Hub>, kinds: Vec<String>) {
    loop {
        let asked = peer
            .request_within::<_, ext::Readings>(
                ext::method::READING_SUBSCRIBE,
                &json!({ "kinds": kinds }),
                Duration::from_secs(30),
            )
            .await;
        match asked {
            Ok(latest) => {
                for r in &latest.readings {
                    hub.take_codex_reading(r).await;
                }
                return;
            }
            // Not granted: asking again can't help (a change to node.yaml restarts the plugin), so say it once.
            Err(e) if not_granted(&e) => {
                tracing::warn!(
                    "the hub can't show Codex usage: {e}. Add reading.subscribe to the ai-auth plugin's grants to see it"
                );
                return;
            }
            Err(e) => {
                tracing::warn!("subscribing to the machines' Codex readings: {e}; trying again in a minute");
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        }
    }
}

/// Whether the node refused a request because node.yaml doesn't grant it.
fn not_granted(e: &RpcError) -> bool {
    e.data.as_ref().is_some_and(|d| d["reason"] == "not_granted")
}

/// Check each managed slot's token when it's due (`health::due`), and publish a `claude.token_health` reading for each
/// check. Looks every four minutes, and straight after a bundle is applied, and reports the plugin's status each time
/// (the node counts a plugin that reported and then goes quiet for five minutes as failing).
///
/// Claude Code is looked up again each round, so a binary that was missing or replaced is picked up. When it's
/// missing or won't run, that's this machine's problem, not the tokens': the status says so and the accounts are
/// left as they were.
async fn health_loop(
    peer: Peer,
    layout: slots::Layout,
    store: Arc<dyn store::Store>,
    find: impl Fn() -> String + Send + 'static,
    mut applied: tokio::sync::watch::Receiver<u64>,
    coordinator: coordinator::Slot,
) {
    let mut history = health::History::new();
    tokio::time::sleep(Duration::from_secs(20)).await;
    while !peer.is_closed() {
        let claude = health::Claude { bin: find() };
        let managed = layout.managed();
        let fingerprint = |slot: &str| match store.read(slot) {
            Ok(Some(stored)) => health::fingerprint(&stored),
            Ok(None) => "none".into(),
            Err(e) => format!("unreadable: {e}"),
        };
        let round = health::round(&claude, &managed, fingerprint, &mut history).await;
        if let Some(c) = coordinator::current(&coordinator) {
            for (uuid, ok, why) in &round.checked {
                c.token_checked(uuid, *ok, why.as_deref());
            }
        }
        if !round.readings.is_empty() {
            peer.notify(ext::method::READING_PUBLISH, &ext::Readings { readings: round.readings });
        }
        if let Some(p) = &round.problem {
            tracing::warn!("token checks can't run: {p}");
        }
        let hub_problem = HUB_PROBLEM.lock().unwrap_or_else(|e| e.into_inner()).clone();
        peer.notify(
            ext::method::PLUGIN_STATUS,
            &ext::PluginStatusReport {
                problem: hub_problem.or(round.problem),
                detail: json!({"claude": claude.bin, "accounts": managed.len(), "checked": history.len()}),
            },
        );
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(240)) => {}
            _ = applied.changed() => {}
        }
    }
}

/// The hub's rounds: usage and age readings every five minutes, and a heartbeat after each.
async fn hub_poll_loop(peer: Peer, hub: Arc<hub::Hub>) {
    tokio::time::sleep(Duration::from_secs(5)).await;
    while !peer.is_closed() {
        let (readings, problems) = hub.poll().await;
        if !readings.is_empty() {
            peer.notify(ext::method::READING_PUBLISH, &ext::Readings { readings });
        }
        for p in &problems {
            tracing::warn!("the hub: {p}");
        }
        hub.beat(&problems).await;
        tokio::time::sleep(Duration::from_secs(300)).await;
    }
}

/// Where a hub without a `hub:` folder keeps its bundle signing key: beside its tokens file
/// (`fleetlayer move` carries both).
fn signing_key_beside(tokens_file: &Path) -> PathBuf {
    let mut name = tokens_file.file_name().unwrap_or_default().to_os_string();
    name.push(".signing-key");
    tokens_file.with_file_name(name)
}

/// The two bundles the hub publishes: Claude's setup tokens, and the Codex credentials.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Bundle {
    Tokens,
    Codex,
}

impl Bundle {
    fn name(self) -> &'static str {
        match self {
            Bundle::Tokens => BUNDLE,
            Bundle::Codex => codex::BUNDLE,
        }
    }

    fn item(self) -> &'static str {
        match self {
            Bundle::Tokens => "accounts.json",
            Bundle::Codex => codex::ITEM,
        }
    }

    /// The file's accounts, checked, written again as the bundle carries them; with how many there are.
    fn parse(self, text: &str) -> Result<(String, usize), String> {
        match self {
            Bundle::Tokens => serde_json::from_str::<Vec<slots::Account>>(text)
                .map(|a| (serde_json::to_string(&a).unwrap_or_default(), a.len())),
            Bundle::Codex => serde_json::from_str::<Vec<codex::Delivered>>(text)
                .map(|a| (serde_json::to_string(&a).unwrap_or_default(), a.len())),
        }
        .map_err(|e| e.to_string())
    }
}

/// The hub's signing key's file, once it publishes: where a rotation statement is kept beside it.
static KEY_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// A bundle's items for `version`, signed with the hub's key so targets trust it wherever the hub runs.
fn signed_items(
    key: &fleetlayer_secrets::sign::BundleKey,
    bundle: Bundle,
    version: u64,
    json: String,
) -> Vec<SyncItem> {
    let mut items = vec![SyncItem::text(bundle.item(), json)];
    // Within 30 days of a rotation, the old key's statement handing over to this one, for targets still on the old.
    if let Some(statement) =
        KEY_FILE.get().and_then(|f| fleetlayer_secrets::sign::rotation_for(f, jiff::Timestamp::now().as_millisecond()))
    {
        items.push(SyncItem::text(fleetlayer_secrets::sign::ROTATION_ITEM, statement));
    }
    let parts: Vec<fleetlayer_secrets::sign::Part> = items
        .iter()
        .map(|i| fleetlayer_secrets::sign::Part { name: &i.name, content: &i.content, mode: None, link: None })
        .collect();
    let sig = key.sign(bundle.name(), version, &parts);
    items.push(SyncItem::text(fleetlayer_secrets::sign::SIGNATURE_ITEM, sig));
    items
}

/// Publish a bundle's file whenever its contents change.
async fn publish_loop(
    peer: Peer,
    bundle: Bundle,
    file: PathBuf,
    targets: Vec<String>,
    key: fleetlayer_secrets::sign::BundleKey,
) {
    let mut last = String::new();
    tokio::time::sleep(Duration::from_secs(3)).await;
    while !peer.is_closed() {
        match std::fs::read_to_string(&file) {
            Ok(text) => {
                let digest = hex::encode(Sha256::digest(text.as_bytes()));
                if digest != last {
                    match bundle.parse(&text) {
                        Err(e) => tracing::error!("{}: {e}", file.display()),
                        Ok((json, accounts)) => {
                            let version = jiff::Timestamp::now().as_millisecond() as u64;
                            let p = SyncPublish {
                                bundle: bundle.name().into(),
                                version,
                                secret: true,
                                targets: targets.iter().map(|n| SyncTarget { node: n.clone() }).collect(),
                                items: signed_items(&key, bundle, version, json),
                                all_targets: None,
                            };
                            match peer
                                .request_within::<_, Value>(ext::method::SYNC_PUBLISH, &p, Duration::from_secs(90))
                                .await
                            {
                                Ok(r) => {
                                    tracing::info!(bundle = bundle.name(), accounts, version, results = %r["results"], "published");
                                    last = digest;
                                }
                                Err(e) => tracing::warn!("publishing {}: {e}", bundle.name()),
                            }
                        }
                    }
                }
            }
            Err(e) => tracing::warn!("reading {}: {e}", file.display()),
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// Whether this delivery comes from the bundle's trusted source (`fleetlayer_secrets::pin`), checking its signature if
/// it has one. A change of trusted source is logged here and answered to the node.
fn check_source(
    pins: &std::path::Path,
    a: &SyncApply,
    configured: Option<&str>,
    key: Option<&str>,
) -> Result<Option<fleetlayer_secrets::pin::PinChange>, String> {
    check_source_with(pins, a, configured, key, None)
}

fn check_source_with(
    pins: &std::path::Path,
    a: &SyncApply,
    configured: Option<&str>,
    key: Option<&str>,
    vouched_by: Option<&str>,
) -> Result<Option<fleetlayer_secrets::pin::PinChange>, String> {
    let signer = signer_of(a)?;
    // A rotation statement, when the bundle carries one that its old key signed and that's fresh by this machine's
    // clock (covered by the bundle's signature too, as every item is): the pinned key's word that the signer replaces
    // it (sc-7970).
    let now = jiff::Timestamp::now().as_millisecond();
    let rotation = a
        .items
        .iter()
        .find(|i| i.name == fleetlayer_secrets::sign::ROTATION_ITEM)
        .and_then(|i| fleetlayer_secrets::sign::verify_rotation_at(&i.content, now).ok());
    let rules = fleetlayer_secrets::pin::Rules {
        from_node: configured,
        key,
        rotation: rotation.as_ref().map(|(o, n)| (o.as_str(), n.as_str())),
        vouched_by,
    };
    let change = fleetlayer_secrets::pin::check(pins, &a.bundle, &a.from, signer.as_deref(), a.version, &rules)?;
    if let Some(c) = &change {
        tracing::warn!(bundle = %c.bundle, was = ?c.was, now = %c.now, "the bundle's trusted source changed");
    }
    Ok(change)
}
/// The key that signed a delivered bundle, if it's signed (`fleetlayer_secrets::sign`); an error when its signature
/// doesn't hold.
fn signer_of(a: &SyncApply) -> Result<Option<String>, String> {
    let parts: Vec<fleetlayer_secrets::sign::Part> = a
        .items
        .iter()
        .map(|i| fleetlayer_secrets::sign::Part {
            name: &i.name,
            content: &i.content,
            mode: i.mode,
            link: i.link.as_deref(),
        })
        .collect();
    fleetlayer_secrets::sign::verify(&a.bundle, a.version, &parts)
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
    // `demo`: the hub's page with made-up accounts, for screenshots (hub_demo.rs). Otherwise a node runs it.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("demo") {
        if let Err(e) = hub::demo::run(&args[1..]).await {
            eprintln!("fleetlayer-ai-auth demo: {e}");
            std::process::exit(1);
        }
        return;
    }
    fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(Plugin::default())))).await;
}

#[cfg(test)]
mod signing_tests {
    use super::*;

    #[test]
    fn the_hub_s_address_is_its_own_setting_else_its_sign_in_base_url() {
        let hub = |extra: serde_json::Value| -> HubSection {
            let mut v = serde_json::json!({"listen": "127.0.0.1:7660"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            serde_json::from_value(v).unwrap()
        };
        assert_eq!(hub(serde_json::json!({})).address(), None);
        let signin = serde_json::json!({"signin": {"issuer": "https://signin.example.com", "secret_file": "s",
            "base_url": "https://hub.example.com"}});
        assert_eq!(hub(signin.clone()).address().as_deref(), Some("https://hub.example.com"));
        let mut both = signin;
        both["address"] = "https://ai.example.com".into();
        assert_eq!(hub(both).address().as_deref(), Some("https://ai.example.com"));
    }

    #[test]
    fn a_missing_grant_is_told_apart_from_a_failure() {
        let mut e = super::RpcError::refused("reading.subscribe isn't granted to plugin ai-auth in node.yaml");
        assert!(!super::not_granted(&e), "no reason given");
        e.data = Some(serde_json::json!({"reason": "not_granted", "grant": "reading.subscribe"}));
        assert!(super::not_granted(&e));
    }

    #[test]
    fn the_tokens_bundle_is_signed_and_a_target_trusts_it_after_the_hub_moves() {
        let d = tempfile::tempdir().unwrap();
        let key = fleetlayer_secrets::sign::BundleKey::load_or_create(&d.path().join("hub/signing-key")).unwrap();
        let apply = |from: &str, version: u64| SyncApply {
            bundle: BUNDLE.into(),
            version,
            items: signed_items(&key, Bundle::Tokens, version, "[]".into()),
            from: from.into(),
        };
        let pins = d.path().join("sources.json");
        for (from, version) in [("laptop", 1), ("server-aiauthhub", 2)] {
            let a = apply(from, version);
            let signer = signer_of(&a).unwrap();
            assert_eq!(signer.as_deref(), Some(key.id().as_str()));
            fleetlayer_secrets::pin::check(
                &pins,
                BUNDLE,
                &a.from,
                signer.as_deref(),
                version,
                &fleetlayer_secrets::pin::Rules { key: Some(&key.id()), ..Default::default() },
            )
            .unwrap_or_else(|e| panic!("{from}: {e}"));
        }
        let mut forged = apply("agents", 3);
        forged.items[0].content = "[{\"slot\": 2}]".into();
        assert!(signer_of(&forged).is_err(), "a changed bundle doesn't verify");
        assert_eq!(signing_key_beside(Path::new("/h/tokens.json")), Path::new("/h/tokens.json.signing-key"));
    }

    /// The Codex bundle is taken only when signed by the key already trusted for the tokens: never pinned on first
    /// sight on its own, so another node's self-signed bundle is refused.
    #[test]
    fn a_codex_bundle_is_taken_only_from_the_key_trusted_for_the_tokens() {
        let d = tempfile::tempdir().unwrap();
        let hub = fleetlayer_secrets::sign::BundleKey::load_or_create(&d.path().join("hub-key")).unwrap();
        let other = fleetlayer_secrets::sign::BundleKey::load_or_create(&d.path().join("other-key")).unwrap();
        let pins = d.path().join("sources.json");
        let codex = |key: &fleetlayer_secrets::sign::BundleKey, from: &str, version: u64| SyncApply {
            bundle: codex::BUNDLE.into(),
            version,
            items: signed_items(key, Bundle::Codex, version, "[]".into()),
            from: from.into(),
        };
        // Before the tokens have pinned the hub, no Codex bundle is taken, not even the hub's.
        let e = check_codex_source(&pins, &codex(&hub, "server", 1), None, None).unwrap_err();
        assert!(e.contains("none is trusted here yet"), "{e}");
        assert_eq!(
            fleetlayer_secrets::pin::pinned(&pins, codex::BUNDLE).unwrap(),
            None,
            "nothing pinned on first sight"
        );
        // The tokens pin the hub's key.
        let tokens = SyncApply {
            bundle: BUNDLE.into(),
            version: 1,
            items: signed_items(&hub, Bundle::Tokens, 1, "[]".into()),
            from: "server".into(),
        };
        // A hub this machine hasn't been told to trust: refused, never pinned on sight (sc-7968). With its key
        // configured (`key:`), pinned.
        // Unsigned tokens, even from the `from:` node with nothing pinned: refused (review: a forged bundle could
        // otherwise write or empty every slot). No home: refused too.
        let mut unsigned_tokens = tokens.clone();
        unsigned_tokens.items.retain(|i| i.name != fleetlayer_secrets::sign::SIGNATURE_ITEM);
        let e = check_tokens_source(&pins, &unsigned_tokens, Some("server"), None).unwrap_err();
        assert!(e.contains("arrived unsigned") && e.contains("key:"), "{e}");
        assert!(pins_file(None).is_err());
        let e = check_source(&pins, &tokens, None, None).unwrap_err();
        assert!(e.contains("hasn't been told to trust") && e.contains(&hub.id()), "{e}");
        check_source(&pins, &tokens, None, Some(&hub.id())).unwrap();
        // Another node's self-signed bundle is refused; so is an unsigned one.
        let e = check_codex_source(&pins, &codex(&other, "agents", 2), None, None).unwrap_err();
        assert!(e.contains("another key"), "{e}");
        let mut unsigned = codex(&hub, "server", 3);
        unsigned.items.truncate(1);
        assert!(check_codex_source(&pins, &unsigned, None, None).unwrap_err().contains("unsigned"));
        // The hub's, from wherever it runs now, is taken; an older version again is not.
        check_codex_source(&pins, &codex(&hub, "server-moved", 5), None, None).unwrap();
        assert!(check_codex_source(&pins, &codex(&hub, "server-moved", 4), None, None).is_err(), "a stale copy");
    }

    /// A target dropped from the hub's targets is still sent an (empty) Codex bundle, and stays in the bundle's set
    /// until it has it; one the hub never sent a bundle isn't.
    #[test]
    fn a_target_that_left_gets_an_empty_codex_bundle() {
        let known: std::collections::BTreeSet<String> = ["laptop".to_string(), "server".to_string()].into();
        let round = codex_round(&["server".to_string(), "pi".to_string()], &known);
        assert_eq!(round, [("server".to_string(), false), ("pi".to_string(), false), ("laptop".to_string(), true)]);
        assert_eq!(sent(&json!({"results": [{"target": "laptop", "ok": true}]}), "laptop"), Sent::Applied);
        let offline = json!({"results": [{"target": "laptop", "ok": false, "error": "node laptop is offline; …"}]});
        assert_eq!(sent(&offline, "laptop"), Sent::Owed);
        let refused = json!({"results": [{"target": "pi", "ok": false, "error": "-@hub may not sync sync:x@pi"}]});
        assert_eq!(sent(&refused, "pi"), Sent::Refused);
        assert_eq!(sent(&json!({"results": []}), "pi"), Sent::Failed);
    }

    /// A rotation keeps the live credential redacted until the new one is signed in; once the hub lets go, nothing
    /// stays listed; a refused new one leaves only the live one.
    #[test]
    fn a_rotated_codex_credential_stays_redacted_until_the_new_one_is_signed_in() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let cfg = codex::NodeCfg {
            enabled: true,
            account: 1,
            bin: "codex".into(),
            state: home.join("state"),
            signal: home.join("signal"),
            codex_home: home.join(".codex"),
        };
        std::fs::create_dir_all(&cfg.state).unwrap();
        let claim = |secret: &str| {
            let m = codex::Managed {
                number: 1,
                kind: codex::Kind::ApiKey,
                fingerprint: codex::fingerprint(secret),
                last4: codex::last4(secret),
                expires_at: None,
                applied_at: jiff::Timestamp::now(),
                undecided: None,
            };
            std::fs::write(cfg.state.join("codex-managed.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        };
        let listed = || -> Vec<String> {
            fleetlayer_secrets::registry::read(home, CODEX_SOURCE).into_iter().map(|s| s.value).collect()
        };
        let (old, new) = ("sk-proj-old-aaaaaaaaaaaaaaaaaaaaaaaa", "sk-proj-new-bbbbbbbbbbbbbbbbbbbbbbbb");
        let delivered = |secret: &str| codex::Delivered {
            number: 1,
            kind: codex::Kind::ApiKey,
            secret: secret.into(),
            label: None,
            expires_at: None,
            tokens: None,
        };
        claim(old);
        register_incoming_codex(home, &delivered(old));
        // The new one arrives: both are redacted while it signs in.
        register_incoming_codex(home, &delivered(new));
        assert_eq!(listed(), [old, new]);
        // Refused: only the live one stays.
        unregister_codex_if_released(home, &cfg);
        assert_eq!(listed(), [old]);
        // Signed in with the new one: only that.
        register_incoming_codex(home, &delivered(new));
        claim(new);
        unregister_codex_if_released(home, &cfg);
        assert_eq!(listed(), [new]);
        // The hub let go: nothing.
        std::fs::remove_file(cfg.state.join("codex-managed.json")).unwrap();
        unregister_codex_if_released(home, &cfg);
        assert!(listed().is_empty());
    }

    /// With `from:` naming the hub's node (as the guide recommends), the tokens are trusted by node, and so is the
    /// Codex bundle: from that node only, signed by the key the config names (`key:`).
    #[test]
    fn with_from_the_codex_bundle_is_taken_from_that_node_only() {
        let d = tempfile::tempdir().unwrap();
        let hub = fleetlayer_secrets::sign::BundleKey::load_or_create(&d.path().join("hub-key")).unwrap();
        let other = fleetlayer_secrets::sign::BundleKey::load_or_create(&d.path().join("other-key")).unwrap();
        let pins = d.path().join("sources.json");
        let codex = |key: &fleetlayer_secrets::sign::BundleKey, from: &str, version: u64| SyncApply {
            bundle: codex::BUNDLE.into(),
            version,
            items: signed_items(key, Bundle::Codex, version, "[]".into()),
            from: from.into(),
        };
        let from = Some("server-aiauthhub");
        // Its key named in the config too: a new key is never pinned on sight, even from the configured node.
        let hub_id = hub.id();
        assert!(
            check_codex_source(&pins, &codex(&other, "agents", 1), from, Some(&hub_id))
                .unwrap_err()
                .contains("only from")
        );
        check_codex_source(&pins, &codex(&hub, "server-aiauthhub", 2), from, Some(&hub_id)).unwrap();
        assert!(
            check_codex_source(&pins, &codex(&other, "server-aiauthhub", 3), from, Some(&hub_id))
                .unwrap_err()
                .contains("not the key")
        );
        let mut unsigned = codex(&hub, "server-aiauthhub", 4);
        unsigned.items.truncate(1);
        assert!(check_codex_source(&pins, &unsigned, from, Some(&hub_id)).is_err());
        check_codex_source(&pins, &codex(&hub, "server-aiauthhub", 5), from, Some(&hub_id)).unwrap();
    }
}
