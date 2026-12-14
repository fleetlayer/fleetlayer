//! The node's config: `~/.config/fleetlayer/node.yaml` (or `$FLEETLAYER_CONFIG`). Every field is optional; with no
//! file at all the node runs with no plugins, named after the machine.
//!
//! ```yaml
//! name: laptop            # the name the control plane knows this node by
//! control:
//!   url: wss://control.example.com/v1/link
//!   token_file: ~/.config/fleetlayer/node-token
//! harnesses:             # what sessions started here run with (`fleetlayer session start`)
//!   claude: { args: [--permission-mode, acceptEdits] }
//!   codex: { models: [gpt-6, gpt-6-mini] }   # the models offered for it (Claude Code's has a default list)
//! presets:               # named ways to start a session (`--preset`, the phone's New Session)
//!   - { name: Opus high, harness: claude, model: opus, effort: high }
//! session_commands: [/compact, /clear]   # the slash commands that may be typed into sessions (default: each harness's own list)
//! blocked_messages: refuse               # a message to a session waiting on its person: refuse (default) or queue
//! capacity:              # refuse a start, resume or handoff onto this node when it's full (all off unless set)
//!   max_sessions: 30
//!   memory_pressure: critical   # from the capacity plugin's reading, as is:
//!   max_swap_rate: 20M   # swapping out more than this a second over the last minute
//!   idle_after: 30m      # a node.idle event once nothing here has worked this long
//! projects:              # group sessions by tab name, then folder, first match wins; the rest are "Other"
//!   - { name: VisualCI, tabs: ["visualci*"], folders: ["~/code/visualci*"] }
//! plugins:
//!   - name: herdr
//!     command: fleetlayer-herdr
//!     config: { program: herdr }
//!     grants: [message.send]
//! ```

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a node is for, when it's only one thing (`role:` in node.yaml).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeRole {
    /// One of a guest door's interviewer nodes (sc-9183): it starts only interviews (the `interviewer` profile), each
    /// fresh, never a resume or a handoff; its sessions get only the interviewer's tools; and it refuses to start one
    /// while the fleet's instructions sit in its home.
    Interviewer,
}

/// What happens to a message for a session waiting on its person.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedMessages {
    #[default]
    Refuse,
    Queue,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeConfig {
    /// The node's name. Default: the machine's name, plus `-<user>` for a user other than the machine's first.
    pub name: Option<String>,
    /// What this node is for, when it's only one thing: `interviewer` for a guest door's interviewer node.
    #[serde(default)]
    pub role: Option<NodeRole>,
    /// The machine's name. Default: its hostname, without a domain.
    pub machine: Option<String>,
    /// The local socket the CLI talks to.
    pub socket: Option<PathBuf>,
    #[serde(default)]
    pub plugins: Vec<PluginConfig>,
    /// The control plane to link to. Without it the node works on its own machine only.
    pub control: Option<ControlConfig>,
    /// When a session has no harness channel (no messaging socket), type the message into its terminal through the
    /// session manager. Default true. Typing can land in the middle of what a person is typing in that tab, so a
    /// machine where people work in the agents' tabs may turn it off; such messages then fail at once instead.
    #[serde(default = "yes")]
    pub typing_fallback: bool,
    /// The agent programs sessions started here run, by harness name (`claude`, `codex`): the arguments every session
    /// started or resumed on this node gets, such as its permission mode. Only this file sets them; a caller can't.
    #[serde(default)]
    pub harnesses: std::collections::BTreeMap<String, HarnessConfig>,
    /// Named ways to start a session (`fleetlayer session start --preset <name>`, the phone's New Session): a harness,
    /// and the model, effort and arguments it runs with, such as Codex on an API-key provider.
    #[serde(default)]
    pub presets: Vec<PresetConfig>,
    /// Give every session started or resumed here Fleetlayer's own MCP tools (`fleetlayer mcp serve`, `docs/mcp.md`),
    /// for the harnesses that take an MCP server per session. Default true.
    #[serde(default = "yes")]
    pub mcp_server: bool,
    /// The slash commands that may be typed into this node's sessions (`fleetlayer session command`, a person's
    /// `POST /v1/sessions/command`), each exactly as written (no arguments). Unset: the ones each session's harness
    /// says run with no arguments and without opening anything in its terminal (Claude Code: `/compact`, `/clear`).
    /// `[]` allows none.
    #[serde(default)]
    pub session_commands: Option<Vec<String>>,
    /// A message to one of this node's sessions while it waits on its person (a question, a permission prompt):
    /// `refuse` (the default: the sender hears what it waits on and its ways out) or `queue` (typed in, to wait in its
    /// queue, as before). A sender can always queue one on purpose (`--queue`).
    #[serde(default)]
    pub blocked_messages: BlockedMessages,
    /// When this node is full (`fleetlayer_protocol::room`): a cap on its sessions and a memory floor read from its
    /// machine's `capacity.host` reading. A start, resume or handoff onto a full node is refused, naming nodes with room.
    #[serde(default)]
    pub capacity: CapacityConfig,
    /// Report the node's health to a monitor (a Gatus external endpoint, say).
    pub heartbeat: Option<HeartbeatConfig>,
    /// Where it runs (`crate::placement`), for the dashboard's Architecture page: corrects what the node finds itself
    /// (`kind`, `provider`), names the machine a VM or container runs on (`host`), or leaves the ports out (`ports:
    /// false`).
    #[serde(default)]
    pub placement: crate::placement::PlacementConfig,
    /// Tools this node shares with sessions on other nodes (`crate::tools`).
    #[serde(default)]
    pub tools: Vec<crate::tools::ToolConfig>,
    /// Commands this node runs, with typed parameters, for sessions on other nodes (`crate::commands`,
    /// `docs/guides/shared-commands.md`).
    #[serde(default)]
    pub commands: Vec<crate::commands::CommandConfig>,
    /// The gateway's address (`http://127.0.0.1:7680`): the node's health includes the gateway's `/healthz`, so a
    /// gateway that keeps dying turns the node's heartbeat red (`fleetlayer up` sets it).
    pub gateway: Option<String>,
    /// Self-update from Fleetlayer's releases (`crate::update`).
    pub update: Option<crate::update::UpdateConfig>,
    /// Install the skills that ship with the release where Claude Code and Codex read them (`crate::skills`).
    /// Default true.
    #[serde(default = "yes")]
    pub skills: bool,
    /// Hooks for role windows (`crate::window`): on one of the role's nodes, `on_end` runs when its window closes;
    /// on a node that only watches the role (a trusted runner), `on_start` and `on_end` both run.
    #[serde(default)]
    pub windows: Vec<crate::window::WindowHooks>,
    /// The full-text index of this node's transcripts (`crate::index`): on by default; `tool_output: true` indexes
    /// what tools answered too; `max_size_mb` (default 2048) is where its size becomes a problem on the node's health.
    #[serde(default)]
    pub transcript_index: crate::index::IndexConfig,
    /// Write the fleet's instructions (`crate::instructions`) for this node's harnesses, once an admin has set some:
    /// on by default; `false` removes what Fleetlayer wrote and writes nothing.
    #[serde(default = "yes")]
    pub instructions: bool,
    /// Where this node proves who it is for workload tokens (`crate::openbao`): the sign-in service's address.
    #[serde(default)]
    pub identity: Option<IdentityConfig>,
    /// The witnesses this node holds the audit log to (`crate::audit`): their keys, a quorum and how late they may be.
    #[serde(default)]
    pub audit: Option<crate::audit::AuditConfig>,
    /// The witnesses this node holds the key transparency log to (`crate::key_log`), in the same shape as `audit`:
    /// their keys, a quorum and how old their cosignatures may be. Required on a node that doesn't trust its plane.
    #[serde(default)]
    pub key_log: Option<crate::audit::AuditConfig>,
    /// OpenBao, for `bao://` references in `fleetlayer secrets run` (`crate::openbao`). Needs `identity`.
    #[serde(default)]
    pub openbao: Option<OpenBaoConfig>,
    /// The person's own instruction files an approved proposal may change (`crate::own_files`, sc-8682): none unless
    /// the person lists one here. Needs `identity` (where their approver devices are pinned).
    #[serde(default)]
    pub own_instructions: Vec<OwnInstructionsConfig>,
    /// Projects to group this node's sessions under, in order (`crate::projects`): each session goes under the first
    /// whose tabs match its tab name, else the first whose folders hold its folder, else `Other`; a project the person
    /// chose for it wins. None: no grouping.
    #[serde(default)]
    pub projects: Vec<crate::projects::ProjectConfig>,
    /// The summaries this node publishes (`crate::sealed`): `sealed: true` seals them from this node's own side, from
    /// its start on, whatever the control plane says, so a plane someone else runs can't keep them readable.
    #[serde(default)]
    pub summaries: SummariesConfig,
    /// Its sessions' names (`crate::sealed_names`): `sealed: true` seals them from this node's own side, from its start
    /// on, whatever the control plane says (sc-10086).
    #[serde(default)]
    pub names: NamesConfig,
    /// Its sessions' transcripts (`crate::sealed_transcripts`): `sealed: true` seals every page and search hit to the
    /// reader who asked, so the control plane carries only ciphertext (sc-10323). Turn it on once its owner's app
    /// opens sealed pages: until then the apps show its conversations as sealed.
    #[serde(default)]
    pub transcripts: TranscriptsConfig,
    /// People's messages to its sessions (`crate::sealed_say`): `sealed: true` takes them only sealed to this node, so
    /// the control plane carries none it can read (sc-10486). Turn it on once the apps people use seal them.
    #[serde(default)]
    pub says: SaysConfig,
}

/// `says:` in node.yaml.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SaysConfig {
    /// Take people's messages only sealed to this node.
    #[serde(default)]
    pub sealed: bool,
}

/// `transcripts:` in node.yaml.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TranscriptsConfig {
    /// Seal every transcript page and search hit to its reader.
    #[serde(default)]
    pub sealed: bool,
}

/// `names:` in node.yaml.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NamesConfig {
    /// Seal its sessions' names, as when the control plane's `sealed_names` is on (one-way).
    #[serde(default)]
    pub sealed: bool,
}

/// `summaries:` in node.yaml.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SummariesConfig {
    /// Seal every summary this node publishes, as when the control plane's `sealed_summaries` is on (one-way).
    #[serde(default)]
    pub sealed: bool,
    /// Seal summaries and session names only to the anchored nodes whose owner, as an admin confirmed it at the sign-in
    /// service, is this node's own (sc-10322). Unset: from the first time the sign-in service shows this node's owner
    /// and another one among the nodes it anchored, for good (sc-10378). `true`: always. `false`: never, to every
    /// anchored node whoever owns it.
    #[serde(default)]
    pub same_owner: Option<bool>,
    /// Catch-ups ("since your last message") a control plane the node doesn't trust may ask for in an hour: 6 unless
    /// set, 0 for none (`plane_limits.rs`, sc-10787). A plane the node trusts isn't limited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catchups_per_hour: Option<u32>,
}

/// One of the person's own instruction files, granted on this node (`own_instructions:`).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OwnInstructionsConfig {
    /// How proposals name it: `<name>@<this node>`. Letters, digits, `-` and `_`.
    pub name: String,
    /// The file (`~/.claude/CLAUDE.md`).
    pub path: String,
    /// Whose file it is: their person ID. Only their approval, signed by their own device, changes it.
    pub person: String,
    /// Their fleet's tenant ID: their device's key must be pinned for that tenant.
    pub tenant: String,
}

/// `capacity:` in node.yaml, all off unless set.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CapacityConfig {
    /// At most this many sessions on this node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_sessions: Option<u32>,
    /// No new session while the machine has more than this in swap (`8G`, `512M`). Swap in use lags: macOS frees it
    /// only as its pages are touched again, so `max_swap_rate` and `memory_pressure` say better what hurts now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_swap: Option<String>,
    /// No new session while the machine swaps out more than this a second over the last minute (`20M`, `20M/s`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_swap_rate: Option<String>,
    /// No new session while the machine's memory pressure is this or worse: `warn` or `critical`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_pressure: Option<String>,
    /// A `node.idle` event once nothing here has worked or waited on a person this long (`30m`, `1h`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_after: Option<String>,
}

impl CapacityConfig {
    /// The limits, checked: a mistake says which setting.
    pub fn limits(&self) -> Result<fleetlayer_protocol::room::Limits, String> {
        let max_swap = match &self.max_swap {
            Some(s) => Some(fleetlayer_protocol::room::parse_size(s).map_err(|e| format!("capacity.max_swap: {e}"))?),
            None => None,
        };
        let max_swap_rate = match &self.max_swap_rate {
            Some(s) => {
                let per_second = s.trim().strip_suffix("/s").unwrap_or(s);
                Some(
                    fleetlayer_protocol::room::parse_size(per_second)
                        .map_err(|e| format!("capacity.max_swap_rate: {e}"))?,
                )
            }
            None => None,
        };
        let l = fleetlayer_protocol::room::Limits {
            max_sessions: self.max_sessions,
            max_swap,
            max_swap_rate,
            memory_pressure: self.memory_pressure.clone(),
            idle_after: match &self.idle_after {
                Some(d) => Some(fleetlayer_protocol::mcp::duration_secs(d, "capacity.idle_after")?),
                None => None,
            },
        };
        l.check()?;
        Ok(l)
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IdentityConfig {
    /// The sign-in service (`https://signin.example.com`).
    pub issuer: String,
    /// People (their IDs, `p_…`) whose phones and computers may put secrets on this node besides its owner, as the
    /// sign-in service records the owner (`fleetlayer identity status` shows it; sc-10117). Empty: the owner only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub put_secrets_from: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenBaoConfig {
    /// OpenBao's address (`https://openbao.example.com`).
    pub address: String,
    /// The JWT auth method's mount (default `fleetlayer`).
    #[serde(default)]
    pub mount: Option<String>,
    /// The role to log in as (default: this node's name).
    #[serde(default)]
    pub role: Option<String>,
    /// The audience of the tokens it trusts (default `openbao-workload`).
    #[serde(default)]
    pub audience: Option<String>,
    /// The KV v2 mount of ask-each-time items (default `secret-ask`), never read without the person's approval.
    #[serde(default)]
    pub ask_mount: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConfig {
    /// Put before Fleetlayer's own arguments (`--name <tab>`, `--resume <id>`).
    #[serde(default)]
    pub args: Vec<String>,
    /// The models offered for it where a session is started (the phone's New Session), as the harness names them.
    /// Default: Fleetlayer's list for the harness (Claude Code's `opus`, `fable`, `sonnet`, `haiku`); none for the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    /// Whether a message to this harness's session with no messaging channel is typed into its terminal. Default: the
    /// node's `typing_fallback`. Lets a machine that turns typing off keep it for one harness that has no channel yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typing: Option<bool>,
}

/// A named way to start a session (`presets:`): its harness, and the model, effort and extra arguments it runs with.
/// Offered by name where a session is started; its arguments stay on this machine.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PresetConfig {
    pub name: String,
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// After the harness's own arguments (`harnesses:`) and before Fleetlayer's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatConfig {
    /// Posted to with `?success=true|false&error=<why>` added.
    pub url: String,
    /// A file holding a bearer token for the URL.
    pub token_file: Option<PathBuf>,
    /// Seconds between reports (default 60).
    #[serde(default = "sixty")]
    pub every: u64,
}

fn sixty() -> u64 {
    60
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ControlConfig {
    /// The control plane's link URL: `wss://…/v1/link` (or `ws://` on a private network).
    pub url: String,
    /// A file holding this node's token (from `fleetlayer admin node add`), mode 0600.
    pub token_file: PathBuf,
    /// Whether this node trusts the control plane to decide for it (sc-10787). `true` for a plane someone else runs (a
    /// hosted cell): the node then refuses what such a plane could abuse (`crate::hosted`). Only this file sets it,
    /// never the link. Left out, it's `true` for an address under fleetlayer.cloud and `false` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untrusted: Option<bool>,
}

impl ControlConfig {
    /// [`ControlConfig::untrusted`] as it applies: the setting, else whether the address is a hosted one.
    pub fn untrusted(&self) -> bool {
        self.untrusted.unwrap_or_else(|| hosted_address(&self.url))
    }
}

/// Whether a link address is under fleetlayer.cloud, where Fleetlayer's hosted cells live. Only a default: a hosted
/// plane on a domain of its own is marked by `untrusted: true`, which its join writes.
/// The host is read with the same parser the link connects with; an address it can't read counts as hosted, so a
/// strange address errs towards refusing.
pub fn hosted_address(url: &str) -> bool {
    let Ok(uri) = url.parse::<tokio_tungstenite::tungstenite::http::Uri>() else { return true };
    let Some(host) = uri.host() else { return true };
    fleetlayer_plane::hosted::is_cell_host(host)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginConfig {
    pub name: String,
    /// The executable: a path, or a name on PATH.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Passed to the plugin untouched, in `initialize`.
    #[serde(default)]
    pub config: Value,
    /// What the plugin may ask the node for (`message.send`, `event.publish`, `sessions.query`...).
    #[serde(default)]
    pub grants: Vec<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

impl PluginConfig {
    pub fn granted(&self, what: &str) -> bool {
        self.grants.iter().any(|g| g == what || g == "*")
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn default_path() -> PathBuf {
    match std::env::var_os("FLEETLAYER_CONFIG") {
        Some(p) => PathBuf::from(p),
        None => config_dir().join("node.yaml"),
    }
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config")).join("fleetlayer")
}

/// The local socket's default path: under `$XDG_RUNTIME_DIR` when there is one, else `~/.local/state`.
pub fn default_socket() -> PathBuf {
    fleetlayer_protocol::local::default_node_socket()
}

/// Why node.yaml can't be read. A key this build doesn't know is often one a newer Fleetlayer added (the file was
/// written for, or by, a newer node), so that error says which build this is (docs/compatibility.md).
fn unreadable(path: &Path, e: &str) -> anyhow::Error {
    if e.contains("unknown field") {
        anyhow::anyhow!(
            "reading {}: {e}. This node is {}: if that key is from a newer Fleetlayer, upgrade the node (or take the key \
             out until it's upgraded); otherwise it's a typo",
            path.display(),
            fleetlayer_protocol::build::VERSION_LINE
        )
    } else {
        anyhow::anyhow!("reading {}: {e}", path.display())
    }
}

impl NodeConfig {
    /// Read the config file; a missing file is the empty config.
    pub fn load(path: &Path) -> anyhow::Result<NodeConfig> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let c: NodeConfig = yaml_serde::from_str(&text).map_err(|e| unreadable(path, &e.to_string()))?;
                if let Some(h) = &c.heartbeat {
                    reqwest::Url::parse(&h.url).map_err(|e| anyhow::anyhow!("heartbeat url {}: {e}", h.url))?;
                }
                c.capacity.limits().map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
                if let Some(a) = &c.audit {
                    a.witnesses().map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
                }
                if let Some(k) = &c.key_log {
                    k.witnesses_in("key_log").map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
                }
                for p in c.identity.iter().flat_map(|i| &i.put_secrets_from) {
                    anyhow::ensure!(
                        p.starts_with("p_")
                            && p.len() <= 64
                            && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                        "{}: identity.put_secrets_from lists {p:?}, which isn't a person's ID (p_…, as `fleetlayer admin \
                         people list` shows it)",
                        path.display()
                    );
                }
                for t in &c.tools {
                    t.check().map_err(|e| anyhow::anyhow!("{}: tool {}: {e}", path.display(), t.name))?;
                }
                let mut names = std::collections::HashSet::new();
                for cmd in &c.commands {
                    cmd.check().map_err(|e| anyhow::anyhow!("{}: command {}: {e}", path.display(), cmd.name))?;
                    anyhow::ensure!(
                        names.insert(cmd.name.clone()),
                        "{}: two commands are called {}",
                        path.display(),
                        cmd.name
                    );
                }
                Ok(c)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(NodeConfig::default()),
            Err(e) => Err(anyhow::anyhow!("reading {}: {e}", path.display())),
        }
    }

    pub fn machine(&self) -> String {
        self.machine.clone().unwrap_or_else(|| {
            let h =
                nix::unistd::gethostname().ok().and_then(|h| h.into_string().ok()).unwrap_or_else(|| "machine".into());
            h.split('.').next().unwrap_or(&h).to_lowercase()
        })
    }

    pub fn user(&self) -> String {
        std::env::var("USER").ok().filter(|u| !u.is_empty()).unwrap_or_else(|| {
            nix::unistd::User::from_uid(nix::unistd::getuid())
                .ok()
                .flatten()
                .map(|u| u.name)
                .unwrap_or_else(|| "user".into())
        })
    }

    pub fn name(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.machine())
    }

    pub fn socket(&self) -> PathBuf {
        self.socket.clone().unwrap_or_else(default_socket)
    }
}

/// Save a moved control plane's link URL as `control.url` in node.yaml, keeping the rest of the file as it is (written
/// to a temporary file with the same permissions and renamed into place).
pub fn set_control_url(path: &Path, url: &str) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(path)?;
    let before: NodeConfig = yaml_serde::from_str(&text)?;
    let mut out = fleetlayer_protocol::yaml_text::set_in_section(&text, "control", "url", url)
        .ok_or_else(|| anyhow::anyhow!("no control: block with a url: line in it"))?;
    // A node that didn't trust its plane keeps not trusting it at the new address: a move never turns that off, even
    // when the setting was only the default from a hosted address.
    let untrusted = before.control.as_ref().is_some_and(ControlConfig::untrusted);
    if untrusted && before.control.as_ref().is_some_and(|c| c.untrusted.is_none()) {
        out = fleetlayer_protocol::yaml_text::set_raw_in_section(&out, "control", "untrusted", "true")
            .ok_or_else(|| anyhow::anyhow!("couldn't write control.untrusted beside the new address"))?;
    }
    let check: NodeConfig = yaml_serde::from_str(&out)?;
    anyhow::ensure!(check.control.is_some_and(|c| c.url == url && c.untrusted() == untrusted), "the edit didn't take");
    fleetlayer_protocol::local::write_atomic(path, &out, 0o600)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hosted_address_is_untrusted_unless_the_file_says_otherwise() {
        for (url, hosted) in [
            ("wss://acme.fleetlayer.cloud/v1/link", true),
            ("wss://fleetlayer.cloud/v1/link", true),
            ("wss://ACME.Fleetlayer.Cloud.:443/v1/link", true),
            ("wss://u@acme.fleetlayer.cloud/v1/link", true),
            ("wss://fleetlayer.cloud.example.com/v1/link", false),
            ("wss://evilfleetlayer.cloud/v1/link", false),
            ("wss://example.com/fleetlayer.cloud/v1/link", false),
            ("wss://example.com/v1/link?h=x.fleetlayer.cloud", false),
            ("ws://10.0.0.5:7600/v1/link", false),
            ("wss://a.fleetlayer.cloud\\x@evil.com/v1/link", true),
            ("not a url at all", true),
        ] {
            assert_eq!(hosted_address(url), hosted, "{url}");
        }
        let c = |url: &str, untrusted| ControlConfig { url: url.into(), token_file: "/t".into(), untrusted };
        assert!(c("wss://a.fleetlayer.cloud/v1/link", None).untrusted());
        assert!(!c("wss://a.fleetlayer.cloud/v1/link", Some(false)).untrusted(), "the person's file decides");
        assert!(c("wss://plane.acme.com/v1/link", Some(true)).untrusted(), "a hosted control plane on its own domain");
        assert!(!c("wss://plane.acme.com/v1/link", None).untrusted());
    }

    #[test]
    fn a_move_never_turns_untrusted_off() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("node.yaml");
        std::fs::write(&p, "name: n\ncontrol:\n  url: wss://a.fleetlayer.cloud/v1/link\n  token_file: /t\n").unwrap();
        set_control_url(&p, "wss://elsewhere.example/v1/link").unwrap();
        let c: NodeConfig = yaml_serde::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let c = c.control.unwrap();
        assert_eq!((c.url.as_str(), c.untrusted), ("wss://elsewhere.example/v1/link", Some(true)));
        // A self-hosted plane's move writes nothing new.
        std::fs::write(&p, "name: n\ncontrol:\n  url: ws://10.0.0.5:7600/v1/link\n  token_file: /t\n").unwrap();
        set_control_url(&p, "ws://10.0.0.6:7600/v1/link").unwrap();
        assert!(!std::fs::read_to_string(&p).unwrap().contains("untrusted"));
    }

    #[test]
    fn a_config_reads_with_defaults() {
        let c: NodeConfig = yaml_serde::from_str(
            "name: laptop\nplugins:\n  - name: herdr\n    command: fleetlayer-herdr\n    config: { program: herdr }\n",
        )
        .unwrap();
        assert_eq!(c.name(), "laptop");
        let p = &c.plugins[0];
        assert!(p.enabled);
        assert_eq!(p.config["program"], "herdr");
        assert!(!p.granted("message.send"));
    }

    #[test]
    fn unknown_fields_are_an_error_not_silently_ignored() {
        assert!(yaml_serde::from_str::<NodeConfig>("plugin: []\n").is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.yaml");
        std::fs::write(&path, "name: laptop\nfrom_a_newer_node: true\n").unwrap();
        let e = NodeConfig::load(&path).unwrap_err().to_string();
        assert!(e.contains("from_a_newer_node") && e.contains("upgrade the node"), "{e}");
    }

    #[test]
    fn a_node_can_seal_its_summaries_itself() {
        let c: NodeConfig = yaml_serde::from_str("name: laptop\n").unwrap();
        assert!(!c.summaries.sealed, "off unless the person turns it on");
        let c: NodeConfig = yaml_serde::from_str("name: laptop\nsummaries: { sealed: true }\n").unwrap();
        assert!(c.summaries.sealed);
        assert!(yaml_serde::from_str::<NodeConfig>("name: laptop\nsummaries: { seal: true }\n").is_err());
        assert_eq!(c.summaries.same_owner, None, "decided by the owners the sign-in service shows");
        let c: NodeConfig = yaml_serde::from_str("name: laptop\nsummaries: { same_owner: true }\n").unwrap();
        assert_eq!(c.summaries.same_owner, Some(true));
        let c: NodeConfig = yaml_serde::from_str("name: laptop\nsummaries: { same_owner: false }\n").unwrap();
        assert_eq!(c.summaries.same_owner, Some(false));
    }
}
